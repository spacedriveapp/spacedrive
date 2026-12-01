//! Acceptance for agent writes (`docs/core/design/agent-writes.md`): a
//! writable grant writes against a fresh revision or content hash, a stale
//! one is refused with the current state, a create never replaces anything,
//! and `files.undo` reverses each write from its journal.
//!
//! One `Core` over temporary directories with the watcher off, so the
//! store's revision moves only when the test moves it.

#![cfg(unix)]

mod helpers;

use std::{path::Path, time::Duration};

use helpers::*;
use sd_core::{
	domain::SpaceKind,
	infra::{action::LibraryAction, job::output::JobOutput},
	ops::{
		agent_write::{
			delete, delete_in, make_dir, move_path, move_path_in, stat, write_file, write_file_in,
			ContentEncoding, DeleteInput, MakeDirInput, MoveInput, PathKind, PathState,
			Precondition, StatInput, WriteError, WriteFileInput, WriteOutcome, WriteTurn,
		},
		files::undo::UndoJob,
		grants::{
			create::{CreateGrantAction, CreateGrantInput},
			GrantCap, GrantError,
		},
		spaces::{SpaceCreateAction, SpaceCreateInput, SpaceUpdateAction, SpaceUpdateInput},
	},
};
use uuid::Uuid;

struct Agent<'a> {
	harness: &'a IndexingHarness,
	token: String,
}

impl Agent<'_> {
	async fn stat(&self, path: &str) -> PathState {
		stat(
			&self.harness.core.context,
			StatInput {
				token: self.token.clone(),
				path: path.into(),
			},
		)
		.await
		.expect("stat")
	}

	async fn write(
		&self,
		path: &str,
		content: &str,
		offset: Option<u64>,
		expect: Option<Precondition>,
	) -> Result<WriteOutcome, WriteError> {
		write_file(
			&self.harness.core.context,
			WriteFileInput {
				token: self.token.clone(),
				path: path.into(),
				content: content.to_string(),
				encoding: None,
				offset,
				expect,
				exclusive: false,
			},
		)
		.await
	}

	async fn make_dir(&self, path: &str) -> Result<WriteOutcome, WriteError> {
		make_dir(
			&self.harness.core.context,
			MakeDirInput {
				token: self.token.clone(),
				path: path.into(),
			},
		)
		.await
	}

	async fn move_to(
		&self,
		from: &str,
		to: &str,
		expect: Precondition,
	) -> Result<WriteOutcome, WriteError> {
		move_path(
			&self.harness.core.context,
			MoveInput {
				token: self.token.clone(),
				from: from.into(),
				to: to.into(),
				expect,
				replace: None,
				exclusive: false,
			},
		)
		.await
	}

	async fn delete(&self, path: &str, expect: Precondition) -> Result<WriteOutcome, WriteError> {
		delete(
			&self.harness.core.context,
			DeleteInput {
				token: self.token.clone(),
				path: path.into(),
				expect,
			},
		)
		.await
	}
}

fn hash(state: &PathState) -> Precondition {
	Precondition {
		revision: None,
		content_hash: state.content_hash.clone(),
	}
}

fn read(path: &Path) -> String {
	std::fs::read_to_string(path).expect("readable")
}

async fn grant(harness: &IndexingHarness, path: &Path, caps: GrantCap) -> anyhow::Result<String> {
	Ok(CreateGrantAction::from_input(CreateGrantInput {
		path: path.to_path_buf(),
		caps: Some(caps),
		ttl_seconds: None,
		label: Some("writes".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.token)
}

async fn undo(harness: &IndexingHarness, id: Uuid) -> serde_json::Value {
	let handle = harness
		.library
		.jobs()
		.dispatch(UndoJob::new(id, None))
		.await
		.expect("dispatched");
	let output = tokio::time::timeout(Duration::from_secs(30), handle.wait())
		.await
		.expect("in time")
		.expect("completed");
	let JobOutput::Custom(value) = output else {
		panic!("not an undo output: {output:?}");
	};
	value
}

fn stale(result: &Result<WriteOutcome, WriteError>) -> &PathState {
	match result {
		Err(error @ WriteError::Stale { .. }) => error.current().expect("current"),
		other => panic!("expected a stale refusal, got {other:?}"),
	}
}

#[tokio::test]
async fn agent_writes_are_fresh_keep_both_and_undoable() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_acceptance")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/notes.md", "first").await?;
	tracked.write_file("project/AGENTS.md", "rules").await?;
	tracked.write_file("outside.txt", "outside").await?;
	tracked
		.write_file("project/vendor/lib/AGENTS.md", "vendored rules")
		.await?;
	tracked
		.write_file("project/repo/.git/config", "[core]")
		.await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let agent = Agent {
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
		harness: &harness,
	};

	// Stat reports what a precondition names.
	let notes = agent.stat("notes.md").await;
	assert_eq!(notes.kind, Some(PathKind::File));
	assert_eq!(
		notes.content_hash.as_deref(),
		Some(blake3::hash(b"first").to_hex().as_str())
	);
	assert!(notes.revision.is_some());
	assert_eq!(agent.stat("missing.md").await.kind, None);

	// A write against the hash it read lands, and its result is the new state.
	let written = agent
		.write("notes.md", "second", None, Some(hash(&notes)))
		.await?;
	assert_eq!(read(&project.join("notes.md")), "second");
	assert!(!written.conflict);
	assert_eq!(
		written.state.content_hash.as_deref(),
		Some(blake3::hash(b"second").to_hex().as_str())
	);
	let overwrite = written.undo.expect("journaled");

	// The hash read before that write is stale now. The refusal carries the
	// current hash and revision, and the file is untouched.
	let refused = agent
		.write("notes.md", "lost", None, Some(hash(&notes)))
		.await;
	let current = stale(&refused);
	assert_eq!(current.content_hash, written.state.content_hash);
	assert!(current.revision.is_some());
	assert!(refused.unwrap_err().to_string().contains("stale"));
	assert_eq!(read(&project.join("notes.md")), "second");

	// The store revision works the same way: the current one lands, any other
	// is stale. Both fields named must hold. The revision counts every change
	// the store ingests, so wait for the tracking walk's follow-up passes.
	let revision = settled_revision(&agent).await;
	let by_revision = Precondition {
		revision: Some(revision.clone()),
		content_hash: None,
	};
	let third = agent
		.write("notes.md", "third", None, Some(by_revision.clone()))
		.await;
	assert!(third.is_ok(), "{third:?} read at {revision}");
	let old_revision = Precondition {
		revision: Some(format!("{revision}0")),
		content_hash: None,
	};
	stale(
		&agent
			.write("notes.md", "lost", None, Some(old_revision.clone()))
			.await,
	);
	let mixed = Precondition {
		revision: old_revision.revision.clone(),
		content_hash: agent.stat("notes.md").await.content_hash,
	};
	stale(&agent.write("notes.md", "lost", None, Some(mixed)).await);
	assert_eq!(read(&project.join("notes.md")), "third");

	// Changing an existing path needs a precondition.
	assert!(matches!(
		agent
			.write("notes.md", "lost", None, Some(Precondition::default()))
			.await,
		Err(WriteError::PreconditionRequired(_))
	));

	// A byte range lands over the bytes it names and keeps the rest.
	let now = agent.stat("notes.md").await;
	agent
		.write("notes.md", "IR", Some(1), Some(hash(&now)))
		.await?;
	assert_eq!(read(&project.join("notes.md")), "tIRrd");
	let now = agent.stat("notes.md").await;
	agent
		.write("notes.md", "!", Some(5), Some(hash(&now)))
		.await?;
	assert_eq!(read(&project.join("notes.md")), "tIRrd!");
	assert!(matches!(
		agent
			.write(
				"notes.md",
				"x",
				Some(99),
				Some(hash(&agent.stat("notes.md").await))
			)
			.await,
		Err(WriteError::Invalid(_))
	));
	assert!(matches!(
		agent.write("notes.md", "x", Some(0), None).await,
		Err(WriteError::Invalid(_))
	));

	// A create never replaces: a taken name keeps both files.
	let created = agent.write("drafts/plan.md", "plan", None, None).await?;
	assert!(!created.conflict);
	assert_eq!(created.state.path, "drafts/plan.md");
	let collided = agent
		.write("drafts/plan.md", "other plan", None, None)
		.await?;
	assert!(collided.conflict);
	assert_eq!(collided.requested, "drafts/plan.md");
	assert_eq!(collided.state.path, "drafts/plan (agent conflict 1).md");
	assert_eq!(read(&project.join("drafts/plan.md")), "plan");
	assert_eq!(
		read(&project.join("drafts/plan (agent conflict 1).md")),
		"other plan"
	);
	let again = agent
		.write("drafts/plan.md", "third plan", None, None)
		.await?;
	assert_eq!(again.state.path, "drafts/plan (agent conflict 2).md");

	// Binary content arrives as base64.
	let binary = write_file(
		&harness.core.context,
		WriteFileInput {
			token: agent.token.clone(),
			path: "bytes.bin".into(),
			content: "AAEC/w==".to_string(),
			encoding: Some(ContentEncoding::Base64),
			offset: None,
			expect: None,
			exclusive: false,
		},
	)
	.await?;
	assert_eq!(
		std::fs::read(project.join("bytes.bin"))?,
		vec![0, 1, 2, 255]
	);
	assert_eq!(binary.state.size, Some(4));

	// Directories: made with their parents, unchanged when already there, and
	// a file in the way is kept.
	let made = agent.make_dir("a/b/c").await?;
	assert!(project.join("a/b/c").is_dir());
	assert!(made.undo.is_some());
	let unchanged = agent.make_dir("a/b/c").await?;
	assert!(unchanged.undo.is_none());
	assert!(!unchanged.conflict);
	let beside = agent.make_dir("bytes.bin").await?;
	assert!(beside.conflict);
	assert!(project.join("bytes.bin (agent conflict 1)").is_dir());

	// Moves check what was read at the source and keep a taken destination.
	let plan = agent.stat("drafts/plan.md").await;
	stale(
		&agent
			.move_to("drafts/plan.md", "a/plan.md", hash(&notes))
			.await,
	);
	let moved = agent
		.move_to("drafts/plan.md", "a/plan.md", hash(&plan))
		.await?;
	assert!(!moved.conflict);
	assert_eq!(read(&project.join("a/plan.md")), "plan");
	assert!(!project.join("drafts/plan.md").exists());
	let other = agent.stat("drafts/plan (agent conflict 1).md").await;
	let kept = agent
		.move_to(
			"drafts/plan (agent conflict 1).md",
			"a/plan.md",
			hash(&other),
		)
		.await?;
	assert!(kept.conflict);
	assert_eq!(kept.state.path, "a/plan (agent conflict 1).md");
	assert_eq!(read(&project.join("a/plan.md")), "plan");
	// A directory's precondition is the hash of its listing.
	let dir = agent.stat("a/b").await;
	agent.move_to("a/b", "moved-b", hash(&dir)).await?;
	assert!(project.join("moved-b/c").is_dir());
	assert!(matches!(
		agent
			.move_to(
				"moved-b",
				"moved-b/c/inner",
				hash(&agent.stat("moved-b").await)
			)
			.await,
		Err(WriteError::Invalid(_))
	));

	// Deletes go to the trash, against a fresh precondition only.
	stale(&agent.delete("a/plan.md", hash(&notes)).await);
	assert!(project.join("a/plan.md").exists());
	let deleted = agent
		.delete("a/plan.md", hash(&agent.stat("a/plan.md").await))
		.await?;
	assert!(!project.join("a/plan.md").exists());
	assert_eq!(deleted.state.kind, None);

	// Undo reverses each write from its journal.
	undo(&harness, deleted.undo.expect("journaled")).await;
	assert_eq!(read(&project.join("a/plan.md")), "plan");
	undo(&harness, moved.undo.expect("journaled")).await;
	assert_eq!(read(&project.join("drafts/plan.md")), "plan");
	assert!(!project.join("a/plan.md").exists());
	undo(&harness, again.undo.expect("journaled")).await;
	assert!(!project.join("drafts/plan (agent conflict 2).md").exists());
	assert_eq!(read(&project.join("drafts/plan.md")), "plan");
	let solo = agent.make_dir("solo/inner").await?;
	undo(&harness, solo.undo.expect("journaled")).await;
	assert!(!project.join("solo").exists());

	// An overwrite that later writes built on is left alone, and reverses
	// once the file is back to what that write left.
	let result = undo(&harness, overwrite).await;
	assert_eq!(result["reversed"], 0, "{result}");
	assert_eq!(read(&project.join("notes.md")), "tIRrd!");
	let fresh = agent.write("fresh.md", "v1", None, None).await?;
	let v1 = agent.stat("fresh.md").await;
	let v2 = agent.write("fresh.md", "v2", None, Some(hash(&v1))).await?;
	assert_eq!(read(&project.join("fresh.md")), "v2");
	undo(&harness, v2.undo.expect("journaled")).await;
	assert_eq!(read(&project.join("fresh.md")), "v1");
	undo(&harness, fresh.undo.expect("journaled")).await;
	assert!(!project.join("fresh.md").exists());

	// The grant still decides: instruction files, git internals, escapes and
	// read-only grants are refused before anything is touched.
	let agents_md = agent.stat("AGENTS.md").await;
	for result in [
		agent
			.write("AGENTS.md", "new rules", None, Some(hash(&agents_md)))
			.await,
		agent.write("docs/CLAUDE.md", "rules", None, None).await,
		agent.write(".git/config", "[core]", None, None).await,
		agent
			.move_to("notes.md", "AGENTS.md", hash(&agent.stat("notes.md").await))
			.await,
		agent.delete("AGENTS.md", hash(&agents_md)).await,
		agent.make_dir(".git").await,
	] {
		assert!(
			matches!(result, Err(WriteError::Grant(GrantError::Protected(_)))),
			"{result:?}"
		);
	}
	assert_eq!(read(&project.join("AGENTS.md")), "rules");
	assert!(!project.join(".git").exists());

	// Authorizing a directory does not authorize what is in it: a directory
	// holding a protected path is neither trashed nor moved.
	for result in [
		agent
			.delete("vendor", hash(&agent.stat("vendor").await))
			.await,
		agent
			.move_to("repo", "elsewhere", hash(&agent.stat("repo").await))
			.await,
	] {
		assert!(
			matches!(result, Err(WriteError::Grant(GrantError::Protected(_)))),
			"{result:?}"
		);
	}
	assert_eq!(
		read(&project.join("vendor/lib/AGENTS.md")),
		"vendored rules"
	);
	assert_eq!(read(&project.join("repo/.git/config")), "[core]");

	// A read-only file is replaced and keeps its mode.
	use std::os::unix::fs::PermissionsExt;
	agent.write("locked.txt", "v1", None, None).await?;
	std::fs::set_permissions(
		project.join("locked.txt"),
		std::fs::Permissions::from_mode(0o444),
	)?;
	let locked = agent.stat("locked.txt").await;
	agent
		.write("locked.txt", "v2", None, Some(hash(&locked)))
		.await?;
	assert_eq!(read(&project.join("locked.txt")), "v2");
	assert_eq!(
		std::fs::metadata(project.join("locked.txt"))?
			.permissions()
			.mode() & 0o777,
		0o444
	);
	assert!(matches!(
		agent.write("../outside.txt", "x", None, None).await,
		Err(WriteError::Grant(GrantError::Escape(_)))
	));
	assert_eq!(read(&project.join("../outside.txt")), "outside");
	assert!(matches!(
		agent.write("", "x", None, None).await,
		Err(WriteError::Invalid(_))
	));
	let reader = Agent {
		token: grant(&harness, &project, GrantCap::Read).await?,
		harness: &harness,
	};
	assert!(matches!(
		reader.write("new.md", "x", None, None).await,
		Err(WriteError::Grant(GrantError::ReadOnly))
	));
	assert!(!project.join("new.md").exists());

	// A caller that gave up before the first change changes nothing.
	let given_up = || std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
	let cancelled = write_file_in(
		&harness.core.context,
		WriteFileInput {
			token: agent.token.clone(),
			path: "never/made.md".into(),
			content: "x".to_string(),
			encoding: None,
			offset: None,
			expect: None,
			exclusive: false,
		},
		WriteTurn::take(given_up()).await,
	)
	.await;
	assert!(
		matches!(cancelled, Err(WriteError::Cancelled)),
		"{cancelled:?}"
	);
	assert!(!project.join("never").exists());
	let notes_now = agent.stat("notes.md").await;
	let cancelled = delete_in(
		&harness.core.context,
		DeleteInput {
			token: agent.token.clone(),
			path: "notes.md".into(),
			expect: hash(&notes_now),
		},
		WriteTurn::take(given_up()).await,
	)
	.await;
	assert!(
		matches!(cancelled, Err(WriteError::Cancelled)),
		"{cancelled:?}"
	);
	assert!(project.join("notes.md").exists());
	// A directory move stops in its subtree scan, before the rename.
	let moved_b = agent.stat("moved-b").await;
	let cancelled = move_path_in(
		&harness.core.context,
		MoveInput {
			token: agent.token.clone(),
			from: "moved-b".into(),
			to: "renamed-b".into(),
			expect: hash(&moved_b),
			replace: None,
			exclusive: false,
		},
		WriteTurn::take(given_up()).await,
	)
	.await;
	assert!(
		matches!(cancelled, Err(WriteError::Cancelled)),
		"{cancelled:?}"
	);
	assert!(project.join("moved-b/c").is_dir());
	assert!(!project.join("renamed-b").exists());

	// No staging file is left behind anywhere in the grant.
	let leftovers: Vec<_> = walk(&project)
		.into_iter()
		.filter(|path| path.to_string_lossy().ends_with(".sdpart"))
		.collect();
	assert!(leftovers.is_empty(), "{leftovers:?}");

	harness.shutdown().await?;
	Ok(())
}

async fn settled_revision(agent: &Agent<'_>) -> String {
	let mut last = agent.stat("notes.md").await.revision;
	for _ in 0..50 {
		tokio::time::sleep(Duration::from_millis(300)).await;
		let now = agent.stat("notes.md").await.revision;
		if now == last {
			break;
		}
		last = now;
	}
	last.expect("the tracked source has a store")
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
	let mut out = Vec::new();
	for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
		let path = entry.path();
		if path.is_dir() {
			out.extend(walk(&path));
		}
		out.push(path);
	}
	out
}

#[tokio::test]
async fn space_patterns_protect_paths_inside_the_space() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_space_protected")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	for (path, content) in [
		("project/notes.md", "notes"),
		("project/secrets/key.txt", "key"),
		("project/keys/id.pem", "pem"),
		("project/docs/secrets/ok.md", "ok"),
		("project/.github/workflows/ci.yml", "on: push"),
	] {
		tracked.write_file(path, content).await?;
	}
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: None,
		kind: SpaceKind::Folder,
		path: Some(project.clone()),
		content_indexing: Some(false),
		protected: Some(vec!["/secrets/**".into(), "*.pem".into()]),
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.space;
	assert_eq!(space.protected, ["/secrets/**", "*.pem"]);
	assert!(SpaceCreateAction::from_input(SpaceCreateInput {
		name: None,
		kind: SpaceKind::Folder,
		path: Some(project.clone()),
		content_indexing: None,
		protected: Some(vec!["a[b".into()]),
	})
	.is_err());
	let agent = Agent {
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
		harness: &harness,
	};

	// The space's patterns and the default list are refused before anything
	// is touched, whichever operation reaches them.
	let key = agent.stat("secrets/key.txt").await;
	for result in [
		agent
			.write("secrets/key.txt", "leaked", None, Some(hash(&key)))
			.await,
		agent.write("secrets/new.txt", "x", None, None).await,
		agent.write("keys/other.PEM", "x", None, None).await,
		agent.make_dir("secrets/sub").await,
		agent
			.move_to("notes.md", "notes.pem", hash(&agent.stat("notes.md").await))
			.await,
		agent
			.move_to("secrets", "moved", hash(&agent.stat("secrets").await))
			.await,
		agent.delete("keys", hash(&agent.stat("keys").await)).await,
		agent
			.write(".github/workflows/ci.yml", "on: pull_request", None, None)
			.await,
		agent.write("app/.env.local", "TOKEN=x", None, None).await,
		agent.write("GEMINI.md", "rules", None, None).await,
		agent
			.write(".cursor/rules/style.mdc", "rules", None, None)
			.await,
	] {
		assert!(
			matches!(result, Err(WriteError::Grant(GrantError::Protected(_)))),
			"{result:?}"
		);
	}
	assert_eq!(read(&project.join("secrets/key.txt")), "key");
	assert_eq!(read(&project.join("keys/id.pem")), "pem");
	assert!(!project.join("secrets/sub").exists());

	// An anchored pattern holds only at the space root.
	let ok = agent.stat("docs/secrets/ok.md").await;
	agent
		.write("docs/secrets/ok.md", "still ok", None, Some(hash(&ok)))
		.await?;
	assert_eq!(read(&project.join("docs/secrets/ok.md")), "still ok");

	// Patterns are read on every request, so clearing them applies at once;
	// the default list stays.
	SpaceUpdateAction::from_input(SpaceUpdateInput {
		id: space.id,
		name: None,
		content_indexing: None,
		versioning: None,
		protected: Some(Vec::new()),
		retention_days: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?;
	agent
		.write("secrets/key.txt", "rotated", None, Some(hash(&key)))
		.await?;
	assert_eq!(read(&project.join("secrets/key.txt")), "rotated");
	assert!(matches!(
		agent.write("app/.env", "TOKEN=x", None, None).await,
		Err(WriteError::Grant(GrantError::Protected(_)))
	));
	Ok(())
}

#[tokio::test]
async fn protection_reaches_nested_spaces_nested_sources_and_move_destinations(
) -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_space_nesting")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	for (path, content) in [
		("work/notes.md", "notes"),
		("work/apps/project/key.pem", "pem"),
		("work/staging/key.pem", "pem"),
	] {
		tracked.write_file(path, content).await?;
	}
	tracked.track().await?;
	let work = std::fs::canonicalize(harness.temp_path())?.join("tracked/work");
	let space = |kind, path: std::path::PathBuf, patterns: &[&str]| {
		SpaceCreateAction::from_input(SpaceCreateInput {
			name: None,
			kind,
			path: Some(path),
			content_indexing: Some(false),
			protected: Some(patterns.iter().map(|p| p.to_string()).collect()),
		})
	};
	for (kind, path, patterns) in [
		(SpaceKind::Folder, work.clone(), &["*.secret"][..]),
		(SpaceKind::Folder, work.join("apps/project"), &["*.pem"][..]),
		(SpaceKind::Workspace, work.join("ws"), &[][..]),
	] {
		space(kind, path, patterns)
			.map_err(anyhow::Error::msg)?
			.execute(harness.library.clone(), harness.core.context.clone())
			.await?;
	}
	let agent = Agent {
		token: grant(&harness, &work, GrantCap::ReadWrite).await?,
		harness: &harness,
	};

	for result in [
		// A space nested below the directory being moved or deleted.
		agent.delete("apps", hash(&agent.stat("apps").await)).await,
		agent
			.move_to("apps", "old-apps", hash(&agent.stat("apps").await))
			.await,
		// A directory moved into a space that protects what it holds.
		agent
			.move_to(
				"staging",
				"apps/project/imported",
				hash(&agent.stat("staging").await),
			)
			.await,
		// A workspace is its own source inside the outer one, and the outer
		// space's patterns still hold inside it.
		agent.write("ws/token.secret", "x", None, None).await,
	] {
		assert!(
			matches!(result, Err(WriteError::Grant(GrantError::Protected(_)))),
			"{result:?}"
		);
	}
	assert_eq!(read(&work.join("apps/project/key.pem")), "pem");
	assert!(!work.join("apps/project/imported").exists());
	assert!(!work.join("ws/token.secret").exists());

	// Outside any space that protects it, the same tree moves.
	agent
		.move_to("staging", "elsewhere", hash(&agent.stat("staging").await))
		.await?;
	assert_eq!(read(&work.join("elsewhere/key.pem")), "pem");
	Ok(())
}

/// An exclusive move refuses a taken destination as `Exists` and moves
/// nothing, where a plain move would land beside it under a conflict name.
/// It cannot be combined with replace.
#[tokio::test]
async fn an_exclusive_move_refuses_a_taken_name() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_move_exclusive")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/a.md", "a").await?;
	tracked.write_file("project/b.md", "b").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let agent = Agent {
		harness: &harness,
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
	};
	let exclusive = |to: &str, expect: Precondition, replace: Option<Precondition>| {
		move_path(
			&harness.core.context,
			MoveInput {
				token: agent.token.clone(),
				from: "a.md".into(),
				to: to.into(),
				expect,
				replace,
				exclusive: true,
			},
		)
	};

	let source = hash(&agent.stat("a.md").await);
	let refused = exclusive("b.md", source.clone(), None).await;
	assert!(matches!(refused, Err(WriteError::Exists(_))), "{refused:?}");
	assert_eq!(read(&project.join("a.md")), "a");
	assert_eq!(read(&project.join("b.md")), "b");
	assert!(!project.join("b (agent conflict 1).md").exists());

	let refused = exclusive(
		"b.md",
		source.clone(),
		Some(hash(&agent.stat("b.md").await)),
	)
	.await;
	assert!(
		matches!(refused, Err(WriteError::Invalid(_))),
		"{refused:?}"
	);
	assert_eq!(read(&project.join("b.md")), "b");

	let moved = exclusive("new/c.md", source, None).await?;
	assert!(!moved.conflict);
	assert_eq!(read(&project.join("new/c.md")), "a");
	assert!(!project.join("a.md").exists());
	Ok(())
}

/// A move that names what it read at its destination replaces the file
/// there, as rename(2) does: the old file goes to the trash in the same
/// journal row, and one undo puts both back. A destination that changed
/// since it was read refuses the move, and only a file replaces a file.
#[tokio::test]
async fn a_move_with_replace_takes_the_name_and_undoes_in_one_step() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_move_replace")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/save.tmp", "new").await?;
	tracked.write_file("project/notes.md", "old").await?;
	tracked.write_file("project/dir/x.md", "x").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let agent = Agent {
		harness: &harness,
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
	};
	let replace = |from: &str, to: &str, expect: Precondition, replace: Precondition| {
		move_path(
			&harness.core.context,
			MoveInput {
				token: agent.token.clone(),
				from: from.into(),
				to: to.into(),
				expect,
				replace: Some(replace),
				exclusive: false,
			},
		)
	};

	// A destination that changed since it was read is left alone.
	let source = agent.stat("save.tmp").await;
	let read_before = agent.stat("notes.md").await;
	std::fs::write(project.join("notes.md"), "edited")?;
	let refused = replace("save.tmp", "notes.md", hash(&source), hash(&read_before)).await;
	assert_eq!(
		stale(&refused).content_hash,
		agent.stat("notes.md").await.content_hash
	);
	assert_eq!(read(&project.join("save.tmp")), "new");
	std::fs::write(project.join("notes.md"), "old")?;

	// Only a file replaces a file.
	let dir = agent.stat("dir").await;
	let refused = replace(
		"dir",
		"notes.md",
		hash(&dir),
		hash(&agent.stat("notes.md").await),
	)
	.await;
	assert!(
		matches!(refused, Err(WriteError::Invalid(_))),
		"{refused:?}"
	);
	let refused = replace("save.tmp", "dir", hash(&source), hash(&dir)).await;
	assert!(
		matches!(refused, Err(WriteError::Invalid(_))),
		"{refused:?}"
	);

	let target = agent.stat("notes.md").await;
	let moved = replace("save.tmp", "notes.md", hash(&source), hash(&target)).await?;
	assert!(!moved.conflict);
	assert_eq!(moved.requested, "notes.md");
	assert_eq!(read(&project.join("notes.md")), "new");
	assert!(!project.join("save.tmp").exists());
	assert!(!project.join("notes (agent conflict 1).md").exists());

	let undone = undo(&harness, moved.undo.expect("journaled")).await;
	assert_eq!(undone["reversed"], 2, "{undone}");
	assert_eq!(read(&project.join("notes.md")), "old");
	assert_eq!(read(&project.join("save.tmp")), "new");

	harness.shutdown().await?;
	Ok(())
}

/// An exclusive create lands at a free name and refuses a taken one without
/// writing anything: no conflict file, no parent directory, no event.
#[tokio::test]
async fn an_exclusive_create_refuses_a_taken_name_and_writes_nothing() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("agent_writes_exclusive_create")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/notes.md", "kept").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let agent = Agent {
		harness: &harness,
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
	};
	let exclusive = |path: &str, expect: Option<Precondition>| {
		write_file(
			&harness.core.context,
			WriteFileInput {
				token: agent.token.clone(),
				path: path.into(),
				content: "new".to_string(),
				encoding: None,
				offset: None,
				expect,
				exclusive: true,
			},
		)
	};

	let taken = exclusive("notes.md", None).await;
	assert!(
		matches!(&taken, Err(WriteError::Exists(path)) if path == "notes.md"),
		"{taken:?}"
	);
	assert_eq!(read(&project.join("notes.md")), "kept");
	assert!(!project.join("notes (agent conflict 1).md").exists());

	let notes = agent.stat("notes.md").await;
	let mixed = exclusive("notes.md", Some(hash(&notes))).await;
	assert!(matches!(mixed, Err(WriteError::Invalid(_))), "{mixed:?}");

	let made = exclusive("fresh/new.md", None).await?;
	assert!(!made.conflict);
	assert_eq!(made.state.path, "fresh/new.md");
	assert_eq!(read(&project.join("fresh/new.md")), "new");

	let leftovers: Vec<_> = walk(&project)
		.into_iter()
		.filter(|path| path.to_string_lossy().contains("agent conflict"))
		.collect();
	assert!(leftovers.is_empty(), "{leftovers:?}");

	harness.shutdown().await?;
	Ok(())
}

/// Permission bits are a change like any other: preconditioned, journaled
/// and undone. Only the nine permission bits are set, and setting the bits a
/// file already has journals nothing.
#[cfg(unix)]
#[tokio::test]
async fn set_mode_marks_a_file_executable_and_undoes() -> anyhow::Result<()> {
	use std::os::unix::fs::PermissionsExt;

	use sd_core::ops::agent_write::{set_mode, SetModeInput};

	let harness = IndexingHarnessBuilder::new("agent_writes_set_mode")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/run.sh", "#!/bin/sh\n").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let script = project.join("run.sh");
	std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644))?;
	let agent = Agent {
		harness: &harness,
		token: grant(&harness, &project, GrantCap::ReadWrite).await?,
	};
	let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
	let chmod = |mode: u32, expect: Precondition| {
		set_mode(
			&harness.core.context,
			SetModeInput {
				token: agent.token.clone(),
				path: "run.sh".into(),
				mode,
				expect,
			},
		)
	};

	let stale_expect = Precondition {
		revision: None,
		content_hash: Some(blake3::hash(b"other").to_hex().to_string()),
	};
	let refused = chmod(0o755, stale_expect).await;
	assert!(
		matches!(refused, Err(WriteError::Stale { .. })),
		"{refused:?}"
	);
	assert_eq!(mode_of(&script), 0o644);

	let before = agent.stat("run.sh").await;
	let changed = chmod(0o4755, hash(&before)).await?;
	assert_eq!(mode_of(&script), 0o755, "set-user-id is never set");
	let unchanged = chmod(0o755, hash(&before)).await?;
	assert!(unchanged.undo.is_none(), "the same bits journal nothing");

	let undone = undo(&harness, changed.undo.expect("journaled")).await;
	assert_eq!(undone["reversed"], 1, "{undone}");
	assert_eq!(mode_of(&script), 0o644);
	assert_eq!(read(&script), "#!/bin/sh\n");

	harness.shutdown().await?;
	Ok(())
}
