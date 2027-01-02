//! Source items listing query implementation

use crate::service::network::protocol::peer_paths::Shown;
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::sources::registry,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListSourceItemsInput {
	pub source_id: String,
	pub limit: u32,
	pub offset: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SourceItem {
	pub id: String,
	pub external_id: String,
	pub title: String,
	pub preview: Option<String>,
	pub subtitle: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListSourceItemsQuery {
	pub input: ListSourceItemsInput,
}

impl LibraryQuery for ListSourceItemsQuery {
	type Input = ListSourceItemsInput;
	type Output = Vec<SourceItem>;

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

		let limit = self.input.limit as usize;
		let offset = self.input.offset as usize;
		let shown = Shown::for_caller(&context, session.caller).await;
		let items = match registry::filesystem_store(&context, &self.input.source_id)
			.await
			.map_err(|e| QueryError::Internal(format!("{e:#}")))?
		{
			// A filesystem item is keyed by its path under the root.
			Some(db) => match (&shown, source_root(&context, &self.input.source_id)) {
				(Some(shown), Some(root)) => {
					crate::ops::sources::shown_page(shown, limit, offset, |limit, offset| {
						let (db, root) = (db.clone(), root.clone());
						async move {
							let rows = db
								.list_items(limit, offset)
								.await
								.map_err(|e| e.to_string())?;
							let found = rows.len();
							let rows = crate::ops::sources::with_paths(&db, &root, rows, |item| {
								Some(item.id)
							})
							.await?;
							Ok((found, rows))
						}
					})
					.await
					.map_err(QueryError::Internal)?
				}
				_ => db
					.list_items(limit, offset)
					.await
					.map_err(|e| QueryError::Internal(e.to_string()))?,
			},
			None => source_manager
				.list_items(&store_id, limit, offset)
				.await
				.map_err(QueryError::Internal)?,
		};

		Ok(items
			.into_iter()
			.map(|item| SourceItem {
				id: item.id.to_string(),
				external_id: item.external_id,
				title: item.title,
				preview: item.preview,
				subtitle: item.subtitle,
			})
			.collect())
	}
}

fn source_root(context: &CoreContext, id: &str) -> Option<std::path::PathBuf> {
	context
		.volume_index()
		.source_root(Uuid::parse_str(id).ok()?)
}

crate::register_library_query!(ListSourceItemsQuery, "sources.list_items");
