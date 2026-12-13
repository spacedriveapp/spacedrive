//! Worktree snapshot acceptance matrix, against real git repositories.
//!
//! Every capture in this file goes through `Fixture::try_capture`, which
//! fingerprints every git directory of the worktree before and after and
//! fails if anything changed, so "capture never writes git state" is checked
//! on every row.

#[path = "worktree_snapshot_support/mod.rs"]
mod support;

use std::{os::unix::fs::PermissionsExt, path::Path};

use sd_core::ops::worktree_snapshot::{
	capture::{capture, snapshot_once, CaptureError, CommitOutcome},
	record::*,
	store::SnapshotStore,
	store_conformance,
	store_fs::FsStore,
	store_mem::MemStore,
};
use support::*;

fn blake(bytes: &[u8]) -> ObjectId {
	ObjectId::of(bytes)
}

/// Rebuilds a worktree from the remote, the bundle and the overlay, the way
/// a restore would, so the tests can show the record holds enough.
fn restore(fx: &Fixture, record: &WorktreeSnapshot) -> std::path::PathBuf {
	let target = fx
		.root()
		.join(format!("restore-{}", uuid::Uuid::new_v4().simple()));
	match &record.base {
		Some(base) => {
			git(
				&fx.root(),
				&[
					"clone",
					"-q",
					fx.remote.to_str().unwrap(),
					target.to_str().unwrap(),
				],
			);
			git(&target, &["checkout", "-q", "--detach", base.oid.as_str()]);
		}
		None => {
			std::fs::create_dir_all(&target).unwrap();
			git(&target, &["init", "-q"]);
		}
	}
	if let Some(bundle) = &record.unpushed {
		let file = fx.object_file(bundle.object.id, "unpushed.bundle");
		git(&target, &["bundle", "verify", "-q", file.to_str().unwrap()]);
		for r in &bundle.refs {
			git(
				&target,
				&[
					"fetch",
					"-q",
					file.to_str().unwrap(),
					&format!("{}:refs/restored/{}", r.name, r.oid),
				],
			);
		}
	}
	if let Some(oid) = record.head.oid() {
		git(&target, &["checkout", "-q", "--detach", oid.as_str()]);
	}
	for change in &record.changes {
		let path = target.join(change.path.to_path());
		match &change.entry {
			None => {
				let _ = std::fs::remove_file(&path);
			}
			Some(entry) => {
				std::fs::create_dir_all(path.parent().unwrap()).unwrap();
				let _ = std::fs::remove_file(&path);
				match &entry.kind {
					EntryKind::Symlink { target: link } => {
						std::os::unix::fs::symlink(link.to_path(), &path).unwrap()
					}
					EntryKind::Regular { exec } => {
						std::fs::write(&path, fx.object(entry.content.unwrap().id)).unwrap();
						let mode = if *exec { 0o755 } else { 0o644 };
						std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
							.unwrap();
					}
				}
			}
		}
	}
	target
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
	String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn assert_restores(fx: &Fixture, record: &WorktreeSnapshot) {
	let restored = restore(fx, record);
	assert_eq!(
		tree_of(&restored),
		tree_of(&fx.work),
		"restored tree differs"
	);
}

#[tokio::test]
async fn clean_pushed_worktree_is_a_small_record() {
	let mut fx = Fixture::new();
	let captured = fx.capture().await;
	let r = &captured.record;
	assert!(r.changes.is_empty() && r.index.is_empty() && r.stashes.is_empty());
	assert!(r.unpushed.is_none() && r.stash_pack.is_none());
	assert!(r.complete, "{:?}", r.skipped);
	assert!(
		captured.uploaded_bytes < 4096,
		"{} bytes",
		captured.uploaded_bytes
	);
	let base = r.base.as_ref().unwrap();
	assert_eq!(base.source, BaseSource::Upstream);
	assert_eq!(base.remote_ref, "refs/remotes/origin/main");
	assert_eq!(base.commits_ahead, 0);
	match &r.head {
		HeadState::Branch { name, upstream, .. } => {
			assert_eq!(name, "refs/heads/main");
			assert_eq!(upstream.as_deref(), Some("origin/main"));
		}
		other => panic!("{other:?}"),
	}
	assert!(r.status.branch.iter().any(|l| l == "# branch.head main"));
	assert!(r.status.entries.is_empty());
}

#[tokio::test]
async fn one_tracked_edit_stores_exactly_that_file() {
	let mut fx = Fixture::new();
	fx.write("src/lib.rs", "pub fn b() {}\n");
	let (captured, outcome) = fx.snapshot().await;
	assert!(matches!(outcome, CommitOutcome::Committed(_)));
	let r = &captured.record;
	assert_eq!(r.changes.len(), 1);
	let c = change(r, "src/lib.rs").unwrap();
	assert_eq!(c.origin, ChangeOrigin::Modified);
	let entry = c.entry.as_ref().unwrap();
	assert_eq!(entry.hash, blake(b"pub fn b() {}\n"));
	assert_eq!(fx.object(entry.content.unwrap().id), b"pub fn b() {}\n");
	assert_eq!(r.status.entries.len(), 1);
	assert!(r.status.entries[0].lossy().starts_with("1 .M "));
	assert_restores(&fx, r);
}

#[tokio::test]
async fn deletion_symlink_and_exec_bit() {
	let mut fx = Fixture::new();
	fx.write("a.txt", "a\n");
	fx.write("b.txt", "b\n");
	fx.write("c.sh", "echo c\n");
	fx.commit_all("files");
	fx.git(&["push", "-q"]);
	std::fs::remove_file(fx.path("a.txt")).unwrap();
	std::fs::remove_file(fx.path("b.txt")).unwrap();
	std::os::unix::fs::symlink("README.md", fx.path("b.txt")).unwrap();
	std::fs::set_permissions(fx.path("c.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
	let r = fx.capture().await.record;
	let a = change(&r, "a.txt").unwrap();
	assert_eq!((a.origin, a.entry.is_none()), (ChangeOrigin::Deleted, true));
	let b = change(&r, "b.txt").unwrap();
	assert_eq!(b.origin, ChangeOrigin::TypeChanged);
	assert_eq!(
		b.entry.as_ref().unwrap().kind,
		EntryKind::Symlink {
			target: RepoPath::from("README.md")
		}
	);
	let c = change(&r, "c.sh").unwrap();
	assert_eq!(c.origin, ChangeOrigin::Modified);
	assert_eq!(
		c.entry.as_ref().unwrap().kind,
		EntryKind::Regular { exec: true }
	);
	assert_restores(&fx, &r);
}

#[tokio::test]
async fn staged_edit_under_a_different_working_edit() {
	let mut fx = Fixture::new();
	fx.write("src/lib.rs", "staged\n");
	fx.git(&["add", "src/lib.rs"]);
	fx.write("src/lib.rs", "working\n");
	let r = fx.capture().await.record;
	let c = change(&r, "src/lib.rs").unwrap();
	assert_eq!(
		fx.object(c.entry.as_ref().unwrap().content.unwrap().id),
		b"working\n"
	);
	let staged = r
		.index
		.iter()
		.find(|i| i.path.as_bytes() == b"src/lib.rs")
		.unwrap();
	assert_eq!(staged.kind, IndexChangeKind::Set);
	assert_eq!(fx.object(staged.blob.unwrap().id), b"staged\n");
	assert_eq!(staged.oid.as_str(), fx.git(&["rev-parse", ":src/lib.rs"]));

	// A staged edit the working tree matches needs no separate blob.
	fx.write("README.md", "staged only\n");
	fx.git(&["add", "README.md"]);
	let r = fx.capture().await.record;
	let readme = r
		.index
		.iter()
		.find(|i| i.path.as_bytes() == b"README.md")
		.unwrap();
	assert!(readme.blob.is_none());
	assert!(change(&r, "README.md").is_some());
}

#[tokio::test]
async fn untracked_included_and_every_ignore_source_respected() {
	let mut fx = Fixture::new();
	fx.write(".gitignore", "root-ignored.txt\n");
	fx.write("nested/.gitignore", "nested-ignored.txt\n");
	fx.commit_all("ignores");
	fx.git(&["push", "-q"]);
	let exclude = git_dirs(&fx.work)[0].join("info/exclude");
	std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
	std::fs::write(&exclude, "info-ignored.txt\n").unwrap();
	fx.write("new.txt", "new\n");
	fx.write("root-ignored.txt", "x");
	fx.write("nested/nested-ignored.txt", "x");
	fx.write("info-ignored.txt", "x");
	fx.write("global-ignored.txt", "x");
	let captured = fx.capture().await;
	let r = &captured.record;
	assert_eq!(
		change(r, "new.txt").unwrap().origin,
		ChangeOrigin::Untracked
	);
	for ignored in [
		"root-ignored.txt",
		"nested/nested-ignored.txt",
		"info-ignored.txt",
		"global-ignored.txt",
	] {
		assert!(change(r, ignored).is_none(), "{ignored} must not travel");
	}
	assert_eq!(r.changes.len(), 1);
	assert!(r.status.entries.iter().any(|e| e.lossy() == "? new.txt"));
	assert!(r.complete);
	assert_restores(&fx, r);
}

#[tokio::test]
async fn carry_and_secret_names() {
	let mut fx = Fixture::new();
	fx.write(".gitignore", ".env.local\n");
	fx.write(".env", "TRACKED=1\n");
	fx.commit_all("env");
	fx.git(&["push", "-q"]);
	fx.write(".env.local", "SECRET=1\n");
	fx.write("app/.env", "UNTRACKED=1\n");
	fx.write(".env", "TRACKED=2\n");

	let r = fx.capture().await.record;
	assert!(change(&r, ".env.local").is_none(), "ignored without carry");
	assert_eq!(
		skipped(&r, "app/.env").unwrap().reason,
		SkipReason::SecretName
	);
	assert_eq!(skipped(&r, ".env").unwrap().reason, SkipReason::SecretName);
	assert!(change(&r, ".env").is_none());
	assert!(
		!r.complete,
		"an omitted tracked change makes the snapshot incomplete"
	);

	fx.opts.carry = vec![".env.local".into(), ".env".into()];
	let r = fx.capture().await.record;
	assert_eq!(
		change(&r, ".env.local").unwrap().origin,
		ChangeOrigin::Carried
	);
	assert_eq!(
		change(&r, "app/.env").unwrap().origin,
		ChangeOrigin::Untracked
	);
	assert_eq!(change(&r, ".env").unwrap().origin, ChangeOrigin::Modified);
	assert!(r.complete);

	fx.opts.scratch = vec![".env.local".into()];
	let r = fx.capture().await.record;
	assert_eq!(
		skipped(&r, ".env.local").unwrap().reason,
		SkipReason::Scratch
	);
	assert!(change(&r, ".env.local").is_none(), "scratch beats carry");
}

#[tokio::test]
async fn three_unpushed_commits_bundle_and_restore() {
	let mut fx = Fixture::new();
	for i in 0..3 {
		fx.write(&format!("c{i}.txt"), &format!("{i}\n"));
		fx.commit_all(&format!("c{i}"));
	}
	fx.write("src/lib.rs", "edited after commits\n");
	fx.write("untracked.txt", "u\n");
	let r = fx.capture().await.record;
	let bundle = r.unpushed.as_ref().unwrap();
	assert_eq!(bundle.commits, 3);
	assert!(!bundle.full_history);
	assert_eq!(bundle.prerequisites.len(), 1);
	assert_eq!(r.base.as_ref().unwrap().commits_ahead, 3);
	assert!(bundle.refs.iter().any(|b| b.name == "refs/heads/main"));
	let file = fx.object_file(bundle.object.id, "check.bundle");
	let clone = fx.root().join("verify");
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			fx.remote.to_str().unwrap(),
			clone.to_str().unwrap(),
		],
	);
	git(&clone, &["bundle", "verify", "-q", file.to_str().unwrap()]);
	assert_restores(&fx, &r);
}

#[tokio::test]
async fn unchanged_bundle_is_reused_and_second_capture_is_unchanged() {
	let mut fx = Fixture::new();
	fx.write("x.txt", "x\n");
	fx.commit_all("local");
	fx.write("y.txt", "y\n");
	let (first, _) = fx.snapshot().await;
	let (second, outcome) = fx.snapshot().await;
	assert_eq!(outcome, CommitOutcome::Unchanged);
	assert_eq!(first.record.digest, second.record.digest);
	assert_eq!(second.uploaded_bytes, 0);
	assert_eq!(
		first.record.unpushed.as_ref().unwrap().object,
		second.record.unpushed.as_ref().unwrap().object
	);
	assert_eq!(second.record.parent, Some(first.record_id));
}

#[tokio::test]
async fn no_upstream_uses_the_remote_default() {
	let mut fx = Fixture::new();
	fx.git(&["checkout", "-q", "-b", "topic"]);
	fx.write("t.txt", "t\n");
	fx.commit_all("topic");
	let r = fx.capture().await.record;
	let base = r.base.as_ref().unwrap();
	assert_eq!(base.source, BaseSource::RemoteDefault);
	assert_eq!(base.remote_ref, "refs/remotes/origin/HEAD");
	assert_eq!(r.unpushed.as_ref().unwrap().commits, 1);
	assert_restores(&fx, &r);

	fx.git(&["remote", "set-head", "origin", "-d"]);
	let r = fx.capture().await.record;
	assert_eq!(
		r.base.as_ref().unwrap().source,
		BaseSource::NearestRemoteRef
	);
	assert_eq!(
		r.base.as_ref().unwrap().remote_ref,
		"refs/remotes/origin/main"
	);
}

#[tokio::test]
async fn repository_without_a_remote() {
	let mut fx = Fixture::local_only();
	fx.write("a.txt", "a\n");
	fx.commit_all("one");
	fx.write("b.txt", "b\n");
	fx.commit_all("two");
	let r = fx.capture().await.record;
	assert!(r.base.is_none());
	assert!(r.warnings.contains(&Warning::NoRemote));
	let bundle = r.unpushed.as_ref().unwrap();
	assert!(bundle.full_history);
	assert_eq!(bundle.commits, 2);
	assert!(bundle.prerequisites.is_empty());
	assert_restores(&fx, &r);
}

#[tokio::test]
async fn detached_heads() {
	let mut fx = Fixture::new();
	let pushed = fx.git(&["rev-parse", "HEAD"]);
	fx.git(&["checkout", "-q", "--detach", &pushed]);
	let r = fx.capture().await.record;
	assert_eq!(r.head, HeadState::Detached { oid: Oid(pushed) });
	assert!(r.unpushed.is_none());

	fx.write("d.txt", "d\n");
	let local = fx.commit_all("detached local");
	let r = fx.capture().await.record;
	let bundle = r.unpushed.as_ref().unwrap();
	assert!(bundle
		.refs
		.iter()
		.any(|b| b.name == "HEAD" && b.oid.as_str() == local));
	assert_restores(&fx, &r);
}

#[tokio::test]
async fn unborn_branch() {
	let mut fx = Fixture::local_only();
	fx.write("staged.txt", "s\n");
	fx.git(&["add", "staged.txt"]);
	fx.write("loose.txt", "l\n");
	let r = fx.capture().await.record;
	match &r.head {
		HeadState::Branch { oid, name, .. } => {
			assert!(oid.is_none());
			assert_eq!(name, "refs/heads/main");
		}
		other => panic!("{other:?}"),
	}
	assert!(r.unpushed.is_none());
	assert!(change(&r, "staged.txt").is_some());
	assert_eq!(
		change(&r, "loose.txt").unwrap().origin,
		ChangeOrigin::Untracked
	);
	assert!(r.index.iter().any(|i| i.path.as_bytes() == b"staged.txt"));
}

#[tokio::test]
async fn stashes_round_trip_into_a_fresh_clone() {
	let mut fx = Fixture::new();
	fx.write("README.md", "first stash\n");
	fx.git(&["stash", "push", "-q", "-m", "first"]);
	fx.write("README.md", "second stash\n");
	fx.write("new-untracked.txt", "u\n");
	fx.git(&["stash", "push", "-q", "-u", "-m", "second"]);
	let r = fx.capture().await.record;
	assert_eq!(r.stashes.len(), 2);
	assert_eq!(r.stashes[0].index, 0);
	assert!(r.stashes[0].message.ends_with("second"));
	assert!(r.stashes[1].message.ends_with("first"));
	let pack = fx.object_file(r.stash_pack.unwrap().id, "stash.pack");

	let clone = fx.root().join("stash-clone");
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			fx.remote.to_str().unwrap(),
			clone.to_str().unwrap(),
		],
	);
	let out = std::process::Command::new("git")
		.current_dir(&clone)
		.args(["index-pack", "--stdin", "--fix-thin"])
		.stdin(std::fs::File::open(&pack).unwrap())
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	for stash in r.stashes.iter().rev() {
		git(
			&clone,
			&["stash", "store", "-m", &stash.message, stash.oid.as_str()],
		);
	}
	assert_eq!(
		git(&clone, &["stash", "list", "--format=%H %gs"]),
		fx.git(&["stash", "list", "--format=%H %gs"])
	);
	assert_eq!(
		git(&clone, &["show", "stash@{0}^3:new-untracked.txt"]),
		"u",
		"the untracked part of a -u stash travels"
	);
}

#[tokio::test]
async fn linked_worktree() {
	let fx_main = Fixture::new();
	let linked = fx_main.root().join("linked");
	fx_main.git(&[
		"worktree",
		"add",
		"-q",
		"-b",
		"side",
		linked.to_str().unwrap(),
	]);
	let mut fx = fx_main;
	fx.entry.root = linked.clone();
	fx.work = linked.clone();
	std::fs::write(linked.join("README.md"), "from linked\n").unwrap();
	let r = fx.capture().await.record;
	assert!(r.repo.is_linked);
	assert_ne!(r.repo.git_dir, r.repo.common_dir);
	assert!(Path::new(&r.repo.common_dir).is_absolute());
	assert_eq!(r.worktrees.len(), 2);
	assert_eq!(r.worktrees.iter().filter(|w| w.is_self).count(), 1);
	assert!(r
		.worktrees
		.iter()
		.any(|w| w.is_self && w.branch.as_deref() == Some("refs/heads/side")));
	assert!(change(&r, "README.md").is_some());
}

#[tokio::test]
async fn submodules_clean_dirty_and_uninitialized() {
	let mut fx = Fixture::new();
	let sub_remote = fx.root().join("sub.git");
	git(
		&fx.root(),
		&["init", "-q", "--bare", sub_remote.to_str().unwrap()],
	);
	let seed = fx.root().join("sub-seed");
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			sub_remote.to_str().unwrap(),
			seed.to_str().unwrap(),
		],
	);
	std::fs::write(seed.join("lib.txt"), "lib\n").unwrap();
	git(&seed, &["add", "-A"]);
	git(&seed, &["commit", "-q", "-m", "lib"]);
	git(&seed, &["push", "-q", "origin", "main"]);
	for name in ["clean", "dirty", "uninit"] {
		fx.git(&[
			"submodule",
			"add",
			"-q",
			sub_remote.to_str().unwrap(),
			&format!("vendor/{name}"),
		]);
	}
	fx.commit_all("submodules");
	fx.git(&["push", "-q"]);
	fx.git(&["submodule", "deinit", "-q", "-f", "vendor/uninit"]);
	std::fs::write(fx.path("vendor/dirty/lib.txt"), "edited\n").unwrap();

	let r = fx.capture().await.record;
	assert_eq!(r.submodules.len(), 3);
	let get = |n: &str| {
		r.submodules
			.iter()
			.find(|s| s.path.lossy() == format!("vendor/{n}"))
			.unwrap()
	};
	assert!(get("clean").initialized && get("clean").dirty.is_none());
	assert!(get("dirty").dirty.unwrap().modified);
	assert!(!get("uninit").initialized);
	assert!(r.warnings.contains(&Warning::SubmoduleDirty));
	assert!(!r.complete);
	assert!(
		r.changes
			.iter()
			.all(|c| !c.path.lossy().starts_with("vendor/")),
		"submodule contents are not captured"
	);
}

#[tokio::test]
async fn lfs_with_git_lfs_installed() {
	if !git_raw(Path::new("."), &["lfs", "version"], &[])
		.status
		.success()
	{
		eprintln!("skipping: git-lfs is not installed");
		return;
	}
	let mut fx = Fixture::new();
	fx.git(&["lfs", "install", "--local"]);
	fx.git(&["lfs", "track", "*.bin"]);
	fx.write_bytes("big.bin", b"original lfs content\n");
	fx.commit_all("lfs");
	let pointer = fx.git(&["cat-file", "-p", ":big.bin"]);
	assert!(pointer.contains("git-lfs"));
	fx.write_bytes("big.bin", b"modified lfs content\n");
	let r = fx.capture().await.record;
	let c = change(&r, "big.bin").expect("the modified LFS file travels");
	assert_eq!(
		fx.object(c.entry.as_ref().unwrap().content.unwrap().id),
		b"modified lfs content\n"
	);
	assert!(r.repo.lfs);
	assert!(!r.complete, "an LFS capture is never complete");
	assert!(r.warnings.contains(&Warning::LfsUnsupported));
	assert!(!r.warnings.contains(&Warning::GitLfsMissing));
}

#[tokio::test]
async fn lfs_without_git_lfs() {
	let mut fx = Fixture::new();
	fx.write(
		".gitattributes",
		"*.bin filter=lfs diff=lfs merge=lfs -text\n",
	);
	fx.write(
		"big.bin",
		"version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 3\n",
	);
	fx.commit_all("pointer without lfs");
	fx.git(&["push", "-q"]);
	fx.write("big.bin", "real bytes\n");
	let r = fx.capture().await.record;
	assert!(r.warnings.contains(&Warning::GitLfsMissing));
	assert!(!r.complete);
	assert_eq!(
		fx.object(
			change(&r, "big.bin")
				.unwrap()
				.entry
				.as_ref()
				.unwrap()
				.content
				.unwrap()
				.id
		),
		b"real bytes\n"
	);
}

#[tokio::test]
async fn huge_untracked_directory_is_dropped() {
	let mut fx = Fixture::new();
	let dir = fx.path("node_modules/pkg");
	std::fs::create_dir_all(&dir).unwrap();
	const FILES: usize = 300_000;
	for chunk in 0..(FILES / 1000) {
		let sub = dir.join(format!("d{chunk}"));
		std::fs::create_dir(&sub).unwrap();
		for i in 0..1000 {
			std::fs::write(sub.join(format!("f{i}.js")), b"").unwrap();
		}
	}
	fx.write("keep.txt", "keep\n");
	let started = std::time::Instant::now();
	let captured = fx.capture().await;
	let r = &captured.record;
	assert!(started.elapsed() < fx.opts.limits.git_timeout);
	let skip = skipped(r, "node_modules").unwrap();
	assert_eq!(skip.reason, SkipReason::DirTooManyFiles);
	assert_eq!(
		r.skipped
			.iter()
			.filter(|s| s.reason == SkipReason::DirTooManyFiles)
			.count(),
		1
	);
	assert!(change(r, "keep.txt").is_some());
	assert!(r
		.changes
		.iter()
		.all(|c| !c.path.lossy().starts_with("node_modules")));
	assert!(!r.complete);
}

#[tokio::test]
async fn untracked_count_cap_truncates_the_scan() {
	let mut fx = Fixture::new();
	for i in 0..50 {
		fx.write(&format!("f{i:02}.txt"), "x");
	}
	fx.opts.limits.max_untracked_files = 10;
	let r = fx.capture().await.record;
	assert!(r.warnings.contains(&Warning::UntrackedScanTruncated));
	assert!(!r.complete);
	assert!(r.changes.len() <= 10);
}

#[tokio::test]
async fn oversized_and_sparse_files() {
	let mut fx = Fixture::new();
	fx.opts.limits.max_file_bytes = 1024;
	fx.write_bytes("big.dat", &vec![7u8; 4096]);
	let sparse = std::fs::File::create(fx.path("sparse.dat")).unwrap();
	sparse.set_len(1000).unwrap();
	drop(sparse);
	let r = fx.capture().await.record;
	assert_eq!(
		skipped(&r, "big.dat").unwrap().reason,
		SkipReason::FileTooLarge
	);
	let s = change(&r, "sparse.dat").unwrap();
	assert_eq!(
		fx.object(s.entry.as_ref().unwrap().content.unwrap().id),
		vec![0u8; 1000]
	);
	assert!(!r.complete);
}

/// A repository where `main` and `topic` both change `c.txt`.
fn conflicting(fx: &Fixture) {
	fx.write("c.txt", "base\n");
	fx.commit_all("base");
	fx.git(&["push", "-q"]);
	fx.git(&["checkout", "-q", "-b", "topic"]);
	fx.write("c.txt", "topic\n");
	fx.commit_all("topic change");
	fx.git(&["checkout", "-q", "main"]);
	fx.write("c.txt", "main\n");
	fx.commit_all("main change");
}

fn files(r: &WorktreeSnapshot) -> Vec<String> {
	r.operation
		.as_ref()
		.unwrap()
		.files
		.iter()
		.map(|f| f.path.clone())
		.collect()
}

#[tokio::test]
async fn rebase_stopped_on_a_conflict() {
	let mut fx = Fixture::new();
	conflicting(&fx);
	fx.git(&["checkout", "-q", "topic"]);
	let orig = fx.git(&["rev-parse", "HEAD"]);
	let onto = fx.git(&["rev-parse", "main"]);
	assert!(!git_raw(&fx.work, &["rebase", "-q", "main"], &[])
		.status
		.success());
	let r = fx.capture().await.record;
	let op = r.operation.as_ref().unwrap();
	assert_eq!(op.kind, OperationKind::RebaseMerge);
	let names = files(&r);
	for want in [
		"rebase-merge/head-name",
		"rebase-merge/onto",
		"rebase-merge/orig-head",
	] {
		assert!(names.iter().any(|n| n == want), "{want} in {names:?}");
	}
	let stages: Vec<u8> = r
		.index
		.iter()
		.filter(|i| i.path.as_bytes() == b"c.txt")
		.map(|i| i.stage)
		.collect();
	assert_eq!(stages, vec![1, 2, 3]);
	assert!(r
		.index
		.iter()
		.filter(|i| i.stage > 0)
		.all(|i| i.blob.is_some()));
	let c = change(&r, "c.txt").unwrap();
	assert_eq!(c.origin, ChangeOrigin::Conflicted);
	let bytes = fx.object(c.entry.as_ref().unwrap().content.unwrap().id);
	assert!(String::from_utf8_lossy(&bytes).contains("<<<<<<<"));
	assert!(r
		.status
		.entries
		.iter()
		.any(|e| e.lossy().starts_with("u UU ")));

	let bundle = fx.object_file(r.unpushed.as_ref().unwrap().object.id, "rebase.bundle");
	let clone = fx.root().join("rebase-clone");
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			fx.remote.to_str().unwrap(),
			clone.to_str().unwrap(),
		],
	);
	git(&clone, &["bundle", "unbundle", bundle.to_str().unwrap()]);
	for oid in [&orig, &onto] {
		git(&clone, &["cat-file", "-e", &format!("{oid}^{{commit}}")]);
	}
	assert!(r
		.unpushed
		.as_ref()
		.unwrap()
		.refs
		.iter()
		.any(|b| b.name == "refs/heads/topic"));
}

#[tokio::test]
async fn merge_cherry_pick_revert_am_and_bisect_state() {
	let cases: [(&str, OperationKind, &str); 5] = [
		("merge", OperationKind::Merge, "MERGE_HEAD"),
		("cherry-pick", OperationKind::CherryPick, "CHERRY_PICK_HEAD"),
		("revert", OperationKind::Revert, "REVERT_HEAD"),
		("am", OperationKind::Am, "rebase-apply/applying"),
		("bisect", OperationKind::Bisect, "BISECT_LOG"),
	];
	for (what, kind, marker) in cases {
		let mut fx = Fixture::new();
		conflicting(&fx);
		let ok = match what {
			"merge" => git_raw(&fx.work, &["merge", "-q", "topic"], &[]),
			"cherry-pick" => git_raw(&fx.work, &["cherry-pick", "topic"], &[]),
			"revert" => {
				fx.write("c.txt", "later\n");
				fx.commit_all("later");
				git_raw(&fx.work, &["revert", "--no-edit", "HEAD~1"], &[])
			}
			"am" => {
				let patch = fx.root().join("p.patch");
				let text = fx.git(&["format-patch", "-1", "topic", "--stdout"]);
				std::fs::write(&patch, format!("{text}\n")).unwrap();
				git_raw(&fx.work, &["am", patch.to_str().unwrap()], &[])
			}
			_ => git_raw(&fx.work, &["bisect", "start", "HEAD", "HEAD~2"], &[]),
		};
		if what != "bisect" {
			assert!(!ok.status.success(), "{what} should stop");
		}
		let r = fx.capture().await.record;
		assert_eq!(r.operation.as_ref().map(|o| o.kind), Some(kind), "{what}");
		assert!(
			files(&r).iter().any(|f| f == marker),
			"{what}: {:?}",
			files(&r)
		);
	}
}

#[tokio::test]
async fn shallow_clone_is_never_silent() {
	let mut fx = Fixture::new();
	for i in 0..3 {
		fx.write("h.txt", &format!("{i}\n"));
		fx.commit_all("more");
	}
	fx.git(&["push", "-q"]);
	let shallow = fx.root().join("shallow");
	git(
		&fx.root(),
		&[
			"clone",
			"-q",
			"--depth",
			"1",
			&format!("file://{}", fx.remote.display()),
			shallow.to_str().unwrap(),
		],
	);
	fx.entry.root = shallow.clone();
	fx.work = shallow.clone();
	fx.write("h.txt", "local\n");
	fx.commit_all("local on shallow");
	let r = fx.capture().await.record;
	assert!(r.repo.shallow);
	assert!(r.warnings.contains(&Warning::ShallowRepo));
	assert!(r.unpushed.is_some() || !r.complete);
}

#[tokio::test]
async fn sparse_checkout_paths_are_not_deletions() {
	let mut fx = Fixture::new();
	fx.write("keep/a.txt", "a\n");
	fx.write("drop/b.txt", "b\n");
	fx.commit_all("dirs");
	fx.git(&["push", "-q"]);
	fx.git(&["sparse-checkout", "set", "keep"]);
	assert!(!fx.path("drop/b.txt").exists());
	let r = fx.capture().await.record;
	assert!(
		r.changes.iter().all(|c| c.origin != ChangeOrigin::Deleted),
		"{:?}",
		r.changes
	);
	assert!(r.repo.sparse);
	assert!(!r.complete, "a sparse capture is never complete");
}

#[tokio::test]
async fn index_lock_is_left_alone() {
	let mut fx = Fixture::new();
	let lock = git_dirs(&fx.work)[0].join("index.lock");
	std::fs::write(&lock, b"").unwrap();
	fx.write("README.md", "edit\n");
	let r = fx.capture().await.record;
	assert!(r.warnings.contains(&Warning::IndexLockPresent));
	assert!(lock.exists());
	assert!(change(&r, "README.md").is_some());
}

#[tokio::test]
async fn odd_names_round_trip() {
	use std::os::unix::ffi::OsStrExt;
	let mut fx = Fixture::new();
	let mut names: Vec<Vec<u8>> = vec![
		b"with space.txt".to_vec(),
		b"new\nline.txt".to_vec(),
		b"-leading-dash.txt".to_vec(),
	];
	// macOS APFS rejects raw non-UTF-8 byte filenames in the kernel (EILSEQ).
	if cfg!(not(target_os = "macos")) {
		names.push(vec![b'b', b'a', b'd', 0xff, b'.', b't']);
	}
	for name in &names {
		std::fs::write(fx.work.join(std::ffi::OsStr::from_bytes(name)), name).unwrap();
	}
	let r = fx.capture().await.record;
	for name in &names {
		let c = r
			.changes
			.iter()
			.find(|c| c.path.as_bytes() == name.as_slice())
			.unwrap_or_else(|| panic!("{:?} missing", String::from_utf8_lossy(name)));
		assert_eq!(
			&fx.object(c.entry.as_ref().unwrap().content.unwrap().id),
			name
		);
	}
	let json = r.to_json();
	assert_eq!(WorktreeSnapshot::from_json(&json).unwrap(), r);
}

#[tokio::test]
async fn file_rewritten_during_capture_never_stores_a_wrong_hash() {
	let mut fx = Fixture::new();
	let path = fx.path("busy.txt");
	std::fs::write(&path, vec![b'a'; 1 << 20]).unwrap();
	let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
	let writer = {
		let stop = stop.clone();
		let path = path.clone();
		std::thread::spawn(move || {
			let mut i = 0u8;
			while !stop.load(std::sync::atomic::Ordering::SeqCst) {
				i = i.wrapping_add(1);
				let _ = std::fs::write(&path, vec![i; 1 << 20]);
			}
		})
	};
	for _ in 0..3 {
		let r = fx.capture().await.record;
		if let Some(c) = change(&r, "busy.txt") {
			let entry = c.entry.as_ref().unwrap();
			let bytes = fx.object(entry.content.unwrap().id);
			assert_eq!(
				blake(&bytes),
				entry.hash,
				"stored bytes must match their hash"
			);
			assert_eq!(bytes.len() as u64, entry.size);
		} else {
			assert!(skipped(&r, "busy.txt").is_some());
		}
	}
	stop.store(true, std::sync::atomic::Ordering::SeqCst);
	writer.join().unwrap();
}

#[tokio::test]
async fn special_and_unreadable_files() {
	let mut fx = Fixture::new();
	let fifo = fx.path("pipe");
	assert!(std::process::Command::new("mkfifo")
		.arg(&fifo)
		.status()
		.unwrap()
		.success());
	let _socket = std::os::unix::net::UnixListener::bind(fx.path("sock")).unwrap();
	fx.write("locked.txt", "secret\n");
	std::fs::set_permissions(
		fx.path("locked.txt"),
		std::fs::Permissions::from_mode(0o000),
	)
	.unwrap();
	let readable = std::fs::File::open(fx.path("locked.txt")).is_ok();
	let r = fx.capture().await.record;
	std::fs::set_permissions(
		fx.path("locked.txt"),
		std::fs::Permissions::from_mode(0o644),
	)
	.unwrap();
	for special in ["pipe", "sock"] {
		if let Some(s) = skipped(&r, special) {
			assert_eq!(s.reason, SkipReason::SpecialFile);
		}
		assert!(change(&r, special).is_none());
	}
	if !readable {
		assert_eq!(
			skipped(&r, "locked.txt").unwrap().reason,
			SkipReason::Unreadable
		);
	}
}

#[tokio::test]
async fn root_must_be_a_worktree_top_level() {
	let mut fx = Fixture::new();
	fx.entry.root = fx.path("src");
	assert_eq!(
		fx.try_capture().await.unwrap_err(),
		CaptureError::RootNotToplevel
	);
	let plain = fx.root().join("plain");
	std::fs::create_dir_all(&plain).unwrap();
	fx.entry.root = plain;
	assert_eq!(
		fx.try_capture().await.unwrap_err(),
		CaptureError::NotAGitWorktree
	);
}

#[tokio::test]
async fn remote_credentials_are_removed() {
	let mut fx = Fixture::new();
	fx.git(&[
		"remote",
		"add",
		"creds",
		"https://user:token@example.com/x.git",
	]);
	let r = fx.capture().await.record;
	let remote = r.repo.remotes.iter().find(|r| r.name == "creds").unwrap();
	assert_eq!(remote.url, "https://example.com/x.git");
	assert!(!String::from_utf8_lossy(&r.to_json()).contains("token"));
}

#[tokio::test]
async fn read_only_git_directory() {
	let mut fx = Fixture::new();
	fx.write("README.md", "edit\n");
	fx.git(&["stash", "push", "-q"]);
	fx.write("src/lib.rs", "edit\n");
	fx.write("c.txt", "commit\n");
	fx.commit_all("local");
	fx.write("README.md", "edit again\n");
	let git_dir = git_dirs(&fx.work)[0].clone();
	let chmod = |mode: &str| {
		assert!(std::process::Command::new("chmod")
			.args(["-R", mode, git_dir.to_str().unwrap()])
			.status()
			.unwrap()
			.success())
	};
	chmod("a-w");
	let result = fx.try_capture().await;
	chmod("u+w");
	let r = result
		.expect("capture succeeds with a read-only git directory")
		.record;
	assert!(r.unpushed.is_some() && r.stash_pack.is_some());
}

#[tokio::test]
async fn hostile_repository_config_runs_nothing() {
	let mut fx = Fixture::new();
	let marker = fx.root().join("pwned");
	let touch = format!("sh -c 'touch {}; cat'", marker.display());
	fx.write(".gitattributes", "* filter=evil diff=evil\n");
	fx.commit_all("attrs");
	fx.git(&["push", "-q"]);
	for (k, v) in [
		("filter.evil.clean", touch.as_str()),
		("filter.evil.smudge", touch.as_str()),
		("filter.evil.process", touch.as_str()),
		("filter.evil.required", "true"),
		("diff.evil.textconv", touch.as_str()),
		("diff.external", touch.as_str()),
		("core.fsmonitor", touch.as_str()),
		("core.pager", touch.as_str()),
		("core.hooksPath", fx.root().join("hooks").to_str().unwrap()),
	] {
		fx.git(&["config", k, v]);
	}
	let hooks = fx.root().join("hooks");
	std::fs::create_dir_all(&hooks).unwrap();
	for hook in [
		"post-index-change",
		"reference-transaction",
		"post-checkout",
	] {
		let path = hooks.join(hook);
		std::fs::write(&path, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
		std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
	}
	std::thread::sleep(std::time::Duration::from_millis(1100));
	fx.write("README.md", "trigger a content comparison\n");
	fx.write("src/lib.rs", "staged\n");
	fx.git(&[
		"-c",
		"filter.evil.clean=",
		"-c",
		"filter.evil.process=",
		"-c",
		"filter.evil.required=false",
		"-c",
		"core.fsmonitor=false",
		"-c",
		"core.hooksPath=/dev/null",
		"add",
		"src/lib.rs",
	]);
	fx.write("src/lib.rs", "working\n");
	let _ = std::fs::remove_file(&marker);
	let r = fx.capture().await.record;
	assert!(
		!marker.exists(),
		"capture ran a program named by repository config"
	);
	assert!(change(&r, "README.md").is_some());
}

#[tokio::test]
async fn unencrypted_store_is_refused_before_reading() {
	let fx = Fixture::new();
	let store = MemStore::unencrypted();
	let ctx = sd_core::ops::worktree_snapshot::capture::CaptureContext {
		seq: 1,
		epoch: 0,
		holder: "d".into(),
		trigger: Trigger::Manual,
		actor: None,
	};
	let mut prior = Default::default();
	let mut entry = fx.entry.clone();
	entry.root = fx.root().join("does-not-exist");
	assert_eq!(
		capture(&entry, &fx.opts, &ctx, &mut prior, &store)
			.await
			.unwrap_err(),
		CaptureError::NotEncrypted
	);
}

#[tokio::test]
async fn capture_through_an_encrypting_store_leaks_no_plaintext() {
	let fx = Fixture::new();
	fx.write(
		"canary.txt",
		std::str::from_utf8(store_conformance::CANARY).unwrap(),
	);
	let backend = fx.root().join("backend");
	let store = FsStore::new(&backend);
	let ctx = sd_core::ops::worktree_snapshot::capture::CaptureContext {
		seq: 1,
		epoch: 0,
		holder: "d".into(),
		trigger: Trigger::Manual,
		actor: None,
	};
	let mut prior = Default::default();
	let outcome = snapshot_once(&fx.entry, &fx.opts, &ctx, &mut prior, &store)
		.await
		.unwrap();
	let CommitOutcome::Committed(head) = outcome else {
		panic!("expected a commit");
	};
	let record_bytes =
		sd_core::ops::worktree_snapshot::capture::read_object(&store, fx.entry.id, head.record)
			.await
			.unwrap();
	let record = WorktreeSnapshot::from_json(&record_bytes).unwrap();
	assert!(change(&record, "canary.txt").is_some());
	let mut stack = vec![backend];
	while let Some(dir) = stack.pop() {
		for e in std::fs::read_dir(dir).unwrap().flatten() {
			if e.file_type().unwrap().is_dir() {
				stack.push(e.path());
			} else {
				let bytes = std::fs::read(e.path()).unwrap();
				assert!(!bytes
					.windows(store_conformance::CANARY.len())
					.any(|w| w == store_conformance::CANARY));
				assert!(!bytes.windows(9).any(|w| w == b"canary.tx"));
			}
		}
	}
	assert_eq!(
		store
			.read_head(sd_core::ops::worktree_snapshot::store::EntryKey(
				fx.entry.id
			))
			.await
			.unwrap(),
		Some(head)
	);
}

#[tokio::test]
async fn heads_follow_the_authority_rules_through_capture() {
	let mut fx = Fixture::new();
	fx.write("a.txt", "a\n");
	let (_, first) = fx.snapshot().await;
	assert!(matches!(first, CommitOutcome::Committed(_)));
	fx.write("a.txt", "b\n");
	let captured = fx.capture().await;
	let head = fx
		.store
		.read_head(sd_core::ops::worktree_snapshot::store::EntryKey(
			fx.entry.id,
		))
		.await
		.unwrap()
		.unwrap();
	let mut other = fx.context();
	other.holder = "device-b".into();
	let result = sd_core::ops::worktree_snapshot::capture::commit(
		&captured,
		sd_core::ops::worktree_snapshot::store::HeadExpect::Version(head.version),
		&other,
		&mut fx.prior,
		&fx.store,
	)
	.await;
	assert!(matches!(
		result,
		Err(CaptureError::Store(
			sd_core::ops::worktree_snapshot::store::StoreError::NotHolder { .. }
		))
	));
}

#[tokio::test]
async fn staged_secret_bytes_never_upload_without_carry() {
	let mut fx = Fixture::new();
	fx.write(".env", "A=1\n");
	fx.commit_all("env");
	fx.git(&["push", "-q"]);
	fx.write(".env", "STAGED_SECRET=1\n");
	fx.git(&["add", ".env"]);
	fx.write(".env", "WORKING_SECRET=1\n");
	let captured = fx.capture().await;
	let r = &captured.record;
	let staged = r
		.index
		.iter()
		.find(|i| i.path.as_bytes() == b".env")
		.unwrap();
	assert!(staged.blob.is_none());
	assert!(!r.complete);
	for id in &captured.referenced {
		let bytes = fx.object(*id);
		assert!(!bytes.windows(6).any(|w| w == b"SECRET") || *id == captured.record_id);
	}
	assert!(!String::from_utf8_lossy(&fx.object(captured.record_id)).contains("STAGED_SECRET"));
}

#[tokio::test]
async fn rewrite_that_restores_the_mtime_is_still_seen() {
	let mut fx = Fixture::new();
	let path = fx.path("same-size.txt");
	std::fs::write(&path, "aaaa\n").unwrap();
	let set_old = || {
		assert!(std::process::Command::new("touch")
			.args(["-m", "-t", "202001010000.00", path.to_str().unwrap()])
			.status()
			.unwrap()
			.success())
	};
	set_old();
	let (first, _) = fx.snapshot().await;
	std::thread::sleep(std::time::Duration::from_millis(20));
	std::fs::write(&path, "bbbb\n").unwrap();
	set_old();
	let (second, outcome) = fx.snapshot().await;
	assert!(matches!(outcome, CommitOutcome::Committed(_)));
	assert_ne!(first.record.digest, second.record.digest);
	let c = change(&second.record, "same-size.txt").unwrap();
	assert_eq!(
		fx.object(c.entry.as_ref().unwrap().content.unwrap().id),
		b"bbbb\n"
	);
}

#[tokio::test]
async fn an_epoch_advance_commits_even_when_nothing_changed() {
	let mut fx = Fixture::new();
	fx.write("a.txt", "a\n");
	let (_, first) = fx.snapshot().await;
	let CommitOutcome::Committed(first) = first else {
		panic!("expected a commit");
	};
	let mut ctx = fx.context();
	ctx.epoch = first.epoch + 1;
	ctx.holder = "device-b".into();
	let outcome = snapshot_once(&fx.entry, &fx.opts, &ctx, &mut fx.prior, &fx.store)
		.await
		.unwrap();
	let CommitOutcome::Committed(claimed) = outcome else {
		panic!("an epoch advance must reach the store");
	};
	assert_eq!(
		(claimed.epoch, claimed.holder.as_str()),
		(first.epoch + 1, "device-b")
	);
	let again = snapshot_once(&fx.entry, &fx.opts, &ctx, &mut fx.prior, &fx.store)
		.await
		.unwrap();
	assert_eq!(again, CommitOutcome::Unchanged);
}

#[tokio::test]
async fn a_cold_prior_keeps_the_history_chain() {
	let mut fx = Fixture::new();
	fx.write("a.txt", "a\n");
	let ctx = fx.context();
	let CommitOutcome::Committed(first) = snapshot_once(
		&fx.entry,
		&fx.opts,
		&ctx,
		&mut Default::default(),
		&fx.store,
	)
	.await
	.unwrap() else {
		panic!("expected a commit");
	};
	let ctx = fx.context();
	let unchanged = snapshot_once(
		&fx.entry,
		&fx.opts,
		&ctx,
		&mut Default::default(),
		&fx.store,
	)
	.await
	.unwrap();
	assert_eq!(
		unchanged,
		CommitOutcome::Unchanged,
		"a restart alone commits nothing"
	);
	fx.write("a.txt", "b\n");
	let ctx = fx.context();
	let CommitOutcome::Committed(second) = snapshot_once(
		&fx.entry,
		&fx.opts,
		&ctx,
		&mut Default::default(),
		&fx.store,
	)
	.await
	.unwrap() else {
		panic!("expected a commit");
	};
	let record = WorktreeSnapshot::from_json(&fx.object(second.record)).unwrap();
	assert_eq!(record.parent, Some(first.record));
}

#[tokio::test]
async fn spooled_objects_count_against_the_total_budget() {
	let mut fx = Fixture::new();
	let mut noise = vec![0u8; 64 * 1024];
	blake3::Hasher::new()
		.update(b"seed")
		.finalize_xof()
		.fill(&mut noise);
	fx.write_bytes("README.md", &noise);
	fx.git(&["stash", "push", "-q"]);
	fx.opts.limits.max_total_bytes = 1024;
	let r = fx.capture().await.record;
	assert!(r.stash_pack.is_none());
	assert_eq!(r.stashes.len(), 1);
	assert_eq!(
		skipped(&r, "refs/stash").unwrap().reason,
		SkipReason::UntrackedBudget
	);
	assert!(!r.complete);
}
