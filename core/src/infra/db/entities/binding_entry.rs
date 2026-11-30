//! One folder of a binding and the space behind it.
//!
//! An active `read_write` entry of an active binding is that binding's write
//! claim on its path, so claims cannot drift from the entries that hold them.

use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "binding_entry")]
pub struct Model {
	#[sea_orm(primary_key)]
	pub id: i32,
	#[sea_orm(unique)]
	pub uuid: Uuid,
	/// The binding's uuid.
	pub binding_id: Uuid,
	/// The caller's stable name for the entry, when it gave one.
	pub entry_ref: Option<String>,
	/// Canonical absolute path at declare time.
	pub path: String,
	/// `device:inode` of the folder where the platform has one.
	pub identity: Option<String>,
	/// `read` or `read_write`.
	pub mode: String,
	/// `local` or `cloud`.
	pub backup: String,
	pub handoff: bool,
	/// `auto` or `off`.
	pub git: String,
	/// JSON array of globs.
	pub scratch: String,
	/// JSON array of globs.
	pub carry: String,
	pub space_id: Uuid,
	pub source_id: Uuid,
	/// The folder relative to the source root, `/`-separated, which is how
	/// a change in the source is matched to the entry.
	pub relative: String,
	/// The entry sits in a space that existed before it.
	pub reused_space: bool,
	/// Declaring this entry created its hidden space.
	pub created_space: bool,
	/// Declaring this entry tracked its hidden source.
	pub created_source: bool,
	/// `active`, or `removed` once a later declare dropped it or the binding
	/// was released.
	pub state: String,
	pub created_at: DateTimeUtc,
	pub updated_at: DateTimeUtc,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
