//! Worktree materialization against real git repositories.
//!
//! Every case captures a fixture worktree with the snapshot code, commits it
//! to an in-memory store, materializes the head into a new directory and
//! checks the two worktrees are equivalent: same `HEAD`, branch, stash list,
//! `git status`, staged and unstaged diffs, and the tree `git add -A` would
//! write. A local bare repository stands in for the remote.

#![cfg(unix)]

#[path = "worktree_snapshot_support/mod.rs"]
mod support;

use std::{
	os::unix::fs::PermissionsExt,
	path::{Path, PathBuf},
	time::Duration,
};

use async_trait::async_trait;
use sd_core::ops::{
	worktree_handoff::{
		git::Git, materialize, materialize_head, GitCredential, GitFeature, MaterializeError,
		MaterializeOptions, MaterializeReport,
	},
	worktree_snapshot::{
		record::{ObjectId, WorktreeSnapshot},
		store::{
			EntryKey, HeadExpect, HeadRef, NewHead, ObjectKind, ObjectSource, PutReceipt,
			SnapshotStore, StoreCapabilities, StoreError,
		},
		store_mem::MemStore,
	},
};
use support::*;
use tokio::io::AsyncRead;

fn options(fx: &Fixture, name: &str) -> MaterializeOptions {
	MaterializeOptions::new(fx.root().join(name), fx.root().join("restore-spool"))
}

async fn materialize_fx(
	fx: &Fixture,
	opts: &MaterializeOptions,
) -> Result<MaterializeReport, MaterializeError> {
	materialize_head(&fx.store, EntryKey(fx.entry.id), opts).await
}

/// The tree `git add -A` would make, without touching the real index.
fn tree_of(dir: &Path) -> String {
	let index = dir
		.parent()
		.unwrap()
		.join(format!("index-{}", uuid::Uuid::new_v4().simple()));
	let index = index.to_str().unwrap();
	let env = [("GIT_INDEX_FILE", index)];
	let has_head = git_raw(dir, &["rev-parse", "-q", "--verify", "HEAD"], &[])
		.status
		.success();
	if has_head {
		assert!(git_raw(dir, &["read-tree", "HEAD"], &env).status.success());
	}
	assert!(git_raw(dir, &["add", "-A"], &env).status.success());
	let out = git_raw(dir, &["write-tree"], &env);
	assert!(out.status.success());
	let _ = std::fs::remove_file(index);
	String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn quiet(dir: &Path, args: &[&str]) -> String {
	let out = git_raw(dir, args, &[]);
	format!(
		"{}{}",
		String::from_utf8_lossy(&out.stdout),
		out.status.code().unwrap_or(-1)
	)
}

/// Asserts the materialized worktree matches the source in every way a
/// developer would notice.
fn assert_equivalent(source: &Path, result: &Path) {
	for args in [
		&["rev-parse", "-q", "--verify", "HEAD"][..],
		&["symbolic-ref", "-q", "HEAD"],
		&["stash", "list", "--format=%H %gs"],
		&[
			"status",
			"--porcelain=v2",
			"--branch",
			"--untracked-files=all",
		],
		&["diff", "--no-ext-diff", "--binary"],
		&["diff", "--cached", "--no-ext-diff", "--binary"],
	] {
		assert_eq!(
			quiet(result, args),
			quiet(source, args),
			"git {args:?} differs"
		);
	}
	assert_eq!(tree_of(result), tree_of(source), "working trees differ");
	assert_no_partials(result.parent().unwrap());
	assert_no_staged_files(result);
}

fn assert_no_partials(dir: &Path) {
	for e in std::fs::read_dir(dir).unwrap().flatten() {
		let name = e.file_name().to_string_lossy().into_owned();
		assert!(
			!name.ends_with(".sd-partial"),
			"partial directory left: {name}"
		);
	}
}

fn assert_no_staged_files(dir: &Path) {
	let mut stack = vec![dir.to_path_buf()];
	while let Some(d) = stack.pop() {
		for e in std::fs::read_dir(&d).unwrap().flatten() {
			let name = e.file_name().to_string_lossy().into_owned();
			assert!(!name.ends_with(".sdpart"), "staged file left: {name}");
			if e.file_type().unwrap().is_dir() && name != ".git" {
				stack.push(e.path());
			}
		}
	}
}

async fn round_trip(fx: &mut Fixture) -> (WorktreeSnapshot, MaterializeReport, PathBuf) {
	let (captured, _) = fx.snapshot().await;
	let opts = options(fx, &format!("restored-{}", uuid::Uuid::new_v4().simple()));
	let report = materialize_fx(fx, &opts)
		.await
		.expect("materialize succeeds");
	assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
	assert_equivalent(&fx.entry.root, &opts.target);
	(captured.record, report, opts.target)
}

#[tokio::test]
async fn clean_pushed_worktree() {
	let mut fx = Fixture::new();
	let (record, report, _) = round_trip(&mut fx).await;
	assert!(record.unpushed.is_none());
	assert_eq!(report.files_applied, 0);
	assert_eq!(report.branch.as_deref(), Some("refs/heads/main"));
	assert!(report.notes.is_empty(), "{:?}", report.notes);
}

#[tokio::test]
async fn tracked_edits_deletions_modes_symlinks_and_untracked() {
	let mut fx = Fixture::new();
	fx.write("tool.sh", "#!/bin/sh\n");
	fx.write("gone.txt", "bye\n");
	fx.write("old-name.txt", "rename me\n");
	fx.commit_all("more");
	fx.git(&["push", "-q", "origin", "main"]);

	fx.write("README.md", "edited\n");
	std::fs::remove_file(fx.path("gone.txt")).unwrap();
	std::fs::rename(fx.path("old-name.txt"), fx.path("new-name.txt")).unwrap();
	std::fs::set_permissions(fx.path("tool.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
	std::os::unix::fs::symlink("README.md", fx.path("link")).unwrap();
	fx.write("notes/new file.txt", "untracked\n");
	fx.write(".gitignore", "build/\n");
	fx.write("build/out.o", "ignored\n");
	let (record, report, target) = round_trip(&mut fx).await;
	assert!(report.files_applied >= 5);
	assert_eq!(report.deletions, 2);
	assert!(
		!target.join("build/out.o").exists(),
		"ignored files stay behind"
	);
	assert!(record.changes.len() >= 6);
}

#[tokio::test]
async fn carried_ignored_files_travel() {
	let mut fx = Fixture::new();
	fx.write(".gitignore", "*.local\n");
	fx.commit_all("ignore");
	fx.git(&["push", "-q", "origin", "main"]);
	fx.write("settings.local", "carried\n");
	fx.opts.carry = vec!["*.local".into()];
	let (_, _, target) = round_trip(&mut fx).await;
	assert_eq!(
		std::fs::read_to_string(target.join("settings.local")).unwrap(),
		"carried\n"
	);
}

#[tokio::test]
async fn staged_and_unstaged_changes_to_one_file() {
	let mut fx = Fixture::new();
	fx.write("src/lib.rs", "pub fn a() {}\npub fn staged() {}\n");
	fx.git(&["add", "src/lib.rs"]);
	fx.write(
		"src/lib.rs",
		"pub fn a() {}\npub fn staged() {}\npub fn unstaged() {}\n",
	);
	fx.write("added.txt", "staged new file\n");
	fx.git(&["add", "added.txt"]);
	fx.git(&["rm", "-q", "--cached", "README.md"]);
	let (record, report, _) = round_trip(&mut fx).await;
	assert!(
		record.index.iter().any(|i| i.blob.is_some()),
		"staged-only blob captured"
	);
	assert_eq!(report.index_entries as usize, record.index.len());
}

#[tokio::test]
async fn unpushed_commits_on_a_tracking_branch() {
	let mut fx = Fixture::new();
	for i in 0..3 {
		fx.write(&format!("c{i}.txt"), &format!("{i}\n"));
		fx.commit_all(&format!("local {i}"));
	}
	fx.write("README.md", "dirty on top\n");
	let (record, _, target) = round_trip(&mut fx).await;
	assert_eq!(record.unpushed.as_ref().unwrap().commits, 3);
	assert_eq!(
		git(&target, &["rev-parse", "--abbrev-ref", "main@{upstream}"]),
		"origin/main"
	);
}

#[tokio::test]
async fn branch_without_upstream() {
	let mut fx = Fixture::new();
	fx.git(&["checkout", "-q", "-b", "topic"]);
	fx.write("topic.txt", "t\n");
	fx.commit_all("topic work");
	let (record, _, target) = round_trip(&mut fx).await;
	assert!(record.base.is_some());
	assert!(
		git_raw(
			&target,
			&["show-ref", "--verify", "-q", "refs/heads/main"],
			&[]
		)
		.status
		.code() != Some(0),
		"the clone's default branch is not left behind"
	);
}

#[tokio::test]
async fn detached_head_with_a_local_commit() {
	let mut fx = Fixture::new();
	fx.git(&["checkout", "-q", "--detach"]);
	fx.write("detached.txt", "d\n");
	fx.commit_all("detached");
	let (_, report, _) = round_trip(&mut fx).await;
	assert_eq!(report.branch, None);
}

#[tokio::test]
async fn three_stashes_in_order() {
	let mut fx = Fixture::new();
	for (i, msg) in ["first", "second", "third"].iter().enumerate() {
		fx.write("README.md", &format!("stash {i}\n"));
		if i == 1 {
			fx.write("untracked.txt", "u\n");
			fx.git(&["stash", "push", "-q", "-u", "-m", msg]);
		} else {
			fx.git(&["stash", "push", "-q", "-m", msg]);
		}
	}
	let (_, report, target) = round_trip(&mut fx).await;
	assert_eq!(report.stashes, 3);
	assert_eq!(git(&target, &["show", "stash@{1}^3:untracked.txt"]), "u");
}

#[tokio::test]
async fn merge_stopped_on_a_conflict() {
	let mut fx = Fixture::new();
	fx.write("c.txt", "base\n");
	fx.commit_all("base");
	fx.git(&["push", "-q", "origin", "main"]);
	fx.git(&["checkout", "-q", "-b", "topic"]);
	fx.write("c.txt", "topic\n");
	fx.commit_all("topic");
	fx.git(&["checkout", "-q", "main"]);
	fx.write("c.txt", "main\n");
	fx.commit_all("main");
	assert!(!git_raw(&fx.work, &["merge", "-q", "topic"], &[])
		.status
		.success());
	let (record, report, target) = round_trip(&mut fx).await;
	assert!(record.index.iter().any(|i| i.stage == 3));
	assert!(report.operation.is_some());
	assert_eq!(
		git(&target, &["rev-parse", "MERGE_HEAD"]),
		fx.git(&["rev-parse", "MERGE_HEAD"])
	);
	git(&target, &["merge", "--abort"]);
	assert_eq!(git(&target, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn repository_without_a_remote() {
	let mut fx = Fixture::local_only();
	fx.write("a.txt", "a\n");
	fx.commit_all("one");
	fx.write("b.txt", "b\n");
	fx.commit_all("two");
	fx.write("a.txt", "edited\n");
	let (record, _, _) = round_trip(&mut fx).await;
	assert!(record.base.is_none());
	assert!(record.unpushed.as_ref().unwrap().full_history);
}

#[tokio::test]
async fn unborn_branch() {
	let mut fx = Fixture::local_only();
	fx.write("first.txt", "f\n");
	fx.git(&["add", "first.txt"]);
	fx.write("later.txt", "l\n");
	let (record, _, _) = round_trip(&mut fx).await;
	assert!(record.head.oid().is_none());
}

#[tokio::test]
async fn linked_worktree_becomes_a_standalone_clone() {
	let mut fx = Fixture::new();
	let linked = fx.root().join("linked");
	fx.git(&[
		"worktree",
		"add",
		"-q",
		"-b",
		"feature",
		linked.to_str().unwrap(),
	]);
	std::fs::write(linked.join("feature.txt"), "f\n").unwrap();
	git(&linked, &["add", "feature.txt"]);
	git(&linked, &["commit", "-q", "-m", "feature"]);
	std::fs::write(linked.join("README.md"), "linked edit\n").unwrap();
	fx.entry.root = linked;
	let (record, _, target) = round_trip(&mut fx).await;
	assert!(record.repo.is_linked);
	assert!(target.join(".git").is_dir(), "a standalone repository");
}

#[tokio::test]
async fn directory_and_file_swap_places() {
	let mut fx = Fixture::new();
	fx.write("dir/a.txt", "a\n");
	fx.write("file", "f\n");
	fx.commit_all("layout");
	fx.git(&["push", "-q", "origin", "main"]);
	std::fs::remove_dir_all(fx.path("dir")).unwrap();
	fx.write("dir", "now a file\n");
	std::fs::remove_file(fx.path("file")).unwrap();
	fx.write("file/inner.txt", "now a directory\n");
	let (_, _, target) = round_trip(&mut fx).await;
	assert!(target.join("dir").is_file());
	assert!(target.join("file").is_dir());
}

#[tokio::test]
async fn directory_replaced_by_a_symlink() {
	let mut fx = Fixture::new();
	fx.write("dir/a", "in dir\n");
	fx.write("other/a", "in other\n");
	fx.commit_all("layout");
	fx.git(&["push", "-q", "origin", "main"]);
	std::fs::remove_dir_all(fx.path("dir")).unwrap();
	std::os::unix::fs::symlink("other", fx.path("dir")).unwrap();
	let (_, _, target) = round_trip(&mut fx).await;
	assert!(std::fs::symlink_metadata(target.join("dir"))
		.unwrap()
		.file_type()
		.is_symlink());
	assert!(target.join("other/a").is_file());
}

#[tokio::test]
async fn branch_whose_upstream_was_removed() {
	let mut fx = Fixture::new();
	fx.git(&["branch", "--unset-upstream"]);
	fx.write("README.md", "no upstream now\n");
	let (record, _, target) = round_trip(&mut fx).await;
	assert!(record.base.is_some());
	assert!(git_raw(&target, &["config", "branch.main.remote"], &[])
		.stdout
		.is_empty());
}

#[tokio::test]
async fn a_second_run_for_the_same_target_is_refused() {
	let mut fx = Fixture::new();
	fx.snapshot().await;
	let opts = options(&fx, "contended");
	let (a, b) = tokio::join!(materialize_fx(&fx, &opts), materialize_fx(&fx, &opts));
	let ok = [a.is_ok(), b.is_ok()];
	assert_eq!(ok.iter().filter(|o| **o).count(), 1, "{ok:?}");
	assert_equivalent(&fx.work, &opts.target);
}

#[tokio::test]
async fn unrelated_partial_looking_directories_are_left_alone() {
	let mut fx = Fixture::new();
	fx.snapshot().await;
	let stray = fx.root().join("kept.sd-partial");
	std::fs::create_dir(&stray).unwrap();
	std::fs::write(stray.join("data"), "not ours").unwrap();
	let opts = options(&fx, "kept");
	materialize_fx(&fx, &opts).await.unwrap();
	assert_eq!(
		std::fs::read_to_string(stray.join("data")).unwrap(),
		"not ours"
	);
}

/// A git program that does not exist, so any command a refusal runs fails
/// differently from the refusal itself.
fn no_git(opts: &mut MaterializeOptions) {
	opts.git_program = PathBuf::from("/nonexistent/sd-test-git");
}

async fn assert_refused_before_git(fx: &mut Fixture, want: GitFeature) {
	let (_, _) = fx.snapshot().await;
	let mut opts = options(fx, "refused");
	no_git(&mut opts);
	match materialize_fx(fx, &opts).await {
		Err(MaterializeError::UnsupportedGitFeature(feature)) => assert_eq!(feature, want),
		other => panic!("expected {want:?} refusal, got {other:?}"),
	}
	assert!(!opts.target.exists());
	assert_no_partials(&fx.root());
}

#[tokio::test]
async fn sparse_checkout_is_refused_by_name() {
	let mut fx = Fixture::new();
	fx.git(&["sparse-checkout", "set", "src"]);
	assert_refused_before_git(&mut fx, GitFeature::SparseCheckout).await;
}

#[tokio::test]
async fn lfs_is_refused_by_name() {
	let mut fx = Fixture::new();
	fx.write(
		".gitattributes",
		"*.bin filter=lfs diff=lfs merge=lfs -text\n",
	);
	fx.write("a.bin", "pointer\n");
	fx.commit_all("lfs");
	fx.git(&["push", "-q", "origin", "main"]);
	assert_refused_before_git(&mut fx, GitFeature::Lfs).await;
}

#[tokio::test]
async fn submodule_is_refused_by_name() {
	let mut fx = Fixture::new();
	fx.git(&[
		"submodule",
		"add",
		"-q",
		fx.remote.to_str().unwrap(),
		"vendor/sub",
	]);
	fx.commit_all("submodule");
	fx.git(&["push", "-q", "origin", "main"]);
	assert_refused_before_git(&mut fx, GitFeature::Submodule).await;
}

#[tokio::test]
async fn incomplete_snapshot_is_refused() {
	let mut fx = Fixture::new();
	fx.opts.limits.max_file_bytes = 4;
	fx.write("README.md", "far more than four bytes\n");
	let (captured, _) = fx.snapshot().await;
	assert!(!captured.record.complete);
	let mut opts = options(&fx, "incomplete");
	no_git(&mut opts);
	assert!(matches!(
		materialize_fx(&fx, &opts).await,
		Err(MaterializeError::Incomplete { .. })
	));
	assert!(!opts.target.exists());
}

#[tokio::test]
async fn existing_target_is_refused() {
	let mut fx = Fixture::new();
	fx.snapshot().await;
	let opts = options(&fx, "exists");
	std::fs::create_dir(&opts.target).unwrap();
	assert!(matches!(
		materialize_fx(&fx, &opts).await,
		Err(MaterializeError::TargetExists(_))
	));
}

#[tokio::test]
async fn materializing_never_moves_the_head() {
	let mut fx = Fixture::new();
	fx.write("README.md", "x\n");
	fx.snapshot().await;
	let key = EntryKey(fx.entry.id);
	let before = fx.store.read_head(key).await.unwrap();
	let opts = options(&fx, "head-check");
	materialize_fx(&fx, &opts).await.unwrap();
	assert_eq!(fx.store.read_head(key).await.unwrap(), before);
}

#[tokio::test]
async fn unreachable_remote_leaves_nothing_and_a_retry_succeeds() {
	let mut fx = Fixture::new();
	fx.write("README.md", "x\n");
	fx.snapshot().await;
	let mut opts = options(&fx, "retry");
	opts.remote_url = Some(fx.root().join("missing.git").to_string_lossy().into_owned());
	let err = materialize_fx(&fx, &opts).await.unwrap_err();
	assert!(matches!(err, MaterializeError::GitFailed { .. }), "{err:?}");
	assert!(!opts.target.exists());
	assert_no_partials(&fx.root());
	assert_eq!(
		std::fs::read_dir(&opts.spool_dir).unwrap().count(),
		0,
		"spool is cleaned"
	);

	opts.remote_url = None;
	materialize_fx(&fx, &opts).await.unwrap();
	assert_equivalent(&fx.work, &opts.target);
}

/// A shell script that logs its arguments and environment, then runs git,
/// failing instead when its subcommand is the one named in `fail_on`.
fn git_shim(fx: &Fixture, fail_on: Option<&str>) -> (PathBuf, PathBuf) {
	let shim = fx.root().join("git-shim.sh");
	let log = fx.root().join("git-shim.log");
	let real = String::from_utf8(
		std::process::Command::new("sh")
			.args(["-c", "command -v git"])
			.output()
			.unwrap()
			.stdout,
	)
	.unwrap()
	.trim()
	.to_string();
	let fail = match fail_on {
		Some(sub) => format!(
			"for a in \"$@\"; do case \"$a\" in -c|--no-pager|*=*) ;; {sub}) echo 'simulated network loss' >&2; exit 128 ;; *) break ;; esac; done\n"
		),
		None => String::new(),
	};
	std::fs::write(
		&shim,
		format!(
			"#!/bin/sh\nprintf '%s\\n' \"ARGV\" \"$@\" >> '{log}'\nenv >> '{log}'\n{fail}exec '{real}' \"$@\"\n",
			log = log.display()
		),
	)
	.unwrap();
	std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
	(shim, log)
}

#[tokio::test]
async fn failure_during_checkout_leaves_nothing() {
	let mut fx = Fixture::new();
	fx.write("README.md", "x\n");
	fx.snapshot().await;
	let (shim, _) = git_shim(&fx, Some("read-tree"));
	let mut opts = options(&fx, "midway");
	opts.git_program = shim;
	let err = materialize_fx(&fx, &opts).await.unwrap_err();
	assert!(
		matches!(&err, MaterializeError::GitFailed { stderr_tail, .. } if stderr_tail.contains("simulated")),
		"{err:?}"
	);
	assert!(!opts.target.exists());
	assert_no_partials(&fx.root());
}

#[tokio::test]
async fn token_never_reaches_argv_config_env_or_errors() {
	const TOKEN: &str = "sd-test-token-6b1f0e";
	let mut fx = Fixture::new();
	fx.write("README.md", "x\n");
	fx.snapshot().await;
	let token = fx.root().join("token");
	std::fs::write(&token, TOKEN).unwrap();
	std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();

	let (shim, log) = git_shim(&fx, None);
	let mut opts = options(&fx, "credentialed");
	opts.git_program = shim.clone();
	opts.credential = Some(GitCredential::TokenFile(token.clone()));
	let report = materialize_fx(&fx, &opts).await.unwrap();
	let logged = std::fs::read_to_string(&log).unwrap();
	assert!(logged.contains("ARGV"), "the shim ran");
	assert!(!logged.contains(TOKEN), "token in argv or environment");
	let config = std::fs::read_to_string(opts.target.join(".git/config")).unwrap();
	assert!(
		!config.contains(TOKEN) && !config.contains("credential"),
		"{config}"
	);
	assert!(!format!("{report:?}").contains(TOKEN));

	// The helper git is given does answer with the token.
	let git = Git::new(
		"git",
		fx.root(),
		Duration::from_secs(30),
		opts.credential.as_ref(),
	)
	.unwrap();
	let out = git
		.run_input(
			&[std::ffi::OsString::from("credential"), "fill".into()],
			&[],
			Some(b"protocol=https\nhost=example.com\n\n".to_vec()),
		)
		.await
		.unwrap();
	assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("password={TOKEN}")));

	// A token file others can read is refused.
	std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
	let mut opts = options(&fx, "credentialed-2");
	opts.credential = Some(GitCredential::TokenFile(token));
	assert!(matches!(
		materialize_fx(&fx, &opts).await,
		Err(MaterializeError::Credential(_))
	));
}

#[tokio::test]
async fn deleted_base_is_base_missing() {
	let mut fx = Fixture::new();
	fx.git(&["checkout", "-q", "-b", "short-lived"]);
	fx.write("s.txt", "s\n");
	fx.commit_all("short");
	fx.git(&["push", "-q", "-u", "origin", "short-lived"]);
	fx.write("s.txt", "dirty\n");
	let (captured, _) = fx.snapshot().await;
	let base = captured.record.base.clone().unwrap();
	assert_eq!(base.remote_ref, "refs/remotes/origin/short-lived");
	git(&fx.remote, &["update-ref", "-d", "refs/heads/short-lived"]);
	git(&fx.remote, &["reflog", "expire", "--expire=now", "--all"]);
	git(&fx.remote, &["gc", "-q", "--prune=now"]);

	let opts = options(&fx, "no-base");
	let err = materialize_fx(&fx, &opts).await.unwrap_err();
	assert!(matches!(err, MaterializeError::BaseMissing(_)), "{err:?}");
	assert!(!opts.target.exists());
	assert_no_partials(&fx.root());
}

/// A store that hands back altered bytes for one object.
struct Tampering {
	inner: MemStore,
	victim: ObjectId,
}

#[async_trait]
impl SnapshotStore for Tampering {
	fn capabilities(&self) -> StoreCapabilities {
		self.inner.capabilities()
	}
	async fn missing(
		&self,
		entry: EntryKey,
		ids: &[ObjectId],
	) -> Result<Vec<ObjectId>, StoreError> {
		self.inner.missing(entry, ids).await
	}
	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		self.inner.put(entry, id, kind, source).await
	}
	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError> {
		if id == self.victim {
			let mut bytes = self.inner.bytes(entry, id).unwrap();
			bytes[0] ^= 1;
			return Ok(Box::new(std::io::Cursor::new(bytes)));
		}
		self.inner.get(entry, id).await
	}
	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		self.inner.read_head(entry).await
	}
	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		self.inner.commit_head(entry, expect, new).await
	}
	async fn barrier(&self) -> Result<(), StoreError> {
		self.inner.barrier().await
	}
}

#[tokio::test]
async fn altered_object_is_caught_and_nothing_lands() {
	let mut fx = Fixture::new();
	fx.write("README.md", "the real bytes\n");
	let (captured, _) = fx.snapshot().await;
	let victim = change(&captured.record, "README.md")
		.unwrap()
		.entry
		.as_ref()
		.unwrap()
		.content
		.unwrap()
		.id;
	let store = Tampering {
		inner: std::mem::take(&mut fx.store),
		victim,
	};
	let opts = options(&fx, "tampered");
	let err = materialize_head(&store, EntryKey(fx.entry.id), &opts)
		.await
		.unwrap_err();
	assert!(
		matches!(err, MaterializeError::ObjectMismatch(id) if id == victim),
		"{err:?}"
	);
	assert!(!opts.target.exists());

	// The honest store materializes the same record by id.
	let report = materialize(
		&store.inner,
		EntryKey(fx.entry.id),
		captured.record_id,
		&opts,
	)
	.await
	.unwrap();
	assert_eq!(report.record, captured.record_id);
}

/// Setup-time measurement against a real remote. Set
/// `SD_MATERIALIZE_SPIKE_URL` to a public https repository and run with
/// `--ignored --nocapture`. The source is itself a blobless clone with one
/// edit, one untracked file and one local commit.
#[tokio::test]
#[ignore]
async fn spike_setup_time_against_a_real_remote() {
	let Ok(url) = std::env::var("SD_MATERIALIZE_SPIKE_URL") else {
		return;
	};
	let mut fx = Fixture::new();
	std::fs::remove_dir_all(&fx.work).unwrap();
	let started = std::time::Instant::now();
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			"--filter=blob:none",
			&url,
			fx.work.to_str().unwrap(),
		],
	);
	let source_clone = started.elapsed();
	fx.write("SPIKE_EDIT.md", "local commit\n");
	fx.commit_all("spike commit");
	fx.write("spike-untracked.txt", "untracked\n");
	let tracked = fx.git(&["ls-files", "-z"]);
	let first = tracked
		.split('\0')
		.find(|p| !p.is_empty() && !p.contains(".gitattributes"))
		.unwrap()
		.to_string();
	std::fs::write(fx.path(&first), "edited by the spike\n").unwrap();
	let started = std::time::Instant::now();
	let (captured, _) = fx.snapshot().await;
	let capture = started.elapsed();
	let opts = options(&fx, "spike-target");
	let report = materialize_fx(&fx, &opts)
		.await
		.expect("materialize succeeds");
	assert_equivalent(&fx.work, &opts.target);
	eprintln!(
		"spike url={url} tracked_files={} source_clone_ms={} capture_ms={} record_changes={} timings={:?}",
		tracked.split('\0').filter(|p| !p.is_empty()).count(),
		source_clone.as_millis(),
		capture.as_millis(),
		captured.record.changes.len(),
		report.timings
	);
}
