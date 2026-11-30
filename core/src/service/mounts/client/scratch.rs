//! # Scratch directories
//!
//! A writable mount can keep chosen directories on this machine alone, the
//! way a build's `target/` or a package manager's `node_modules/` wants: a
//! build writes thousands of files there, and sending each to the node as a
//! journaled, versioned write would make it crawl. A scratch directory is a
//! plain directory under the mount's cache, read and written directly. The
//! node never sees it: nothing in it is journaled, versioned, backed up or
//! undoable, and it lists beside what the node has.
//!
//! A scratch directory never hides tracked files. The mount refuses one the
//! node already has, and once the mount sees the node gain a path at or under
//! one, that directory stops being scratch for the rest of the mount: the
//! node's files show and writes go to the node. What was in the local
//! directory stays on disk under the cache. Protected names are refused
//! inside a scratch directory too, so it is no way around the rules for
//! `.env` or `AGENTS.md`.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::warn;

use crate::ops::grants::protect::Protection;
use crate::service::mounts::provider::{ByteTarget, LocalProvider};
use crate::service::mounts::vfs::{plain, DirEntry, MountError, NodeAttr, NodeKind, OpenedFile};

/// The directories a mount keeps local, and where their bytes live.
pub(super) struct Scratch {
	/// Mount-relative directories.
	roots: Vec<PathBuf>,
	/// Holds each root at its mount-relative path.
	dir: PathBuf,
	/// Roots the node turned out to have, which are no longer scratch.
	tracked: Mutex<HashSet<PathBuf>>,
	/// Local files open for writing, counted per handle. A handle keeps
	/// writing to the file it opened even after its root stops being scratch.
	open: Mutex<HashMap<PathBuf, usize>>,
}

impl Scratch {
	/// Check each root is a plain relative path that no protected name
	/// covers, and make its local directory.
	pub(super) async fn new(roots: &[PathBuf], dir: PathBuf) -> Result<Self, MountError> {
		let mut checked = Vec::with_capacity(roots.len());
		for root in roots {
			let plain_path = !root.as_os_str().is_empty()
				&& root.components().all(|component| match component {
					std::path::Component::Normal(name) => plain(name),
					_ => false,
				});
			if !plain_path {
				return Err(MountError::Denied(format!(
					"{} is not a directory inside the mount",
					root.display()
				)));
			}
			protected(root)?;
			checked.push(root.clone());
		}
		let made = dir.clone();
		let local: Vec<PathBuf> = checked.iter().map(|root| made.join(root)).collect();
		tokio::task::spawn_blocking(move || {
			for path in local {
				std::fs::create_dir_all(path)?;
			}
			Ok::<_, std::io::Error>(())
		})
		.await
		.map_err(|err| MountError::Unavailable(err.to_string()))?
		.map_err(io)?;
		Ok(Self {
			roots: checked,
			dir,
			tracked: Mutex::default(),
			open: Mutex::default(),
		})
	}

	fn active(&self) -> impl Iterator<Item = &PathBuf> {
		let tracked = self
			.tracked
			.lock()
			.map(|tracked| tracked.clone())
			.unwrap_or_default();
		self.roots
			.iter()
			.filter(move |root| !tracked.contains(*root))
	}

	/// The scratch root at or above `path`, while it is still scratch.
	pub(super) fn root_of(&self, path: &Path) -> Option<PathBuf> {
		self.active().find(|root| path.starts_with(root)).cloned()
	}

	/// Stop treating `root` as scratch, because the node has a path there.
	/// Answers whether this call changed anything.
	pub(super) fn track(&self, root: &Path) -> bool {
		let newly = self
			.tracked
			.lock()
			.is_ok_and(|mut tracked| tracked.insert(root.to_path_buf()));
		if newly {
			warn!(root = %root.display(), "the node now has this path, so it is no longer a scratch directory; its local files stay in the cache");
		}
		newly
	}

	/// A handle opened `path` for writing in the scratch directory.
	/// Counts a write handle on `path` and answers its local file, if
	/// `path` is still scratch. The count is taken under the same lock that
	/// decides the route, so a cutover never lands between the two and a node
	/// open on the path always sees the handle.
	pub(super) fn reserve(&self, path: &Path) -> Option<PathBuf> {
		let mut open = self.open.lock().ok()?;
		let local = self.local(path)?;
		*open.entry(path.to_path_buf()).or_default() += 1;
		Some(local)
	}

	/// A handle on `path` closed. Answers whether it was a scratch handle.
	pub(super) fn closed(&self, path: &Path) -> bool {
		let Ok(mut open) = self.open.lock() else {
			return false;
		};
		let Some(count) = open.get_mut(path) else {
			return false;
		};
		*count -= 1;
		if *count == 0 {
			open.remove(path);
		}
		true
	}

	/// The local file a write to `path` goes to: one under a scratch root,
	/// or one a handle still holds open from before its root stopped being
	/// scratch.
	pub(super) fn bound(&self, path: &Path) -> Option<PathBuf> {
		self.local(path)
			.or_else(|| self.held(path).then(|| self.dir.join(path)))
	}

	/// Whether a handle still has the local file at `path` open for writing.
	pub(super) fn held(&self, path: &Path) -> bool {
		self.open.lock().is_ok_and(|open| open.contains_key(path))
	}

	pub(super) fn roots(&self) -> &[PathBuf] {
		&self.roots
	}

	/// Where `path` lives on this machine, when it is at or under a root.
	pub(super) fn local(&self, path: &Path) -> Option<PathBuf> {
		self.root_of(path).map(|_| self.dir.join(path))
	}

	/// The roots directly inside `dir` that exist on this machine now.
	pub(super) async fn children_of(&self, dir: &Path) -> Vec<OsString> {
		let mut names = Vec::new();
		let active: Vec<PathBuf> = self.active().cloned().collect();
		for root in &active {
			if root.parent() != Some(dir) {
				continue;
			}
			let Some(name) = root.file_name() else {
				continue;
			};
			if tokio::fs::metadata(self.dir.join(root))
				.await
				.is_ok_and(|meta| meta.is_dir())
			{
				names.push(name.to_os_string());
			}
		}
		names
	}
}

fn io(err: std::io::Error) -> MountError {
	use std::io::ErrorKind;
	match err.kind() {
		ErrorKind::NotFound => MountError::NotFound,
		ErrorKind::AlreadyExists => MountError::Exists,
		ErrorKind::DirectoryNotEmpty => MountError::NotEmpty,
		ErrorKind::NotADirectory => MountError::NotADirectory,
		ErrorKind::IsADirectory => MountError::IsADirectory,
		ErrorKind::PermissionDenied => MountError::Denied(err.to_string()),
		ErrorKind::CrossesDevices => MountError::CrossDevice,
		_ => MountError::Unavailable(format!("scratch: {err}")),
	}
}

async fn blocking<T: Send + 'static>(
	work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, MountError> {
	tokio::task::spawn_blocking(work)
		.await
		.map_err(|err| MountError::Unavailable(format!("scratch: {err}")))?
		.map_err(io)
}

/// Refuse a write to a path a protected name covers.
pub(super) fn protected(path: &Path) -> Result<(), MountError> {
	match Protection::builtin(path).find() {
		Some(name) => Err(MountError::Denied(format!(
			"{name} is protected and cannot be written"
		))),
		None => Ok(()),
	}
}

fn attr_of(meta: &std::fs::Metadata, valid_for: Duration) -> Result<NodeAttr, MountError> {
	let kind = if meta.is_dir() {
		NodeKind::Directory
	} else if meta.is_file() {
		NodeKind::File
	} else {
		// Links and devices are not shown, as on the rest of the mount.
		return Err(MountError::NotFound);
	};
	#[cfg(unix)]
	let mode = Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777);
	#[cfg(not(unix))]
	let mode = None;
	Ok(NodeAttr {
		kind,
		size: if kind == NodeKind::Directory {
			0
		} else {
			meta.len()
		},
		modified: meta.modified().ok(),
		accessed: meta.accessed().ok(),
		created: meta.created().ok(),
		mode,
		valid_for,
	})
}

pub(super) async fn stat(local: &Path, valid_for: Duration) -> Result<NodeAttr, MountError> {
	let meta = tokio::fs::symlink_metadata(local).await.map_err(io)?;
	attr_of(&meta, valid_for)
}

pub(super) async fn list(local: &Path) -> Result<Vec<DirEntry>, MountError> {
	let local = local.to_path_buf();
	blocking(move || {
		let mut entries = Vec::new();
		for entry in std::fs::read_dir(&local)? {
			let entry = entry?;
			let kind = entry.file_type()?;
			let kind = if kind.is_dir() {
				NodeKind::Directory
			} else if kind.is_file() {
				NodeKind::File
			} else {
				continue;
			};
			entries.push(DirEntry {
				name: entry.file_name(),
				kind,
			});
		}
		Ok(entries)
	})
	.await
}

pub(super) async fn open(local: &Path, target: ByteTarget) -> Result<OpenedFile, MountError> {
	let provider = LocalProvider::open(local).await.map_err(MountError::from)?;
	Ok(OpenedFile {
		provider: Arc::new(provider),
		target,
	})
}

pub(super) async fn create(
	path: &Path,
	local: &Path,
	valid_for: Duration,
) -> Result<NodeAttr, MountError> {
	protected(path)?;
	let local = local.to_path_buf();
	let meta = blocking(move || {
		let file = std::fs::OpenOptions::new()
			.write(true)
			.create_new(true)
			.open(&local)?;
		file.metadata()
	})
	.await?;
	attr_of(&meta, valid_for)
}

pub(super) async fn open_write(
	path: &Path,
	local: &Path,
	truncate: bool,
) -> Result<(), MountError> {
	protected(path)?;
	let local = local.to_path_buf();
	blocking(move || {
		let file = std::fs::OpenOptions::new().write(true).open(&local)?;
		if truncate {
			file.set_len(0)?;
		}
		Ok(())
	})
	.await
}

pub(super) async fn write(
	path: &Path,
	local: &Path,
	offset: u64,
	data: &[u8],
	valid_for: Duration,
) -> Result<NodeAttr, MountError> {
	protected(path)?;
	let (local, data) = (local.to_path_buf(), data.to_vec());
	let meta = blocking(move || {
		use std::io::{Seek, SeekFrom, Write};
		let mut file = std::fs::OpenOptions::new().write(true).open(&local)?;
		file.seek(SeekFrom::Start(offset))?;
		file.write_all(&data)?;
		file.metadata()
	})
	.await?;
	attr_of(&meta, valid_for)
}

pub(super) async fn truncate(
	path: &Path,
	local: &Path,
	size: u64,
	valid_for: Duration,
) -> Result<NodeAttr, MountError> {
	protected(path)?;
	let local = local.to_path_buf();
	let meta = blocking(move || {
		let file = std::fs::OpenOptions::new().write(true).open(&local)?;
		file.set_len(size)?;
		file.metadata()
	})
	.await?;
	attr_of(&meta, valid_for)
}

pub(super) async fn make_dir(
	path: &Path,
	local: &Path,
	valid_for: Duration,
) -> Result<NodeAttr, MountError> {
	protected(path)?;
	tokio::fs::create_dir(local).await.map_err(io)?;
	stat(local, valid_for).await
}

/// rename(2) within scratch, replacing a file at `to`.
pub(super) async fn rename(
	to: &Path,
	from_local: &Path,
	to_local: &Path,
) -> Result<(), MountError> {
	protected(to)?;
	tokio::fs::rename(from_local, to_local).await.map_err(io)
}

pub(super) async fn rename_noreplace(
	to: &Path,
	from_local: &Path,
	to_local: &Path,
) -> Result<(), MountError> {
	protected(to)?;
	let (from_local, to_local) = (from_local.to_path_buf(), to_local.to_path_buf());
	tokio::task::spawn_blocking(move || {
		crate::service::network::protocol::staged_receive::rename_noreplace(&from_local, &to_local)
	})
	.await
	.unwrap_or_else(|e| Err(std::io::Error::other(e)))
	.map_err(io)
}

pub(super) async fn remove(local: &Path) -> Result<(), MountError> {
	let meta = tokio::fs::symlink_metadata(local).await.map_err(io)?;
	if meta.is_dir() {
		tokio::fs::remove_dir(local).await.map_err(io)
	} else {
		tokio::fs::remove_file(local).await.map_err(io)
	}
}

pub(super) async fn set_mode(
	path: &Path,
	local: &Path,
	mode: u32,
	valid_for: Duration,
) -> Result<NodeAttr, MountError> {
	protected(path)?;
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		tokio::fs::set_permissions(local, std::fs::Permissions::from_mode(mode & 0o777))
			.await
			.map_err(io)?;
	}
	#[cfg(not(unix))]
	let _ = mode;
	stat(local, valid_for).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn a_handle_reserved_before_a_cutover_stays_held() {
		let dir = tempfile::tempdir().unwrap();
		let scratch = Scratch::new(&["target".into()], dir.path().to_path_buf())
			.await
			.unwrap();
		let path = Path::new("target/out");

		assert!(scratch.reserve(path).is_some());
		assert!(scratch.track(Path::new("target")));
		assert!(scratch.held(path), "the open handle keeps its local file");
		assert!(scratch.reserve(path).is_none(), "new opens go to the node");
		assert!(scratch.bound(path).is_some());

		assert!(scratch.closed(path));
		assert!(!scratch.held(path));
		assert!(scratch.bound(path).is_none());
	}
}
