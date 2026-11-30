//! Real git repositories for the worktree snapshot acceptance suite.
//!
//! Fixtures run the system `git` with write access to build repositories in
//! temporary directories, with a fixed identity and dates so object names are
//! stable. Every test shares one global git config, which sets a global
//! excludes file, so the capture under test sees the same config the fixture
//! wrote with.

#![allow(dead_code)]

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
	process::Command,
	sync::OnceLock,
};

use sd_core::ops::worktree_snapshot::{
	capture::{
		capture, commit, CaptureContext, CaptureError, CaptureOptions, Captured, CommitOutcome,
		PriorState, WorktreeEntry,
	},
	record::{ObjectId, Trigger, WorktreeSnapshot},
	store::{EntryKey, HeadExpect, SnapshotStore},
	store_mem::MemStore,
};
use tempfile::TempDir;
use uuid::Uuid;

/// The shared global git config and excludes file.
pub fn global() -> &'static Path {
	static GLOBAL: OnceLock<PathBuf> = OnceLock::new();
	GLOBAL.get_or_init(|| {
		let dir = std::env::temp_dir().join(format!("sd-wt-global-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let excludes = dir.join("ignore");
		std::fs::write(&excludes, "global-ignored.txt\n").unwrap();
		let config = dir.join("gitconfig");
		std::fs::write(
			&config,
			format!(
				"[user]\n\tname = Fixture\n\temail = fixture@example.com\n\
				 [init]\n\tdefaultBranch = main\n\
				 [core]\n\texcludesFile = {}\n\
				 [protocol \"file\"]\n\tallow = always\n\
				 [advice]\n\tdetachedHead = false\n",
				excludes.display()
			),
		)
		.unwrap();
		// Set before any git runs, to the same value from every test, so the
		// capture under test and the fixtures read one config.
		std::env::set_var("GIT_CONFIG_GLOBAL", &config);
		std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
		dir
	})
}

/// Runs a fixture git command, panicking on failure.
pub fn git(dir: &Path, args: &[&str]) -> String {
	let out = git_raw(dir, args, &[]);
	assert!(
		out.status.success(),
		"git {args:?} in {} failed: {}",
		dir.display(),
		String::from_utf8_lossy(&out.stderr)
	);
	String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn git_raw(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
	global();
	let mut command = Command::new("git");
	command
		.current_dir(dir)
		.args(args)
		.env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
		.env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
		.env("GIT_EDITOR", "true")
		.env("GIT_SEQUENCE_EDITOR", "true")
		.env("GIT_TERMINAL_PROMPT", "0");
	for (k, v) in env {
		command.env(k, v);
	}
	command.output().expect("git runs")
}

pub struct Fixture {
	pub dir: TempDir,
	pub remote: PathBuf,
	pub work: PathBuf,
	pub spool: PathBuf,
	pub entry: WorktreeEntry,
	pub store: MemStore,
	pub prior: PriorState,
	pub opts: CaptureOptions,
	seq: u64,
}

impl Fixture {
	/// A bare remote and a clone of it with two pushed files on `main`.
	pub fn new() -> Self {
		let fixture = Self::empty();
		git(fixture.dir.path(), &["init", "-q", "--bare", "remote.git"]);
		git(
			fixture.dir.path(),
			&["clone", "-q", fixture.remote.to_str().unwrap(), "work"],
		);
		fixture.write("README.md", "hello\n");
		fixture.write("src/lib.rs", "pub fn a() {}\n");
		fixture.commit_all("initial");
		fixture.git(&["push", "-q", "origin", "main"]);
		fixture.git(&["remote", "set-head", "origin", "main"]);
		fixture
	}

	/// A repository with no remote at all.
	pub fn local_only() -> Self {
		let fixture = Self::empty();
		std::fs::create_dir_all(&fixture.work).unwrap();
		fixture.git(&["init", "-q"]);
		fixture
	}

	fn empty() -> Self {
		global();
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path().canonicalize().unwrap();
		let work = root.join("work");
		let spool = root.join("spool");
		Self {
			remote: root.join("remote.git"),
			entry: WorktreeEntry {
				id: Uuid::new_v4(),
				root: work.clone(),
			},
			opts: CaptureOptions::new(&spool),
			work,
			spool,
			dir,
			store: MemStore::new(),
			prior: PriorState::default(),
			seq: 0,
		}
	}

	pub fn root(&self) -> PathBuf {
		self.dir.path().canonicalize().unwrap()
	}

	pub fn git(&self, args: &[&str]) -> String {
		git(&self.work, args)
	}

	pub fn path(&self, rel: &str) -> PathBuf {
		self.work.join(rel)
	}

	pub fn write(&self, rel: &str, content: &str) {
		self.write_bytes(rel, content.as_bytes());
	}

	pub fn write_bytes(&self, rel: &str, content: &[u8]) {
		let path = self.path(rel);
		std::fs::create_dir_all(path.parent().unwrap()).unwrap();
		std::fs::write(path, content).unwrap();
	}

	pub fn commit_all(&self, message: &str) -> String {
		self.git(&["add", "-A"]);
		self.git(&["commit", "-q", "--allow-empty", "-m", message]);
		self.git(&["rev-parse", "HEAD"])
	}

	pub fn context(&mut self) -> CaptureContext {
		self.seq += 1;
		CaptureContext {
			seq: self.seq,
			epoch: 0,
			holder: "device-a".into(),
			trigger: Trigger::Manual,
			actor: Some("test".into()),
		}
	}

	/// Captures, checking that nothing under any git directory changed.
	pub async fn try_capture(&mut self) -> Result<Captured, CaptureError> {
		let dirs = git_dirs(&self.work);
		let before: Vec<_> = dirs.iter().map(|d| tree_fingerprint(d)).collect();
		let ctx = self.context();
		let result = capture(&self.entry, &self.opts, &ctx, &mut self.prior, &self.store).await;
		let after: Vec<_> = dirs.iter().map(|d| tree_fingerprint(d)).collect();
		for ((dir, b), a) in dirs.iter().zip(&before).zip(&after) {
			assert_eq!(b, a, "capture changed the git directory {}", dir.display());
		}
		result
	}

	pub async fn capture(&mut self) -> Captured {
		self.try_capture().await.expect("capture succeeds")
	}

	/// Captures and commits, returning the record.
	pub async fn snapshot(&mut self) -> (Captured, CommitOutcome) {
		let captured = self.capture().await;
		let expect = match self.store.read_head(EntryKey(self.entry.id)).await.unwrap() {
			Some(head) => HeadExpect::Version(head.version),
			None => HeadExpect::Absent,
		};
		let ctx = self.context();
		let outcome = commit(&captured, expect, &ctx, &mut self.prior, &self.store)
			.await
			.expect("commit succeeds");
		(captured, outcome)
	}

	pub fn object(&self, id: ObjectId) -> Vec<u8> {
		self.store
			.bytes(EntryKey(self.entry.id), id)
			.expect("the object is stored")
	}

	/// Writes an object to a file outside the worktree and returns its path.
	pub fn object_file(&self, id: ObjectId, name: &str) -> PathBuf {
		let path = self.root().join(name);
		std::fs::write(&path, self.object(id)).unwrap();
		path
	}
}

/// The per-worktree and common git directories of a worktree.
pub fn git_dirs(work: &Path) -> Vec<PathBuf> {
	let out = git_raw(
		work,
		&["rev-parse", "--absolute-git-dir", "--git-common-dir"],
		&[],
	);
	if !out.status.success() {
		return Vec::new();
	}
	let text = String::from_utf8_lossy(&out.stdout).into_owned();
	let mut dirs: Vec<PathBuf> = text
		.lines()
		.map(|l| {
			let p = Path::new(l);
			let p = if p.is_absolute() {
				p.to_path_buf()
			} else {
				work.join(p)
			};
			p.canonicalize().unwrap_or(p)
		})
		.collect();
	dirs.sort();
	dirs.dedup();
	dirs
}

/// Path, size, mtime in nanoseconds and content hash of everything under a
/// directory.
pub fn tree_fingerprint(dir: &Path) -> BTreeMap<PathBuf, (u64, i128, [u8; 32])> {
	let mut out = BTreeMap::new();
	walk(dir, dir, &mut out);
	out
}

fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, i128, [u8; 32])>) {
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		let Ok(meta) = std::fs::symlink_metadata(&path) else {
			continue;
		};
		let mtime = {
			use std::os::unix::fs::MetadataExt;
			meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128
		};
		let rel = path.strip_prefix(root).unwrap().to_path_buf();
		if meta.is_dir() {
			out.insert(rel, (0, mtime, [0; 32]));
			walk(root, &path, out);
		} else {
			let hash = std::fs::read(&path)
				.map(|b| *blake3::hash(&b).as_bytes())
				.unwrap_or([0; 32]);
			out.insert(rel, (meta.len(), mtime, hash));
		}
	}
}

pub fn change<'a>(
	record: &'a WorktreeSnapshot,
	path: &str,
) -> Option<&'a sd_core::ops::worktree_snapshot::record::FileChange> {
	record
		.changes
		.iter()
		.find(|c| c.path.as_bytes() == path.as_bytes())
}

pub fn skipped<'a>(
	record: &'a WorktreeSnapshot,
	path: &str,
) -> Option<&'a sd_core::ops::worktree_snapshot::record::Skipped> {
	record
		.skipped
		.iter()
		.find(|s| s.path.as_bytes() == path.as_bytes())
}
