//! Redundancy summary query implementation

use super::{input::RedundancySummaryInput, output::RedundancySummaryOutput};
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;

/// Redundancy summary query
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RedundancySummaryQuery {
	pub input: RedundancySummaryInput,
}

impl LibraryQuery for RedundancySummaryQuery {
	type Input = RedundancySummaryInput;
	type Output = RedundancySummaryOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		use futures::TryStreamExt;
		use sqlx::Row;
		let id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".into()))?;
		let index = context.volume_index();
		let mut volumes = std::collections::BTreeMap::new();
		let mut files = Vec::new();
		let mut seen = std::collections::HashSet::new();
		for src in index.sources_of(id) {
			if !src.attached {
				continue;
			} // Offline catalogs do not prove a live replica.
			let volume = src
				.volume_uuid
				.ok_or_else(|| QueryError::Internal("Cannot identify source volume".into()))?;
			if self
				.input
				.volume_uuids
				.as_ref()
				.is_some_and(|v| !v.contains(&volume))
			{
				continue;
			}
			volumes
				.entry(volume)
				.or_insert_with(|| blank(volume, &src.root));
			let db = index
				.read_store(src.id)
				.await
				.ok_or_else(|| QueryError::Internal("Source is not ready".into()))?;
			let mut rows=sqlx::query("SELECT f.size AS bytes, r.title, p.path AS folder, c.sampled_hash, c.integrity_hash, r.parent_uuid IS NOT NULL AS child
                FROM record r JOIN facet_file f ON r.uuid=f.record_uuid
                LEFT JOIN content c ON c.id=r.content_id
                LEFT JOIN directory_path p ON p.record_uuid=r.parent_uuid
                WHERE r.type='file' AND f.link_target IS NULL").fetch(db.pool());
			while let Some(row) = rows.try_next().await.map_err(db_error)? {
				let title: String = row.try_get("title").map_err(db_error)?;
				let folder: Option<String> = row.try_get("folder").map_err(db_error)?;
				let child: bool = row.try_get("child").map_err(db_error)?;
				if child && folder.is_none() {
					return Err(QueryError::Internal("Incomplete directory index".into()));
				}
				let rel = std::path::PathBuf::from(folder.unwrap_or_default()).join(title);
				if !rel
					.components()
					.all(|c| matches!(c, std::path::Component::Normal(_)))
				{
					return Err(QueryError::Internal("Unexpected relative file path".into()));
				}
				let path = src.root.join(rel);
				if !seen.insert((volume, path.clone())) {
					continue;
				}
				let size: i64 = row.try_get("bytes").map_err(db_error)?;
				if size < 0 {
					return Err(QueryError::Internal("Invalid file size".into()));
				}
				let sample: Option<String> = row.try_get("sampled_hash").map_err(db_error)?;
				let integrity: Option<String> = row.try_get("integrity_hash").map_err(db_error)?;
				files.push(Entry {
					volume,
					path,
					size,
					signature: sample.or(integrity),
				});
			}
		}
		tokio::task::spawn_blocking(move || summarize(volumes, files))
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))
	}
}

use super::output::{LibraryRedundancyTotals, VolumeRedundancySummary};
use std::{
	collections::{BTreeMap, HashMap},
	path::{Path, PathBuf},
};
use uuid::Uuid;

fn db_error(e: sqlx::Error) -> QueryError {
	QueryError::Internal(e.to_string())
}
struct Entry {
	volume: Uuid,
	path: PathBuf,
	size: i64,
	signature: Option<String>,
}

fn blank(volume_uuid: Uuid, root: &Path) -> VolumeRedundancySummary {
	let label = root
		.ancestors()
		.last()
		.unwrap_or(root)
		.display()
		.to_string();
	VolumeRedundancySummary {
		volume_uuid,
		display_name: Some(label),
		total_bytes: 0,
		at_risk_bytes: 0,
		at_risk_file_count: 0,
		redundant_bytes: 0,
		redundant_file_count: 0,
		total_file_count: 0,
	}
}

// Only re-read collision candidates. A sample, a metadata replica, or a
// second pathname by itself cannot establish a protected copy.
fn full_hash(file: &Entry) -> Option<blake3::Hash> {
	let m = std::fs::symlink_metadata(&file.path).ok()?;
	if !m.is_file() || m.len() != file.size as u64 {
		return None;
	}
	let mut f = std::fs::File::open(&file.path).ok()?;
	let mut h = blake3::Hasher::new();
	if std::io::copy(&mut f, &mut h).ok()? != m.len() {
		return None;
	}
	let after = f.metadata().ok()?;
	if after.len() != m.len() || after.modified().ok()? != m.modified().ok()? {
		return None;
	}
	Some(h.finalize())
}

fn summarize(
	mut volumes: BTreeMap<Uuid, VolumeRedundancySummary>,
	files: Vec<Entry>,
) -> RedundancySummaryOutput {
	let mut totals = LibraryRedundancyTotals {
		total_unique_content_bytes: 0,
		total_at_risk_bytes: 0,
		total_redundant_bytes: 0,
		replication_score: 0.0,
	};
	let mut buckets = HashMap::<(i64, String), Vec<Entry>>::new();
	for (i, file) in files.into_iter().enumerate() {
		let key = file
			.signature
			.clone()
			.unwrap_or_else(|| format!("unknown-{i}"));
		buckets.entry((file.size, key)).or_default().push(file);
	}
	for ((size, _), items) in buckets {
		let mut groups = HashMap::<Result<blake3::Hash, usize>, HashMap<Uuid, u32>>::new();
		for (i, item) in items.iter().enumerate() {
			let key = if items.len() > 1 {
				full_hash(item).ok_or(i)
			} else {
				Err(i)
			};
			*groups
				.entry(key)
				.or_default()
				.entry(item.volume)
				.or_default() += 1;
		}
		for copies in groups.into_values() {
			let protected = copies.len() > 1;
			totals.total_unique_content_bytes += size;
			if protected {
				totals.total_redundant_bytes += size;
			} else {
				totals.total_at_risk_bytes += size;
			}
			for (volume, count) in copies {
				let v = volumes
					.get_mut(&volume)
					.expect("source volume recorded before aggregation");
				v.total_file_count += count;
				v.total_bytes += size;
				if protected {
					v.redundant_file_count += count;
					v.redundant_bytes += size;
				} else {
					v.at_risk_file_count += count;
					v.at_risk_bytes += size;
				}
			}
		}
	}
	if totals.total_unique_content_bytes > 0 {
		totals.replication_score =
			totals.total_redundant_bytes as f64 / totals.total_unique_content_bytes as f64;
	}
	RedundancySummaryOutput {
		volumes: volumes.into_values().collect(),
		library_totals: totals,
	}
}

crate::register_library_query!(RedundancySummaryQuery, "redundancy.summary");

#[cfg(test)]
mod protection_tests {
	use super::*;

	fn file(root: &Path, name: &str, bytes: &[u8], volume: Uuid) -> Entry {
		let path = root.join(name);
		std::fs::write(&path, bytes).unwrap();
		Entry {
			volume,
			path,
			size: bytes.len() as i64,
			signature: Some("same-sample".into()),
		}
	}

	fn summaries(entries: Vec<Entry>) -> RedundancySummaryOutput {
		let volumes = entries
			.iter()
			.map(|e| (e.volume, blank(e.volume, &e.path)))
			.collect();
		summarize(volumes, entries)
	}

	#[test]
	fn empty_sources_have_a_finite_zero_score() {
		let out = summaries(vec![]);
		assert_eq!(out.library_totals.replication_score, 0.0);
		assert!(out.volumes.is_empty());
	}

	#[test]
	fn same_volume_duplicates_do_not_count_as_protection() {
		let dir = tempfile::tempdir().unwrap();
		let v = Uuid::now_v7();
		let out = summaries(vec![
			file(dir.path(), "a", b"same", v),
			file(dir.path(), "b", b"same", v),
		]);
		assert_eq!(out.library_totals.total_unique_content_bytes, 4);
		assert_eq!(out.library_totals.replication_score, 0.0);
		assert_eq!(out.volumes[0].total_file_count, 2);
		assert_eq!(out.volumes[0].total_bytes, 4);
	}

	#[test]
	fn verified_cross_volume_copies_count_once_in_totals() {
		let dir = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let b = Uuid::now_v7();
		let out = summaries(vec![
			file(dir.path(), "a", b"same", a),
			file(dir.path(), "b", b"same", b),
			file(dir.path(), "c", b"different", a),
		]);
		assert_eq!(out.library_totals.total_unique_content_bytes, 13);
		assert_eq!(out.library_totals.total_redundant_bytes, 4);
		assert_eq!(out.library_totals.total_at_risk_bytes, 9);
		assert!((out.library_totals.replication_score - 4.0 / 13.0).abs() < f64::EPSILON);
	}

	#[test]
	fn sample_collisions_are_not_reported_as_copies() {
		let dir = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let b = Uuid::now_v7();
		let out = summaries(vec![
			file(dir.path(), "a", b"aaaa", a),
			file(dir.path(), "b", b"bbbb", b),
		]);
		assert_eq!(out.library_totals.total_unique_content_bytes, 8);
		assert_eq!(out.library_totals.total_redundant_bytes, 0);
	}

	#[test]
	fn missing_or_changed_files_do_not_establish_protection() {
		let dir = tempfile::tempdir().unwrap();
		let a = Uuid::now_v7();
		let b = Uuid::now_v7();
		let one = file(dir.path(), "a", b"same", a);
		let two = file(dir.path(), "b", b"same", b);
		std::fs::remove_file(&two.path).unwrap();
		let out = summaries(vec![one, two]);
		assert_eq!(out.library_totals.total_redundant_bytes, 0);
		let one = file(dir.path(), "a", b"same", a);
		let two = file(dir.path(), "b", b"same", b);
		std::fs::write(&two.path, b"changed").unwrap();
		let out = summaries(vec![one, two]);
		assert_eq!(out.library_totals.total_redundant_bytes, 0);
	}
}
