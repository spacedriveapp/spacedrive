//! # Finder litter
//!
//! The macOS NFS client cannot store extended attributes over NFSv3, so it
//! keeps them in an AppleDouble file named `._<name>` beside each file that
//! has any, and Finder writes a `.DS_Store` into every folder it opens. On a
//! writable mount each of those would become a journaled, versioned write in
//! the space, and every folder a person browses would gain one. The adapter
//! keeps them here instead: plain files in a private temporary directory
//! that lives as long as the server, never sent to the node.
//!
//! A litter name the node already has is the node's. It lists, reads and
//! writes through as any tracked file, and only a name the node lacks when
//! it is created stays local. A local file shows beside the node's
//! listing and goes away when the server stops.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tempfile::TempDir;

use crate::service::mounts::vfs::{MountError, NodeAttr, NodeKind};

/// Whether `name` is one macOS writes for its own bookkeeping.
pub(super) fn is_litter(name: &OsStr) -> bool {
	let bytes = name.as_encoded_bytes();
	bytes == b".DS_Store" || (bytes.len() > 2 && bytes.starts_with(b"._"))
}

/// Whether the last component of `path` is litter.
pub(super) fn is_litter_path(path: &Path) -> bool {
	path.file_name().is_some_and(is_litter)
}

fn io(err: std::io::Error) -> MountError {
	match err.kind() {
		std::io::ErrorKind::NotFound => MountError::NotFound,
		std::io::ErrorKind::AlreadyExists => MountError::Exists,
		_ => MountError::Unavailable(err.to_string()),
	}
}

async fn blocking<T: Send + 'static>(
	work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, MountError> {
	tokio::task::spawn_blocking(work)
		.await
		.map_err(|err| MountError::Unavailable(err.to_string()))?
		.map_err(io)
}

fn attr_of(meta: &std::fs::Metadata) -> NodeAttr {
	NodeAttr {
		kind: NodeKind::File,
		size: meta.len(),
		modified: meta.modified().ok(),
		accessed: meta.accessed().ok(),
		created: meta.created().ok(),
		mode: None,
		valid_for: Duration::from_secs(1),
	}
}

/// Litter files of one server, at their mount-relative paths.
pub(super) struct Litter {
	dir: TempDir,
}

impl Litter {
	pub(super) fn new() -> std::io::Result<Self> {
		Ok(Self {
			dir: tempfile::Builder::new()
				.prefix("sd-nfs-litter-")
				.tempdir()?,
		})
	}

	fn local(&self, path: &Path) -> PathBuf {
		self.dir.path().join(path)
	}

	/// The local file at `path`, if this server made one.
	pub(super) async fn stat(&self, path: &Path) -> Option<NodeAttr> {
		let meta = tokio::fs::symlink_metadata(self.local(path)).await.ok()?;
		meta.is_file().then(|| attr_of(&meta))
	}

	/// When litter directly in `dir` last changed. A client trusts its cached
	/// lookups and listings of a directory until the directory's time moves,
	/// and the node's time does not move for litter.
	pub(super) async fn changed_in(&self, dir: &Path) -> Option<SystemTime> {
		let meta = tokio::fs::metadata(self.local(dir)).await.ok()?;
		meta.is_dir().then(|| meta.modified().ok()).flatten()
	}

	/// Names of local files directly in `dir`.
	pub(super) async fn names(&self, dir: &Path) -> Vec<OsString> {
		let local = self.local(dir);
		blocking(move || {
			let mut names = Vec::new();
			for entry in std::fs::read_dir(&local)? {
				let entry = entry?;
				if entry.file_type()?.is_file() {
					names.push(entry.file_name());
				}
			}
			Ok(names)
		})
		.await
		.unwrap_or_default()
	}

	/// Make an empty file at `path`, or open the one there unless
	/// `exclusive`.
	pub(super) async fn create(
		&self,
		path: &Path,
		exclusive: bool,
	) -> Result<NodeAttr, MountError> {
		let local = self.local(path);
		blocking(move || {
			if let Some(parent) = local.parent() {
				std::fs::create_dir_all(parent)?;
			}
			let mut options = std::fs::OpenOptions::new();
			options.write(true);
			if exclusive {
				options.create_new(true);
			} else {
				options.create(true);
			}
			Ok(attr_of(&options.open(&local)?.metadata()?))
		})
		.await
	}

	pub(super) async fn write(
		&self,
		path: &Path,
		offset: u64,
		data: &[u8],
	) -> Result<NodeAttr, MountError> {
		let local = self.local(path);
		let data = data.to_vec();
		blocking(move || {
			let mut file = std::fs::OpenOptions::new().write(true).open(&local)?;
			file.seek(SeekFrom::Start(offset))?;
			file.write_all(&data)?;
			Ok(attr_of(&file.metadata()?))
		})
		.await
	}

	pub(super) async fn truncate(&self, path: &Path, size: u64) -> Result<NodeAttr, MountError> {
		let local = self.local(path);
		blocking(move || {
			let file = std::fs::OpenOptions::new().write(true).open(&local)?;
			file.set_len(size)?;
			Ok(attr_of(&file.metadata()?))
		})
		.await
	}

	pub(super) async fn read(
		&self,
		path: &Path,
		offset: u64,
		count: u32,
	) -> Result<(Vec<u8>, u64), MountError> {
		let local = self.local(path);
		blocking(move || {
			let mut file = std::fs::File::open(&local)?;
			let size = file.metadata()?.len();
			file.seek(SeekFrom::Start(offset))?;
			let mut bytes = Vec::with_capacity(count.min(1 << 20) as usize);
			file.take(count as u64).read_to_end(&mut bytes)?;
			Ok((bytes, size))
		})
		.await
	}

	pub(super) async fn remove(&self, path: &Path) -> Result<(), MountError> {
		let local = self.local(path);
		blocking(move || std::fs::remove_file(local)).await
	}

	/// Move a local file, replacing one at `to`.
	pub(super) async fn rename(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		let (from, to) = (self.local(from), self.local(to));
		blocking(move || {
			if let Some(parent) = to.parent() {
				std::fs::create_dir_all(parent)?;
			}
			std::fs::rename(from, to)
		})
		.await
	}

	/// Follow a rename on the node: litter under `from` moves under `to`,
	/// and litter that was under `to` goes, as the node's files there did.
	pub(super) async fn moved(&self, from: &Path, to: &Path) {
		let (from, to) = (self.local(from), self.local(to));
		let _ = blocking(move || {
			if !from.is_dir() {
				return Ok(());
			}
			if to.is_dir() {
				std::fs::remove_dir_all(&to)?;
			}
			if let Some(parent) = to.parent() {
				std::fs::create_dir_all(parent)?;
			}
			std::fs::rename(from, to)
		})
		.await;
	}

	/// Follow a removal on the node: litter under `path` goes with it.
	pub(super) async fn removed(&self, path: &Path) {
		let local = self.local(path);
		let _ = blocking(move || {
			if local.is_dir() {
				std::fs::remove_dir_all(local)?;
			}
			Ok(())
		})
		.await;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn finder_names_are_litter() {
		assert!(is_litter(OsStr::new(".DS_Store")));
		assert!(is_litter(OsStr::new("._notes.md")));
		assert!(!is_litter(OsStr::new("._")));
		assert!(!is_litter(OsStr::new(".env")));
		assert!(!is_litter(OsStr::new("DS_Store")));
		assert!(!is_litter(OsStr::new("notes._md")));
	}

	#[tokio::test]
	async fn litter_follows_a_directory_rename() {
		let litter = Litter::new().unwrap();
		let path = Path::new("a/.DS_Store");
		litter.create(path, true).await.unwrap();
		litter.write(path, 0, b"view").await.unwrap();
		assert!(matches!(
			litter.create(path, true).await,
			Err(MountError::Exists)
		));
		litter.moved(Path::new("a"), Path::new("b")).await;
		assert!(litter.stat(path).await.is_none());
		let moved = Path::new("b/.DS_Store");
		assert_eq!(litter.read(moved, 0, 16).await.unwrap().0, b"view");
		assert_eq!(
			litter.names(Path::new("b")).await,
			vec![OsString::from(".DS_Store")]
		);
		litter.removed(Path::new("b")).await;
		assert!(litter.stat(moved).await.is_none());
	}
}
