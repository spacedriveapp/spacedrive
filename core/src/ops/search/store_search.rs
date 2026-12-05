//! Search a source's SQLite store when no arena covers it.
//!
//! One backend answers per source per request: the router in
//! [`super::arena_search`] sends a source here only when its arena
//! cannot answer, and an empty store result is final — nothing retries the
//! other backend. Matching, filters and scoring mirror the arena path so the
//! two backends return the same hits for the same capture.

use crate::domain::{ContentKind, File, SdPath};
use crate::filetype::FileTypeRegistry;
use crate::infra::query::QueryError;
use crate::ops::search::input::{DateField, SearchFilters};
use crate::ops::search::output::{FileSearchResult, ScoreBreakdown};
use std::path::Path;

/// How many title matches one store hydrates per query. The total keeps
/// counting past it, so a capped page still reports what it stands for; the
/// page marks itself approximate when this trips.
const STORE_MATCH_CAP: usize = 50_000;

/// One store's contribution to a search: its filtered results, the exact
/// title-match total, and whether hydration was capped before filtering.
pub struct StorePartition {
	pub results: Vec<FileSearchResult>,
	pub truncated: bool,
}

/// Search one source's store by name, mirroring the arena's semantics:
/// Unicode case-folded substring matching, bundle lensing, and the same
/// filter set failing closed on what the store cannot answer.
pub async fn search_source_store(
	db: &sd_store::SourceDb,
	source_root: &Path,
	device_slug: &str,
	query: &str,
	scope: Option<&Path>,
	filters: &SearchFilters,
	file_type_registry: &FileTypeRegistry,
) -> Result<StorePartition, QueryError> {
	// An empty query matches every record only when a filter narrows it,
	// as it does on the arena path; without one the store returns nothing
	// rather than dumping a source.
	if query.is_empty() && !filters.narrows() {
		return Ok(StorePartition {
			results: Vec::new(),
			truncated: false,
		});
	}

	let matches = sd_store::read::search_titles(db.pool(), query, STORE_MATCH_CAP)
		.await
		.map_err(|e| QueryError::Internal(format!("store search failed: {e}")))?;

	let mut results = Vec::new();
	for entry in &matches.entries {
		let absolute = source_root.join(&entry.relative_path);
		if let Some(scope) = scope {
			if !absolute.starts_with(scope) || absolute == scope {
				continue;
			}
		}
		// Bundle internals are lensed out of search here exactly as they are
		// out of the arena's results.
		if crate::ops::indexing::lens::is_bundle_internal(&absolute) {
			continue;
		}
		if !passes_store_filters(entry, filters, &absolute, file_type_registry) {
			continue;
		}

		let sd_path = SdPath::indexed(device_slug, absolute);
		let file = File::from_store_entry(entry, sd_path);
		let score = super::arena_search::score_match(&file, query);
		results.push(FileSearchResult {
			file,
			score,
			score_breakdown: ScoreBreakdown::new(score, None, 0.0, 0.0, 0.0),
			highlights: Vec::new(),
			matched_content: None,
		});
	}

	Ok(StorePartition {
		results,
		truncated: matches.truncated,
	})
}

/// The arena filter set, judged from a store row. Semantics match
/// `passes_arena_filters` field for field, including failing closed on
/// timestamps the row cannot prove.
pub(super) fn passes_store_filters(
	entry: &sd_store::FsEntry,
	filters: &SearchFilters,
	absolute: &Path,
	file_type_registry: &FileTypeRegistry,
) -> bool {
	if !filters.include_hidden.unwrap_or(false) && entry.is_hidden {
		return false;
	}

	if let Some(ref types) = filters.file_types {
		let ext = entry.extension.as_deref().unwrap_or("");
		if !types.iter().any(|t| t.eq_ignore_ascii_case(ext)) {
			return false;
		}
	}

	if let Some(ref range) = filters.size_range {
		let size = entry.size.unwrap_or(0).max(0) as u64;
		if let Some(min) = range.min {
			if size < min {
				return false;
			}
		}
		if let Some(max) = range.max {
			if size > max {
				return false;
			}
		}
	}

	// A capture range is judged on the built `File` by `capture::passes`,
	// as it is for arena hits.
	if let Some(range) = filters
		.date_range
		.as_ref()
		.filter(|range| range.field != DateField::CapturedAt)
	{
		let millis = match range.field {
			DateField::ModifiedAt => entry.mtime_ms,
			DateField::CreatedAt => entry.created_ms,
			DateField::AccessedAt => entry.atime_ms,
			DateField::IndexedAt | DateField::CapturedAt => None,
		};
		let Some(date) = millis.and_then(chrono::DateTime::from_timestamp_millis) else {
			return false;
		};
		if let Some(start) = range.start {
			if date < start {
				return false;
			}
		}
		if let Some(end) = range.end {
			if date > end {
				return false;
			}
		}
	}

	if let Some(ref content_types) = filters.content_types {
		// The stored kind is what the listing shows, so the filter agrees
		// with it; a row identified before kinds were stored derives one
		// from the name as the listing does.
		let identified_kind = entry
			.content_kind
			.and_then(|kind| i32::try_from(kind).ok())
			.map(ContentKind::from_id)
			.filter(|kind| *kind != ContentKind::Unknown)
			.unwrap_or_else(|| file_type_registry.identify_by_extension(absolute));
		if !content_types.contains(&identified_kind) {
			return false;
		}
	}

	true
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use sd_store::file::{FileKind, FileWrite, Ledger, Observation};

	use super::*;

	fn observe(path: &str, kind: FileKind) -> Observation {
		Observation {
			external_id: path.to_string(),
			kind,
			name: path.rsplit('/').next().unwrap_or(path).to_string(),
			size: 1,
			mtime: 1_700_000_000_000,
			created: None,
			accessed: None,
			inode: None,
			mode: Some(0o644),
			uid: None,
			gid: None,
			link_target: None,
			extension: path.rsplit_once('.').map(|(_, e)| e.to_string()),
			is_hidden: false,
			identity: None,
		}
	}

	/// The store answers a scoped search as the arena does: the folder the
	/// search runs in does not match its own name.
	#[tokio::test]
	async fn a_scoped_search_does_not_return_the_scope_itself() {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = sd_store::SourceManager::new(dir.path().to_path_buf());
		manager
			.create("src-1", &sd_store::filesystem_schema())
			.await
			.expect("create");
		let db = manager.open("src-1").await.expect("open");
		db.begin_sync().await.expect("epoch");
		let mut ledger = Ledger::load(db.pool()).await.expect("ledger");

		let folder = observe("photos", FileKind::Directory);
		let folder_write = FileWrite {
			resolution: ledger.resolve(&folder),
			parent_uuid: None,
			observation: folder,
		};
		let mut writes = vec![];
		for name in ["photos/photo.png", "photos/notes.txt"] {
			let file = observe(name, FileKind::File);
			writes.push(FileWrite {
				resolution: ledger.resolve(&file),
				parent_uuid: Some(folder_write.uuid()),
				observation: file,
			});
		}
		writes.insert(0, folder_write);
		db.apply_files(&writes, &[], &[], None)
			.await
			.expect("apply");

		let root = PathBuf::from("/vol");
		let registry = FileTypeRegistry::new();
		let found = |scope: Option<PathBuf>| {
			let db = &db;
			let root = &root;
			let registry = &registry;
			async move {
				let mut paths: Vec<PathBuf> = search_source_store(
					db,
					root,
					"local",
					"photo",
					scope.as_deref(),
					&SearchFilters::default(),
					registry,
				)
				.await
				.expect("search")
				.results
				.iter()
				.filter_map(|hit| hit.file.sd_path.as_local_path().map(Path::to_path_buf))
				.collect();
				paths.sort();
				paths
			}
		};

		assert_eq!(
			found(Some(PathBuf::from("/vol/photos"))).await,
			vec![PathBuf::from("/vol/photos/photo.png")]
		);
		assert_eq!(
			found(None).await,
			vec![
				PathBuf::from("/vol/photos"),
				PathBuf::from("/vol/photos/photo.png"),
			]
		);
	}
}
