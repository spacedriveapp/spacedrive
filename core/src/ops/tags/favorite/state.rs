//! Read the favorite on entries.
//!
//! The state is the system Favorite tag's state on each record, read from
//! the store that owns it: the latest assertion by HLC decides, content-keyed
//! claims included. An entry on a remote-owned source reads from its replica,
//! with this device's undelivered claims on top, as file listings do.

use super::{favorite_tag_id, validate_entries};
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	library::Library,
	ops::tags::{outbox, targets},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FavoriteStateInput {
	/// Entries by the uuid the volume index gave them.
	pub entry_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FavoriteState {
	pub entry_id: Uuid,
	/// `false` when no tracked source holds the entry; `favorite` is then
	/// `false` too and means nothing.
	pub found: bool,
	pub favorite: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FavoriteStateOutput {
	/// One per requested entry, in request order.
	pub entries: Vec<FavoriteState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteStateQuery {
	input: FavoriteStateInput,
}

impl LibraryQuery for FavoriteStateQuery {
	type Input = FavoriteStateInput;
	type Output = FavoriteStateOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		validate_entries(&input.entry_ids).map_err(QueryError::InvalidInput)?;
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

		let mut entries = Vec::with_capacity(self.input.entry_ids.len());
		for &entry_id in &self.input.entry_ids {
			let (found, favorite) = read_one(&context, &library, entry_id).await?;
			entries.push(FavoriteState {
				entry_id,
				found,
				favorite,
			});
		}
		Ok(FavoriteStateOutput { entries })
	}
}

/// `(found, favorite)` for one entry.
async fn read_one(
	context: &Arc<CoreContext>,
	library: &Library,
	entry_id: Uuid,
) -> QueryResult<(bool, bool)> {
	let tag = favorite_tag_id();
	let cache = context.volume_index();

	if let Some((store, _, _)) = targets::locate(&cache, entry_id).await {
		let state = store
			.db()
			.tags_for_records(&[entry_id])
			.await
			.map_err(|e| QueryError::Database(e.to_string()))?;
		let favorite = state
			.get(&entry_id)
			.is_some_and(|applied| applied.iter().any(|t| t.tag_uuid == tag));
		return Ok((true, favorite));
	}

	if let Some((device, source, _, _)) = targets::locate_replica(context, entry_id).await {
		let mut favorite = false;
		if let Some(db) =
			crate::service::mounts::peer::open_replica_db(context, device, source).await
		{
			let state = db.tags_for_records(&[entry_id]).await;
			db.pool().close().await;
			let state = state.map_err(|e| QueryError::Database(e.to_string()))?;
			favorite = state
				.get(&entry_id)
				.is_some_and(|applied| applied.iter().any(|t| t.tag_uuid == tag));
		}
		// Claims authored here and not yet acked, in authored order.
		for batch in outbox::pending_for_source(library, source).await {
			for assertion in &batch.assertions {
				if assertion.record_uuid == entry_id && assertion.tag_uuid == tag {
					favorite = assertion.asserted;
				}
			}
		}
		return Ok((true, favorite));
	}

	Ok((false, false))
}

crate::register_library_query!(FavoriteStateQuery, "tags.favorite.state");
