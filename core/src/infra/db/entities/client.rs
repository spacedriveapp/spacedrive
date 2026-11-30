//! A registered client: a program that presents its own credential on the
//! daemon socket. Only the credential's SHA-256 is stored.
//!
//! `crate::ops::clients` owns every write of this table.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "client")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i32,
	#[sea_orm(unique)]
	pub uuid: Uuid,
	#[sea_orm(unique)]
	pub name: String,
	/// The harness label the client gave, such as `claude-code`.
	pub harness: Option<String>,
	/// Hex SHA-256 of the `sdc_` credential.
	#[sea_orm(unique)]
	pub token_hash: String,
	/// `cli` or `app`.
	pub registered_via: String,
	pub created_at: DateTimeUtc,
	pub last_seen_at: Option<DateTimeUtc>,
	pub revoked_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
