//! `bindings.list` answers the calling client's bindings;
//! `bindings.list_all` answers every client's, for the owner.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{caller, handle, store, BindingError, BindingState, EntryInfo};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		db::entities::binding,
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::Library,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct BindingListInput {
	/// Also answer released bindings.
	#[serde(default)]
	pub include_released: bool,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default, skip_serializing)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// One binding in a list.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingSummary {
	pub binding: String,
	pub key: String,
	pub client_id: Uuid,
	/// The client's name, as the owner sees it.
	pub client: String,
	pub actor: Option<String>,
	pub state: BindingState,
	pub epoch: u64,
	pub created_at: chrono::DateTime<chrono::Utc>,
	pub updated_at: chrono::DateTime<chrono::Utc>,
	pub entries: Vec<EntryInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingListOutput {
	pub bindings: Vec<BindingSummary>,
	/// Request fields this daemon does not know and ignored.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingListQuery {
	input: BindingListInput,
}

impl LibraryQuery for BindingListQuery {
	type Input = BindingListInput;
	type Output = BindingListOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		let client = caller(&context, session.client.clone()).await?;
		let library = context
			.libraries()
			.await
			.get_library(client.library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(client.library_id))?;
		Ok(list(&context, &library, Some(client.id), &self.input).await?)
	}
}

crate::register_library_query!(BindingListQuery, "bindings.list");

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct BindingListAllInput {
	/// Also answer released bindings.
	#[serde(default)]
	pub include_released: bool,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default, skip_serializing)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingListAllQuery {
	input: BindingListAllInput,
}

impl LibraryQuery for BindingListAllQuery {
	type Input = BindingListAllInput;
	type Output = BindingListOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	/// The owner's view. A client connection never reaches this op; the
	/// admission check refuses it before dispatch.
	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		if session.client.is_some() {
			return Err(QueryError::InvalidInput(
				"forbidden: a client cannot list other clients' bindings".to_string(),
			));
		}
		if !crate::ops::clients::enabled(&context).await {
			return Err(BindingError::Unavailable.into());
		}
		let library = crate::ops::grants::store::session_library(&context, &session).await?;
		let input = BindingListInput {
			include_released: self.input.include_released,
			unknown: self.input.unknown.clone(),
		};
		Ok(list(&context, &library, None, &input).await?)
	}
}

crate::register_library_query!(BindingListAllQuery, "bindings.list_all");

async fn list(
	context: &CoreContext,
	library: &Library,
	client_id: Option<Uuid>,
	input: &BindingListInput,
) -> Result<BindingListOutput, BindingError> {
	let db = library.db().conn();
	let mut bindings = Vec::new();
	for row in store::all(db, client_id).await? {
		let state = BindingState::parse(&row.state);
		if state == BindingState::Released && !input.include_released {
			continue;
		}
		bindings.push(summary(context, library, row, state).await?);
	}
	Ok(BindingListOutput {
		bindings,
		ignored_fields: super::ignored_fields(&input.unknown),
	})
}

async fn summary(
	context: &CoreContext,
	library: &Library,
	row: binding::Model,
	state: BindingState,
) -> Result<BindingSummary, BindingError> {
	let db = library.db().conn();
	let client = crate::ops::clients::store::find(db, row.client_id)
		.await?
		.map(|client| client.name)
		.unwrap_or_default();
	let mut entries = Vec::new();
	for entry in store::entries(db, row.uuid).await? {
		entries.push(store::info(context, &entry).await);
	}
	Ok(BindingSummary {
		binding: handle(row.uuid),
		key: row.key,
		client_id: row.client_id,
		client,
		actor: row.actor_label,
		state,
		epoch: u64::try_from(row.epoch).unwrap_or_default(),
		created_at: row.created_at,
		updated_at: row.updated_at,
		entries,
	})
}

/// Which clients' live bindings stand on each space, by client name, for
/// the "used by" mark on a space the owner made.
pub async fn users_by_space(
	library: &Library,
) -> Result<std::collections::HashMap<Uuid, Vec<String>>, BindingError> {
	let db = library.db().conn();
	let mut users: std::collections::HashMap<Uuid, Vec<String>> = Default::default();
	let mut names: std::collections::HashMap<Uuid, String> = Default::default();
	for (binding, entry) in store::live_entries(db).await? {
		let name = match names.get(&binding.client_id) {
			Some(name) => name.clone(),
			None => {
				let name = crate::ops::clients::store::find(db, binding.client_id)
					.await?
					.map(|client| client.name)
					.unwrap_or_default();
				names.insert(binding.client_id, name.clone());
				name
			}
		};
		let list = users.entry(entry.space_id).or_default();
		if !list.contains(&name) {
			list.push(name);
		}
	}
	Ok(users)
}
