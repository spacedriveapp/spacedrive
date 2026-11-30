//! Withdraw one approved root from a client.

use std::sync::Arc;

use chrono::Utc;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{gate, owner_only, store, ClientInfo};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::client_root,
	},
	library::Library,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RevokeClientRootInput {
	pub client_id: Uuid,
	/// The approved root, exactly as listed.
	pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RevokeClientRootOutput {
	pub client: ClientInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokeClientRootAction {
	input: RevokeClientRootInput,
}

impl LibraryAction for RevokeClientRootAction {
	type Input = RevokeClientRootInput;
	type Output = RevokeClientRootOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	/// The next request under the root prompts again.
	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		owner_only(&context, self.action_kind()).await?;
		let db = library.db().conn();
		let RevokeClientRootInput { client_id, path } = self.input;
		let internal = |e: sea_orm::DbErr| ActionError::Internal(e.to_string());
		let row = store::find(db, client_id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::InvalidInput(format!("no client {client_id}")))?;
		let revoked = client_root::Entity::update_many()
			.col_expr(
				client_root::Column::RevokedAt,
				sea_orm::sea_query::Expr::value(Utc::now()),
			)
			.filter(client_root::Column::ClientId.eq(client_id))
			.filter(client_root::Column::Path.eq(path.as_str()))
			.filter(client_root::Column::RevokedAt.is_null())
			.exec(db)
			.await
			.map_err(internal)?;
		if revoked.rows_affected == 0 {
			return Err(ActionError::InvalidInput(format!(
				"{path} is not an approved root of {}",
				row.name
			)));
		}
		tracing::info!(client = %row.name, root = %path, "Revoked a client's root");
		gate::release_under_root(&context, &library, client_id, Some(&path))
			.await
			.map_err(|e| ActionError::Internal(e.to_string()))?;
		Ok(RevokeClientRootOutput {
			client: store::info(db, row).await.map_err(internal)?,
		})
	}

	fn action_kind(&self) -> &'static str {
		"clients.roots.revoke"
	}
}

crate::register_library_action!(RevokeClientRootAction, "clients.roots.revoke");
