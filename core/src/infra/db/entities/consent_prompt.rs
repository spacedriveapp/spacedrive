//! A request for roots a client had no consent for, waiting on the owner.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "consent_prompt")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i32,
	#[sea_orm(unique)]
	pub uuid: Uuid,
	/// The client's uuid.
	pub client_id: Uuid,
	/// JSON list of the roots asked for, each with its verdict once decided.
	pub roots: String,
	/// `pending`, `approved`, `denied` or `expired`.
	pub state: String,
	pub created_at: DateTimeUtc,
	pub expires_at: DateTimeUtc,
	pub decided_at: Option<DateTimeUtc>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
