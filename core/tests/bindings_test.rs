//! Bindings (`core::ops::bindings`): a registered client declares the
//! folders it works in under a key, one binding holds a write claim on a
//! path, folders inside an existing space reuse it unchanged, and anything
//! else gets a space kept out of the library's views.

#![cfg(unix)]

mod helpers;

use std::path::{Path, PathBuf};

use helpers::*;
use sd_core::{
	infra::{api::Caller, daemon::rpc::execute_json_operation_with_context},
	ops::{
		clients::ClientIdentity,
		spaces::events::{self as space_events, Attribution, Change, Origin},
	},
};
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

	async fn enable(&self) {
		self.call(
			"action:config.app.update.input",
			json!({ "agent_bindings_enabled": true }),
			None,
		)
		.await
		.expect("enabled");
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

	async fn declare(
		&self,
		client: &ClientIdentity,
		key: &str,
		entries: Value,
	) -> Result<Value, String> {
		self.call(
			"action:bindings.declare.input",
			json!({ "key": key, "entries": entries, "actor": "agent:test" }),
			Some(client),
		)
		.await
	}

	async fn spaces(&self, include_hidden: bool) -> Vec<Value> {
		self.call(
			"query:spaces.list",
			json!({ "source_id": null, "include_hidden": include_hidden }),
			None,
		)
		.await
		.expect("spaces")["spaces"]
			.as_array()
			.cloned()
			.unwrap_or_default()
	}

	async fn sources(&self, include_hidden: bool) -> Vec<Value> {
		self.call(
			"query:sources.list",
			json!({ "data_type": null, "include_hidden": include_hidden }),
			None,
		)
		.await
		.expect("sources")
		.as_array()
		.cloned()
		.unwrap_or_default()
	}

	async fn binding_rows(&self) -> usize {
		self.call(
			"query:bindings.list_all",
			json!({ "include_released": true }),
			None,
		)
		.await
		.expect("list all")["bindings"]
			.as_array()
			.map_or(0, Vec::len)
	}
}

fn dir(root: &Path, name: &str) -> PathBuf {
	let path = root.join(name);
	std::fs::create_dir_all(&path).unwrap();
	std::fs::canonicalize(path).unwrap()
}

fn entry(path: &Path, mode: &str) -> Value {
	json!({ "path": path, "mode": mode })
}

fn code(refusal: &str) -> &str {
	[
		"invalid",
		"path_not_found",
		"path_claimed",
		"cloud_required",
		"consent_required",
		"binding_not_found",
		"client_required",
	]
	.into_iter()
	.find(|code| refusal.contains(&format!("{code}: ")))
	.unwrap_or("none")
}

async fn harness(name: &str) -> anyhow::Result<IndexingHarness> {
	IndexingHarnessBuilder::new(name)
		.disable_watcher()
		.build()
		.await
}

#[tokio::test]
async fn a_declare_reuses_user_spaces_and_hides_its_own() -> anyhow::Result<()> {
	let harness = harness("bindings_declare").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;

	let home = harness.create_test_dir("home").await?;
	home.write_file("Documents/repo/readme.md", "hello").await?;
	let tracked = home.track().await?;
	let documents = tracked.root.join("Documents");
	let user_space = owner
		.call(
			"action:spaces.create.input",
			json!({ "kind": "folder", "path": documents, "protected": ["secrets/**"] }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?["space"]
		.clone();
	let base = std::fs::canonicalize(harness.temp_path())?;
	let work = dir(&base, "work/task");
	std::fs::write(work.join("main.rs"), "fn main() {}")?;
	let repo = std::fs::canonicalize(documents.join("repo"))?;

	let client = owner.register("harness", &[&base]).await;
	let sources_before = owner.sources(false).await.len();

	let first = owner
		.declare(
			&client,
			"task-1",
			json!([entry(&work, "read_write"), entry(&repo, "read")]),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(first["created"], true);
	let handle = first["binding"].as_str().unwrap().to_string();
	assert!(handle.starts_with("bnd_"));
	let entries = first["entries"].as_array().unwrap();
	assert_eq!(entries[0]["reused_space"], false);
	assert_eq!(entries[1]["reused_space"], true);
	assert_eq!(entries[1]["space_id"], user_space["id"]);

	// The owner's space is unchanged and marked as used.
	let visible = owner.spaces(false).await;
	let mine = visible
		.iter()
		.find(|space| space["id"] == user_space["id"])
		.expect("the user space stays listed");
	for field in [
		"versioning",
		"protected",
		"content_indexing",
		"visibility",
		"origin",
	] {
		assert_eq!(mine[field], user_space[field], "{field}");
	}
	assert_eq!(mine["used_by"], json!(["harness"]));

	// The new folder's space and source are hidden, and only hidden.
	let hidden_id = entries[0]["space_id"].clone();
	assert!(!visible.iter().any(|space| space["id"] == hidden_id));
	let all = owner.spaces(true).await;
	let hidden = all
		.iter()
		.find(|space| space["id"] == hidden_id)
		.expect("include_hidden lists it");
	assert_eq!(hidden["visibility"], "hidden");
	assert_eq!(hidden["origin"]["kind"], "client");
	assert_eq!(hidden["content_indexing"], false);
	assert_eq!(owner.sources(false).await.len(), sources_before);
	assert_eq!(owner.sources(true).await.len(), sources_before + 1);

	// The same declare again changes nothing.
	let again = owner
		.declare(
			&client,
			"task-1",
			json!([entry(&work, "read_write"), entry(&repo, "read")]),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(again["created"], false);
	assert_eq!(again["binding"], first["binding"]);
	assert_eq!(again["epoch"], first["epoch"]);
	assert_eq!(again["entries"], first["entries"]);
	assert_eq!(owner.spaces(true).await.len(), all.len());
	assert_eq!(owner.sources(true).await.len(), sources_before + 1);

	// Dropping one entry and adding another keeps the handle.
	let other = dir(&base, "work/other");
	let updated = owner
		.declare(
			&client,
			"task-1",
			json!([entry(&work, "read_write"), entry(&other, "read")]),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(updated["binding"], first["binding"]);
	assert_eq!(updated["created"], false);
	assert_eq!(updated["diff"]["removed"], json!([entries[1]["id"]]));
	assert_eq!(updated["diff"]["added"].as_array().unwrap().len(), 1);
	assert!(updated["diff"]["changed"].as_array().unwrap().is_empty());

	// Status of a local-only binding.
	let status = owner
		.call(
			"query:bindings.status",
			json!({ "binding": handle }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(status["state"], "active");
	assert_eq!(status["handoff_ready"], false);
	assert_eq!(status["handoff_blocker"], "cloud_backup_off");
	assert_eq!(status["entries"].as_array().unwrap().len(), 2);
	assert_eq!(
		status["backends"],
		json!([{ "kind": "local", "reachable": true }])
	);
	assert_eq!(status["last_snapshot"], Value::Null);

	// Without a backup drive nothing is snapshotted, so a flush barrier is
	// refused rather than reported as durable.
	let refusal = owner
		.call(
			"action:bindings.snapshot.input",
			json!({ "binding": handle }),
			Some(&client),
		)
		.await
		.unwrap_err();
	assert_eq!(code(&refusal), "invalid", "{refusal}");

	// Release frees the folders, leaves the files, and repeats.
	let released = owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": handle }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(released["released"], true);
	assert!(work.join("main.rs").exists());
	assert!(!owner
		.spaces(true)
		.await
		.iter()
		.any(|space| space["id"] == hidden_id));
	assert_eq!(owner.sources(true).await.len(), sources_before);
	assert!(owner
		.spaces(false)
		.await
		.iter()
		.all(|space| space["used_by"] == json!([])));
	owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": handle }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	Ok(())
}

#[tokio::test]
async fn one_binding_holds_a_write_claim_on_a_path() -> anyhow::Result<()> {
	let harness = harness("bindings_claims").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let repo = dir(&base, "repo");
	let inner = dir(&base, "repo/src");
	let one = owner.register("first", &[&base]).await;
	let two = owner.register("second", &[&base]).await;

	let held = owner
		.declare(&one, "a", json!([entry(&repo, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;
	let handle = held["binding"].as_str().unwrap().to_string();

	for path in [&repo, &inner] {
		let refusal = owner
			.declare(&two, "b", json!([entry(path, "read_write")]))
			.await
			.unwrap_err();
		assert_eq!(code(&refusal), "path_claimed", "{refusal}");
		assert!(refusal.contains(r#""holder":"first""#), "{refusal}");
		assert!(!refusal.contains(&handle), "{refusal}");
	}
	// A symlink to the claimed folder is the same claim.
	let link = base.join("link");
	std::os::unix::fs::symlink(&repo, &link)?;
	let refusal = owner
		.declare(&two, "b", json!([entry(&link, "read_write")]))
		.await
		.unwrap_err();
	assert_eq!(code(&refusal), "path_claimed", "{refusal}");

	// Reading takes no claim.
	owner
		.declare(&two, "r1", json!([entry(&repo, "read")]))
		.await
		.map_err(anyhow::Error::msg)?;
	owner
		.declare(&two, "r2", json!([entry(&inner, "read")]))
		.await
		.map_err(anyhow::Error::msg)?;

	// Another client cannot see or release the binding.
	for (method, payload) in [
		("query:bindings.status", json!({ "binding": handle })),
		("query:bindings.events", json!({ "binding": handle })),
		(
			"action:bindings.release.input",
			json!({ "binding": handle }),
		),
	] {
		let refusal = owner.call(method, payload, Some(&two)).await.unwrap_err();
		assert_eq!(code(&refusal), "binding_not_found", "{method}: {refusal}");
	}

	// Released, the path is free for the other client.
	owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": handle }),
			Some(&one),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	owner
		.declare(&two, "b", json!([entry(&inner, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;
	Ok(())
}

#[tokio::test]
async fn concurrent_declares_for_one_path_let_exactly_one_through() -> anyhow::Result<()> {
	let harness = harness("bindings_race").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let repo = dir(&base, "repo");
	let client = owner.register("racer", &[&base]).await;

	let attempts = (0..16).map(|i| {
		let owner = &owner;
		let client = &client;
		let repo = &repo;
		async move {
			owner
				.declare(
					client,
					&format!("key-{i}"),
					json!([entry(repo, "read_write")]),
				)
				.await
		}
	});
	let results = futures::future::join_all(attempts).await;
	let won = results.iter().filter(|result| result.is_ok()).count();
	assert_eq!(won, 1, "{results:?}");
	for refusal in results.iter().filter_map(|result| result.as_ref().err()) {
		assert_eq!(code(refusal), "path_claimed", "{refusal}");
	}
	Ok(())
}

#[tokio::test]
async fn a_refused_declare_leaves_nothing_behind() -> anyhow::Result<()> {
	let harness = harness("bindings_atomic").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let good = dir(&base, "good");
	let client = owner.register("careful", &[&base]).await;
	let spaces = owner.spaces(true).await.len();
	let sources = owner.sources(true).await.len();

	let missing = owner
		.declare(
			&client,
			"k",
			json!([
				entry(&good, "read_write"),
				entry(&base.join("missing"), "read")
			]),
		)
		.await
		.unwrap_err();
	assert_eq!(code(&missing), "path_not_found", "{missing}");

	let cloud = owner
		.declare(
			&client,
			"k",
			json!([{ "path": good, "mode": "read_write", "backup": "cloud" }]),
		)
		.await
		.unwrap_err();
	assert_eq!(code(&cloud), "cloud_required", "{cloud}");

	let handoff = owner
		.declare(
			&client,
			"k",
			json!([{ "path": good, "mode": "read", "handoff": true }]),
		)
		.await
		.unwrap_err();
	assert_eq!(code(&handoff), "invalid", "{handoff}");

	let nested = owner
		.declare(
			&client,
			"k",
			json!([entry(&good, "read"), entry(&dir(&good, "inner"), "read")]),
		)
		.await
		.unwrap_err();
	assert_eq!(code(&nested), "invalid", "{nested}");

	// Outside every approved root the declare stops at consent.
	let elsewhere = tempfile::tempdir()?;
	let outside = std::fs::canonicalize(elsewhere.path())?;
	let consent = owner
		.declare(&client, "k", json!([entry(&outside, "read")]))
		.await
		.unwrap_err();
	assert_eq!(code(&consent), "consent_required", "{consent}");

	// Without a credential the op is refused before it runs.
	let anonymous = owner
		.call(
			"action:bindings.declare.input",
			json!({ "key": "k", "entries": [entry(&good, "read")] }),
			None,
		)
		.await
		.unwrap_err();
	assert_eq!(code(&anonymous), "client_required", "{anonymous}");

	assert_eq!(owner.binding_rows().await, 0);
	assert_eq!(owner.spaces(true).await.len(), spaces);
	assert_eq!(owner.sources(true).await.len(), sources);
	Ok(())
}

/// The bytes of every source store file, so a test can tell whether
/// anything wrote to a store. `-shm` is left out: readers update it.
fn store_bytes(data_dir: &Path) -> Vec<(PathBuf, String)> {
	let mut files = Vec::new();
	let mut pending = vec![data_dir.join("sources")];
	while let Some(dir) = pending.pop() {
		let Ok(read) = std::fs::read_dir(&dir) else {
			continue;
		};
		for item in read.flatten() {
			let path = item.path();
			if path.is_dir() {
				pending.push(path);
			} else if path.extension().is_none_or(|ext| ext != "db-shm") {
				let bytes = std::fs::read(&path).unwrap_or_default();
				files.push((path, blake3::hash(&bytes).to_hex().to_string()));
			}
		}
	}
	files.sort();
	files
}

#[tokio::test]
async fn loading_a_library_with_a_live_binding_leaves_its_stores_alone() -> anyhow::Result<()> {
	let harness = harness("bindings_load_reads_only").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let work = dir(&base, "work");
	std::fs::write(work.join("main.rs"), "fn main() {}")?;
	let client = owner.register("loader", &[&base]).await;
	owner
		.declare(&client, "k", json!([entry(&work, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;

	let context = &harness.core.context;
	let index = context.volume_index();
	let revisions = || async {
		let mut revisions = Vec::new();
		for source in index.sources_of(harness.library.id()) {
			let db = index.read_store(source.id).await.expect("readable store");
			revisions.push(db.revision().await.expect("revision"));
		}
		revisions
	};

	// Wait for the declare's walk to finish writing.
	let mut before = store_bytes(&context.data_dir);
	for _ in 0..60 {
		tokio::time::sleep(std::time::Duration::from_millis(500)).await;
		let now = store_bytes(&context.data_dir);
		if now == before {
			break;
		}
		before = now;
	}
	assert!(!before.is_empty(), "the declare made no source store");
	let revisions_before = revisions().await;

	sd_core::ops::bindings::events::reload(context, &harness.library).await;
	tokio::time::sleep(std::time::Duration::from_millis(500)).await;

	assert_eq!(revisions().await, revisions_before);
	assert_eq!(store_bytes(&context.data_dir), before);
	Ok(())
}

#[tokio::test]
async fn unknown_request_fields_are_ignored_and_named_back() -> anyhow::Result<()> {
	let harness = harness("bindings_ignored").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let work = dir(&base, "work");
	let client = owner.register("newer", &[&base]).await;

	let declared = owner
		.call(
			"action:bindings.declare.input",
			json!({
				"key": "k",
				"entries": [{ "path": work, "mode": "read", "live": true }],
				"priority": 3,
			}),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(
		declared["ignored_fields"],
		json!(["priority", "entries[0].live"])
	);
	let binding = declared["binding"].clone();

	let clean = owner
		.declare(&client, "k", json!([entry(&work, "read")]))
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(clean["ignored_fields"], json!([]));

	let status = owner
		.call(
			"query:bindings.status",
			json!({ "binding": binding, "verbose": true }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(status["ignored_fields"], json!(["verbose"]));

	let events = owner
		.call(
			"query:bindings.events",
			json!({ "binding": binding, "filter": "x" }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(events["ignored_fields"], json!(["filter"]));

	let list = owner
		.call("query:bindings.list", json!({ "page": 2 }), Some(&client))
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(list["ignored_fields"], json!(["page"]));

	let released = owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": binding, "force": true }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(released["ignored_fields"], json!(["force"]));
	Ok(())
}

#[tokio::test]
async fn a_moved_entry_keeps_its_id_by_ref() -> anyhow::Result<()> {
	let harness = harness("bindings_ref").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let old = dir(&base, "wt-old");
	let new = dir(&base, "wt-new");
	let client = owner.register("mover", &[&base]).await;
	let other = owner.register("watcher", &[&base]).await;

	let first = owner
		.declare(
			&client,
			"k",
			json!([{ "ref": "wt", "path": old, "mode": "read_write" }]),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	let moved = owner
		.declare(
			&client,
			"k",
			json!([{ "ref": "wt", "path": new, "mode": "read_write" }]),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	let id = &first["entries"][0]["id"];
	assert_eq!(&moved["entries"][0]["id"], id);
	assert_eq!(moved["diff"]["changed"], json!([id]));
	assert_eq!(moved["entries"][0]["path"], json!(new));

	// The old claim is gone and the new one holds.
	owner
		.declare(&other, "o", json!([entry(&old, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;
	let refusal = owner
		.declare(&other, "n", json!([entry(&new, "read_write")]))
		.await
		.unwrap_err();
	assert_eq!(code(&refusal), "path_claimed", "{refusal}");
	Ok(())
}

#[tokio::test]
async fn changes_under_an_entry_reach_its_binding() -> anyhow::Result<()> {
	let harness = harness("bindings_events").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/app/main.rs", "fn main() {}")
		.await?;
	home.write_file("project/other/notes.md", "notes").await?;
	let tracked = home.track().await?;
	let project = tracked.root.join("project");
	owner
		.call(
			"action:spaces.create.input",
			json!({ "kind": "folder", "path": project }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	let app = std::fs::canonicalize(project.join("app"))?;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let client = owner.register("listener", &[&base]).await;
	let declared = owner
		.declare(&client, "k", json!([entry(&app, "read")]))
		.await
		.map_err(anyhow::Error::msg)?;
	let handle = declared["binding"].as_str().unwrap().to_string();
	let events = |cursor: Option<String>, wait_ms: u64| {
		let owner = &owner;
		let client = &client;
		let handle = handle.clone();
		async move {
			owner
				.call(
					"query:bindings.events",
					json!({ "binding": handle, "cursor": cursor, "wait_ms": wait_ms }),
					Some(client),
				)
				.await
				.expect("events")
		}
	};

	let start = events(None, 0).await;
	assert_eq!(start["events"], json!([]));
	let cursor = start["next_cursor"].as_str().unwrap().to_string();

	let context = harness.core.context.clone();
	let change = |path: PathBuf| Change {
		op: "modify",
		path,
		to: None,
		before_hash: None,
		after_hash: None,
		size: Some(1),
	};
	let who = Attribution {
		origin: Origin::AppOp,
		actor: Uuid::nil(),
		grant: None,
		undo: None,
		library: Some(harness.library.id()),
	};
	space_events::record(&context, who, change(project.join("other/notes.md"))).await;
	space_events::record(&context, who, change(project.join("app/main.rs"))).await;

	let page = events(Some(cursor.clone()), 0).await;
	let delivered = page["events"].as_array().unwrap();
	assert_eq!(delivered.len(), 1, "{page}");
	assert_eq!(delivered[0]["kind"], "changed");
	assert_eq!(delivered[0]["op"], "modify");
	assert_eq!(delivered[0]["path"], "main.rs");
	assert_eq!(delivered[0]["origin"], "app_op");
	let next = page["next_cursor"].as_str().unwrap().to_string();

	space_events::record(&context, who, change(project.join("app/lib.rs"))).await;
	let later = events(Some(next.clone()), 0).await;
	assert_eq!(later["events"].as_array().unwrap().len(), 1);
	assert_eq!(later["events"][0]["path"], "lib.rs");

	// A cursor from another log starts over at the current position.
	let foreign = events(Some("000000000000-1".to_string()), 0).await;
	assert_eq!(foreign["reset"], true);
	assert_eq!(foreign["next_cursor"], later["next_cursor"]);

	// A wait with nothing new answers empty once it runs out.
	let started = std::time::Instant::now();
	let idle = events(
		Some(later["next_cursor"].as_str().unwrap().to_string()),
		300,
	)
	.await;
	assert_eq!(idle["events"], json!([]));
	assert!(started.elapsed() >= std::time::Duration::from_millis(250));

	// A wait returns as soon as an event lands.
	let tail = later["next_cursor"].as_str().unwrap().to_string();
	let (woken, ()) = tokio::join!(events(Some(tail), 20_000), async {
		tokio::time::sleep(std::time::Duration::from_millis(200)).await;
		space_events::record(&context, who, change(project.join("app/main.rs"))).await;
	});
	assert_eq!(woken["events"].as_array().unwrap().len(), 1);

	let status = owner
		.call(
			"query:bindings.status",
			json!({ "binding": handle }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(status["dirty"], true);
	Ok(())
}

#[tokio::test]
async fn the_last_binding_to_leave_retires_what_a_client_made() -> anyhow::Result<()> {
	let harness = harness("bindings_shared").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let repo = dir(&base, "repo");
	let maker = owner.register("maker", &[&base]).await;
	let reader = owner.register("reader", &[&base]).await;
	let spaces = owner.spaces(true).await.len();
	let sources = owner.sources(true).await.len();

	let made = owner
		.declare(&maker, "m", json!([entry(&repo, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;
	let read = owner
		.declare(&reader, "r", json!([entry(&repo, "read")]))
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(read["entries"][0]["reused_space"], true);
	assert_eq!(
		read["entries"][0]["space_id"],
		made["entries"][0]["space_id"]
	);

	owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": made["binding"] }),
			Some(&maker),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(
		owner.spaces(true).await.len(),
		spaces + 1,
		"the reader still stands on it"
	);

	owner
		.call(
			"action:bindings.release.input",
			json!({ "binding": read["binding"] }),
			Some(&reader),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(owner.spaces(true).await.len(), spaces);
	assert_eq!(owner.sources(true).await.len(), sources);
	Ok(())
}

#[tokio::test]
async fn withdrawing_a_root_releases_the_bindings_under_it() -> anyhow::Result<()> {
	let harness = harness("bindings_revoke_root").await?;
	let owner = Owner { harness: &harness };
	owner.enable().await;
	let base = std::fs::canonicalize(harness.temp_path())?;
	let repo = dir(&base, "repo");
	let client = owner.register("revoked", &[&base]).await;
	let other = owner.register("waiting", &[&base]).await;
	let declared = owner
		.declare(&client, "k", json!([entry(&repo, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;

	owner
		.call(
			"action:clients.roots.revoke.input",
			json!({ "client_id": client.id, "path": base }),
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	let status = owner
		.call(
			"query:bindings.status",
			json!({ "binding": declared["binding"] }),
			Some(&client),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(status["state"], "released");
	owner
		.declare(&other, "k", json!([entry(&repo, "read_write")]))
		.await
		.map_err(anyhow::Error::msg)?;
	Ok(())
}
