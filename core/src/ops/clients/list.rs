//! Every client registered in a library, with its approved roots.

use std::sync::Arc;

use sea_orm::{EntityTrait, QueryOrder};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::{enabled, store, unavailable, ClientInfo};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		db::entities::client,
		query::{LibraryQuery, QueryError, QueryResult},
	},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct ListClientsInput {}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct ListClientsOutput {
	/// Revoked clients included, newest first.
	pub clients: Vec<ClientInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListClientsQuery {}

impl LibraryQuery for ListClientsQuery {
	type Input = ListClientsInput;
	type Output = ListClientsOutput;

	fn from_input(_input: Self::Input) -> QueryResult<Self> {
		Ok(Self {})
	}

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
		let rows = client::Entity::find()
			.order_by_desc(client::Column::Id)
			.all(db)
			.await
			.map_err(internal)?;
		let mut clients = Vec::with_capacity(rows.len());
		for row in rows {
			clients.push(store::info(db, row).await.map_err(internal)?);
		}
		Ok(ListClientsOutput { clients })
	}
}

crate::register_library_query!(ListClientsQuery, "clients.list");
