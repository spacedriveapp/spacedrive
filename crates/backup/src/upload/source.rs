//! The space as the upload sees it.
//!
//! The engine does not depend on the daemon, so the daemon hands it a
//! [`SpaceSource`]: the files under the space root, the space's change log
//! and its authority epoch.
//!
//! The upload reads live files only, never local versions. A root holds one
//! version per path, so a captured intermediate version would be reachable
//! from no root; and a version that retention pruned can never be missed.
//! [`FsSource`] is a plain directory with no log, for tests and for any host
//! without one.

use std::{
	fs,
	io::{self, Read},
	path::{Path, PathBuf},
	time::UNIX_EPOCH,
};

use async_trait::async_trait;

use crate::error::{BackupError, Result};

/// The reserved top-level drive directory for worktree snapshots. The live
/// space never writes it and the upload never walks into it.
pub const WORKTREE_DIR: &str = ".sd-worktrees";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatKind {
	File,
	Dir,
	Symlink(String),
}

/// One path under the space root, `/`-separated and relative to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStat {
	pub path: String,
	pub kind: StatKind,
	pub size: u64,
	/// Nanoseconds since the Unix epoch.
	pub mtime_ns: i64,
	pub mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOp {
	Create,
	Mkdir,
	Modify,
	Move,
	Delete,
}

/// One entry of the space's change log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
	pub seq: i64,
	pub op: ChangeOp,
	pub path: String,
	pub to_path: Option<String>,
	pub authority_epoch: u64,
}

/// The oldest and newest sequence numbers the log still keeps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogBounds {
	pub oldest: Option<i64>,
	pub newest: Option<i64>,
}

#[async_trait]
pub trait SpaceSource: Send + Sync {
	/// The space's authority epoch as this device holds it.
	async fn authority_epoch(&self) -> Result<u64>;

	/// Every file, directory and symlink in the space, minus excluded paths.
	async fn walk(&self) -> Result<Vec<FileStat>>;

	/// One path, or `None` when it does not exist or is excluded.
	async fn stat(&self, path: &str) -> Result<Option<FileStat>>;

	/// Opens a file for a blocking read. Called from a blocking task.
	fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>>;

	/// Changes after `since`, oldest first, at most `limit`.
	async fn changes(&self, since: i64, limit: u32) -> Result<Vec<Change>>;

	/// What the change log still keeps. A source with no log answers
	/// `None` for both, which makes every run a reconcile.
	async fn log_bounds(&self) -> Result<LogBounds>;
}

/// Whether the upload skips a path: the reserved worktree directory and
/// anything matching an exclude pattern. Patterns are matched against each
/// path component: `name` exactly, `*suffix` or `prefix*`.
pub fn excluded(path: &str, patterns: &[String]) -> bool {
	let mut parts = path.split('/');
	if parts.next() == Some(WORKTREE_DIR) {
		return true;
	}
	path.split('/').any(|part| {
		patterns.iter().any(|p| {
			if let Some(suffix) = p.strip_prefix('*') {
				part.ends_with(suffix)
			} else if let Some(prefix) = p.strip_suffix('*') {
				part.starts_with(prefix)
			} else {
				part == p
			}
		})
	})
}

/// The device-local default excludes: OS litter and editor scratch files.
pub fn default_excludes() -> Vec<String> {
	[
		".DS_Store",
		"Thumbs.db",
		"desktop.ini",
		"*.swp",
		"*~",
		".~lock.*",
	]
	.into_iter()
	.map(String::from)
	.collect()
}

/// A plain directory, with no change log and no versions.
pub struct FsSource {
	pub root: PathBuf,
	pub excludes: Vec<String>,
	pub authority_epoch: u64,
}

impl FsSource {
	pub fn new(root: impl Into<PathBuf>) -> Self {
		Self {
			root: root.into(),
			excludes: default_excludes(),
			authority_epoch: 0,
		}
	}
}

/// Stats `full` without following a final symlink, off the async runtime.
/// A missing path or a special file comes back as `None`.
pub async fn stat_async(full: PathBuf, rel: String) -> Result<Option<FileStat>> {
	match tokio::task::spawn_blocking(move || stat_path(&full, rel))
		.await
		.map_err(|e| BackupError::Source(e.to_string()))?
	{
		Ok(stat) => Ok(stat),
		Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
		Err(e) => Err(e.into()),
	}
}

/// Stats `full` without following a final symlink. FIFOs, sockets and
/// devices are not backed up, so they come back as `None` before anything
/// tries to open them.
pub fn stat_path(full: &Path, rel: String) -> io::Result<Option<FileStat>> {
	let meta = fs::symlink_metadata(full)?;
	let file_type = meta.file_type();
	if !(file_type.is_file() || file_type.is_dir() || file_type.is_symlink()) {
		return Ok(None);
	}
	let mtime_ns = meta
		.modified()
		.ok()
		.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
		.map_or(0, |d| d.as_nanos() as i64);
	let kind = if meta.file_type().is_symlink() {
		StatKind::Symlink(fs::read_link(full)?.to_string_lossy().replace('\\', "/"))
	} else if meta.is_dir() {
		StatKind::Dir
	} else {
		StatKind::File
	};
	#[cfg(unix)]
	let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777;
	#[cfg(not(unix))]
	let mode = if meta.permissions().readonly() {
		0o444
	} else {
		0o644
	};
	Ok(Some(FileStat {
		path: rel,
		size: if kind == StatKind::File {
			meta.len()
		} else {
			0
		},
		kind,
		mtime_ns,
		mode,
	}))
}

/// Walks `root` without following symlinks, skipping excluded paths.
pub fn walk_dir(root: &Path, excludes: &[String]) -> io::Result<Vec<FileStat>> {
	let mut out = Vec::new();
	let mut stack = vec![(root.to_path_buf(), String::new())];
	while let Some((dir, rel)) = stack.pop() {
		for entry in fs::read_dir(&dir)? {
			let entry = entry?;
			let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
				continue;
			};
			let child = if rel.is_empty() {
				name
			} else {
				format!("{rel}/{name}")
			};
			if excluded(&child, excludes) {
				continue;
			}
			let stat = match stat_path(&entry.path(), child.clone()) {
				Ok(Some(stat)) => stat,
				Ok(None) => continue,
				Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
				Err(e) => return Err(e),
			};
			if stat.kind == StatKind::Dir {
				stack.push((entry.path(), child));
			}
			out.push(stat);
		}
	}
	Ok(out)
}

#[async_trait]
impl SpaceSource for FsSource {
	async fn authority_epoch(&self) -> Result<u64> {
		Ok(self.authority_epoch)
	}

	async fn walk(&self) -> Result<Vec<FileStat>> {
		let root = self.root.clone();
		let excludes = self.excludes.clone();
		tokio::task::spawn_blocking(move || walk_dir(&root, &excludes))
			.await
			.map_err(|e| BackupError::Source(e.to_string()))?
			.map_err(Into::into)
	}

	async fn stat(&self, path: &str) -> Result<Option<FileStat>> {
		if excluded(path, &self.excludes) {
			return Ok(None);
		}
		stat_async(self.root.join(path), path.to_owned()).await
	}

	fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
		Ok(Box::new(fs::File::open(self.root.join(path))?))
	}

	async fn changes(&self, _since: i64, _limit: u32) -> Result<Vec<Change>> {
		Ok(Vec::new())
	}

	async fn log_bounds(&self) -> Result<LogBounds> {
		Ok(LogBounds::default())
	}
}
