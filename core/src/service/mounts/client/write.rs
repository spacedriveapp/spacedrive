//! # Write-back
//!
//! A writable thin mount holds what a program writes to a file in a staging
//! file on this machine and sends the whole file to the node when the
//! program closes or syncs it, or after two seconds without a write. The
//! send names the content hash the file had when staging began, so the node
//! refuses it as stale if the file changed there in the meantime. A refused
//! send is not lost: the staged bytes go up again as a create, which the
//! node keeps beside the original under a conflict name, and the mount logs
//! where. Staged bytes are dropped only once the node has them, or once it
//! refuses them for good.
//!
//! Every send is one `write_file` call on the node, so it is authorized,
//! checked against protected files, journaled and undoable like any agent
//! write. Creating a file, making a directory, renaming and deleting are
//! sent at once, each with the precondition it needs.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use tempfile::NamedTempFile;
use tracing::{info, warn};

use super::{wire_path, Landed, RemoteFs, WriteMode};
use crate::service::mounts::provider::{
	ByteError, ByteProvider, ByteStat, ByteTarget, ProviderClass,
};
use crate::service::mounts::vfs::{MountError, MountFs, NodeAttr, NodeKind};

/// How long a file goes without a write before its bytes are sent anyway,
/// for frontends such as NFS that may never say a file was closed.
pub(super) const QUIET: Duration = Duration::from_secs(2);
/// The most one write carries, the node's limit for every agent write.
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// Writes kept for [`RemoteFs::landed`].
const LANDED_KEPT: usize = 256;
/// How long bytes kept after a fence stay on this machine.
const FENCED_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// Bytes a program wrote that the node refused because the space's
/// authority moved on. They are kept on this machine, outside the mount, so
/// the work is not lost, and removed after a day.
#[derive(Debug, Clone)]
pub struct FencedWrite {
	/// The path in the mount the bytes were written to.
	pub path: String,
	/// Where they are kept.
	pub kept_at: PathBuf,
	/// The space's authority epoch that refused them.
	pub epoch: u64,
}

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
	/// Permission bits to report while staged, as the node had them.
	mode: Option<u32>,
}

impl Staged {
	fn changed(&mut self) {
		self.dirty = true;
		self.generation += 1;
		self.touched = Instant::now();
		self.modified = SystemTime::now();
	}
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
	/// Refusals of sends, kept for every later flush of that path until it
	/// is written again: an NFS COMMIT must not succeed after the bytes it
	/// covers were dropped.
	refused: Mutex<HashMap<PathBuf, MountError>>,
	landed: Mutex<VecDeque<Landed>>,
	/// Times staged bytes were dropped before the node had them.
	lost: AtomicU64,
	fenced: Mutex<Vec<FencedWrite>>,
}

/// Remove what an earlier fence kept longer ago than [`FENCED_KEPT_FOR`].
/// Runs off the async workers and never fails the caller.
pub(super) fn prune_fenced(dir: PathBuf) {
	let Ok(runtime) = tokio::runtime::Handle::try_current() else {
		return;
	};
	runtime.spawn_blocking(move || {
		let Ok(entries) = std::fs::read_dir(&dir) else {
			return;
		};
		for entry in entries.flatten() {
			let old = entry
				.metadata()
				.and_then(|meta| meta.modified())
				.ok()
				.and_then(|at| at.elapsed().ok())
				.is_some_and(|age| age > FENCED_KEPT_FOR);
			if old {
				if let Err(err) = std::fs::remove_dir_all(entry.path()) {
					warn!(%err, "could not remove bytes kept after a fence");
				}
			}
		}
	});
}

fn io(err: std::io::Error) -> MountError {
	MountError::Unavailable(format!("staging file: {err}"))
}

/// Run staging file I/O off the async workers.
async fn blocking<T: Send + 'static>(
	work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, MountError> {
	tokio::task::spawn_blocking(work)
		.await
		.map_err(|err| MountError::Unavailable(format!("staging file: {err}")))?
		.map_err(io)
}

async fn new_file() -> Result<Arc<NamedTempFile>, MountError> {
	Ok(Arc::new(blocking(NamedTempFile::new).await?))
}

async fn read_all(file: Arc<NamedTempFile>) -> Result<Bytes, MountError> {
	blocking(move || {
		let mut bytes = Vec::new();
		file.reopen()?.read_to_end(&mut bytes)?;
		Ok(Bytes::from(bytes))
	})
	.await
}

async fn write_at(file: Arc<NamedTempFile>, offset: u64, data: Vec<u8>) -> Result<(), MountError> {
	blocking(move || {
		let mut handle = file.reopen()?;
		handle.seek(SeekFrom::Start(offset))?;
		handle.write_all(&data)
	})
	.await
}

async fn set_len(file: Arc<NamedTempFile>, size: u64) -> Result<(), MountError> {
	blocking(move || file.as_file().set_len(size)).await
}

fn staged_attr(staged: &Staged, valid_for: Duration) -> NodeAttr {
	NodeAttr {
		kind: NodeKind::File,
		size: staged.size,
		modified: Some(staged.modified),
		accessed: None,
		created: None,
		mode: staged.mode,
		valid_for,
	}
}

/// `path` with its `from` prefix swapped for `to`, when it is at or under `from`.
fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
	let rest = path.strip_prefix(from).ok()?;
	Some(if rest.as_os_str().is_empty() {
		to.to_path_buf()
	} else {
		to.join(rest)
	})
}

impl RemoteFs {
	/// The bytes kept on this machine because the node refused them after
	/// the space's authority moved on, oldest first.
	pub fn fenced_writes(&self) -> Vec<FencedWrite> {
		self.staging
			.fenced
			.lock()
			.map(|kept| kept.clone())
			.unwrap_or_default()
	}

	/// How many times staged bytes were dropped before the node had them.
	pub(super) fn bytes_lost(&self) -> u64 {
		self.staging.lost.load(Ordering::SeqCst)
	}

	/// The space's epoch once the node refused this mount's writes as
	/// fenced.
	pub fn fenced(&self) -> Option<u64> {
		self.fenced.get().copied()
	}

	pub(super) fn fenced_dir(&self) -> PathBuf {
		self.dir.join("fenced").join(self.source.to_string())
	}

	/// Move the staged bytes of `path` out of the mount into
	/// [`RemoteFs::fenced_dir`], and refuse every later flush of it as
	/// fenced. Nothing of them reaches the space.
	async fn retain(&self, path: &Path, current: u64) -> MountError {
		let refusal = MountError::Fenced { current };
		let refuse_later = || {
			self.staging
				.refused
				.lock()
				.expect("refusals lock")
				.insert(path.to_path_buf(), refusal.clone());
		};
		let staged = self
			.staging
			.files
			.lock()
			.await
			.get(path)
			.filter(|staged| staged.dirty)
			.map(|staged| (staged.file.clone(), staged.generation));
		let (Some((file, generation)), Ok(wire)) = (staged, wire_path(path)) else {
			if self.staging.files.lock().await.remove(path).is_some() {
				self.staging.lost.fetch_add(1, Ordering::SeqCst);
			}
			refuse_later();
			return refusal;
		};
		let stamp = SystemTime::now()
			.duration_since(SystemTime::UNIX_EPOCH)
			.unwrap_or_default()
			.as_millis();
		let kept_at = self.fenced_dir().join(stamp.to_string()).join(&wire);
		let (from, to) = (file, kept_at.clone());
		let kept = blocking(move || {
			if let Some(parent) = to.parent() {
				std::fs::create_dir_all(parent)?;
			}
			std::fs::copy(from.path(), &to).map(drop)
		})
		.await;
		match kept {
			Ok(()) => {
				// The staging file goes only once its bytes are safe, and only
				// if nothing newer was written while they were copied.
				{
					let mut files = self.staging.files.lock().await;
					if files
						.get(path)
						.is_some_and(|staged| staged.generation == generation)
					{
						files.remove(path);
					}
				}
				self.staging.lost.fetch_add(1, Ordering::SeqCst);
				refuse_later();
				warn!(path = %wire, kept_at = %kept_at.display(), epoch = current, "the space's authority moved on before these bytes were sent; kept them on this machine for a day");
				if let Ok(mut fenced) = self.staging.fenced.lock() {
					fenced.push(FencedWrite {
						path: wire,
						kept_at,
						epoch: current,
					});
				}
			}
			Err(err) => {
				// Left staged, so the next flush tries again and nothing is lost
				// while this mount runs.
				warn!(path = %wire, %err, "the space's authority moved on and the unsent bytes could not be kept yet; they stay staged");
			}
		}
		self.touched(path);
		refusal
	}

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
		let file = new_file().await?;
		let mut size = 0;
		let mode = match base {
			Some(_) => self
				.fresh_stat(path)
				.await
				.ok()
				.and_then(|(attr, _)| attr.mode),
			None => None,
		};
		if base.is_some() && !truncate {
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
			while size < total {
				let chunk = opened
					.read(size, (total - size).min(4 << 20) as u32)
					.await?;
				if chunk.is_empty() {
					break;
				}
				let len = chunk.len() as u64;
				write_at(file.clone(), size, chunk).await?;
				size += len;
			}
		}
		Ok(Staged {
			file,
			size,
			base,
			dirty: truncate,
			generation: 0,
			touched: Instant::now(),
			modified: SystemTime::now(),
			opens: 0,
			mode,
		})
	}

	/// Send every file with unsent bytes, as an unmount needs.
	pub async fn flush_all(&self) -> Result<(), MountError> {
		self.flush_where(|_, _| true).await
	}

	/// Send the dirty files `pick` selects, and answer with the last
	/// failure.
	async fn flush_where(&self, pick: impl Fn(&Path, &Staged) -> bool) -> Result<(), MountError> {
		let dirty: Vec<PathBuf> = {
			let files = self.staging.files.lock().await;
			files
				.iter()
				.filter(|(path, staged)| staged.dirty && pick(path, staged))
				.map(|(path, _)| path.clone())
				.collect()
		};
		let mut result = Ok(());
		for path in dirty {
			if let Err(err) = self.write_flush(&path).await {
				warn!(path = %path.display(), %err, "could not send a file's bytes to the node");
				result = Err(err);
			}
		}
		result
	}

	/// Send files no program has written for [`QUIET`].
	pub(super) async fn flush_quiet(&self) {
		let _ = self
			.flush_where(|_, staged| staged.touched.elapsed() >= QUIET)
			.await;
	}

	async fn hash_of(&self, path: &Path) -> Result<String, MountError> {
		self.checked(self.transport.content_hash(&wire_path(path)?).await)?
			.ok_or(MountError::NotFound)
	}

	pub(super) async fn write_create(&self, path: &Path) -> Result<NodeAttr, MountError> {
		let wire = wire_path(path)?;
		let landed = self.checked(
			self.transport
				.write_file(&wire, Bytes::new(), WriteMode::CreateNew)
				.await,
		)?;
		let base = landed.content_hash.clone();
		self.record(landed);
		self.touched(path);
		let staged = Staged {
			file: new_file().await?,
			size: 0,
			base,
			dirty: false,
			generation: 0,
			touched: Instant::now(),
			modified: SystemTime::now(),
			opens: 0,
			mode: None,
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
		self.forget_refusal(path);
		let mut files = self.staging.files.lock().await;
		files.entry(path.to_path_buf()).or_insert(fresh);
		Ok(files)
	}

	pub(super) async fn write_open(&self, path: &Path, truncate: bool) -> Result<(), MountError> {
		let mut files = self.staged(path, truncate).await?;
		let staged = files.get_mut(path).ok_or(MountError::NotFound)?;
		staged.opens += 1;
		if truncate && staged.size > 0 {
			set_len(staged.file.clone(), 0).await?;
			staged.size = 0;
			staged.changed();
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
		write_at(staged.file.clone(), offset, data.to_vec()).await?;
		staged.size = staged.size.max(end);
		staged.changed();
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
			set_len(staged.file.clone(), size).await?;
			staged.size = size;
			staged.changed();
		}
		Ok(staged_attr(staged, self.valid_for))
	}

	/// Retire what a send carried: the entry goes once nothing newer was
	/// written and no program holds it open.
	async fn sent(&self, path: &Path, generation: u64, base: Option<String>) {
		let mut files = self.staging.files.lock().await;
		let Some(staged) = files.get_mut(path) else {
			return;
		};
		staged.base = base;
		if staged.generation == generation {
			staged.dirty = false;
			if staged.opens == 0 {
				files.remove(path);
			}
		}
	}

	fn forget_refusal(&self, path: &Path) {
		let mut refused = self.staging.refused.lock().expect("refusals lock");
		refused.retain(|refused, _| !refused.starts_with(path));
	}

	pub(super) async fn write_flush(&self, path: &Path) -> Result<(), MountError> {
		let _send = self.staging.sends.lock().await;
		if let Some(current) = self.fenced.get() {
			let dirty = self
				.staging
				.files
				.lock()
				.await
				.get(path)
				.is_some_and(|staged| staged.dirty);
			if dirty {
				return Err(self.retain(path, *current).await);
			}
		}
		let (file, base, generation) = {
			let mut files = self.staging.files.lock().await;
			let Some(staged) = files.get(path) else {
				// The refusal stays until the path is written, removed or
				// renamed, so a retried COMMIT never reads as success.
				let refused = self
					.staging
					.refused
					.lock()
					.expect("refusals lock")
					.get(path)
					.cloned();
				return refused.map_or(Ok(()), Err);
			};
			if !staged.dirty {
				if staged.opens == 0 {
					files.remove(path);
				}
				return Ok(());
			}
			(staged.file.clone(), staged.base.clone(), staged.generation)
		};
		let bytes = read_all(file).await?;
		let wire = wire_path(path)?;
		let mode = match base.as_deref() {
			Some(hash) => WriteMode::Replace(hash),
			None => WriteMode::Create,
		};
		let sent = self.checked(self.transport.write_file(&wire, bytes.clone(), mode).await);
		let outcome = match sent {
			Ok(landed) => {
				self.sent(path, generation, landed.content_hash.clone())
					.await;
				self.record(landed);
				Ok(())
			}
			Err(MountError::Stale(reason)) => {
				// Keep what was written here beside what the node has now.
				// The staged bytes stay until the copy lands, and a later
				// send of this file never replaces the node's version.
				let copy = self.checked(
					self.transport
						.write_file(&wire, bytes, WriteMode::Create)
						.await,
				)?;
				warn!(
					path = %wire,
					kept_as = %copy.path,
					%reason,
					"the file changed on the node while it was written here; kept these bytes as a conflict copy"
				);
				self.sent(path, generation, None).await;
				self.record(copy);
				Ok(())
			}
			// The bytes are the program's work, and only the right to send
			// them is gone, so they are kept outside the mount.
			Err(MountError::Fenced { current }) => Err(self.retain(path, current).await),
			Err(err @ MountError::Unavailable(_)) => Err(err),
			Err(err) => {
				// Refused for good, such as a protected file: retrying
				// cannot help, so the staged bytes go.
				warn!(path = %wire, %err, "the node refused these bytes for good; dropped them");
				self.staging.files.lock().await.remove(path);
				self.staging.lost.fetch_add(1, Ordering::SeqCst);
				self.staging
					.refused
					.lock()
					.expect("refusals lock")
					.insert(path.to_path_buf(), err.clone());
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

	/// Move `from` onto `to`. With `replace`, a file at `to` is replaced as
	/// rename(2) does. Without it a taken `to` fails with `Exists` and
	/// nothing moves, even when the node gains the name after the check
	/// here.
	pub(super) async fn write_rename(
		&self,
		from: &Path,
		to: &Path,
		replace: bool,
	) -> Result<(), MountError> {
		// Everything written under the source reaches the node before it
		// moves, so the move carries it.
		self.flush_where(|path, _| path.starts_with(from)).await?;
		let (from_wire, to_wire) = (wire_path(from)?, wire_path(to)?);
		let from_attr = MountFs::stat(self, from).await?;
		let target = match MountFs::stat(self, to).await {
			Ok(attr) => Some(attr),
			Err(MountError::NotFound) => None,
			Err(err) => return Err(err),
		};
		let replacing = replace;
		let replace = match target {
			Some(_) if !replacing => return Err(MountError::Exists),
			// rename(2) replaces the target, which is how editors save. The
			// node trashes the target and moves the source onto its name in
			// one journaled write. Bytes still held for the target land first,
			// so the trash keeps what this mount last wrote there.
			Some(target) if !target.is_dir() && !from_attr.is_dir() => {
				self.write_flush(to).await?;
				Some(self.hash_of(to).await?)
			}
			Some(_) => return Err(MountError::Stale(format!("{to_wire} exists"))),
			None => None,
		};
		let expect = self.hash_of(from).await?;
		let landed = self.checked(
			self.transport
				.move_path(
					&from_wire,
					&to_wire,
					&expect,
					replace.as_deref(),
					!replacing,
				)
				.await,
		)?;
		let kept_beside = landed.path != to_wire;
		self.record(landed);
		if kept_beside {
			warn!(from = %from_wire, to = %to_wire, "the target appeared on the node; the move kept both");
		}
		{
			// Open files follow the rename, as they would on a local disk.
			let mut files = self.staging.files.lock().await;
			files.retain(|path, _| !path.starts_with(to));
			let under: Vec<PathBuf> = files
				.keys()
				.filter(|path| path.starts_with(from))
				.cloned()
				.collect();
			for path in under {
				if let (Some(staged), Some(renamed)) = (files.remove(&path), moved(&path, from, to))
				{
					files.insert(renamed, staged);
				}
			}
		}
		self.forget_refusal(from);
		self.forget_refusal(to);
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
		let expect = self.hash_of(path).await?;
		let landed = self.checked(self.transport.delete(&wire, &expect).await)?;
		self.staging.files.lock().await.remove(path);
		self.forget_refusal(path);
		self.record(landed);
		self.touched(path);
		Ok(())
	}
}

impl RemoteFs {
	pub(super) async fn write_set_mode(
		&self,
		path: &Path,
		mode: u32,
	) -> Result<NodeAttr, MountError> {
		let mode = mode & 0o777;
		let current = MountFs::stat(self, path).await?;
		// Copies and archives set the mode a file already has; that is no
		// change and journals nothing.
		if current.mode == Some(mode) {
			return Ok(current);
		}
		let wire = wire_path(path)?;
		let expect = self.hash_of(path).await?;
		let landed = self.checked(self.transport.set_mode(&wire, mode, &expect).await)?;
		self.record(landed);
		if let Some(staged) = self.staging.files.lock().await.get_mut(path) {
			staged.mode = Some(mode);
		}
		self.touched(path);
		MountFs::stat(self, path).await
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
		let file = self.file.clone();
		let bytes = blocking(move || {
			let mut handle = file.reopen()?;
			handle.seek(SeekFrom::Start(range.start))?;
			let mut bytes = Vec::new();
			handle
				.take(range.end.saturating_sub(range.start))
				.read_to_end(&mut bytes)?;
			Ok(bytes)
		})
		.await?;
		Ok(Bytes::from(bytes))
	}

	fn class(&self) -> ProviderClass {
		ProviderClass::Local
	}

	fn max_read(&self) -> u64 {
		4 * 1024 * 1024
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_rename_moves_everything_beneath_it() {
		let (from, to) = (Path::new("a"), Path::new("b/c"));
		assert_eq!(moved(Path::new("a"), from, to), Some(PathBuf::from("b/c")));
		assert_eq!(
			moved(Path::new("a/x/y.md"), from, to),
			Some(PathBuf::from("b/c/x/y.md"))
		);
		assert_eq!(moved(Path::new("ab/x.md"), from, to), None);
	}
}
