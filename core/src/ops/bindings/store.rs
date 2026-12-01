//! Reads of the binding tables in a library's database.

use sea_orm::{ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder};
use uuid::Uuid;

use super::{
	entry_id, paths, Backup, BindingEntryState, BindingState, EntryInfo, GitPolicy, ACTIVE,
};
use crate::{
	context::CoreContext,
	infra::db::entities::{binding, binding_entry},
	ops::clients::RootMode,
};

/// A client's binding by key, released or not.
pub async fn by_key(
	db: &impl ConnectionTrait,
	client_id: Uuid,
	key: &str,
) -> Result<Option<binding::Model>, DbErr> {
	binding::Entity::find()
		.filter(binding::Column::ClientId.eq(client_id))
		.filter(binding::Column::Key.eq(key))
		.one(db)
		.await
}

/// A binding by id, only when `client_id` owns it. Another client's binding
/// reads as missing, so a client cannot learn that it exists.
pub async fn owned(
	db: &impl ConnectionTrait,
	client_id: Uuid,
	id: Uuid,
) -> Result<Option<binding::Model>, DbErr> {
	binding::Entity::find()
		.filter(binding::Column::Uuid.eq(id))
		.filter(binding::Column::ClientId.eq(client_id))
		.one(db)
		.await
}

/// A binding by id, whoever owns it.
pub async fn find(db: &impl ConnectionTrait, id: Uuid) -> Result<Option<binding::Model>, DbErr> {
	binding::Entity::find()
		.filter(binding::Column::Uuid.eq(id))
		.one(db)
		.await
}

/// Every binding, or one client's, newest first.
pub async fn all(
	db: &impl ConnectionTrait,
	client_id: Option<Uuid>,
) -> Result<Vec<binding::Model>, DbErr> {
	let mut query = binding::Entity::find().order_by_desc(binding::Column::Id);
	if let Some(client_id) = client_id {
		query = query.filter(binding::Column::ClientId.eq(client_id));
	}
	query.all(db).await
}

/// The active entries of one binding, in the order they were declared.
pub async fn entries(
	db: &impl ConnectionTrait,
	binding_id: Uuid,
) -> Result<Vec<binding_entry::Model>, DbErr> {
	binding_entry::Entity::find()
		.filter(binding_entry::Column::BindingId.eq(binding_id))
		.filter(binding_entry::Column::State.eq(ACTIVE))
		.order_by_asc(binding_entry::Column::Id)
		.all(db)
		.await
}

/// Every active entry of every active binding, with its binding.
pub async fn live_entries(
	db: &impl ConnectionTrait,
) -> Result<Vec<(binding::Model, binding_entry::Model)>, DbErr> {
	let bindings = binding::Entity::find()
		.filter(binding::Column::State.eq(BindingState::Active.as_str()))
		.all(db)
		.await?;
	let entries = binding_entry::Entity::find()
		.filter(binding_entry::Column::State.eq(ACTIVE))
		.order_by_asc(binding_entry::Column::Id)
		.all(db)
		.await?;
	Ok(entries
		.into_iter()
		.filter_map(|entry| {
			let binding = bindings.iter().find(|b| b.uuid == entry.binding_id)?;
			Some((binding.clone(), entry))
		})
		.collect())
}

/// Whether any active entry other than `except` stands on `space_id`.
pub async fn space_in_use(
	db: &impl ConnectionTrait,
	space_id: Uuid,
	except: &[Uuid],
) -> Result<bool, DbErr> {
	Ok(live_entries(db)
		.await?
		.iter()
		.any(|(_, entry)| entry.space_id == space_id && !except.contains(&entry.uuid)))
}

/// Whether any active entry other than `except` stands in `source_id`.
pub async fn source_in_use(
	db: &impl ConnectionTrait,
	source_id: Uuid,
	except: &[Uuid],
) -> Result<bool, DbErr> {
	Ok(live_entries(db)
		.await?
		.iter()
		.any(|(_, entry)| entry.source_id == source_id && !except.contains(&entry.uuid)))
}

/// The client-facing view of an entry, with its state checked now.
pub async fn info(context: &CoreContext, entry: &binding_entry::Model) -> EntryInfo {
	let attached = context
		.volume_index()
		.sources()
		.into_iter()
		.find(|source| source.id == entry.source_id)
		.is_none_or(|source| source.attached);
	let state = if !attached {
		BindingEntryState::Pending
	} else if tokio::fs::metadata(&entry.path)
		.await
		.is_ok_and(|metadata| metadata.is_dir())
	{
		BindingEntryState::Active
	} else {
		BindingEntryState::Unavailable
	};
	EntryInfo {
		id: entry_id(entry.uuid),
		entry_ref: entry.entry_ref.clone(),
		path: entry.path.clone(),
		state,
		mode: RootMode::parse(&entry.mode).unwrap_or(RootMode::Read),
		backup: Backup::parse(&entry.backup),
		handoff: entry.handoff,
		git: GitPolicy::parse(&entry.git),
		scratch: serde_json::from_str(&entry.scratch).unwrap_or_default(),
		carry: serde_json::from_str(&entry.carry).unwrap_or_default(),
		space_id: entry.space_id,
		reused_space: entry.reused_space,
	}
}

/// An entry's stored folder as a resolved path, for claim checks.
pub fn resolved(entry: &binding_entry::Model) -> paths::Resolved {
	paths::Resolved {
		path: entry.path.clone().into(),
		identity: entry.identity.clone(),
	}
}
