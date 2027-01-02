//! Full-record listing for a source: every facet field, as JSON rows.
//!
//! Presentation surfaces that need more than the search projection consume
//! this — a photo grid reads original_path/thumb_path/captured_at from the
//! same rows an inspector reads camera fields from. The shape follows the
//! adapter's declared model, so the op stays adapter-agnostic.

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
pub struct ListSourceRecordsInput {
	pub source_id: String,
	pub limit: u32,
	pub offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSourceRecordsQuery {
	pub input: ListSourceRecordsInput,
}

impl LibraryQuery for ListSourceRecordsQuery {
	type Input = ListSourceRecordsInput;
	type Output = Vec<serde_json::Value>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		if input.source_id.trim().is_empty() {
			return Err(QueryError::Validation {
				field: "source_id".to_string(),
				message: "source_id cannot be empty".to_string(),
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

		let store_id = registry::parse_store_id(&self.input.source_id)
			.map_err(|e| QueryError::Internal(format!("{e}")))?;

		let limit = (self.input.limit as usize).min(2000);
		let offset = self.input.offset as usize;
		match registry::filesystem_store(&context, &self.input.source_id)
			.await
			.map_err(|e| QueryError::Internal(format!("{e:#}")))?
		{
			Some(db) => {
				let shown = Shown::for_caller(&context, session.caller).await;
				let root = uuid::Uuid::parse_str(&self.input.source_id)
					.ok()
					.and_then(|id| context.volume_index().source_root(id));
				match (shown, root) {
					(Some(shown), Some(root)) => {
						crate::ops::sources::shown_page(&shown, limit, offset, |limit, offset| {
							let (db, root) = (db.clone(), root.clone());
							async move {
								let rows = db
									.list_records_full(limit, offset)
									.await
									.map_err(|e| e.to_string())?;
								let found = rows.len();
								let rows =
									crate::ops::sources::with_paths(&db, &root, rows, |record| {
										uuid::Uuid::parse_str(record.get("id")?.as_str()?).ok()
									})
									.await?;
								Ok((found, rows))
							}
						})
						.await
						.map_err(QueryError::Internal)
					}
					_ => db
						.list_records_full(limit, offset)
						.await
						.map_err(|e| QueryError::Internal(e.to_string())),
				}
			}
			None => source_manager
				.list_records_full(&store_id, limit, offset)
				.await
				.map_err(QueryError::Internal),
		}
	}
}

crate::register_library_query!(ListSourceRecordsQuery, "sources.list_records");
