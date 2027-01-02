//! Full-text search across archive sources.
//!
//! Exposes the archive engine's search router (per-source FTS5 with rank
//! merging) as an op, so imported notes, mail, and history answer queries
//! the moment their sync completes.

use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::sources::registry,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SourceSearchInput {
	pub query: String,
	/// Restrict to one source.
	#[serde(default)]
	pub source_id: Option<String>,
	/// Restrict to one data type ("note", "email", …).
	#[serde(default)]
	pub data_type: Option<String>,
	#[serde(default)]
	pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SourceSearchResult {
	pub id: String,
	pub external_id: String,
	pub record_type: String,
	pub title: String,
	pub preview: String,
	pub subtitle: Option<String>,
	pub snippet: Option<String>,
	pub rank: f64,
	pub source_id: String,
	pub source_name: String,
	pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSearchQuery {
	pub input: SourceSearchInput,
}

impl LibraryQuery for SourceSearchQuery {
	type Input = SourceSearchInput;
	type Output = Vec<SourceSearchResult>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		if input.query.trim().is_empty() {
			return Err(QueryError::Validation {
				field: "query".to_string(),
				message: "query cannot be empty".to_string(),
			});
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or_else(|| QueryError::Internal("Library not found".to_string()))?;

		if library.source_manager().is_none() {
			library
				.init_source_manager()
				.await
				.map_err(|e| QueryError::Internal(format!("Failed to init source manager: {e}")))?;
		}
		let source_manager = library
			.source_manager()
			.ok_or_else(|| QueryError::Internal("Source manager not available".to_string()))?;

		// A store is named by the source's uuid without its dashes, which is
		// what the engine matches on.
		let source_id = match &self.input.source_id {
			Some(id) => Some(
				registry::parse_store_id(id).map_err(|e| QueryError::Internal(format!("{e}")))?,
			),
			None => None,
		};

		let filter = sd_archive::SearchFilter {
			source_id,
			data_type: self.input.data_type,
			limit: self.input.limit.map(|l| l as usize),
			date_after: None,
			date_before: None,
			sort_by_date: false,
		};

		let sources = registry::source_refs(library.db().conn())
			.await
			.map_err(|e| QueryError::Internal(format!("Failed to list sources: {e}")))?;

		let results = match Shown::for_caller(&context, session.caller).await {
			None => source_manager
				.search(&self.input.query, Some(filter), &sources)
				.await
				.map_err(QueryError::Internal)?,
			Some(shown) => {
				// Where some are left out, more are asked for until the page
				// is full or there are no more.
				let wanted = filter.limit.unwrap_or(DEFAULT_LIMIT);
				let mut asked = wanted;
				loop {
					let mut asking = filter.clone();
					asking.limit = Some(asked);
					let found = source_manager
						.search(&self.input.query, Some(asking), &sources)
						.await
						.map_err(QueryError::Internal)?;
					let more = found.len() >= asked && asked > 0;
					let mut open = shown_hits(&context, &shown, found)
						.await
						.map_err(QueryError::Internal)?;
					if !more || open.len() >= wanted {
						open.truncate(wanted);
						break open;
					}
					asked = asked.saturating_mul(2);
				}
			}
		};

		Ok(results
			.into_iter()
			.map(|r| SourceSearchResult {
				id: r.id,
				external_id: r.external_id,
				record_type: r.record_type,
				title: r.title,
				preview: r.preview,
				subtitle: r.subtitle,
				snippet: r.snippet,
				rank: r.rank,
				// Back to the id the rest of the API speaks.
				source_id: uuid::Uuid::parse_str(&r.source_id)
					.map(|id| id.to_string())
					.unwrap_or(r.source_id),
				source_name: r.source_name,
				data_type: r.data_type,
			})
			.collect())
	}
}

/// The hits a peer is shown. A filesystem source's hit is a file, found by
/// its record; another source's holds no path of this device.
async fn shown_hits(
	context: &CoreContext,
	shown: &Arc<Shown>,
	hits: Vec<sd_archive::SearchResult>,
) -> Result<Vec<sd_archive::SearchResult>, String> {
	let index = context.volume_index();
	let mut placed = Vec::with_capacity(hits.len());
	for hit in hits {
		let source = uuid::Uuid::parse_str(&hit.source_id).ok();
		let Some((source, root)) = source.and_then(|id| Some((id, index.source_root(id)?))) else {
			placed.push((hit, None));
			continue;
		};
		// A store that cannot be read cannot be checked.
		let Some(db) = index.read_store(source).await else {
			continue;
		};
		let found = crate::ops::sources::with_paths(&db, &root, vec![hit], |hit| {
			uuid::Uuid::parse_str(&hit.id).ok()
		})
		.await?;
		placed.extend(found.into_iter().map(|(hit, path)| (hit, Some(path))));
	}
	let open = shown
		.retain(placed, |(_, path)| Some((path.clone()?, false)))
		.await?;
	Ok(open.into_iter().map(|(hit, _)| hit).collect())
}

/// The engine's page size when a search names none.
const DEFAULT_LIMIT: usize = 20;

crate::register_library_query!(SourceSearchQuery, "sources.search");
