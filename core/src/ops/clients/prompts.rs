//! Read consent prompts: one by id, or every one waiting on the owner.

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{enabled, store, unavailable, Prompt, PromptState};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		db::entities::consent_prompt,
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::Library,
};

/// The library a client op acts in: the client's own, or the session's for
/// the owner.
pub(crate) async fn library_for(
	context: &CoreContext,
	session: &SessionContext,
) -> QueryResult<Arc<Library>> {
	match &session.client {
		Some(client) => context
			.libraries()
			.await
			.get_library(client.library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(client.library_id)),
		None => crate::ops::grants::store::session_library(context, session).await,
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct GetPromptInput {
	pub prompt_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetPromptQuery {
	input: GetPromptInput,
}

impl LibraryQuery for GetPromptQuery {
	type Input = GetPromptInput;
	type Output = Prompt;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	/// A client sees only its own prompts; any other id reads as unknown.
	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		if !enabled(&context).await {
			return Err(QueryError::InvalidInput(unavailable()));
		}
		let library = library_for(&context, &session).await?;
		let db = library.db().conn();
		let internal = |e: sea_orm::DbErr| QueryError::Internal(e.to_string());
		let unknown = || QueryError::InvalidInput(format!("no prompt {}", self.input.prompt_id));
		let row = store::find_prompt(db, self.input.prompt_id)
			.await
			.map_err(internal)?
			.ok_or_else(unknown)?;
		if session
			.client
			.as_ref()
			.is_some_and(|client| client.id != row.client_id)
		{
			return Err(unknown());
		}
		let name = store::find(db, row.client_id)
			.await
			.map_err(internal)?
			.map(|client| client.name)
			.unwrap_or_default();
		Ok(store::prompt(&row, &name))
	}
}

crate::register_library_query!(GetPromptQuery, "clients.prompts.get");

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct ListPromptsInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListPromptsOutput {
	/// Prompts still waiting on the owner, oldest first.
	pub prompts: Vec<Prompt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListPromptsQuery {}

impl LibraryQuery for ListPromptsQuery {
	type Input = ListPromptsInput;
	type Output = ListPromptsOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self {})
	}

	/// Lets the app show prompts raised while it was closed.
	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		if !enabled(&context).await {
			return Err(QueryError::InvalidInput(unavailable()));
		}
		let library = crate::ops::grants::store::session_library(&context, &session).await?;
		let db = library.db().conn();
		let internal = |e: sea_orm::DbErr| QueryError::Internal(e.to_string());
		let rows = consent_prompt::Entity::find()
			.filter(consent_prompt::Column::State.eq(PromptState::Pending.as_str()))
			.order_by_asc(consent_prompt::Column::Id)
			.all(db)
			.await
			.map_err(internal)?;
		let mut prompts = Vec::new();
		for row in rows {
			if store::state_of(&row) != PromptState::Pending {
				continue;
			}
			let name = store::find(db, row.client_id)
				.await
				.map_err(internal)?
				.map(|client| client.name)
				.unwrap_or_default();
			prompts.push(store::prompt(&row, &name));
		}
		Ok(ListPromptsOutput { prompts })
	}
}

crate::register_library_query!(ListPromptsQuery, "clients.prompts.list");
