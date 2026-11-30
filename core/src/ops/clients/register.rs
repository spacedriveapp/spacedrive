//! Register a client and hand back its credential, once.

use std::{path::PathBuf, sync::Arc};

use chrono::Utc;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, TransactionTrait};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	canonical_root, mint_credential, owner_only, store, ClientInfo, RootMode, MAX_NAME_LEN,
};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::client,
		event::Event,
	},
	library::Library,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RegisterClientInput {
	/// Shown to the owner. 1 to 64 characters, unique in the library.
	pub name: String,
	/// The harness label, such as `claude-code`.
	#[serde(default)]
	pub harness: Option<String>,
	/// Exact roots the owner approves at registration, read-write and with no
	/// Cloud backup. Each covers what is beneath it.
	#[serde(default)]
	pub preapprove: Vec<PathBuf>,
	/// `cli` or `app`, for the owner's records. Defaults to `cli`.
	#[serde(default)]
	pub registered_via: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RegisterClientOutput {
	pub client: ClientInfo,
	/// The `sdc_` credential. It is not stored and cannot be shown again.
	pub credential: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterClientAction {
	input: RegisterClientInput,
}

impl LibraryAction for RegisterClientAction {
	type Input = RegisterClientInput;
	type Output = RegisterClientOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		let name = input.name.trim();
		if name.is_empty() || name.chars().count() > MAX_NAME_LEN {
			return Err(format!("a client name is 1 to {MAX_NAME_LEN} characters"));
		}
		if name.chars().any(char::is_control) {
			return Err("a client name cannot hold control characters".to_string());
		}
		match input.registered_via.as_deref() {
			None | Some("cli") | Some("app") => {}
			Some(other) => return Err(format!("registered_via is cli or app, not {other}")),
		}
		Ok(Self {
			input: RegisterClientInput {
				name: name.to_string(),
				..input
			},
		})
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		owner_only(&context, self.action_kind()).await?;
		let input = self.input;
		let db = library.db().conn();
		let internal = |e: sea_orm::DbErr| ActionError::Internal(e.to_string());

		if store::find_by_name(db, &input.name)
			.await
			.map_err(internal)?
			.is_some()
		{
			return Err(ActionError::Validation {
				field: "name".to_string(),
				message: format!("a client named {} already exists", input.name),
			});
		}
		let mut roots = Vec::with_capacity(input.preapprove.len());
		for path in &input.preapprove {
			roots.push(
				canonical_root(path)
					.await
					.map_err(|e| ActionError::InvalidInput(e.to_string()))?,
			);
		}

		let (credential, token_hash) = mint_credential();
		let id = Uuid::now_v7();
		let txn = db.begin().await.map_err(internal)?;
		client::ActiveModel {
			uuid: Set(id),
			name: Set(input.name.clone()),
			harness: Set(input.harness.clone()),
			token_hash: Set(token_hash),
			registered_via: Set(input.registered_via.unwrap_or_else(|| "cli".to_string())),
			created_at: Set(Utc::now()),
			last_seen_at: Set(None),
			revoked_at: Set(None),
			..Default::default()
		}
		.insert(&txn)
		.await
		.map_err(internal)?;
		for root in &roots {
			store::approve_root(&txn, id, root, RootMode::ReadWrite, false, "install")
				.await
				.map_err(internal)?;
		}
		txn.commit().await.map_err(internal)?;

		tracing::info!(client = %input.name, %id, roots = roots.len(), "Registered a client");
		context.events.emit(Event::ClientRegistered {
			library_id: library.id(),
			client_id: id,
			name: input.name,
		});
		let row = store::find(db, id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::Internal(format!("client {id} vanished")))?;
		Ok(RegisterClientOutput {
			client: store::info(db, row).await.map_err(internal)?,
			credential,
		})
	}

	fn action_kind(&self) -> &'static str {
		"clients.register"
	}
}

crate::register_library_action!(RegisterClientAction, "clients.register");
