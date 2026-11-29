//! Revoke a client: its credential stops working at once.

use std::sync::Arc;

use chrono::Utc;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{gate, owner_only, store, ClientInfo};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::{client, client_root},
		event::Event,
	},
	library::Library,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RevokeClientInput {
	pub id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RevokeClientOutput {
	pub client: ClientInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokeClientAction {
	input: RevokeClientInput,
}

impl LibraryAction for RevokeClientAction {
	type Input = RevokeClientInput;
	type Output = RevokeClientOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	/// The credential is refused on the next connection, open connections
	/// are closed when the daemon sees [`Event::ClientRevoked`], and its roots
	/// are revoked. Revoking twice keeps the first time.
	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		owner_only(&context, self.action_kind()).await?;
		let db = library.db().conn();
		let id = self.input.id;
		let internal = |e: sea_orm::DbErr| ActionError::Internal(e.to_string());
		let row = store::find(db, id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::InvalidInput(format!("no client {id}")))?;
		let name = row.name.clone();
		if row.revoked_at.is_none() {
			let now = Utc::now();
			let mut active: client::ActiveModel = row.into();
			active.revoked_at = Set(Some(now));
			active.update(db).await.map_err(internal)?;
			client_root::Entity::update_many()
				.col_expr(
					client_root::Column::RevokedAt,
					sea_orm::sea_query::Expr::value(now),
				)
				.filter(client_root::Column::ClientId.eq(id))
				.filter(client_root::Column::RevokedAt.is_null())
				.exec(db)
				.await
				.map_err(internal)?;
			tracing::info!(client = %name, %id, "Revoked a client");
		}
		context.events.emit(Event::ClientRevoked {
			library_id: library.id(),
			client_id: id,
		});
		let consent = |e: super::ConsentError| ActionError::Internal(e.to_string());
		gate::release_under_root(&context, &library, id, None)
			.await
			.map_err(consent)?;
		gate::revoke_grants_for_client(&context, &library, id)
			.await
			.map_err(consent)?;

		let row = store::find(db, id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::Internal(format!("client {id} vanished")))?;
		Ok(RevokeClientOutput {
			client: store::info(db, row).await.map_err(internal)?,
		})
	}

	fn action_kind(&self) -> &'static str {
		"clients.revoke"
	}
}

crate::register_library_action!(RevokeClientAction, "clients.revoke");
