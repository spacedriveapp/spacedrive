//! Capturing a worktree and committing the result.
//!
//! [`capture`] reads git state, uploads every object the snapshot needs and
//! returns a sealed record. [`commit`] is the single step that makes it
//! visible, by moving the entry's head. A capture that fails or is cancelled
//! leaves only objects no head names, which the next capture reuses.

use std::{
	collections::{HashMap, HashSet},
	ffi::OsString,
	io::Read,
	path::{Path, PathBuf},
	time::{Duration, SystemTime},
};

use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::{
	git::GitRunner,
	record::*,
	repo::{self, Layout},
	select::{Selector, Verdict},
	status::{self, StatusRecord},
	store::{
		BytesSource, EntryKey, FileSource, HeadExpect, HeadRef, NewHead, ObjectKind, SnapshotStore,
		StoreError,
	},
};

/// A worktree registered for snapshots.
#[derive(Debug, Clone)]
pub struct WorktreeEntry {
	pub id: Uuid,
	pub root: PathBuf,
}

#[derive(Debug, Clone)]
pub struct CaptureOptions {
	/// Globs for ignored files that travel anyway.
	pub carry: Vec<String>,
	/// Globs that never travel.
	pub scratch: Vec<String>,
	pub limits: CaptureLimits,
	/// A directory in Spacedrive's own data folder for bundles and packs
	/// while they upload. Never inside the worktree.
	pub spool_dir: PathBuf,
}

impl CaptureOptions {
	pub fn new(spool_dir: impl Into<PathBuf>) -> Self {
		Self {
			carry: Vec::new(),
			scratch: Vec::new(),
			limits: CaptureLimits::default(),
			spool_dir: spool_dir.into(),
		}
	}
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureLimits {
	pub max_file_bytes: u64,
	pub max_untracked_files: u32,
	/// Untracked files under one top-level directory.
	pub max_dir_files: u32,
	/// New content uploaded by one capture.
	pub max_total_bytes: u64,
	pub max_bundle_bytes: u64,
	pub git_timeout: Duration,
}

impl Default for CaptureLimits {
	fn default() -> Self {
		Self {
			max_file_bytes: 512 << 20,
			max_untracked_files: 50_000,
			max_dir_files: 10_000,
			max_total_bytes: 4 << 30,
			max_bundle_bytes: 2 << 30,
			git_timeout: Duration::from_secs(60),
		}
	}
}

/// Who is capturing and why. Assigned by the caller.
#[derive(Debug, Clone)]
pub struct CaptureContext {
	pub seq: u64,
	pub epoch: u64,
	/// The device committing, checked by the store against the head's holder.
	pub holder: String,
	pub trigger: Trigger,
	pub actor: Option<String>,
}

/// File identity that, when unchanged, lets capture reuse a hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatKey {
	pub size: u64,
	pub mtime_ns: i128,
	/// Status change time, which a rewrite that restores the old mtime
	/// still moves. Zero where the platform has none.
	pub ctime_ns: i128,
	pub inode: u64,
}

impl StatKey {
	fn newest_ns(&self) -> i128 {
		self.mtime_ns.max(self.ctime_ns)
	}
}

/// A committed head and the digest of the record it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedHead {
	pub record: ObjectId,
	pub digest: ObjectId,
	pub epoch: u64,
	pub holder: String,
}

impl CommittedHead {
	/// Whether a capture with this digest under `ctx` would change nothing.
	/// A new epoch or holder must still commit, so that a handoff moves
	/// authority even when no file changed.
	fn same(&self, digest: ObjectId, ctx: &CaptureContext) -> bool {
		self.digest == digest && self.epoch == ctx.epoch && self.holder == ctx.holder
	}
}

/// State carried between captures of one entry. Losing it costs a full
/// rehash, never correctness.
#[derive(Debug, Clone, Default)]
pub struct PriorState {
	/// The head this entry was last committed at, as far as this process knows.
	pub committed: Option<CommittedHead>,
	pub stat_cache: HashMap<RepoPath, (StatKey, ObjectId)>,
	pub bundle: Option<Bundle>,
	/// Key and object of the last stash pack.
	pub stash_pack: Option<(ObjectId, ObjectRef)>,
}

#[derive(Debug, Clone)]
pub struct Captured {
	pub record: WorktreeSnapshot,
	pub record_id: ObjectId,
	/// Every object the record names, the record included.
	pub referenced: Vec<ObjectId>,
	pub uploaded_bytes: u64,
	pub reused_bytes: u64,
	/// Ignored directories, collapsed, for a scheduler to filter change events.
	pub ignored_dirs: Vec<RepoPath>,
	/// The digest equals the last committed record's.
	pub unchanged: bool,
	stash_key: Option<ObjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
	Committed(HeadRef),
	Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
	#[error("not a git worktree")]
	NotAGitWorktree,
	#[error("the root is inside a git worktree but is not its top level")]
	RootNotToplevel,
	#[error("git unavailable: {0}")]
	GitUnavailable(String),
	#[error("{cmd} exited with {code:?}: {stderr_tail}")]
	GitFailed {
		cmd: String,
		code: Option<i32>,
		stderr_tail: String,
	},
	#[error("refused to run git: {0}")]
	GitRefused(String),
	#[error("{0} timed out")]
	Timeout(String),
	#[error("invalid pattern: {0}")]
	InvalidPattern(String),
	#[error(transparent)]
	Store(#[from] StoreError),
	#[error("the store does not encrypt before upload")]
	NotEncrypted,
	#[error("io: {0}")]
	Io(String),
	/// The repository's history moved while capture read it. Nothing was
	/// committed; capturing again picks up the new state.
	#[error("concurrent change: {0}")]
	ConcurrentChange(String),
	#[error("cancelled")]
	Cancelled,
}

fn io_err(e: std::io::Error) -> CaptureError {
	CaptureError::Io(e.to_string())
}

fn os(args: &[&str]) -> Vec<OsString> {
	args.iter().map(OsString::from).collect()
}

/// Two seconds, git's window for timestamps too close to trust.
const RACY_WINDOW_NS: i128 = 2_000_000_000;
const HASH_ATTEMPTS: usize = 3;
const MISSING_BATCH: usize = 1000;

/// Removes the per-capture spool directory however capture ends.
struct Spool(PathBuf);

impl Drop for Spool {
	fn drop(&mut self) {
		let _ = std::fs::remove_dir_all(&self.0);
	}
}

/// A file waiting to be hashed and uploaded.
struct Pending {
	change: usize,
	path: RepoPath,
	abs: PathBuf,
	key: StatKey,
	size: u64,
	id: Option<ObjectId>,
}

struct Run<'a> {
	entry: EntryKey,
	opts: &'a CaptureOptions,
	store: &'a dyn SnapshotStore,
	git: GitRunner,
	layout: Layout,
	spool: PathBuf,
	started_ns: i128,
	prior: &'a mut PriorState,
	selector: Selector,
	complete: bool,
	skipped: Vec<Skipped>,
	warnings: HashSet<Warning>,
	changes: Vec<FileChange>,
	queued: Vec<(RepoPath, ChangeOrigin, bool)>,
	pending: Vec<Pending>,
	uploaded: u64,
	reused: u64,
	new_bytes: u64,
}

fn stat_key(meta: &std::fs::Metadata) -> StatKey {
	#[cfg(unix)]
	{
		use std::os::unix::fs::MetadataExt;
		StatKey {
			size: meta.len(),
			mtime_ns: meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128,
			ctime_ns: meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128,
			inode: meta.ino(),
		}
	}
	#[cfg(not(unix))]
	{
		let mtime_ns = meta
			.modified()
			.ok()
			.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
			.map(|d| d.as_nanos() as i128)
			.unwrap_or(0);
		StatKey {
			size: meta.len(),
			mtime_ns,
			ctime_ns: 0,
			inode: 0,
		}
	}
}

fn is_exec(meta: &std::fs::Metadata) -> bool {
	#[cfg(unix)]
	{
		use std::os::unix::fs::PermissionsExt;
		meta.permissions().mode() & 0o111 != 0
	}
	#[cfg(not(unix))]
	{
		let _ = meta;
		false
	}
}

#[cfg(unix)]
fn link_target(path: &Path) -> std::io::Result<Vec<u8>> {
	use std::os::unix::ffi::OsStrExt;
	Ok(std::fs::read_link(path)?.as_os_str().as_bytes().to_vec())
}

#[cfg(not(unix))]
fn link_target(path: &Path) -> std::io::Result<Vec<u8>> {
	Ok(std::fs::read_link(path)?
		.to_string_lossy()
		.replace('\\', "/")
		.into_bytes())
}

/// Hashes a file, returning its id and the stat it was read under, or `None`
/// when the file kept changing while being read.
fn hash_stable(path: &Path) -> std::io::Result<Option<(ObjectId, StatKey)>> {
	for _ in 0..HASH_ATTEMPTS {
		let before = stat_key(&std::fs::symlink_metadata(path)?);
		let mut file = std::fs::File::open(path)?;
		let mut hasher = blake3::Hasher::new();
		let mut buf = vec![0u8; 256 * 1024];
		let mut read = 0u64;
		loop {
			let n = file.read(&mut buf)?;
			if n == 0 {
				break;
			}
			read += n as u64;
			hasher.update(&buf[..n]);
		}
		let after = stat_key(&std::fs::symlink_metadata(path)?);
		if before == after && read == after.size {
			return Ok(Some((hasher.finalize().into(), after)));
		}
	}
	Ok(None)
}

/// What one working-tree path is, read without following symlinks.
enum Inspection {
	Missing,
	Unreadable(String),
	Symlink(Vec<u8>),
	Special { dir: bool },
	TooLarge(u64),
	Regular { key: StatKey, exec: bool },
}

fn inspect(abs: &Path, max_file_bytes: u64) -> Inspection {
	let meta = match std::fs::symlink_metadata(abs) {
		Ok(meta) => meta,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Inspection::Missing,
		Err(e) => return Inspection::Unreadable(e.to_string()),
	};
	let file_type = meta.file_type();
	if file_type.is_symlink() {
		return match link_target(abs) {
			Ok(target) => Inspection::Symlink(target),
			Err(e) => Inspection::Unreadable(e.to_string()),
		};
	}
	if !file_type.is_file() {
		return Inspection::Special {
			dir: file_type.is_dir(),
		};
	}
	if meta.len() > max_file_bytes {
		return Inspection::TooLarge(meta.len());
	}
	if let Err(e) = std::fs::File::open(abs) {
		return Inspection::Unreadable(e.to_string());
	}
	Inspection::Regular {
		key: stat_key(&meta),
		exec: is_exec(&meta),
	}
}

impl<'a> Run<'a> {
	fn skip(&mut self, path: RepoPath, reason: SkipReason, detail: Option<String>, matters: bool) {
		if matters {
			self.complete = false;
		}
		self.skipped.push(Skipped {
			path,
			reason,
			detail,
		});
	}

	fn warn(&mut self, warning: Warning) {
		self.warnings.insert(warning);
	}

	/// Queues one working-tree path for inspection. `important` decides
	/// whether an unreadable or vanished file makes the snapshot incomplete.
	fn add_file(&mut self, path: RepoPath, origin: ChangeOrigin, important: bool) {
		self.queued.push((path, origin, important));
	}

	/// Reads metadata for every queued path off the async workers, then
	/// turns each into a change, a skip, or a file waiting to be hashed.
	async fn inspect_queued(&mut self) -> Result<(), CaptureError> {
		let queued = std::mem::take(&mut self.queued);
		let top = self.layout.top.clone();
		let max = self.opts.limits.max_file_bytes;
		let paths: Vec<PathBuf> = queued
			.iter()
			.map(|(p, _, _)| top.join(p.to_path()))
			.collect();
		let found = tokio::task::spawn_blocking(move || {
			paths
				.into_iter()
				.map(|abs| {
					let inspection = inspect(&abs, max);
					(abs, inspection)
				})
				.collect::<Vec<_>>()
		})
		.await
		.map_err(|e| CaptureError::Io(e.to_string()))?;
		for ((path, origin, important), (abs, inspection)) in queued.into_iter().zip(found) {
			self.apply(path, origin, important, abs, inspection);
		}
		Ok(())
	}

	fn apply(
		&mut self,
		path: RepoPath,
		origin: ChangeOrigin,
		important: bool,
		abs: PathBuf,
		inspection: Inspection,
	) {
		match inspection {
			Inspection::Missing => {
				if origin == ChangeOrigin::Untracked || origin == ChangeOrigin::Carried {
					self.skip(path, SkipReason::Vanished, None, important);
				} else {
					self.changes.push(FileChange {
						path,
						origin: if origin == ChangeOrigin::Conflicted {
							origin
						} else {
							ChangeOrigin::Deleted
						},
						entry: None,
					});
				}
			}
			Inspection::Unreadable(e) => {
				self.skip(path, SkipReason::Unreadable, Some(e), important)
			}
			Inspection::Symlink(target) => {
				let hash = ObjectId::of(&target);
				self.changes.push(FileChange {
					path,
					origin,
					entry: Some(FileEntry {
						size: target.len() as u64,
						kind: EntryKind::Symlink {
							target: RepoPath(target),
						},
						hash,
						content: None,
					}),
				});
			}
			Inspection::Special { dir } => {
				let detail = dir.then(|| "a directory, such as a nested repository".into());
				self.skip(path, SkipReason::SpecialFile, detail, false);
			}
			Inspection::TooLarge(size) => self.skip(
				path,
				SkipReason::FileTooLarge,
				Some(format!("{size} bytes")),
				true,
			),
			Inspection::Regular { key, exec } => {
				let cached = self
					.prior
					.stat_cache
					.get(&path)
					.filter(|(k, _)| {
						*k == key && self.started_ns - key.newest_ns() > RACY_WINDOW_NS
					})
					.map(|(_, id)| *id);
				self.changes.push(FileChange {
					path: path.clone(),
					origin,
					entry: Some(FileEntry {
						kind: EntryKind::Regular { exec },
						size: key.size,
						hash: ObjectId::default(),
						content: None,
					}),
				});
				self.pending.push(Pending {
					change: self.changes.len() - 1,
					path,
					abs,
					key,
					size: key.size,
					id: cached,
				});
			}
		}
	}

	/// Hashes what the stat cache could not vouch for, then uploads what the
	/// store does not have.
	async fn upload_files(&mut self) -> Result<(), CaptureError> {
		let pending = std::mem::take(&mut self.pending);
		let mut ready: Vec<Pending> = Vec::with_capacity(pending.len());
		for mut item in pending {
			if item.id.is_none() {
				let abs = item.abs.clone();
				let hashed = tokio::task::spawn_blocking(move || hash_stable(&abs))
					.await
					.map_err(|e| CaptureError::Io(e.to_string()))?;
				match hashed {
					Ok(Some((id, key))) => {
						item.id = Some(id);
						item.key = key;
						item.size = key.size;
					}
					Ok(None) => match self.copy_to_spool(&item).await? {
						Some((id, size, spooled)) => {
							self.warn(Warning::FileChangedDuringCapture);
							item.id = Some(id);
							item.size = size;
							item.abs = spooled;
						}
						None => {
							self.mark_unusable(&item, SkipReason::Vanished);
							continue;
						}
					},
					Err(e) => {
						let reason = if e.kind() == std::io::ErrorKind::NotFound {
							SkipReason::Vanished
						} else {
							SkipReason::Unreadable
						};
						self.mark_unusable(&item, reason);
						continue;
					}
				}
			}
			ready.push(item);
		}

		let ids: Vec<ObjectId> = ready.iter().filter_map(|p| p.id).collect();
		let mut missing = HashSet::new();
		for chunk in ids.chunks(MISSING_BATCH) {
			missing.extend(self.store.missing(self.entry, chunk).await?);
		}

		let mut uploaded_now = HashSet::new();
		for mut item in ready {
			let mut id = item.id.expect("hashed above");
			if missing.contains(&id) && !uploaded_now.contains(&id) {
				if self.new_bytes + item.size > self.opts.limits.max_total_bytes {
					self.mark_unusable(&item, SkipReason::UntrackedBudget);
					continue;
				}
				match self.put_file(&mut item).await? {
					Some(stored) => id = stored,
					None => {
						self.mark_unusable(&item, SkipReason::Vanished);
						continue;
					}
				}
				self.new_bytes += item.size;
				uploaded_now.insert(id);
			} else {
				self.reused += item.size;
			}
			if item.abs.starts_with(&self.spool) {
				self.prior.stat_cache.remove(&item.path);
			} else {
				self.prior
					.stat_cache
					.insert(item.path.clone(), (item.key, id));
			}
			let change = &mut self.changes[item.change];
			if let Some(entry) = change.entry.as_mut() {
				entry.size = item.size;
				entry.hash = id;
				entry.content = Some(ObjectRef {
					id,
					size: item.size,
				});
			}
		}
		self.changes.retain(|c| {
			!matches!(
				&c.entry,
				Some(FileEntry {
					kind: EntryKind::Regular { .. },
					content: None,
					..
				})
			)
		});
		Ok(())
	}

	fn mark_unusable(&mut self, item: &Pending, reason: SkipReason) {
		let origin = self.changes[item.change].origin;
		let important = !matches!(origin, ChangeOrigin::Untracked);
		let matters = important || matches!(reason, SkipReason::UntrackedBudget);
		self.skip(item.path.clone(), reason, None, matters);
		self.prior.stat_cache.remove(&item.path);
	}

	/// Uploads one file, retrying when it changes under the store's read.
	/// After the retries, uploads a private copy so the stored bytes always
	/// match their hash.
	async fn put_file(&mut self, item: &mut Pending) -> Result<Option<ObjectId>, CaptureError> {
		for _ in 0..HASH_ATTEMPTS {
			let id = item.id.expect("hashed");
			let source = FileSource {
				path: item.abs.clone(),
				size: item.size,
			};
			match self
				.store
				.put(self.entry, id, ObjectKind::FileContent, &source)
				.await
			{
				Ok(receipt) => {
					if receipt.stored {
						self.uploaded += item.size;
					}
					return Ok(Some(id));
				}
				Err(StoreError::HashMismatch) => {
					let abs = item.abs.clone();
					match tokio::task::spawn_blocking(move || hash_stable(&abs))
						.await
						.map_err(|e| CaptureError::Io(e.to_string()))?
					{
						Ok(Some((id, key))) => {
							item.id = Some(id);
							item.key = key;
							item.size = key.size;
						}
						Ok(None) => break,
						Err(_) => return Ok(None),
					}
				}
				Err(e) => return Err(e.into()),
			}
		}
		let Some((id, size, spooled)) = self.copy_to_spool(item).await? else {
			return Ok(None);
		};
		self.warn(Warning::FileChangedDuringCapture);
		item.abs = spooled;
		item.size = size;
		item.id = Some(id);
		let receipt = self
			.store
			.put(
				self.entry,
				id,
				ObjectKind::FileContent,
				&FileSource {
					path: item.abs.clone(),
					size,
				},
			)
			.await?;
		if receipt.stored {
			self.uploaded += size;
		}
		Ok(Some(id))
	}

	/// Copies a file that keeps changing into the spool and hashes the copy,
	/// which holds one consistent read.
	async fn copy_to_spool(
		&self,
		item: &Pending,
	) -> Result<Option<(ObjectId, u64, PathBuf)>, CaptureError> {
		let target = self.spool.join(format!("file-{}", Uuid::new_v4().simple()));
		let source = item.abs.clone();
		let copy_target = target.clone();
		let result = tokio::task::spawn_blocking(move || -> std::io::Result<(ObjectId, u64)> {
			std::fs::copy(&source, &copy_target)?;
			let bytes = std::fs::read(&copy_target)?;
			Ok((ObjectId::of(&bytes), bytes.len() as u64))
		})
		.await
		.map_err(|e| CaptureError::Io(e.to_string()))?;
		Ok(result.ok().map(|(id, size)| (id, size, target)))
	}

	/// Puts a spool file and returns its reference, or `None` when uploading
	/// it would pass the capture's new-content budget.
	async fn put_spooled(
		&mut self,
		path: &Path,
		kind: ObjectKind,
	) -> Result<Option<ObjectRef>, CaptureError> {
		let owned = path.to_path_buf();
		let (id, size) =
			tokio::task::spawn_blocking(move || -> std::io::Result<(ObjectId, u64)> {
				let mut file = std::fs::File::open(&owned)?;
				let mut hasher = blake3::Hasher::new();
				let size = std::io::copy(&mut file, &mut hasher)?;
				Ok((hasher.finalize().into(), size))
			})
			.await
			.map_err(|e| CaptureError::Io(e.to_string()))?
			.map_err(io_err)?;
		if self.store.missing(self.entry, &[id]).await?.is_empty() {
			self.reused += size;
		} else {
			if self.new_bytes + size > self.opts.limits.max_total_bytes {
				return Ok(None);
			}
			self.new_bytes += size;
			let receipt = self
				.store
				.put(
					self.entry,
					id,
					kind,
					&FileSource {
						path: path.to_path_buf(),
						size,
					},
				)
				.await?;
			if receipt.stored {
				self.uploaded += size;
			}
		}
		Ok(Some(ObjectRef { id, size }))
	}

	/// Whether the store still holds an object a prior capture uploaded.
	async fn still_stored(&self, id: ObjectId) -> Result<bool, CaptureError> {
		Ok(self.store.missing(self.entry, &[id]).await?.is_empty())
	}

	async fn remote_tips(&self) -> Result<Vec<(String, Oid)>, CaptureError> {
		let out = self
			.git
			.run_str(&[
				"for-each-ref",
				"--format=%(refname)%00%(objectname)",
				"refs/remotes",
			])
			.await?;
		let mut tips = Vec::new();
		for line in out.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
			let mut parts = line.split(|&b| b == 0);
			let (Some(name), Some(oid)) = (parts.next(), parts.next()) else {
				continue;
			};
			if let Some(oid) = Oid::parse(&String::from_utf8_lossy(oid)) {
				tips.push((String::from_utf8_lossy(name).into_owned(), oid));
			}
		}
		Ok(tips)
	}

	async fn count(&self, args: &[OsString]) -> Result<u32, CaptureError> {
		let out = self.git.run(args).await?;
		Ok(String::from_utf8_lossy(&out).trim().parse().unwrap_or(0))
	}

	async fn choose_base(
		&self,
		head_oid: &Oid,
		branch: Option<&str>,
		remotes: &[Remote],
		tips: &[(String, Oid)],
	) -> Result<Option<(Oid, BaseSource, String)>, CaptureError> {
		let tip = |name: &str| tips.iter().find(|(n, _)| n == name).map(|(_, o)| o.clone());
		if let Some(branch) = branch {
			let out = self
				.git
				.run_str(&["for-each-ref", "--format=%(upstream)", branch])
				.await?;
			let upstream = String::from_utf8_lossy(&out).trim().to_string();
			if let Some(oid) = tip(&upstream) {
				return Ok(Some((oid, BaseSource::Upstream, upstream)));
			}
		}
		let mut names: Vec<&str> = remotes.iter().map(|r| r.name.as_str()).collect();
		names.sort_by_key(|n| (*n != "origin", n.to_string()));
		for name in names {
			let default = format!("refs/remotes/{name}/HEAD");
			if let Some(oid) = tip(&default) {
				return Ok(Some((oid, BaseSource::RemoteDefault, default)));
			}
		}
		let mut best: Option<(u32, Oid, String)> = None;
		for (name, oid) in tips {
			if name.ends_with("/HEAD") {
				continue;
			}
			let out = self
				.git
				.run(&os(&[
					"rev-list",
					"--count",
					"--left-right",
					&format!("{}...{}", oid, head_oid),
				]))
				.await?;
			let text = String::from_utf8_lossy(&out);
			let mut parts = text.split_whitespace();
			let left: u32 = parts
				.next()
				.and_then(|v| v.parse().ok())
				.unwrap_or(u32::MAX);
			let right: u32 = parts
				.next()
				.and_then(|v| v.parse().ok())
				.unwrap_or(u32::MAX);
			if left == 0 && best.as_ref().map_or(true, |(d, _, _)| right < *d) {
				best = Some((right, oid.clone(), name.clone()));
			}
		}
		Ok(best.map(|(_, oid, name)| (oid, BaseSource::NearestRemoteRef, name)))
	}

	/// Bundles every commit reachable from the given refs and commits that no
	/// remote-tracking ref reaches. Reuses the prior bundle when the inputs
	/// are the same.
	async fn bundle(
		&mut self,
		refs: Vec<String>,
		commits: Vec<String>,
		tips: &[(String, Oid)],
		head: Option<&Oid>,
	) -> Result<Option<Bundle>, CaptureError> {
		let mut revs: Vec<String> = refs.clone();
		revs.extend(commits.iter().cloned());
		if revs.is_empty() {
			return Ok(None);
		}
		let mut resolve = os(&["rev-parse"]);
		resolve.extend(revs.iter().map(OsString::from));
		let resolved = String::from_utf8_lossy(&self.git.run(&resolve).await?).into_owned();
		let resolved: Vec<&str> = resolved.lines().collect();
		let pinned = |name: &str| name == "HEAD" || name.starts_with("refs/heads/");
		if let Some(head) = head {
			for (name, oid) in revs.iter().zip(&resolved) {
				if name == "HEAD" && *oid != head.as_str() {
					return Err(CaptureError::ConcurrentChange(
						"HEAD moved during capture".into(),
					));
				}
			}
		}
		let mut count_args = os(&["rev-list", "--count"]);
		count_args.extend(resolved.iter().map(OsString::from));
		count_args.extend(os(&["--not", "--remotes", "--"]));
		let commits_ahead = self.count(&count_args).await?;
		if commits_ahead == 0 {
			return Ok(None);
		}

		let mut inputs: Vec<String> = revs
			.iter()
			.zip(&resolved)
			.map(|(name, oid)| format!("{name} {oid}"))
			.collect();
		inputs.sort();
		let mut exclusions: Vec<&str> = tips.iter().map(|(_, o)| o.as_str()).collect();
		exclusions.sort();
		exclusions.dedup();
		let mut hasher = blake3::Hasher::new();
		hasher.update(b"bundle-v1\n");
		for line in &inputs {
			hasher.update(line.as_bytes());
			hasher.update(b"\n");
		}
		hasher.update(b"--not\n");
		for oid in &exclusions {
			hasher.update(oid.as_bytes());
			hasher.update(b"\n");
		}
		let key: ObjectId = hasher.finalize().into();

		if let Some(prior) = self.prior.bundle.clone() {
			if prior.key == key && self.still_stored(prior.object.id).await? {
				self.reused += prior.object.size;
				return Ok(Some(prior));
			}
		}

		let path = self.spool.join("unpushed.bundle");
		let mut args = os(&["bundle", "create"]);
		args.push(path.clone().into_os_string());
		args.extend(revs.iter().map(OsString::from));
		args.extend(os(&["--not", "--remotes"]));
		if let Err(e) = self.git.run(&args).await {
			if self.layout.shallow {
				self.warn(Warning::ShallowRepo);
				self.skip(
					RepoPath::from("HEAD"),
					SkipReason::Unreadable,
					Some(e.to_string()),
					true,
				);
				return Ok(None);
			}
			return Err(e);
		}
		let size = std::fs::metadata(&path).map_err(io_err)?.len();
		if size > self.opts.limits.max_bundle_bytes {
			self.skip(
				RepoPath::from("refs"),
				SkipReason::UntrackedBudget,
				Some(format!("unpushed commits bundle is {size} bytes")),
				true,
			);
			return Ok(None);
		}
		let mut header = vec![0u8; 64 * 1024];
		let read = {
			let mut file = tokio::fs::File::open(&path).await.map_err(io_err)?;
			file.read(&mut header).await.map_err(io_err)?
		};
		header.truncate(read);
		let end = header
			.windows(2)
			.position(|w| w == b"\n\n")
			.map(|p| p + 1)
			.unwrap_or(header.len());
		let header = &header[..end];
		let mut bundle_refs = Vec::new();
		for line in header.split(|&b| b == b'\n').skip(1) {
			if line.is_empty() || line[0] == b'-' || line[0] == b'@' || line[0] == b'#' {
				continue;
			}
			let text = String::from_utf8_lossy(line);
			if let Some((oid, name)) = text.split_once(' ') {
				if let Some(oid) = Oid::parse(oid) {
					bundle_refs.push(BundleRef {
						name: name.to_string(),
						oid,
					});
				}
			}
		}
		for bundled in &bundle_refs {
			let expected = revs
				.iter()
				.zip(&resolved)
				.find(|(name, _)| **name == bundled.name && pinned(name));
			if let Some((_, oid)) = expected {
				if bundled.oid.as_str() != *oid {
					return Err(CaptureError::ConcurrentChange(format!(
						"{} moved during capture",
						bundled.name
					)));
				}
			}
		}
		let object = self.put_spooled(&path, ObjectKind::Bundle).await?;
		let _ = std::fs::remove_file(&path);
		let Some(object) = object else {
			self.skip(
				RepoPath::from("refs"),
				SkipReason::UntrackedBudget,
				Some("unpushed commits bundle is over the capture budget".into()),
				true,
			);
			return Ok(None);
		};
		let bundle = Bundle {
			object,
			refs: bundle_refs,
			prerequisites: status::bundle_prerequisites(header),
			commits: commits_ahead,
			full_history: tips.is_empty(),
			key,
		};
		self.prior.bundle = Some(bundle.clone());
		Ok(Some(bundle))
	}

	async fn stashes(
		&mut self,
		tips: &[(String, Oid)],
	) -> Result<(Vec<Stash>, Option<ObjectRef>, Option<ObjectId>), CaptureError> {
		let exists = self
			.git
			.run_str(&["for-each-ref", "--format=%(refname)", "refs/stash"])
			.await?;
		if exists.iter().all(|b| b.is_ascii_whitespace()) {
			return Ok((Vec::new(), None, None));
		}
		let out = self
			.git
			.run_str(&[
				"reflog",
				"show",
				"-z",
				"--format=%H %gs",
				"refs/stash",
				"--",
			])
			.await?;
		let mut stashes = Vec::new();
		for (index, record) in out.split(|&b| b == 0).filter(|r| !r.is_empty()).enumerate() {
			let text = String::from_utf8_lossy(record);
			let text = text.trim_matches('\n');
			let (oid, message) = text.split_once(' ').unwrap_or((text, ""));
			let Some(oid) = Oid::parse(oid) else {
				continue;
			};
			stashes.push(Stash {
				index: index as u32,
				oid,
				message: message.to_string(),
			});
		}
		if stashes.is_empty() {
			return Ok((stashes, None, None));
		}
		let mut exclusions: Vec<&str> = tips.iter().map(|(_, o)| o.as_str()).collect();
		exclusions.sort();
		exclusions.dedup();
		let mut hasher = blake3::Hasher::new();
		hasher.update(b"stash-pack-v1\n");
		for stash in &stashes {
			hasher.update(stash.oid.as_str().as_bytes());
			hasher.update(b"\n");
		}
		hasher.update(b"--not\n");
		for oid in &exclusions {
			hasher.update(oid.as_bytes());
			hasher.update(b"\n");
		}
		let key: ObjectId = hasher.finalize().into();
		if let Some((prior_key, object)) = self.prior.stash_pack {
			if prior_key == key && self.still_stored(object.id).await? {
				self.reused += object.size;
				return Ok((stashes, Some(object), Some(key)));
			}
		}
		let mut input = String::new();
		for stash in &stashes {
			input.push_str(stash.oid.as_str());
			input.push('\n');
		}
		for oid in &exclusions {
			input.push('^');
			input.push_str(oid);
			input.push('\n');
		}
		let path = self.spool.join("stashes.pack");
		self.git
			.run_to_file(
				&os(&["pack-objects", "--revs", "--stdout", "-q"]),
				Some(input.into_bytes()),
				&path,
			)
			.await?;
		let object = self.put_spooled(&path, ObjectKind::StashPack).await?;
		let _ = std::fs::remove_file(&path);
		if object.is_none() {
			self.skip(
				RepoPath::from("refs/stash"),
				SkipReason::UntrackedBudget,
				Some("stash pack is over the capture budget".into()),
				true,
			);
			return Ok((stashes, None, None));
		}
		Ok((stashes, object, Some(key)))
	}

	/// Stores a staged blob from the object database, under the same
	/// secret-name rule as the working file.
	async fn staged_blob(
		&mut self,
		path: &RepoPath,
		oid: &Oid,
	) -> Result<Option<ObjectRef>, CaptureError> {
		if let Verdict::Skip(reason) = self.selector.tracked(path) {
			self.skip(path.clone(), reason, Some("staged content".into()), true);
			return Ok(None);
		}
		let size_out = self.git.run_str(&["cat-file", "-s", oid.as_str()]).await?;
		let size: u64 = String::from_utf8_lossy(&size_out)
			.trim()
			.parse()
			.unwrap_or(0);
		if size > self.opts.limits.max_file_bytes {
			self.skip(
				path.clone(),
				SkipReason::FileTooLarge,
				Some(format!("staged blob is {size} bytes")),
				true,
			);
			return Ok(None);
		}
		let spooled = self.spool.join(format!("blob-{}", Uuid::new_v4().simple()));
		self.git
			.run_to_file(&os(&["cat-file", "blob", oid.as_str()]), None, &spooled)
			.await?;
		let object = self.put_spooled(&spooled, ObjectKind::FileContent).await?;
		let _ = std::fs::remove_file(&spooled);
		if object.is_none() {
			self.skip(
				path.clone(),
				SkipReason::UntrackedBudget,
				Some("staged blob is over the capture budget".into()),
				true,
			);
		}
		Ok(object)
	}

	async fn submodule_dirty(&self, path: &RepoPath) -> Result<(bool, bool), CaptureError> {
		let mut sub = self.git.at(self.layout.top.join(path.to_path()));
		sub.neutralize_filters().await?;
		let out = sub
			.run_str(&[
				"status",
				"--porcelain=v2",
				"-z",
				"--untracked-files=normal",
				"--ignore-submodules=dirty",
			])
			.await?;
		let records = status::parse_status(&out).map_err(CaptureError::Io)?;
		let modified = records
			.iter()
			.any(|r| matches!(r, StatusRecord::Changed(_) | StatusRecord::Unmerged(_)));
		let untracked = records
			.iter()
			.any(|r| matches!(r, StatusRecord::Untracked(_)));
		Ok((modified, untracked))
	}
}

/// Captures a worktree and uploads everything its record names. Nothing is
/// visible until [`commit`].
pub async fn capture(
	entry: &WorktreeEntry,
	opts: &CaptureOptions,
	ctx: &CaptureContext,
	prior: &mut PriorState,
	store: &dyn SnapshotStore,
) -> Result<Captured, CaptureError> {
	if !store.capabilities().encrypts_before_upload {
		return Err(CaptureError::NotEncrypted);
	}
	let selector = Selector::new(&opts.carry, &opts.scratch)?;
	let started_ns = SystemTime::now()
		.duration_since(SystemTime::UNIX_EPOCH)
		.map(|d| d.as_nanos() as i128)
		.unwrap_or(0);
	let taken_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

	std::fs::create_dir_all(&opts.spool_dir).map_err(io_err)?;
	let spool_root = opts.spool_dir.canonicalize().map_err(io_err)?;
	let spool = spool_root.join(format!("capture-{}", Uuid::new_v4().simple()));
	std::fs::create_dir_all(&spool).map_err(io_err)?;
	let _cleanup = Spool(spool.clone());

	let mut git = GitRunner::new(&entry.root, &spool, opts.limits.git_timeout);
	let layout = repo::resolve(&git, &entry.root).await?;
	let filters = git.neutralize_filters().await?;

	let mut run = Run {
		entry: EntryKey(entry.id),
		opts,
		store,
		git,
		layout,
		spool,
		started_ns,
		prior,
		selector,
		complete: true,
		skipped: Vec::new(),
		warnings: HashSet::new(),
		changes: Vec::new(),
		queued: Vec::new(),
		pending: Vec::new(),
		uploaded: 0,
		reused: 0,
		new_bytes: 0,
	};

	let layout = run.layout.clone();
	let (locked, op) = tokio::task::spawn_blocking(move || {
		(
			repo::lock_present(&layout),
			repo::operation_state(&layout.git_dir),
		)
	})
	.await
	.map_err(|e| CaptureError::Io(e.to_string()))?;
	if locked {
		run.warn(Warning::IndexLockPresent);
	}
	if run.layout.shallow {
		run.warn(Warning::ShallowRepo);
	}

	// Head and tracked changes.
	let status_out = run
		.git
		.run_str(&[
			"status",
			"--porcelain=v2",
			"-z",
			"--branch",
			"--untracked-files=no",
			"--no-renames",
			"--ignore-submodules=dirty",
		])
		.await?;
	let records = status::parse_status(&status_out).map_err(CaptureError::Io)?;
	let headers = status::branch_headers(&records);
	let symbolic = run
		.git
		.run_allow(&os(&["symbolic-ref", "-q", "HEAD"]), &[1])
		.await?;
	let branch_ref = (symbolic.code == Some(0))
		.then(|| String::from_utf8_lossy(&symbolic.stdout).trim().to_string())
		.filter(|s| !s.is_empty());
	let head = match (&branch_ref, &headers.oid) {
		(Some(name), oid) => HeadState::Branch {
			name: name.clone(),
			oid: oid.clone(),
			upstream: headers.upstream.clone(),
			ahead: headers.ahead,
			behind: headers.behind,
		},
		(None, Some(oid)) => HeadState::Detached { oid: oid.clone() },
		(None, None) => return Err(CaptureError::NotAGitWorktree),
	};

	let remotes = repo::remotes(&run.git).await?;
	let sparse = repo::config_bool(&run.git, "core.sparseCheckout").await?;
	if sparse {
		run.warn(Warning::SparseCheckout);
		run.complete = false;
	}
	let lfs = {
		let mut stream = run
			.git
			.stream(&os(&["ls-files", "-z", "--", ":(attr:filter=lfs)"]))
			.await?;
		let found = stream.next().await?.is_some();
		stream.kill().await;
		found
	};
	if lfs {
		// Restore does not rebuild LFS content, so such a snapshot is never
		// complete, whether or not git-lfs is installed here.
		run.warn(Warning::LfsUnsupported);
		run.complete = false;
		if !filters.iter().any(|f| f == "lfs") || !repo::lfs_binary_present() {
			run.warn(Warning::GitLfsMissing);
		}
	}

	if op.truncated {
		run.warn(Warning::OperationStateTruncated);
		run.complete = false;
	}

	let mut status_entries: Vec<RepoPath> = Vec::new();
	let mut worktree_differs: HashSet<RepoPath> = HashSet::new();
	let mut submodule_commits: HashMap<RepoPath, bool> = HashMap::new();
	let mut tracked = Vec::new();
	for record in &records {
		match record {
			StatusRecord::Changed(c) => {
				status_entries.push(RepoPath(c.raw.clone()));
				if c.sub.starts_with('S') {
					submodule_commits
						.insert(c.path.clone(), c.sub.as_bytes().get(1) == Some(&b'C'));
					continue;
				}
				if c.xy[1] != b'.' {
					worktree_differs.insert(c.path.clone());
				}
				let origin = if c.mode_worktree == 0 {
					ChangeOrigin::Deleted
				} else if c.xy.contains(&b'T') {
					ChangeOrigin::TypeChanged
				} else {
					ChangeOrigin::Modified
				};
				tracked.push((c.path.clone(), origin));
			}
			StatusRecord::Unmerged(u) => {
				status_entries.push(RepoPath(u.raw.clone()));
				worktree_differs.insert(u.path.clone());
				tracked.push((u.path.clone(), ChangeOrigin::Conflicted));
			}
			_ => {}
		}
	}
	for (path, origin) in tracked {
		match run.selector.tracked(&path) {
			Verdict::Include => {
				if origin == ChangeOrigin::Deleted {
					run.changes.push(FileChange {
						path,
						origin,
						entry: None,
					});
				} else {
					run.add_file(path, origin, true);
				}
			}
			Verdict::Skip(reason) => {
				let matters = origin != ChangeOrigin::Deleted;
				if matters {
					run.skip(path, reason, Some("tracked change".into()), true);
				} else {
					run.changes.push(FileChange {
						path,
						origin,
						entry: None,
					});
				}
			}
			Verdict::Leave => {}
		}
	}

	// Untracked files, streamed so a huge directory never sits in memory.
	let limits = opts.limits;
	let mut untracked_total: u32 = 0;
	let mut truncated = false;
	let mut group: Option<Vec<u8>> = None;
	let mut group_paths: Vec<RepoPath> = Vec::new();
	let mut group_dropped = false;
	let mut included_untracked: Vec<RepoPath> = Vec::new();
	{
		let mut stream = run
			.git
			.stream(&os(&["ls-files", "-o", "--exclude-standard", "-z"]))
			.await?;
		loop {
			let next = stream.next().await?;
			let path = next.map(RepoPath);
			let top = path.as_ref().and_then(|p| p.top_dir().map(<[u8]>::to_vec));
			if top != group || path.is_none() {
				included_untracked.append(&mut group_paths);
				group = top.clone();
				group_dropped = false;
			}
			let Some(path) = path else {
				break;
			};
			match run.selector.untracked(&path) {
				Verdict::Include => {}
				Verdict::Skip(reason) => {
					run.skip(path, reason, None, false);
					continue;
				}
				Verdict::Leave => continue,
			}
			if group_dropped {
				continue;
			}
			untracked_total += 1;
			if untracked_total > limits.max_untracked_files {
				truncated = true;
				stream.kill().await;
				break;
			}
			if top.is_some() {
				group_paths.push(path);
				if group_paths.len() as u32 > limits.max_dir_files {
					let count = group_paths.len();
					untracked_total -= count as u32;
					group_paths.clear();
					group_dropped = true;
					let dir = RepoPath(top.clone().unwrap_or_default());
					run.skip(
						dir,
						SkipReason::DirTooManyFiles,
						Some(format!(
							"more than {} untracked files",
							limits.max_dir_files
						)),
						true,
					);
				}
			} else {
				included_untracked.push(path);
			}
		}
		if !truncated {
			stream.finish().await?;
		}
	}
	if truncated {
		run.warn(Warning::UntrackedScanTruncated);
		run.complete = false;
	}
	for path in &included_untracked {
		run.add_file(path.clone(), ChangeOrigin::Untracked, false);
	}

	if !opts.carry.is_empty() {
		let mut stream = run
			.git
			.stream(&os(&["ls-files", "-o", "-i", "--exclude-standard", "-z"]))
			.await?;
		while let Some(path) = stream.next().await? {
			let path = RepoPath(path);
			match run.selector.ignored(&path) {
				Verdict::Include => run.add_file(path, ChangeOrigin::Carried, true),
				Verdict::Skip(reason) => run.skip(path, reason, None, false),
				Verdict::Leave => {}
			}
		}
		stream.finish().await?;
	}
	let mut ignored_dirs = Vec::new();
	{
		let mut stream = run
			.git
			.stream(&os(&[
				"ls-files",
				"-o",
				"-i",
				"--exclude-standard",
				"--directory",
				"-z",
			]))
			.await?;
		while let Some(path) = stream.next().await? {
			if path.ends_with(b"/") {
				ignored_dirs.push(RepoPath(path[..path.len() - 1].to_vec()));
			}
		}
		stream.finish().await?;
	}

	run.inspect_queued().await?;
	run.upload_files().await?;
	run.changes.sort_by(|a, b| a.path.cmp(&b.path));

	// The recorded status lists only the untracked files the snapshot holds.
	let held: HashSet<&RepoPath> = run
		.changes
		.iter()
		.filter(|c| c.origin == ChangeOrigin::Untracked)
		.map(|c| &c.path)
		.collect();
	let mut untracked_records: Vec<RepoPath> = included_untracked
		.iter()
		.filter(|p| held.contains(p))
		.map(|p| {
			let mut raw = b"? ".to_vec();
			raw.extend_from_slice(p.as_bytes());
			RepoPath(raw)
		})
		.collect();
	untracked_records.sort();
	status_entries.extend(untracked_records);
	let recorded_status = RecordedStatus {
		branch: records
			.iter()
			.filter_map(|r| match r {
				StatusRecord::Header(h) => Some(h.clone()),
				_ => None,
			})
			.collect(),
		entries: status_entries,
	};

	// Staged state: differences from HEAD, then every unmerged stage.
	let mut index = Vec::new();
	let base_tree = head
		.oid()
		.map(|o| o.0.clone())
		.unwrap_or_else(|| run.layout.empty_tree().to_string());
	let diff = run
		.git
		.run(&os(&[
			"diff-index",
			"--cached",
			"--raw",
			"-z",
			"--no-renames",
			&base_tree,
			"--",
		]))
		.await?;
	for d in status::parse_raw_diff(&diff).map_err(CaptureError::Io)? {
		if d.status == b'U' {
			continue;
		}
		let (kind, mode) = if d.dst_mode == 0 {
			(IndexChangeKind::Remove, d.src_mode)
		} else {
			(IndexChangeKind::Set, d.dst_mode)
		};
		let blob = if kind == IndexChangeKind::Set
			&& d.dst_mode != 0o160000
			&& worktree_differs.contains(&d.path)
		{
			run.staged_blob(&d.path, &d.dst_oid).await?
		} else {
			None
		};
		index.push(IndexChange {
			path: d.path,
			kind,
			mode,
			oid: if kind == IndexChangeKind::Remove {
				Oid("0".repeat(d.dst_oid.0.len()))
			} else {
				d.dst_oid
			},
			stage: 0,
			blob,
		});
	}
	let unmerged = run.git.run_str(&["ls-files", "-u", "-z"]).await?;
	for staged in status::parse_staged_list(&unmerged) {
		let blob = if staged.mode == 0o160000 {
			None
		} else {
			run.staged_blob(&staged.path, &staged.oid).await?
		};
		index.push(IndexChange {
			path: staged.path,
			kind: IndexChangeKind::Set,
			mode: staged.mode,
			oid: staged.oid,
			stage: staged.stage,
			blob,
		});
	}

	// History: the base, unpushed commits and stashes.
	let tips = run.remote_tips().await?;
	if tips.is_empty() {
		run.warn(Warning::NoRemote);
	}
	let mut base = None;
	if let Some(head_oid) = head.oid() {
		let ahead_args = os(&[
			"rev-list",
			"--count",
			head_oid.as_str(),
			"--not",
			"--remotes",
			"--",
		]);
		let commits_ahead = run.count(&ahead_args).await?;
		if let Some((oid, source, remote_ref)) = run
			.choose_base(head_oid, branch_ref.as_deref(), &remotes, &tips)
			.await?
		{
			base = Some(BaseRef {
				oid,
				source,
				remote_ref,
				commits_ahead,
			});
		}
	}
	let mut bundle_refs = Vec::new();
	if head.oid().is_some() {
		bundle_refs.push("HEAD".to_string());
	}
	if let (Some(name), Some(_)) = (&branch_ref, head.oid()) {
		bundle_refs.push(name.clone());
	}
	let bisect = run
		.git
		.run_str(&["for-each-ref", "--format=%(refname)", "refs/bisect"])
		.await?;
	bundle_refs.extend(
		String::from_utf8_lossy(&bisect)
			.lines()
			.filter(|l| !l.is_empty())
			.map(str::to_string),
	);
	for name in &op.refs {
		let exists = run
			.git
			.run_allow(&os(&["rev-parse", "-q", "--verify", name]), &[1])
			.await?;
		if exists.code == Some(0) && !bundle_refs.contains(name) {
			bundle_refs.push(name.clone());
		}
	}
	let mut op_commits = Vec::new();
	for oid in &op.commits {
		let exists = run
			.git
			.run_allow(
				&os(&["rev-parse", "-q", "--verify", &format!("{oid}^{{commit}}")]),
				&[1, 128],
			)
			.await?;
		if exists.code == Some(0) {
			op_commits.push(oid.clone());
		}
	}
	let unpushed = run
		.bundle(bundle_refs, op_commits, &tips, head.oid())
		.await?;
	if unpushed.is_none() {
		run.prior.bundle = None;
	}
	let (stashes, stash_pack, stash_key) = run.stashes(&tips).await?;

	// Layout: submodules and sibling worktrees.
	let mut submodules = Vec::new();
	{
		let mut stream = run.git.stream(&os(&["ls-files", "-s", "-z"])).await?;
		let mut gitlinks = Vec::new();
		while let Some(record) = stream.next().await? {
			if record.starts_with(b"160000 ") {
				if let Some(staged) = status::parse_staged(&record) {
					if staged.stage == 0 {
						gitlinks.push(staged);
					}
				}
			}
		}
		stream.finish().await?;
		for link in gitlinks {
			let initialized = run
				.layout
				.top
				.join(link.path.to_path())
				.join(".git")
				.exists();
			let new_commits = submodule_commits.get(&link.path).copied().unwrap_or(false);
			let (modified, untracked) = if initialized {
				run.submodule_dirty(&link.path).await?
			} else {
				(false, false)
			};
			let dirty = (new_commits || modified || untracked).then_some(SubmoduleDirty {
				new_commits,
				modified,
				untracked,
			});
			if dirty.is_some() {
				run.warn(Warning::SubmoduleDirty);
				run.complete = false;
			}
			submodules.push(Submodule {
				path: link.path,
				oid: link.oid,
				initialized,
				dirty,
			});
		}
	}
	let worktree_list = run
		.git
		.run_str(&["worktree", "list", "--porcelain", "-z"])
		.await?;
	let worktrees = status::parse_worktrees(&worktree_list, &run.layout.top);

	let mut warnings: Vec<Warning> = run.warnings.iter().copied().collect();
	warnings.sort();
	let repo_info = RepoInfo {
		object_format: run.layout.object_format,
		remotes,
		is_linked: run.layout.is_linked,
		git_dir: run.layout.display(&run.layout.git_dir),
		common_dir: run.layout.display(&run.layout.common_dir),
		shallow: run.layout.shallow,
		sparse,
		lfs,
	};
	let mut record = WorktreeSnapshot {
		format: RECORD_FORMAT,
		entry_id: entry.id,
		seq: ctx.seq,
		epoch: ctx.epoch,
		parent: run.prior.committed.as_ref().map(|c| c.record),
		taken_at,
		trigger: ctx.trigger,
		actor: ctx.actor.clone(),
		digest: ObjectId::default(),
		complete: run.complete,
		repo: repo_info,
		head,
		base,
		operation: op.operation,
		index,
		changes: std::mem::take(&mut run.changes),
		unpushed,
		stashes,
		stash_pack,
		submodules,
		worktrees,
		status: recorded_status,
		skipped: std::mem::take(&mut run.skipped),
		warnings,
	};
	record.digest = record.content_digest();

	let unchanged = run
		.prior
		.committed
		.as_ref()
		.is_some_and(|c| c.same(record.digest, ctx));
	let json = record.to_json();
	let record_id = ObjectId::of(&json);
	if !unchanged {
		let receipt = run
			.store
			.put(
				run.entry,
				record_id,
				ObjectKind::Record,
				&BytesSource(json.clone()),
			)
			.await?;
		if receipt.stored {
			run.uploaded += json.len() as u64;
		}
	}
	let mut referenced = record.references();
	referenced.push(record_id);
	Ok(Captured {
		record_id,
		referenced,
		uploaded_bytes: run.uploaded,
		reused_bytes: run.reused,
		ignored_dirs,
		unchanged,
		stash_key,
		record,
	})
}

/// Makes a captured record the entry's head with compare-and-set. Writes
/// nothing when the record matches the last committed one.
pub async fn commit(
	captured: &Captured,
	expect: HeadExpect,
	ctx: &CaptureContext,
	prior: &mut PriorState,
	store: &dyn SnapshotStore,
) -> Result<CommitOutcome, CaptureError> {
	if captured.unchanged {
		if prior
			.committed
			.as_ref()
			.is_some_and(|c| c.same(captured.record.digest, ctx))
		{
			return Ok(CommitOutcome::Unchanged);
		}
		return Err(CaptureError::ConcurrentChange(
			"the committed head changed since capture".into(),
		));
	}
	let head = store
		.commit_head(
			EntryKey(captured.record.entry_id),
			expect,
			NewHead {
				record: captured.record_id,
				seq: captured.record.seq,
				epoch: captured.record.epoch,
				holder: ctx.holder.clone(),
				references: captured
					.referenced
					.iter()
					.copied()
					.filter(|id| *id != captured.record_id)
					.collect(),
			},
		)
		.await?;
	prior.committed = Some(CommittedHead {
		record: captured.record_id,
		digest: captured.record.digest,
		epoch: head.epoch,
		holder: head.holder.clone(),
	});
	prior.stash_pack = match (captured.stash_key, captured.record.stash_pack) {
		(Some(key), Some(object)) => Some((key, object)),
		_ => None,
	};
	Ok(CommitOutcome::Committed(head))
}

/// Captures and commits against the entry's current head.
///
/// The stored head is authoritative. When `prior` does not describe it, as
/// after a restart, the head's record is read back so the new record names
/// it as parent and an unchanged worktree still commits nothing.
pub async fn snapshot_once(
	entry: &WorktreeEntry,
	opts: &CaptureOptions,
	ctx: &CaptureContext,
	prior: &mut PriorState,
	store: &dyn SnapshotStore,
) -> Result<CommitOutcome, CaptureError> {
	let expect = match store.read_head(EntryKey(entry.id)).await? {
		Some(head) => {
			if prior.committed.as_ref().map(|c| c.record) != Some(head.record) {
				let bytes = read_object(store, entry.id, head.record).await?;
				let record = WorktreeSnapshot::from_json(&bytes)
					.map_err(|e| CaptureError::Io(format!("head record: {e}")))?;
				prior.committed = Some(CommittedHead {
					record: head.record,
					digest: record.digest,
					epoch: head.epoch,
					holder: head.holder.clone(),
				});
			}
			HeadExpect::Version(head.version)
		}
		None => {
			prior.committed = None;
			HeadExpect::Absent
		}
	};
	let captured = capture(entry, opts, ctx, prior, store).await?;
	commit(&captured, expect, ctx, prior, store).await
}

/// Reads one object's plaintext from a store.
pub async fn read_object(
	store: &dyn SnapshotStore,
	entry: Uuid,
	id: ObjectId,
) -> Result<Vec<u8>, CaptureError> {
	let mut reader = store.get(EntryKey(entry), id).await?;
	let mut bytes = Vec::new();
	reader.read_to_end(&mut bytes).await.map_err(io_err)?;
	Ok(bytes)
}
