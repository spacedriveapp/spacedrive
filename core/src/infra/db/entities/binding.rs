//! A binding: a set of folders one registered client declared under one key.
//!
//! `crate::ops::bindings` owns every write of this table.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "binding")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i32,
	/// The handle without its `bnd_` prefix.
	#[sea_orm(unique)]
	pub uuid: Uuid,
	/// The client's uuid.
	pub client_id: Uuid,
	/// The caller's idempotency key, unique per client.
	pub key: String,
	/// The opaque actor label the client sent, stored and shown, never parsed.
	pub actor_label: Option<String>,
	pub epoch: i64,
	/// The last event sequence number handed out, so numbers never repeat
	/// once older events are pruned.
	pub event_seq: i64,
	/// `active` or `released`.
	pub state: String,
	pub created_at: DateTimeUtc,
	pub updated_at: DateTimeUtc,
	pub released_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
