//! `spaces.list`: every space in the library, by name. Spaces a registered
//! client declared out of sight are left out unless the owner asks for them.

use crate::service::network::protocol::peer_paths::Shown;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	domain::{Space, SpaceVisibility},
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::spaces::store,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpacesListQueryInput {
	/// Only the spaces in this source.
	pub source_id: Option<Uuid>,
	/// Also the spaces registered clients declared out of the library's
	/// views, for the Connected apps page and `sd space list --all`.
	#[serde(default)]
	pub include_hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpacesListQueryOutput {
	pub spaces: Vec<Space>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpacesListQuery {
	input: SpacesListQueryInput,
}

impl LibraryQuery for SpacesListQuery {
	type Input = SpacesListQueryInput;
	type Output = SpacesListQueryOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library selected".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(library_id))?;
		// A failure to read bindings only loses the "used by" mark.
		let users = crate::ops::bindings::list::users_by_space(&library)
			.await
			.unwrap_or_default();
		let shown = Shown::for_caller(&context, session.caller).await;
		let spaces = store::all(&library, &context)
			.await
			.map_err(QueryError::Internal)?;
		let spaces = store::shown_to(shown.as_ref(), spaces)
			.await
			.map_err(QueryError::Internal)?
			.into_iter()
			.filter(|space| self.input.source_id.is_none_or(|id| space.source_id == id))
			.filter(|space| {
				self.input.include_hidden || space.visibility == SpaceVisibility::Visible
			})
			.map(|mut space| {
				space.used_by = users.get(&space.id).cloned().unwrap_or_default();
				space
			})
			.collect();
		Ok(SpacesListQueryOutput { spaces })
	}
}

crate::register_library_query!(SpacesListQuery, "spaces.list");
