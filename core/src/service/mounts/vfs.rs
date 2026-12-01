//! # Mount filesystem interface
//!
//! `service::mounts::vfs` is the one shape every mount frontend serves: a
//! read-only tree of directories and files addressed by a path relative to
//! the mount's root. FUSE and the localhost NFS server only translate kernel
//! calls into [`MountFs`] calls, and every backend (the daemon's own sources,
//! a thin client talking to a daemon over the network) only answers them.
//! Keeping the frontends ignorant of where listings and bytes come from is
//! what lets `sd mount` reuse the daemon's FUSE code without a library.
//!
//! Paths are relative and made of plain components; the frontends check every
//! name they are handed, so an implementation never sees `..` or a separator
//! inside one name. Bytes come back as a [`ByteProvider`], so a backend can
//! put the block cache in front of a slow transport without the frontend
//! knowing.
//!
//! ## Example
//! ```rust,no_run
//! # async fn demo(fs: std::sync::Arc<dyn sd_core::service::mounts::vfs::MountFs>) {
//! use std::path::Path;
//!
//! for entry in fs.list(Path::new("")).await.unwrap() {
//! 	let attr = fs.stat(&Path::new("").join(&entry.name)).await.unwrap();
//! 	tracing::info!(name = ?entry.name, size = attr.size, "listed");
//! }
//! # }
//! ```

use crate::ops::grants::GrantError;
use crate::service::mounts::provider::{ByteError, ByteProvider, ByteTarget};
use async_trait::async_trait;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
	File,
	Directory,
}

/// What a frontend reports for one path.
#[derive(Debug, Clone)]
pub struct NodeAttr {
	pub kind: NodeKind,
	/// Zero for directories.
	pub size: u64,
	pub modified: Option<SystemTime>,
	pub accessed: Option<SystemTime>,
	pub created: Option<SystemTime>,
	/// Permission bits the backend reports, or `None` for the frontend's
	/// defaults.
	pub mode: Option<u32>,
	/// How long the kernel may trust this answer without asking again.
	pub valid_for: Duration,
}

impl NodeAttr {
	pub fn directory(valid_for: Duration) -> Self {
		Self {
			kind: NodeKind::Directory,
			size: 0,
			modified: None,
			accessed: None,
			created: None,
			mode: None,
			valid_for,
		}
	}

	pub fn is_dir(&self) -> bool {
		self.kind == NodeKind::Directory
	}
}

/// One child of a listed directory.
#[derive(Debug, Clone)]
pub struct DirEntry {
	pub name: OsString,
	pub kind: NodeKind,
}

/// A file opened for reading: where its bytes come from and how to ask.
pub struct OpenedFile {
	pub provider: Arc<dyn ByteProvider>,
	pub target: ByteTarget,
}

impl OpenedFile {
	/// Bytes `[offset, offset + size)`, short only at the end of the file.
	pub async fn read(&self, offset: u64, size: u32) -> Result<Vec<u8>, MountError> {
		let end = offset.saturating_add(size as u64);
		let mut out = Vec::with_capacity(size as usize);
		let mut cursor = offset;
		while cursor < end {
			let want = (end - cursor).min(self.provider.max_read());
			let chunk = self
				.provider
				.read_range(&self.target, cursor..cursor + want)
				.await?;
			if chunk.is_empty() {
				break;
			}
			// A cached provider answers at most to the end of one block, so only
			// an empty chunk means the end of the file. Kernels fill a short
			// reply with zeroes, so stopping early would corrupt the read.
			cursor += chunk.len() as u64;
			out.extend_from_slice(&chunk);
		}
		Ok(out)
	}
}

/// Why a request against a mount failed, in the terms a kernel needs.
#[derive(Debug, Clone)]
pub enum MountError {
	NotFound,
	/// The caller may not have this, and retrying will not help.
	Denied(String),
	/// The bytes are not reachable now: a detached drive, a peer offline.
	Unavailable(String),
	/// A file was asked to act as a directory, or the other way round.
	NotADirectory,
	IsADirectory,
	/// The mount does not take writes.
	ReadOnly,
	/// A write named a version of the path that is no longer there.
	Stale(String),
	/// More bytes than one write carries.
	TooLarge,
	/// A directory to remove still holds something.
	NotEmpty,
	/// The space's authority moved on after this mount was made, so no
	/// write from it will be taken again. `current` is the space's epoch.
	Fenced {
		current: u64,
	},
	/// A create found the name taken and wrote nothing.
	Exists,
	/// A rename between a scratch directory and the rest of the mount, which
	/// live in different places. Callers copy instead, as across volumes.
	CrossDevice,
}

impl std::fmt::Display for MountError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::NotFound => write!(f, "not found"),
			Self::Denied(reason) => write!(f, "denied: {reason}"),
			Self::Unavailable(reason) => write!(f, "unavailable: {reason}"),
			Self::NotADirectory => write!(f, "not a directory"),
			Self::IsADirectory => write!(f, "is a directory"),
			Self::ReadOnly => write!(f, "read-only mount"),
			Self::Stale(reason) => write!(f, "stale: {reason}"),
			Self::TooLarge => write!(f, "too large for one write"),
			Self::NotEmpty => write!(f, "directory not empty"),
			Self::Exists => write!(f, "file exists"),
			Self::CrossDevice => write!(f, "cross-device rename"),
			Self::Fenced { current } => write!(
				f,
				"fenced: the space's authority epoch is now {current}; remount to write"
			),
		}
	}
}

impl std::error::Error for MountError {}

impl From<ByteError> for MountError {
	fn from(err: ByteError) -> Self {
		match err {
			ByteError::NotFound(_) => Self::NotFound,
			// A cloud placeholder is refused rather than downloaded.
			ByteError::Unsupported(reason) => Self::Denied(reason),
			other => Self::Unavailable(other.to_string()),
		}
	}
}

impl From<GrantError> for MountError {
	fn from(err: GrantError) -> Self {
		match err {
			GrantError::InvalidPath(_) => Self::NotFound,
			GrantError::RootUnavailable(reason) | GrantError::Internal(reason) => {
				Self::Unavailable(reason)
			}
			refusal => Self::Denied(refusal.to_string()),
		}
	}
}

/// A tree a frontend can mount, read-only unless [`MountFs::writable`].
#[async_trait]
pub trait MountFs: Send + Sync + 'static {
	/// Attributes of `path`. The empty path is the mount's root, which is
	/// always a directory.
	async fn stat(&self, path: &Path) -> Result<NodeAttr, MountError>;

	/// The children of the directory at `path`, without `.` and `..`.
	async fn list(&self, path: &Path) -> Result<Vec<DirEntry>, MountError>;

	/// The file at `path`, ready to read. Called once per open.
	async fn open(&self, path: &Path) -> Result<OpenedFile, MountError>;

	/// Paths whose cached attributes, listings or bytes are stale, pushed by
	/// backends that learn of changes. Backends without a change feed rely on
	/// each answer's `valid_for`. A path stands for everything beneath it, and
	/// the root path for every path.
	fn changes(&self) -> Option<broadcast::Receiver<PathBuf>> {
		None
	}

	/// Called by a frontend once the kernel has dropped what it cached for a
	/// path from the change feed, so a backend can wait for that to finish.
	/// A frontend that subscribes to [`MountFs::changes`] must call it for
	/// every path it receives, the root included.
	fn invalidated(&self, _path: &Path) {}

	/// Whether the calls below can succeed. A frontend mounts read-only
	/// when this is false.
	fn writable(&self) -> bool {
		false
	}

	/// How many times this backend has dropped written bytes before they
	/// were durable, such as a send the store refused for good. A frontend
	/// that acknowledged those bytes as pending, as an NFS UNSTABLE write
	/// does, compares counts to learn its promise no longer holds.
	fn staging_lost(&self) -> u64 {
		0
	}

	/// Create an empty file at `path` and open it for writing.
	async fn create(&self, _path: &Path) -> Result<NodeAttr, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Open the file at `path` for writing, emptied first with `truncate`.
	/// Each successful call is matched by one [`MountFs::release`].
	async fn open_write(&self, _path: &Path, _truncate: bool) -> Result<(), MountError> {
		Err(MountError::ReadOnly)
	}

	async fn write(
		&self,
		_path: &Path,
		_offset: u64,
		_data: &[u8],
	) -> Result<NodeAttr, MountError> {
		Err(MountError::ReadOnly)
	}

	async fn truncate(&self, _path: &Path, _size: u64) -> Result<NodeAttr, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Make what was written to `path` durable before returning, as
	/// fsync(2) and close(2) expect.
	async fn flush(&self, _path: &Path) -> Result<(), MountError> {
		Ok(())
	}

	/// One open for writing ended.
	async fn release(&self, _path: &Path) -> Result<(), MountError> {
		Ok(())
	}

	async fn make_dir(&self, _path: &Path) -> Result<NodeAttr, MountError> {
		Err(MountError::ReadOnly)
	}

	/// Move `from` to `to`, replacing a file at `to` as rename(2) does.
	async fn rename(&self, _from: &Path, _to: &Path) -> Result<(), MountError> {
		Err(MountError::ReadOnly)
	}

	/// Move `from` to `to` only if nothing is at `to`, as renameat2(2) with
	/// `RENAME_NOREPLACE` does. Fails with [`MountError::Exists`] when the
	/// name is taken, and never replaces what is there.
	async fn rename_noreplace(&self, _from: &Path, _to: &Path) -> Result<(), MountError> {
		Err(MountError::ReadOnly)
	}

	/// Remove a file, or an empty directory.
	async fn remove(&self, _path: &Path) -> Result<(), MountError> {
		Err(MountError::ReadOnly)
	}

	/// Set the permission bits of `path`, as chmod(2) does.
	async fn set_mode(&self, _path: &Path, _mode: u32) -> Result<NodeAttr, MountError> {
		Err(MountError::ReadOnly)
	}
}

/// The permission bits a frontend reports: the backend's when it gives them,
/// never with write bits on a read-only mount, else `default`.
pub fn permissions(default: u32, mode: Option<u32>, writable: bool) -> u32 {
	match mode {
		Some(mode) if writable => mode & 0o777,
		Some(mode) => mode & 0o555,
		None => default,
	}
}

/// A name a frontend may pass on: exactly one plain component.
pub fn plain(name: &std::ffi::OsStr) -> bool {
	let mut components = Path::new(name).components();
	matches!(
		(components.next(), components.next()),
		(Some(Component::Normal(_)), None)
	)
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::ffi::OsStr;

	#[test]
	fn only_plain_names_pass() {
		assert!(plain(OsStr::new("notes.md")));
		assert!(!plain(OsStr::new("..")));
		assert!(!plain(OsStr::new(".")));
		assert!(!plain(OsStr::new("a/b")));
		assert!(!plain(OsStr::new("")));
	}
}
