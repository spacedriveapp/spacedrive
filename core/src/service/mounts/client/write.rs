//! # Write-back
//!
//! A writable thin mount holds what a program writes to a file in a staging
//! file on this machine and sends the whole file to the node when the
//! program closes it, or after two seconds without a write. The send names
//! the content hash the file had when staging began, so the node refuses it
//! as stale if the file changed there in the meantime. A refused send is not
//! lost: the staged bytes go up again as a create, which the node keeps
//! beside the original under a conflict name, and the mount logs where.
//!
//! Every send is one `write_file` call on the node, so it is authorized,
//! checked against protected files, journaled and undoable like any agent
//! write. Creating a file, making a directory, renaming and deleting are
//! sent at once, each with the precondition it needs.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use tempfile::NamedTempFile;
use tracing::{info, warn};

use super::{wire_path, Landed, RemoteFs};
use crate::service::mounts::provider::{
	ByteError, ByteProvider, ByteStat, ByteTarget, ProviderClass,
};
use crate::service::mounts::vfs::{MountError, MountFs, NodeAttr, NodeKind};

/// How long a file goes without a write before its bytes are sent anyway,
/// for frontends such as NFS that never say a file was closed.
pub(super) const QUIET: Duration = Duration::from_secs(2);
/// The most one write carries, the node's limit for every agent write.
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Writes kept for [`RemoteFs::landed`].
const LANDED_KEPT: usize = 256;

/// One file being written.
struct Staged {
	file: Arc<NamedTempFile>,
	size: u64,
	/// The content hash the node had when staging began, or after the last
	/// send. `None` for a file the node does not have yet.
	base: Option<String>,
	dirty: bool,
	/// Counts writes, so a send that raced a newer write leaves it dirty.
	generation: u64,
	touched: Instant,
	modified: SystemTime,
	opens: u32,
}

/// The files a writable mount is writing, and the writes that landed.
/// Staging files are made in the system's temporary directory, readable
/// only by this user.
#[derive(Default)]
pub(super) struct Staging {
	/// Held only for local work, never across a call to the node: the node
	/// may stat this mount while it answers, which needs this lock.
	files: tokio::sync::Mutex<HashMap<PathBuf, Staged>>,
	/// One send at a time, so two sends of one file never race.
	sends: tokio::sync::Mutex<()>,
	landed: Mutex<VecDeque<Landed>>,
}

fn io(err: std::io::Error) -> MountError {
	MountError::Unavailable(format!("staging file: {err}"))
}

fn staged_attr(staged: &Staged, valid_for: Duration) -> NodeAttr {
	NodeAttr {
		kind: NodeKind::File,
		size: staged.size,
		modified: Some(staged.modified),
		accessed: None,
		created: None,
		valid_for,
	}
}

fn read_all(file: &NamedTempFile) -> Result<Bytes, MountError> {
	let mut handle = file.reopen().map_err(io)?;
	let mut bytes = Vec::new();
	handle.read_to_end(&mut bytes).map_err(io)?;
	Ok(Bytes::from(bytes))
}

impl RemoteFs {
	/// The writes this mount sent that landed, oldest first, each with the
	/// undo id the node journaled it under.
	pub fn landed(&self) -> Vec<Landed> {
		self.staging
			.landed
			.lock()
			.map(|landed| landed.iter().cloned().collect())
			.unwrap_or_default()
	}

	fn record(&self, landed: Landed) {
		match landed.undo {
			Some(undo) => info!(path = %landed.path, %undo, "write landed on the node"),
			None => info!(path = %landed.path, "write landed on the node"),
		}
		if let Ok(mut kept) = self.staging.landed.lock() {
			if kept.len() >= LANDED_KEPT {
				kept.pop_front();
			}
			kept.push_back(landed);
		}
	}

	/// Drop what is cached for `path` and tell the frontends, after a write
	/// changed it.
	fn touched(&self, path: &Path) {
		if let Ok(mut attrs) = self.attrs.lock() {
			attrs.retain(|cached, _| !cached.starts_with(path));
			if let Some(parent) = path.parent() {
				attrs.remove(parent);
			}
		}
		let _ = self.changes.send(path.to_path_buf());
	}

	/// What a reader sees for a file being written: its staged size.
	pub(super) async fn staged_stat(&self, path: &Path) -> Option<NodeAttr> {
		let files = self.staging.files.lock().await;
		files
			.get(path)
			.map(|staged| staged_attr(staged, self.valid_for))
	}

	/// The staged bytes of `path` as a provider, so a file being written
	/// reads back what was written.
	pub(super) async fn staged_provider(&self, path: &Path) -> Option<Arc<dyn ByteProvider>> {
		let files = self.staging.files.lock().await;
		let staged = files.get(path)?;
		Some(Arc::new(StagedFile {
			file: staged.file.clone(),
			size: staged.size,
			modified: staged.modified,
		}))
	}

	/// Start staging `path` with what the node has, or empty.
	async fn stage(&self, path: &Path, truncate: bool) -> Result<Staged, MountError> {
		let wire = wire_path(path)?;
		let base = self.checked(self.transport.content_hash(&wire).await)?;
		let mut file = NamedTempFile::new().map_err(io)?;
		let mut size = 0;
		if base.is_some() && !truncate {
			let opened = self.open_remote(path).await?;
			let total = match opened.provider.stat(&opened.target).await {
				Ok(stat) => stat.size,
				Err(err) => return Err(err.into()),
			};
			if total > MAX_FILE {
				return Err(MountError::TooLarge);
			}
			let mut offset = 0;
			while offset < total {
				let chunk = opened
					.read(offset, (total - offset).min(4 << 20) as u32)
					.await?;
				if chunk.is_empty() {
					break;
				}
				file.write_all(&chunk).map_err(io)?;
				offset += chunk.len() as u64;
			}
			size = offset;
		}
		Ok(Staged {
			file: Arc::new(file),
			size,
			base,
			dirty: truncate,
			generation: 0,
			touched: Instant::now(),
			modified: SystemTime::now(),
			opens: 0,
		})
	}

	/// Send every file with unsent bytes, as an unmount needs.
	pub async fn flush_all(&self) -> Result<(), MountError> {
		let dirty: Vec<PathBuf> = {
			let files = self.staging.files.lock().await;
			files
				.iter()
				.filter(|(_, staged)| staged.dirty)
				.map(|(path, _)| path.clone())
				.collect()
		};
		let mut result = Ok(());
		for path in dirty {
			if let Err(err) = MountFs::flush(self, &path).await {
				warn!(path = %path.display(), %err, "could not send a file's bytes to the node");
				result = Err(err);
			}
		}
		result
	}

	/// Send files no program has written for [`QUIET`].
	pub(super) async fn flush_quiet(&self) {
		let quiet: Vec<PathBuf> = {
			let files = self.staging.files.lock().await;
			files
				.iter()
				.filter(|(_, staged)| staged.dirty && staged.touched.elapsed() >= QUIET)
				.map(|(path, _)| path.clone())
				.collect()
		};
		for path in quiet {
			if let Err(err) = MountFs::flush(self, &path).await {
				warn!(path = %path.display(), %err, "could not send a file's bytes to the node");
			}
		}
	}

	/// The whole file at `path` as it reads through this mount now.
	async fn whole(&self, path: &Path) -> Result<Bytes, MountError> {
		if let Some(staged) = self.staging.files.lock().await.get(path) {
			return read_all(&staged.file);
		}
		let opened = self.open_remote(path).await?;
		let total = opened
			.provider
			.stat(&opened.target)
			.await
			.map_err(MountError::from)?
			.size;
		if total > MAX_FILE {
			return Err(MountError::TooLarge);
		}
		Ok(Bytes::from(opened.read(0, total as u32).await?))
	}

	async fn hash_of(&self, path: &Path) -> Result<String, MountError> {
		self.checked(self.transport.content_hash(&wire_path(path)?).await)?
			.ok_or(MountError::NotFound)
	}

	pub(super) async fn write_create(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let wire = wire_path(path)?;
		let landed = self.checked(self.transport.write_file(&wire, Bytes::new(), None).await)?;
		let taken = landed.path != wire;
		let base = landed.content_hash.clone();
		self.record(landed);
		self.touched(path);
		if taken {
			// Made beside a file that appeared under the name in between.
			return Err(MountError::Stale(format!("{wire} already exists")));
		}
		let staged = Staged {
			file: Arc::new(NamedTempFile::new().map_err(io)?),
			size: 0,
			base,
			dirty: false,
			generation: 0,
			touched: Instant::now(),
			modified: SystemTime::now(),
			opens: 0,
		};
		let attr = staged_attr(&staged, self.valid_for);
		self.staging
			.files
			.lock()
			.await
			.insert(path.to_path_buf(), staged);
		Ok(attr)
	}

	/// The staging lock with `path` staged, fetching what the node has
	/// without holding the lock.
	async fn staged(
		&self,
		path: &Path,
		truncate: bool,
	) -> Result<tokio::sync::MutexGuard<'_, HashMap<PathBuf, Staged>>, MountError> {
		{
			let files = self.staging.files.lock().await;
			if files.contains_key(path) {
				return Ok(files);
			}
		}
		let fresh = self.stage(path, truncate).await?;
		let mut files = self.staging.files.lock().await;
		files.entry(path.to_path_buf()).or_insert(fresh);
		Ok(files)
	}

	pub(super) async fn write_open(&self, path: &Path, truncate: bool) -> Result<(), MountError> {
		let mut files = self.staged(path, truncate).await?;
		let staged = files.get_mut(path).ok_or(MountError::NotFound)?;
		staged.opens += 1;
		if truncate && staged.size > 0 {
			staged.file.as_file().set_len(0).map_err(io)?;
			staged.size = 0;
			staged.dirty = true;
			staged.generation += 1;
			staged.touched = Instant::now();
			staged.modified = SystemTime::now();
		}
		Ok(())
	}

	pub(super) async fn write_at(
		&self,
		path: &Path,
		offset: u64,
		data: &[u8],
	) -> Result<NodeAttr, MountError> {
		let end = offset.saturating_add(data.len() as u64);
		if end > MAX_FILE {
			return Err(MountError::TooLarge);
		}
		let mut files = self.staged(path, false).await?;
		let staged = files.get_mut(path).ok_or(MountError::NotFound)?;
		let mut handle = staged.file.as_file();
		handle.seek(SeekFrom::Start(offset)).map_err(io)?;
		handle.write_all(data).map_err(io)?;
		staged.size = staged.size.max(end);
		staged.dirty = true;
		staged.generation += 1;
		staged.touched = Instant::now();
		staged.modified = SystemTime::now();
		Ok(staged_attr(staged, self.valid_for))
	}

	pub(super) async fn write_truncate(
		&self,
		path: &Path,
		size: u64,
	) -> Result<NodeAttr, MountError> {
		if size > MAX_FILE {
			return Err(MountError::TooLarge);
		}
		let mut files = self.staged(path, size == 0).await?;
		let staged = files.get_mut(path).ok_or(MountError::NotFound)?;
		if staged.size != size {
			staged.file.as_file().set_len(size).map_err(io)?;
			staged.size = size;
			staged.dirty = true;
			staged.generation += 1;
			staged.touched = Instant::now();
			staged.modified = SystemTime::now();
		}
		Ok(staged_attr(staged, self.valid_for))
	}

	pub(super) async fn write_flush(&self, path: &Path) -> Result<(), MountError> {
		let _send = self.staging.sends.lock().await;
		let (bytes, base, generation) = {
			let mut files = self.staging.files.lock().await;
			let Some(staged) = files.get(path) else {
				return Ok(());
			};
			if !staged.dirty {
				if staged.opens == 0 {
					files.remove(path);
				}
				return Ok(());
			}
			(
				read_all(&staged.file)?,
				staged.base.clone(),
				staged.generation,
			)
		};
		let wire = wire_path(path)?;
		let sent = self.checked(
			self.transport
				.write_file(&wire, bytes.clone(), base.as_deref())
				.await,
		);
		let outcome = match sent {
			Ok(landed) => {
				let mut files = self.staging.files.lock().await;
				if let Some(staged) = files.get_mut(path) {
					staged.base = landed.content_hash.clone();
					if staged.generation == generation {
						staged.dirty = false;
						if staged.opens == 0 {
							files.remove(path);
						}
					}
				}
				drop(files);
				self.record(landed);
				Ok(())
			}
			Err(MountError::Stale(reason)) => {
				// Keep what was written here beside what the node has now.
				self.staging.files.lock().await.remove(path);
				let copy = self.checked(self.transport.write_file(&wire, bytes, None).await)?;
				warn!(
					path = %wire,
					kept_as = %copy.path,
					%reason,
					"the file changed on the node while it was written here; kept these bytes as a conflict copy"
				);
				self.record(copy);
				Ok(())
			}
			Err(err @ MountError::Unavailable(_)) => Err(err),
			Err(err) => {
				// Refused for good, such as a protected file: retrying
				// cannot help, so the staged bytes go.
				self.staging.files.lock().await.remove(path);
				Err(err)
			}
		};
		self.touched(path);
		outcome
	}

	pub(super) async fn write_release(&self, path: &Path) -> Result<(), MountError> {
		{
			let mut files = self.staging.files.lock().await;
			if let Some(staged) = files.get_mut(path) {
				staged.opens = staged.opens.saturating_sub(1);
			}
		}
		self.write_flush(path).await
	}

	pub(super) async fn write_make_dir(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let wire = wire_path(path)?;
		let landed = self.checked(self.transport.make_dir(&wire).await)?;
		let taken = landed.path != wire;
		self.record(landed);
		self.touched(path);
		if taken {
			return Err(MountError::Stale(format!("{wire} is a file")));
		}
		Ok(NodeAttr::directory(self.valid_for))
	}

	pub(super) async fn write_rename(&self, from: &Path, to: &Path) -> Result<(), MountError> {
		self.write_flush(from).await?;
		let (from_wire, to_wire) = (wire_path(from)?, wire_path(to)?);
		let from_attr = MountFs::stat(self, from).await?;
		let target = match MountFs::stat(self, to).await {
			Ok(attr) => Some(attr),
			Err(MountError::NotFound) => None,
			Err(err) => return Err(err),
		};
		match target {
			// rename(2) replaces the target, which is how editors save. The
			// node never replaces on a move, so the bytes replace the target
			// and the source goes to the trash: two journaled writes.
			Some(target) if !target.is_dir() && !from_attr.is_dir() => {
				self.write_flush(to).await?;
				let bytes = self.whole(from).await?;
				let expect_to = self.hash_of(to).await?;
				let landed = self.checked(
					self.transport
						.write_file(&to_wire, bytes, Some(&expect_to))
						.await,
				)?;
				self.record(landed);
				let expect_from = self.hash_of(from).await?;
				let landed = self.checked(self.transport.delete(&from_wire, &expect_from).await)?;
				self.record(landed);
			}
			Some(_) => return Err(MountError::Stale(format!("{to_wire} exists"))),
			None => {
				let expect = self.hash_of(from).await?;
				let landed = self.checked(
					self.transport
						.move_path(&from_wire, &to_wire, &expect)
						.await,
				)?;
				let kept_beside = landed.path != to_wire;
				self.record(landed);
				if kept_beside {
					warn!(from = %from_wire, to = %to_wire, "the target appeared on the node; the move kept both");
				}
			}
		}
		{
			let mut files = self.staging.files.lock().await;
			files.retain(|path, _| !path.starts_with(from) && !path.starts_with(to));
		}
		self.touched(from);
		self.touched(to);
		Ok(())
	}

	pub(super) async fn write_remove(&self, path: &Path) -> Result<(), MountError> {
		let wire = wire_path(path)?;
		let attr = MountFs::stat(self, path).await?;
		// rmdir(2) removes only an empty directory; the node would trash the
		// whole tree.
		if attr.is_dir() && !MountFs::list(self, path).await?.is_empty() {
			return Err(MountError::NotEmpty);
		}
		self.staging.files.lock().await.remove(path);
		let expect = self.hash_of(path).await?;
		let landed = self.checked(self.transport.delete(&wire, &expect).await)?;
		self.record(landed);
		self.touched(path);
		Ok(())
	}
}

/// The staged bytes of a file being written.
struct StagedFile {
	file: Arc<NamedTempFile>,
	size: u64,
	modified: SystemTime,
}

#[async_trait]
impl ByteProvider for StagedFile {
	async fn stat(&self, _target: &ByteTarget) -> Result<ByteStat, ByteError> {
		Ok(ByteStat {
			size: self.size,
			modified: Some(self.modified),
			version: None,
		})
	}

	async fn read_range(
		&self,
		_target: &ByteTarget,
		range: Range<u64>,
	) -> Result<Bytes, ByteError> {
		let mut handle = self
			.file
			.reopen()
			.map_err(|err| ByteError::Io(err.to_string()))?;
		handle
			.seek(SeekFrom::Start(range.start))
			.map_err(|err| ByteError::Io(err.to_string()))?;
		let mut bytes = Vec::new();
		handle
			.take(range.end.saturating_sub(range.start))
			.read_to_end(&mut bytes)
			.map_err(|err| ByteError::Io(err.to_string()))?;
		Ok(Bytes::from(bytes))
	}

	fn class(&self) -> ProviderClass {
		ProviderClass::Local
	}

	fn max_read(&self) -> u64 {
		4 * 1024 * 1024
	}
}
