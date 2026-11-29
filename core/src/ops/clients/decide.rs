//! The owner's answer to a consent prompt, root by root.

use std::sync::Arc;

use chrono::Utc;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, TransactionTrait};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{owner_only, store, Prompt, PromptState, Verdict};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		db::entities::consent_prompt,
	},
	library::Library,
};

/// The verdict for one root of a prompt.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RootDecision {
	/// The root as the prompt lists it.
	pub path: String,
	pub verdict: Verdict,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecidePromptInput {
	pub prompt_id: Uuid,
	/// Roots the prompt does not name are refused. Roots left out keep their
	/// current verdict.
	pub roots: Vec<RootDecision>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecidePromptAction {
	input: DecidePromptInput,
}

impl LibraryAction for DecidePromptAction {
	type Input = DecidePromptInput;
	type Output = Prompt;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.roots.is_empty() {
			return Err("name at least one root to decide".to_string());
		}
		Ok(Self { input })
	}

	/// An approved root is stored at the mode and Cloud flag the prompt asked
	/// for, and covers the client's later requests beneath it. A verdict is
	/// final: undoing an approval is `clients.roots.revoke`, so a prompt can
	/// never show a root as denied while its approval still stands.
	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		owner_only(&context, self.action_kind()).await?;
		let db = library.db().conn();
		let internal = |e: sea_orm::DbErr| ActionError::Internal(e.to_string());
		let id = self.input.prompt_id;
		let row = store::find_prompt(db, id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::InvalidInput(format!("no prompt {id}")))?;
		if store::state_of(&row) == PromptState::Expired {
			return Err(ActionError::InvalidInput(format!(
				"prompt {id} expired; the client has to ask again"
			)));
		}
		let client = store::find(db, row.client_id)
			.await
			.map_err(internal)?
			.ok_or_else(|| ActionError::Internal(format!("prompt {id} names no client")))?;
		if client.revoked_at.is_some() {
			return Err(ActionError::InvalidInput(format!(
				"client {} was revoked",
				client.name
			)));
		}

		let mut roots = store::roots_of(&row);
		for decision in &self.input.roots {
			let root = roots
				.iter_mut()
				.find(|root| root.path == decision.path)
				.ok_or_else(|| {
					ActionError::InvalidInput(format!(
						"prompt {id} does not ask for {}",
						decision.path
					))
				})?;
			if root
				.verdict
				.is_some_and(|verdict| verdict != decision.verdict)
			{
				return Err(ActionError::InvalidInput(format!(
					"{} is already decided on prompt {id}; revoke the root instead",
					decision.path
				)));
			}
			root.verdict = Some(decision.verdict);
		}
		let denied_now = self
			.input
			.roots
			.iter()
			.any(|decision| decision.verdict == Verdict::Denied);
		let state = store::state_from(&roots);

		let txn = db.begin().await.map_err(internal)?;
		for root in &roots {
			if root.verdict == Some(Verdict::Approved) {
				store::approve_root(
					&txn,
					client.uuid,
					&root.path,
					root.mode,
					root.cloud,
					"prompt",
				)
				.await
				.map_err(internal)?;
			}
		}
		let mut active: consent_prompt::ActiveModel = row.into();
		active.roots =
			Set(serde_json::to_string(&roots).map_err(|e| ActionError::Internal(e.to_string()))?);
		active.state = Set(state.as_str().to_string());
		// The denial backoff runs from the latest decision, so a denial starts
		// it even while other roots on the prompt wait for an answer.
		if state != PromptState::Pending || denied_now {
			active.decided_at = Set(Some(Utc::now()));
		}
		let row = active.update(&txn).await.map_err(internal)?;
		txn.commit().await.map_err(internal)?;
		tracing::info!(client = %client.name, prompt = %id, state = state.as_str(), "The owner decided a consent prompt");
		Ok(store::prompt(&row, &client.name))
	}

	fn action_kind(&self) -> &'static str {
		"clients.prompts.decide"
	}
}

crate::register_library_action!(DecidePromptAction, "clients.prompts.decide");
