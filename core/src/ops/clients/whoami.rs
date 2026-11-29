//! What the calling client is and which roots it holds.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{enabled, prompts::library_for, store, unavailable, ClientRootInfo};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		query::{LibraryQuery, QueryError, QueryResult},
	},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct WhoamiInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct WhoamiOutput {
	pub id: Uuid,
	pub name: String,
	pub library_id: Uuid,
	pub revoked: bool,
	pub roots: Vec<ClientRootInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoamiQuery {}

impl LibraryQuery for WhoamiQuery {
	type Input = WhoamiInput;
	type Output = WhoamiOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self {})
	}

	/// A client checks this once to learn the daemon took its credential.
	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		if !enabled(&context).await {
			return Err(QueryError::InvalidInput(unavailable()));
		}
		let Some(client) = session.client.clone() else {
			return Err(QueryError::InvalidInput(
				"client_required: present a client credential to ask who you are".to_string(),
			));
		};
		let library = library_for(&context, &session).await?;
		let db = library.db().conn();
		let internal = |e: sea_orm::DbErr| QueryError::Internal(e.to_string());
		let row = store::find(db, client.id)
			.await
			.map_err(internal)?
			.ok_or_else(|| QueryError::Internal(format!("client {} vanished", client.id)))?;
		let roots = store::live_roots(db, client.id).await.map_err(internal)?;
		Ok(WhoamiOutput {
			id: client.id,
			name: row.name,
			library_id: client.library_id,
			revoked: row.revoked_at.is_some(),
			roots: roots.iter().map(store::root_info).collect(),
		})
	}
}

crate::register_library_query!(WhoamiQuery, "clients.whoami");
