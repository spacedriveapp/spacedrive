//! One event delivered to a binding, numbered per binding so one cursor
//! covers every entry.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "binding_event")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i64,
	/// The binding's uuid.
	pub binding_id: Uuid,
	/// Monotonic per binding.
	pub seq: i64,
	pub at: DateTimeUtc,
	/// The entry's uuid, when the event is about one.
	pub entry_id: Option<Uuid>,
	/// `changed`, `snapshotted`, `authority_moved`, `conflict` or `error`.
	pub kind: String,
	pub op: Option<String>,
	/// Relative to the entry root, `/`-separated.
	pub path: Option<String>,
	pub to_path: Option<String>,
	pub actor_label: Option<String>,
	pub origin: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
