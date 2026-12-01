//! The two checks every client request passes.
//!
//! [`admit`] runs on every call before it is dispatched. It decides by the
//! op's name and the caller alone: a connection with a client credential may
//! call the client ops and a short list of reads, and nothing else; a
//! connection without one may call anything it could before, except the
//! client ops, which need a client to act for.
//!
//! [`check`] is what an op calls before it acts on folders for a client. It
//! passes when the owner approved every root at the requested mode, and
//! otherwise opens one prompt for the roots that are missing.

use std::path::PathBuf;

use chrono::Utc;
use sea_orm::{ActiveModelTrait, ActiveValue::Set};
use uuid::Uuid;

use super::{
	canonical_root, store, within, ClientIdentity, ConsentError, PromptRoot, PromptState, RootMode,
	Verdict, DENIAL_BACKOFF, MAX_OPEN_PROMPTS, PROMPT_LIFETIME,
};
use crate::{
	context::CoreContext, infra::db::entities::consent_prompt, infra::event::Event,
	library::Library,
};

/// Ops a client calls as itself. Every `bindings.*` op is one too, except
/// the owner's view of all of them.
pub const CLIENT_OPS: &[&str] = &["clients.whoami", "clients.prompts.get"];

/// Reads a client may make besides its own ops.
pub const CLIENT_READS: &[&str] = &["core.status", "libraries.list", "bindings.protocol"];

/// `bindings.*` ops that belong to the owner, not to a client.
pub const OWNER_BINDING_OPS: &[&str] = &["bindings.list_all", "bindings.protocol"];

fn client_op(name: &str) -> bool {
	CLIENT_OPS.contains(&name)
		|| (name.starts_with("bindings.") && !OWNER_BINDING_OPS.contains(&name))
}

/// Decide whether `client`, or a connection with none, may call `method`.
///
/// The error text starts with the code a client matches on: `forbidden` for
/// a client calling outside its ops, `client_required` for a client op called
/// without a credential.
pub fn admit(method: &str, client: Option<&ClientIdentity>) -> Result<(), String> {
	let name = crate::infra::wire::registry::op_name(method);
	match client {
		Some(client) if !client_op(name) && !CLIENT_READS.contains(&name) => Err(format!(
			"forbidden: {name} is not open to registered clients (client {})",
			client.name
		)),
		None if client_op(name) => Err(format!(
			"client_required: {name} needs a registered client's credential on the connection"
		)),
		_ => Ok(()),
	}
}

/// One folder a request wants for a client.
#[derive(Debug, Clone)]
pub struct RootRequest {
	pub path: PathBuf,
	pub mode: RootMode,
	pub cloud: bool,
}

/// Pass when the owner approved every root in `roots` for `client`.
///
/// A path is covered by an approved root at or above it, by whole
/// components, whose mode covers the request and that allows Cloud when the
/// request asks for it. Paths are canonicalized first, so a symlink is judged
/// by where it points. When anything is uncovered, nothing is created: the
/// caller gets [`ConsentError::Required`] naming a prompt for the uncovered
/// roots, the same one on a retry while it waits.
pub async fn check(
	context: &CoreContext,
	library: &Library,
	client: &ClientIdentity,
	roots: &[RootRequest],
) -> Result<(), ConsentError> {
	let db = library.db().conn();
	let row = store::find(db, client.id).await?;
	if row.is_none_or(|row| row.revoked_at.is_some()) {
		return Err(ConsentError::Revoked);
	}

	let approved = store::live_roots(db, client.id).await?;
	let mut missing: Vec<PromptRoot> = Vec::new();
	for request in roots {
		let path = canonical_root(&request.path).await?;
		let covered = approved.iter().any(|root| {
			within(&path, &root.path)
				&& RootMode::parse(&root.max_mode).is_some_and(|held| held.covers(request.mode))
				&& (!request.cloud || root.allow_cloud)
		});
		if !covered && !missing.iter().any(|m| m.path == path) {
			missing.push(PromptRoot {
				path,
				mode: request.mode,
				cloud: request.cloud,
				verdict: None,
			});
		}
	}
	if missing.is_empty() {
		return Ok(());
	}

	let prompts = store::prompts_of(db, client.id).await?;
	let backoff = chrono::Duration::from_std(DENIAL_BACKOFF).unwrap_or_default();
	for prompt in &prompts {
		let recent = prompt
			.decided_at
			.is_some_and(|decided| decided + backoff > Utc::now());
		if !recent {
			continue;
		}
		for root in store::roots_of(prompt) {
			if root.verdict == Some(Verdict::Denied) && missing.iter().any(|m| m.path == root.path)
			{
				return Err(ConsentError::Denied { path: root.path });
			}
		}
	}

	let open: Vec<_> = prompts
		.iter()
		.filter(|prompt| store::state_of(prompt) == PromptState::Pending)
		.collect();
	let same = |prompt: &&&consent_prompt::Model| {
		let asked = store::roots_of(prompt);
		// A denial is final, so a prompt holding one can never answer this
		// request again; once the backoff ends the client gets a fresh one.
		!asked
			.iter()
			.any(|root| root.verdict == Some(Verdict::Denied))
			&& asked.len() == missing.len()
			&& missing.iter().all(|m| {
				asked
					.iter()
					.any(|a| a.path == m.path && a.mode == m.mode && a.cloud == m.cloud)
			})
	};
	if let Some(waiting) = open.iter().find(same) {
		return Err(ConsentError::Required {
			prompt_id: waiting.uuid,
		});
	}
	if open.len() >= MAX_OPEN_PROMPTS {
		return Err(ConsentError::TooManyPrompts);
	}

	let prompt_id = Uuid::now_v7();
	let now = Utc::now();
	let lifetime = chrono::Duration::from_std(PROMPT_LIFETIME).unwrap_or_default();
	consent_prompt::ActiveModel {
		uuid: Set(prompt_id),
		client_id: Set(client.id),
		roots: Set(
			serde_json::to_string(&missing).map_err(|e| ConsentError::Internal(e.to_string()))?
		),
		state: Set(PromptState::Pending.as_str().to_string()),
		created_at: Set(now),
		expires_at: Set(now + lifetime),
		decided_at: Set(None),
		..Default::default()
	}
	.insert(db)
	.await?;
	tracing::info!(client = %client.name, %prompt_id, roots = missing.len(), "A client asked for roots without consent");
	context.events.emit(Event::ClientConsentRequested {
		library_id: library.id(),
		prompt_id,
		client_id: client.id,
		client_name: client.name.clone(),
		roots: missing,
	});
	Err(ConsentError::Required { prompt_id })
}

/// Called when a client is revoked, so the grants it was given end with it.
///
/// Clients hold no grants of their own until grants are minted on bindings,
/// so there is nothing to revoke yet; revocation already calls this so the
/// binding work only has to fill it in.
pub async fn revoke_grants_for_client(
	_context: &CoreContext,
	_library: &Library,
	_client_id: Uuid,
) -> Result<(), ConsentError> {
	Ok(())
}

/// Called when a client loses a root or is revoked, so what it declared
/// under that root, or everything when `root` is None, is released.
pub async fn release_under_root(
	context: &std::sync::Arc<CoreContext>,
	library: &std::sync::Arc<Library>,
	client_id: Uuid,
	root: Option<&str>,
) -> Result<(), ConsentError> {
	crate::ops::bindings::release::release_under_root(context, library, client_id, root)
		.await
		.map(|_| ())
		.map_err(|e| ConsentError::Internal(e.to_string()))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn client() -> ClientIdentity {
		ClientIdentity {
			id: Uuid::nil(),
			name: "harness".to_string(),
			library_id: Uuid::nil(),
		}
	}

	#[test]
	fn a_client_reaches_only_its_ops_and_a_few_reads() {
		let client = client();
		for method in [
			"query:clients.whoami",
			"query:clients.prompts.get",
			"action:bindings.declare.input",
			"query:core.status",
			"query:libraries.list",
		] {
			assert!(admit(method, Some(&client)).is_ok(), "{method}");
		}
		for method in [
			"action:clients.register.input",
			"action:clients.prompts.decide.input",
			"action:grants.create.input",
			"action:files.delete.input",
			"query:bindings.list_all",
		] {
			let refusal = admit(method, Some(&client)).unwrap_err();
			assert!(refusal.starts_with("forbidden"), "{method}: {refusal}");
		}
	}

	#[test]
	fn client_ops_need_a_client() {
		for method in ["action:bindings.declare.input", "query:clients.whoami"] {
			let refusal = admit(method, None).unwrap_err();
			assert!(
				refusal.starts_with("client_required"),
				"{method}: {refusal}"
			);
		}
		for method in [
			"action:clients.register.input",
			"query:bindings.list_all",
			"action:files.delete.input",
		] {
			assert!(admit(method, None).is_ok(), "{method}");
		}
	}
}
