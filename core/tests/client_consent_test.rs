//! Consent to roots for registered clients (`core::ops::clients::gate`):
//! a root covers exactly what is beneath it, at the mode and Cloud flag the
//! owner approved, every other root opens a prompt, and nothing turns
//! prompting off.

#![cfg(unix)]

mod helpers;

use std::path::{Path, PathBuf};

use helpers::*;
use sd_core::{
	infra::{
		api::Caller, daemon::rpc::execute_json_operation_with_context,
		db::entities::consent_prompt, event::Event,
	},
	ops::clients::{
		gate::{self, RootRequest},
		ClientIdentity, ConsentError, RootMode, MAX_OPEN_PROMPTS,
	},
};
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};
use serde_json::{json, Value};
use uuid::Uuid;

struct Owner<'a> {
	harness: &'a IndexingHarness,
}

impl Owner<'_> {
	async fn call(
		&self,
		method: &str,
		payload: Value,
		client: Option<&ClientIdentity>,
	) -> Result<Value, String> {
		execute_json_operation_with_context(
			method,
			Some(self.harness.library.id()),
			payload,
			&self.harness.core.context,
			Caller::Local,
			client.cloned(),
		)
		.await
	}

	async fn register(&self, name: &str, preapprove: &[&Path]) -> ClientIdentity {
		let answer = self
			.call(
				"action:clients.register.input",
				json!({ "name": name, "preapprove": preapprove }),
				None,
			)
			.await
			.expect("registered");
		ClientIdentity {
			id: serde_json::from_value(answer["client"]["id"].clone()).unwrap(),
			name: name.to_string(),
			library_id: self.harness.library.id(),
		}
	}

	async fn decide(&self, prompt: Uuid, roots: &[(&str, &str)]) -> Value {
		let roots: Vec<Value> = roots
			.iter()
			.map(|(path, verdict)| json!({ "path": path, "verdict": verdict }))
			.collect();
		self.call(
			"action:clients.prompts.decide.input",
			json!({ "prompt_id": prompt, "roots": roots }),
			None,
		)
		.await
		.expect("decided")
	}

	async fn check(
		&self,
		client: &ClientIdentity,
		roots: &[(&Path, RootMode, bool)],
	) -> Result<(), ConsentError> {
		let roots: Vec<RootRequest> = roots
			.iter()
			.map(|(path, mode, cloud)| RootRequest {
				path: path.to_path_buf(),
				mode: *mode,
				cloud: *cloud,
			})
			.collect();
		gate::check(
			&self.harness.core.context,
			&self.harness.library,
			client,
			&roots,
		)
		.await
	}
}

fn required(result: Result<(), ConsentError>) -> Uuid {
	match result {
		Err(ConsentError::Required { prompt_id }) => prompt_id,
		other => panic!("expected a consent prompt, got {other:?}"),
	}
}

fn dir(root: &Path, name: &str) -> PathBuf {
	let path = root.join(name);
	std::fs::create_dir_all(&path).unwrap();
	std::fs::canonicalize(path).unwrap()
}

fn text(path: &Path) -> &str {
	path.to_str().unwrap()
}

#[tokio::test]
async fn roots_need_the_owners_consent_one_by_one() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("client_consent")
		.disable_watcher()
		.build()
		.await?;
	let owner = Owner { harness: &harness };
	owner
		.call(
			"action:config.app.update.input",
			json!({ "agent_bindings_enabled": true }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let worktree = dir(&base, "worktrees/task");
	let sibling = dir(&base, "worktrees/other");
	let (one, two, three) = (dir(&base, "one"), dir(&base, "two"), dir(&base, "three"));
	let a = dir(&base, "a");
	let deep = dir(&a, "b/c");
	let ab = dir(&base, "ab");
	std::os::unix::fs::symlink(&ab, a.join("escape"))?;

	let mut events = harness.core.context.events.subscribe();
	let client = owner.register("harness", &[&worktree]).await;

	// A pre-approved root covers what is beneath it and nothing beside it.
	owner
		.check(
			&client,
			&[(&worktree.join("."), RootMode::ReadWrite, false)],
		)
		.await
		.unwrap();
	let prompt = required(
		owner
			.check(&client, &[(&sibling, RootMode::Read, false)])
			.await,
	);
	let raised = loop {
		match events.try_recv() {
			Ok(Event::ClientConsentRequested {
				prompt_id, roots, ..
			}) => break (prompt_id, roots),
			Ok(_) => continue,
			Err(e) => panic!("no consent event: {e:?}"),
		}
	};
	assert_eq!(raised.0, prompt);
	assert_eq!(raised.1[0].path, text(&sibling));

	// One request for three new roots is one prompt, and a retry waits on it.
	let roots = [
		(one.as_path(), RootMode::ReadWrite, false),
		(two.as_path(), RootMode::ReadWrite, false),
		(three.as_path(), RootMode::ReadWrite, false),
	];
	let three_roots = required(owner.check(&client, &roots).await);
	assert_eq!(required(owner.check(&client, &roots).await), three_roots);

	// Two approved and one denied: the retry is refused without a new prompt.
	let decided = owner
		.decide(
			three_roots,
			&[
				(text(&one), "approved"),
				(text(&two), "approved"),
				(text(&three), "denied"),
			],
		)
		.await;
	assert_eq!(decided["state"], "denied");
	assert!(matches!(
		owner.check(&client, &roots).await,
		Err(ConsentError::Denied { path }) if path == text(&three)
	));
	// A verdict is final, so a denial cannot turn into an approval later.
	let reversed = owner
		.call(
			"action:clients.prompts.decide.input",
			json!({
				"prompt_id": three_roots,
				"roots": [{ "path": text(&three), "verdict": "approved" }],
			}),
			None,
		)
		.await;
	assert!(reversed.is_err(), "a decided root changed its verdict");
	owner.check(&client, &roots[..2]).await.unwrap();
	owner.check(&client, &roots[..2]).await.unwrap();

	// Denying one root starts the backoff while the rest still wait.
	let partial = owner.register("partial", &[]).await;
	let (x, y) = (dir(&base, "x"), dir(&base, "y"));
	let pair = required(
		owner
			.check(
				&partial,
				&[
					(x.as_path(), RootMode::Read, false),
					(y.as_path(), RootMode::Read, false),
				],
			)
			.await,
	);
	let decided = owner.decide(pair, &[(text(&x), "denied")]).await;
	assert_eq!(decided["state"], "pending");
	assert!(matches!(
		owner.check(&partial, &[(x.as_path(), RootMode::Read, false)]).await,
		Err(ConsentError::Denied { path }) if path == text(&x)
	));

	// After the backoff the same request gets a fresh prompt, not the one
	// whose denial is final.
	let row = consent_prompt::Entity::find()
		.filter(consent_prompt::Column::Uuid.eq(pair))
		.one(harness.library.db().conn())
		.await?
		.expect("prompt row");
	let mut aged: consent_prompt::ActiveModel = row.into();
	aged.decided_at = Set(Some(chrono::Utc::now() - chrono::Duration::minutes(2)));
	aged.update(harness.library.db().conn()).await?;
	let again = required(
		owner
			.check(
				&partial,
				&[
					(x.as_path(), RootMode::Read, false),
					(y.as_path(), RootMode::Read, false),
				],
			)
			.await,
	);
	assert_ne!(again, pair);

	// Read does not cover read-write; Cloud needs its own approval.
	let read_only = required(owner.check(&client, &[(&a, RootMode::Read, false)]).await);
	owner.decide(read_only, &[(text(&a), "approved")]).await;
	owner
		.check(&client, &[(&deep, RootMode::Read, false)])
		.await
		.unwrap();
	required(
		owner
			.check(&client, &[(&deep, RootMode::ReadWrite, false)])
			.await,
	);
	required(
		owner
			.check(&client, &[(&one, RootMode::ReadWrite, true)])
			.await,
	);

	// Whole components only, and a symlink is judged by where it points.
	required(owner.check(&client, &[(&ab, RootMode::Read, false)]).await);
	required(
		owner
			.check(&client, &[(&a.join("escape"), RootMode::Read, false)])
			.await,
	);

	// A client sees only its own prompts.
	let other = owner.register("other", &[]).await;
	let mine = owner
		.call(
			"query:clients.prompts.get",
			json!({ "prompt_id": prompt }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(mine["state"], "pending");
	let theirs = owner
		.call(
			"query:clients.prompts.get",
			json!({ "prompt_id": prompt }),
			Some(&other),
		)
		.await;
	assert!(theirs.unwrap_err().contains("no prompt"));
	let pending = owner
		.call("query:clients.prompts.list", json!({}), None)
		.await
		.map_err(anyhow::Error::msg)?;
	assert!(!pending["prompts"].as_array().unwrap().is_empty());

	// Withdrawing a root makes the next request under it prompt again.
	owner
		.call(
			"action:clients.roots.revoke.input",
			json!({ "client_id": client.id, "path": text(&worktree) }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	required(
		owner
			.check(&client, &[(&worktree, RootMode::Read, false)])
			.await,
	);

	// A client cannot flood the owner with prompts.
	let crowd = owner.register("crowd", &[]).await;
	for n in 0..MAX_OPEN_PROMPTS {
		let path = dir(&base, &format!("crowd/{n}"));
		required(owner.check(&crowd, &[(&path, RootMode::Read, false)]).await);
	}
	let path = dir(&base, "crowd/last");
	assert_eq!(
		owner.check(&crowd, &[(&path, RootMode::Read, false)]).await,
		Err(ConsentError::TooManyPrompts)
	);

	// A revoked client gets nothing.
	owner
		.call(
			"action:clients.revoke.input",
			json!({ "id": client.id }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(
		owner.check(&client, &[(&one, RootMode::Read, false)]).await,
		Err(ConsentError::Revoked)
	);
	Ok(())
}
