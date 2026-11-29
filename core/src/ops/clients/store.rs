//! Reads and writes of the client tables in a library's database.

use chrono::Utc;
use sea_orm::{
	ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DbErr, EntityTrait,
	QueryFilter, QueryOrder,
};
use uuid::Uuid;

use super::{
	hash_credential, ClientIdentity, ClientInfo, ClientRootInfo, Prompt, PromptRoot, PromptState,
	RootMode, Verdict,
};
use crate::{
	context::CoreContext,
	infra::db::entities::{client, client_root, consent_prompt},
};

/// The live client `credential` belongs to, in whichever open library holds
/// it. A revoked client, an unknown credential and a malformed one all read
/// as None, so a caller cannot tell them apart.
pub async fn authenticate(context: &CoreContext, credential: &str) -> Option<ClientIdentity> {
	let hash = hash_credential(credential)?;
	for library in context.libraries().await.list().await {
		let db = library.db().conn();
		let found = client::Entity::find()
			.filter(client::Column::TokenHash.eq(hash.as_str()))
			.filter(client::Column::RevokedAt.is_null())
			.one(db)
			.await;
		match found {
			Ok(Some(row)) => {
				let identity = ClientIdentity {
					id: row.uuid,
					name: row.name.clone(),
					library_id: library.id(),
				};
				let mut seen: client::ActiveModel = row.into();
				seen.last_seen_at = Set(Some(Utc::now()));
				// Last-seen is a display detail; a failed write still serves.
				if let Err(e) = seen.update(db).await {
					tracing::debug!("could not record a client's last use: {e}");
				}
				return Some(identity);
			}
			Ok(None) => continue,
			Err(e) => {
				tracing::warn!(library_id = %library.id(), "client lookup failed: {e}");
				continue;
			}
		}
	}
	None
}

pub async fn find(db: &impl ConnectionTrait, id: Uuid) -> Result<Option<client::Model>, DbErr> {
	client::Entity::find()
		.filter(client::Column::Uuid.eq(id))
		.one(db)
		.await
}

pub async fn find_by_name(
	db: &impl ConnectionTrait,
	name: &str,
) -> Result<Option<client::Model>, DbErr> {
	client::Entity::find()
		.filter(client::Column::Name.eq(name))
		.one(db)
		.await
}

/// A client's approved roots that are not revoked.
pub async fn live_roots(
	db: &impl ConnectionTrait,
	client_id: Uuid,
) -> Result<Vec<client_root::Model>, DbErr> {
	client_root::Entity::find()
		.filter(client_root::Column::ClientId.eq(client_id))
		.filter(client_root::Column::RevokedAt.is_null())
		.order_by_asc(client_root::Column::Path)
		.all(db)
		.await
}

/// Approve `path` for a client, widening a live approval of the same path
/// rather than adding a second row.
pub async fn approve_root(
	db: &impl ConnectionTrait,
	client_id: Uuid,
	path: &str,
	mode: RootMode,
	cloud: bool,
	source: &str,
) -> Result<(), DbErr> {
	let existing = client_root::Entity::find()
		.filter(client_root::Column::ClientId.eq(client_id))
		.filter(client_root::Column::Path.eq(path))
		.filter(client_root::Column::RevokedAt.is_null())
		.one(db)
		.await?;
	match existing {
		Some(row) => {
			let held = RootMode::parse(&row.max_mode).unwrap_or(RootMode::Read);
			let widest = if held.covers(mode) { held } else { mode };
			let cloud = row.allow_cloud || cloud;
			let mut row: client_root::ActiveModel = row.into();
			row.max_mode = Set(widest.as_str().to_string());
			row.allow_cloud = Set(cloud);
			row.update(db).await?;
		}
		None => {
			client_root::ActiveModel {
				client_id: Set(client_id),
				path: Set(path.to_string()),
				max_mode: Set(mode.as_str().to_string()),
				allow_cloud: Set(cloud),
				source: Set(source.to_string()),
				granted_at: Set(Utc::now()),
				revoked_at: Set(None),
				..Default::default()
			}
			.insert(db)
			.await?;
		}
	}
	Ok(())
}

pub fn root_info(row: &client_root::Model) -> ClientRootInfo {
	ClientRootInfo {
		path: row.path.clone(),
		max_mode: RootMode::parse(&row.max_mode).unwrap_or(RootMode::Read),
		allow_cloud: row.allow_cloud,
		source: row.source.clone(),
		granted_at: row.granted_at,
	}
}

pub async fn info(db: &impl ConnectionTrait, row: client::Model) -> Result<ClientInfo, DbErr> {
	let roots = live_roots(db, row.uuid).await?;
	Ok(ClientInfo {
		id: row.uuid,
		name: row.name,
		harness: row.harness,
		registered_via: row.registered_via,
		created_at: row.created_at,
		last_seen_at: row.last_seen_at,
		revoked_at: row.revoked_at,
		roots: roots.iter().map(root_info).collect(),
	})
}

pub async fn find_prompt(
	db: &impl ConnectionTrait,
	id: Uuid,
) -> Result<Option<consent_prompt::Model>, DbErr> {
	consent_prompt::Entity::find()
		.filter(consent_prompt::Column::Uuid.eq(id))
		.one(db)
		.await
}

/// A client's prompts, newest first.
pub async fn prompts_of(
	db: &impl ConnectionTrait,
	client_id: Uuid,
) -> Result<Vec<consent_prompt::Model>, DbErr> {
	consent_prompt::Entity::find()
		.filter(consent_prompt::Column::ClientId.eq(client_id))
		.order_by_desc(consent_prompt::Column::Id)
		.all(db)
		.await
}

pub fn roots_of(row: &consent_prompt::Model) -> Vec<PromptRoot> {
	serde_json::from_str(&row.roots).unwrap_or_default()
}

/// A prompt's state now: a pending prompt past its expiry reads as expired.
pub fn state_of(row: &consent_prompt::Model) -> PromptState {
	let stored = PromptState::parse(&row.state).unwrap_or(PromptState::Expired);
	if stored == PromptState::Pending && row.expires_at <= Utc::now() {
		return PromptState::Expired;
	}
	stored
}

/// The state a prompt's verdicts add up to.
pub fn state_from(roots: &[PromptRoot]) -> PromptState {
	if roots.iter().any(|root| root.verdict.is_none()) {
		PromptState::Pending
	} else if roots
		.iter()
		.all(|root| root.verdict == Some(Verdict::Approved))
	{
		PromptState::Approved
	} else {
		PromptState::Denied
	}
}

pub fn prompt(row: &consent_prompt::Model, client_name: &str) -> Prompt {
	Prompt {
		id: row.uuid,
		client_id: row.client_id,
		client_name: client_name.to_string(),
		state: state_of(row),
		roots: roots_of(row),
		created_at: row.created_at,
		expires_at: row.expires_at,
	}
}
