//! A root the owner approved for one client. It covers the exact path and
//! everything beneath it.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "client_root")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i32,
	/// The client's uuid.
	pub client_id: Uuid,
	/// Canonical absolute path.
	pub path: String,
	/// `read` or `read_write`.
	pub max_mode: String,
	pub allow_cloud: bool,
	/// `install` for a root approved at registration, `prompt` for one
	/// approved in answer to a consent prompt.
	pub source: String,
	pub granted_at: DateTimeUtc,
	pub revoked_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
