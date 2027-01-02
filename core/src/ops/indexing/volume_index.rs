//! # Volume Index
//!
//! Every attached drive mapped into memory, one [`Partition`] per drive. A
//! partition holds the drive's arena and the path state that belongs to the
//! map, and every source registered over the drive shares it; what each source
//! keeps durably lives in its own store. Restoring or clearing one drive never
//! touches another, and a detached drive's arena is restored read-only from its
//! snapshot while the drive is in a drawer.
//!
//! Paths on no tracked drive land in the **scratch** partition, which serves
//! ad-hoc browsing and never snapshots.

use super::descriptor::SourceDescriptor;
use super::sources::{SourceRecord, SourceRegistry, StorePlacement, VolumeAnchor, VolumeKey};
use super::store::{DuplicateCopy, SourceStore};
use super::Arena;
use crate::infra::db::entities::source;
use crate::infra::db::Database;
use crate::infra::source_dirs::SourceDirs;
use crate::ops::indexing::sources::SourceConfig;
use crate::volume::{Volume, VolumeFingerprint, VolumeState};
use parking_lot::{Mutex, RwLock};
use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use std::{
	collections::{BTreeMap, HashMap, HashSet},
	path::{Path, PathBuf},
	sync::{
		atomic::{AtomicBool, AtomicU64, Ordering},
		Arc, Weak,
	},
	time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio::sync::RwLock as TokioRwLock;
use uuid::Uuid;

mod adopt;
#[cfg(test)]
pub(crate) use adopt::held as held_handoff;

/// How long the scratch copy of what a new partition adopted outlives the
/// handoff. See [`adopt::adopt`].
#[cfg(not(test))]
const SCRATCH_GRACE: Duration = Duration::from_secs(10);
#[cfg(test)]
const SCRATCH_GRACE: Duration = Duration::from_millis(300);

/// One drive's index: the arena for it, plus the path state that
/// belongs to the map rather than to any registration.
///
/// Keyed by the drive and not by the source, so a source nested inside another shares
/// this rather than forking it. See [`VolumeKey`].
pub struct Partition {
	/// Which drive this maps. `Scratch` for paths under no registered source.
	pub volume: VolumeKey,
	/// Where the drive begins. Scratch has no root.
	root: RwLock<Option<PathBuf>>,
	index: Arc<TokioRwLock<Arena>>,
	indexed_paths: RwLock<HashSet<PathBuf>>,
	/// Folders being walked or filled, each with whose work it is. A claimed
	/// walk or a store fill takes out only its own entry. A settle that names
	/// no owner takes out whatever is there, so a job without a claim checks
	/// that nothing is in progress first.
	indexing_in_progress: RwLock<HashMap<PathBuf, InProgress>>,
	/// Source roots whose arena is being filled from their stores. A fill
	/// covers everything beneath its root and the store answers for all of
	/// it, which a walk in `indexing_in_progress` does not promise.
	filling_from_store: RwLock<HashSet<PathBuf>>,
	/// Trees a walk cleared or stopped partway through. The arena holds part
	/// of each one until a walk of it lands.
	incomplete_trees: RwLock<HashSet<PathBuf>>,
	/// Folders scratch browsed on this drive that this partition is still
	/// taking over. Until each copy lands, paths under it resolve to scratch,
	/// which answers them as it did before the partition existed. See
	/// [`VolumeIndex::hand_over_from_scratch`].
	adopting: RwLock<HashSet<PathBuf>>,
	/// On scratch: folders a drive's partition is taking over, from the start
	/// of the handoff until its grace period ends. Scratch is still read for
	/// them, so nothing but the handoff itself may drop them.
	handing_over: RwLock<HashSet<PathBuf>>,
	/// False while a handoff from scratch is running, true otherwise.
	handed_over: tokio::sync::watch::Sender<bool>,
	/// Folders whose entries a handoff copied here. They carry the ids the
	/// browse walk gave them, which no store knows.
	copied: RwLock<HashSet<PathBuf>>,
	/// Source roots already emptied of copied entries for a store refill.
	/// What is under one since is the store's or a later walk's.
	reclaimed: RwLock<HashSet<PathBuf>>,
	/// Store refills that have yet to clear their source's folder. A walk
	/// waits for them, so nothing it finds is cleared with the copy.
	clearing: tokio::sync::watch::Sender<usize>,
	watched_paths: RwLock<HashSet<PathBuf>>,
	/// A detached source's root is not present on disk; its index is served
	/// read-only from a restored snapshot and must never trigger indexing.
	detached: AtomicBool,
	/// Set once a snapshot restore or a store rebuild has populated the
	/// index this session.
	restored: AtomicBool,
	/// Single restore attempt per session: concurrent callers await the same
	/// load instead of racing three copies of a 100 MB deserialization.
	restore_once: tokio::sync::OnceCell<RestoreOutcome>,
	/// Serializes snapshot saves for this drive.
	save_lock: tokio::sync::Mutex<()>,
	/// Entry count at the last completed save; identical partitions skip the
	/// rewrite (a burst of browse jobs otherwise re-saves 100 MB per job).
	last_saved_entries: std::sync::atomic::AtomicU64,
	/// When this drive's snapshot was last written or found on disk, and its
	/// size then, which paces the watcher's flush.
	last_save: Mutex<Option<(Instant, u64)>>,
}

/// Whose work keeps a folder in progress.
struct InProgress {
	id: u64,
	/// The claim, for a walk that has one. A store refill has none.
	walk: Weak<Walk>,
}

impl InProgress {
	fn unclaimed() -> Self {
		Self {
			id: next_walk_id(),
			walk: Weak::new(),
		}
	}
}

fn next_walk_id() -> u64 {
	static NEXT: AtomicU64 = AtomicU64::new(0);
	NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether the walk `id` may settle `path`: not while the folder is in
/// progress for other work. `None` settles whatever is there.
fn settles(in_progress: &HashMap<PathBuf, InProgress>, path: &Path, id: Option<u64>) -> bool {
	match (in_progress.get(path), id) {
		(Some(current), Some(id)) => current.id == id,
		_ => true,
	}
}

/// A claim on walking one folder into one partition.
///
/// The folder is in progress from the claim until the walk settles it with
/// [`VolumeIndex::settle_walk`]. Every dispatch of the walk shares the claim,
/// and dropping the last of them releases the folder, so a walk that is
/// refused, canceled in the queue or panics leaves it free to walk again.
pub struct Walk {
	id: u64,
	path: PathBuf,
	slot: Arc<Partition>,
	/// Set once a job has started on the walk.
	begun: AtomicBool,
}

impl Walk {
	/// Tells this walk apart from every other one of the same folder.
	pub fn id(&self) -> u64 {
		self.id
	}

	/// The arena the walk writes into.
	pub fn arena(&self) -> Arc<TokioRwLock<Arena>> {
		self.slot.index()
	}

	/// Start the walk, first clearing what an earlier one left when `clear`.
	///
	/// Clearing is left to the job that walks because a dispatch may turn out
	/// to join a walk already running, whose rows have to stay.
	pub async fn begin(self: &Arc<Self>, clear: bool) {
		let first = {
			let mut in_progress = self.slot.indexing_in_progress.write();
			let begun = self.begun.swap(true, Ordering::AcqRel);
			match in_progress.get(&self.path) {
				Some(current) => current.id == self.id && !begun,
				// The walk this claim was shared with ended before this job
				// could join it, so the folder is walked again.
				None => {
					in_progress.insert(self.path.clone(), self.entry());
					self.slot.indexed_paths.write().remove(&self.path);
					true
				}
			}
		};
		if first && clear {
			let cleared = self.slot.clear_for_reindex(&self.path).await;
			if cleared > 0 {
				tracing::debug!(
				path = %self.path.display(),
				cleared,
				"cleared stale entries before re-indexing"
				);
			}
		}
	}

	fn entry(self: &Arc<Self>) -> InProgress {
		InProgress {
			id: self.id,
			walk: Arc::downgrade(self),
		}
	}
}

impl Drop for Walk {
	fn drop(&mut self) {
		self.slot.release(&self.path, self.id);
	}
}

impl std::fmt::Debug for Walk {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Walk")
			.field("id", &self.id)
			.field("path", &self.path)
			.finish_non_exhaustive()
	}
}

/// What a browse that found nothing to serve should do.
pub enum BrowseClaim {
	/// Dispatch this walk.
	Walk(Arc<Walk>),
	/// The folder is being walked already.
	Walking,
	/// A walk of the folder finished meanwhile; list it again.
	Walked,
}

/// How a partition's session restore ended.
///
/// A snapshot carries the whole drive map; a store rebuild carries only the
/// registered sources on it. The discovery pass walks the rest of a drive
/// whose snapshot is gone, so the two are kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreOutcome {
	/// Nothing populated the partition: no snapshot and no source store.
	Nothing,
	/// The drive snapshot loaded.
	Snapshot,
	/// At least one source's records were read back from its store.
	Stores,
}

impl Partition {
	/// Record a new walk of `path` in the set the caller has locked.
	fn claim(
		self: &Arc<Self>,
		path: &Path,
		in_progress: &mut HashMap<PathBuf, InProgress>,
	) -> Arc<Walk> {
		let walk = Arc::new(Walk {
			id: next_walk_id(),
			path: path.to_path_buf(),
			slot: self.clone(),
			begun: AtomicBool::new(false),
		});
		self.indexed_paths.write().remove(path);
		in_progress.insert(path.to_path_buf(), walk.entry());
		walk
	}

	/// Stop counting `path` as in progress for the work `id`.
	fn release(&self, path: &Path, id: u64) {
		let mut in_progress = self.indexing_in_progress.write();
		if in_progress.get(path).is_some_and(|entry| entry.id == id) {
			in_progress.remove(path);
		}
	}

	/// Record how a walk of `path` ended. The sets change together, so nobody
	/// finds the folder neither in progress nor walked in between.
	///
	/// A failed walk is not recorded as walked, or what it left would be served
	/// as if complete and nothing would try again.
	fn settle(&self, path: &Path, id: Option<u64>, landed: bool) {
		let mut in_progress = self.indexing_in_progress.write();
		if !settles(&in_progress, path, id) {
			return;
		}
		let mut indexed = self.indexed_paths.write();
		let mut incomplete = self.incomplete_trees.write();
		in_progress.remove(path);
		if landed {
			indexed.insert(path.to_path_buf());
			incomplete.retain(|cleared| !cleared.starts_with(path));
		} else {
			indexed.remove(path);
			incomplete.insert(path.to_path_buf());
		}
	}

	/// Clear stale entries for a path before re-indexing.
	///
	/// A folder being handed over from scratch stays, on both sides, with the
	/// directories leading down to it: the partition holds a copy still being
	/// made, and scratch is still read for it.
	async fn clear_for_reindex(&self, path: &Path) -> usize {
		let mut index = self.index.write().await;
		// Read under the arena's lock, which a handoff also holds when it
		// lands, so a folder is always seen as being taken over or as walked.
		let mut preserved = self.indexed_paths.read().clone();
		for handoff in [&self.adopting, &self.handing_over] {
			preserved.extend(handoff.read().iter().filter_map(|root| {
				let below = root.strip_prefix(path).ok()?;
				Some(path.join(below.components().next()?))
			}));
		}
		let (cleared, deleted_browsed_dirs) = index.clear_directory_children(path, &preserved);
		if cleared > 0 {
			self.incomplete_trees.write().insert(path.to_path_buf());
		}

		if !deleted_browsed_dirs.is_empty() {
			let mut indexed_paths = self.indexed_paths.write();
			for deleted_path in deleted_browsed_dirs {
				indexed_paths.remove(&deleted_path);
			}
		}

		cleared
	}

	fn new(volume: VolumeKey, root: Option<PathBuf>) -> std::io::Result<Arc<Self>> {
		Ok(Arc::new(Self {
			volume,
			root: RwLock::new(root),
			index: Arc::new(TokioRwLock::new(Arena::new()?)),
			indexed_paths: RwLock::new(HashSet::new()),
			indexing_in_progress: RwLock::new(HashMap::new()),
			filling_from_store: RwLock::new(HashSet::new()),
			incomplete_trees: RwLock::new(HashSet::new()),
			adopting: RwLock::new(HashSet::new()),
			handing_over: RwLock::new(HashSet::new()),
			handed_over: tokio::sync::watch::Sender::new(true),
			copied: RwLock::new(HashSet::new()),
			reclaimed: RwLock::new(HashSet::new()),
			clearing: tokio::sync::watch::Sender::new(0),
			watched_paths: RwLock::new(HashSet::new()),
			detached: AtomicBool::new(false),
			restored: AtomicBool::new(false),
			restore_once: tokio::sync::OnceCell::new(),
			save_lock: tokio::sync::Mutex::new(()),
			last_saved_entries: std::sync::atomic::AtomicU64::new(u64::MAX),
			last_save: Mutex::new(None),
		}))
	}

	/// This index's stable id, which keys its directory on disk.
	pub fn id(&self) -> Option<Uuid> {
		match self.volume {
			VolumeKey::Scratch => None,
			_ => Some(self.volume.id()),
		}
	}

	pub fn root(&self) -> Option<PathBuf> {
		self.root.read().clone()
	}

	pub fn index(&self) -> Arc<TokioRwLock<Arena>> {
		self.index.clone()
	}

	pub fn is_detached(&self) -> bool {
		self.detached.load(Ordering::Acquire)
	}

	fn set_detached(&self, detached: bool) {
		self.detached.store(detached, Ordering::Release);
	}

	fn root_len(&self) -> usize {
		self.root
			.read()
			.as_ref()
			.map(|r| r.as_os_str().len())
			.unwrap_or(0)
	}

	fn contains(&self, path: &Path) -> bool {
		self.root
			.read()
			.as_ref()
			.map(|r| path.starts_with(r))
			.unwrap_or(false)
	}

	/// Whether `path` lies under a folder this partition is still taking
	/// over from scratch, and so is still answered by scratch.
	fn serves_from_scratch(&self, path: &Path) -> bool {
		let adopting = self.adopting.read();
		if adopting.is_empty() {
			return false;
		}
		let path = crate::volume::spelling::index_spelling(path);
		adopting.iter().any(|root| path.starts_with(root))
	}

	/// Wait until whatever this partition takes over from scratch has
	/// landed or been given up, and every store refill that waited for it has
	/// cleared the copy out of its source.
	pub(crate) async fn handed_over(&self) {
		self.handoff_ended().await;
		let mut clearing = self.clearing.subscribe();
		let _ = clearing.wait_for(|clearing| *clearing == 0).await;
	}

	/// The first half of [`Self::handed_over`], for the refills themselves.
	async fn handoff_ended(&self) {
		let mut done = self.handed_over.subscribe();
		let _ = done.wait_for(|done| *done).await;
	}

	/// Hold walks back until a refill has cleared its source's folder. Taken
	/// before the refill waits for the handoff.
	fn hold_walks(self: &Arc<Self>) -> Clearing {
		self.clearing.send_modify(|clearing| *clearing += 1);
		Clearing(self.clone())
	}

	/// Clear what a handoff copied under the source at `root`, once, before
	/// its store fills it. `nested` are the sources inside it, each of which
	/// answers for its own folder. Call it once the handoff has ended.
	///
	/// Under a walk already writing here nothing is cleared: the copy is that
	/// walk's to replace, and the fill sets the store's ids either way.
	async fn reclaim(self: &Arc<Self>, root: &Path, nested: &[PathBuf]) {
		let overlaps = |path: &PathBuf| path.starts_with(root) || root.starts_with(path);
		let copied = self.copied.read().iter().any(overlaps);
		if !copied || !self.reclaimed.write().insert(root.to_path_buf()) {
			return;
		}
		let filling = self.filling_from_store.read().clone();
		let walking = self
			.indexing_in_progress
			.read()
			.keys()
			.any(|path| overlaps(path) && !filling.contains(path));
		if !walking {
			adopt::clear_source(self, root, nested.to_vec()).await;
		}
	}
}

/// Held by a store refill until it has cleared its source's folder. See
/// [`Partition::hold_walks`].
struct Clearing(Arc<Partition>);

impl Drop for Clearing {
	fn drop(&mut self) {
		self.0.clearing.send_modify(|clearing| *clearing -= 1);
	}
}

/// Marks a source root as being filled from its store until dropped, unless
/// another fill of it has done so.
struct Filling {
	slot: Arc<Partition>,
	root: PathBuf,
	marked: bool,
}

impl Filling {
	fn mark(slot: &Arc<Partition>, root: &Path) -> Self {
		Self {
			slot: slot.clone(),
			root: root.to_path_buf(),
			marked: slot.filling_from_store.write().insert(root.to_path_buf()),
		}
	}
}

impl Drop for Filling {
	fn drop(&mut self) {
		if self.marked {
			self.slot.filling_from_store.write().remove(&self.root);
		}
	}
}

/// A drive this machine maps.
#[derive(Debug, Clone)]
struct TrackedVolume {
	uuid: Uuid,
	/// Detection's name for the drive, when the drive came from a volume
	/// row or from detection. Volume events name drives by it, since a
	/// drive that vanished has no row uuid in the event.
	fingerprint: Option<VolumeFingerprint>,
	mount_point: PathBuf,
	/// Whether the drive is mounted right now, as far as this process
	/// knows: live detection when the library attached with it, the stored
	/// flag otherwise, and the volume manager's events after that.
	mounted: bool,
	/// Unmounted because the drive's encryption key is not loaded.
	locked: bool,
	/// Whether `mount_point` is where a filesystem mounts, so the directory
	/// can be checked against the mount table before anything walks it. A
	/// drive learned from a volume row or from detection is; a directory a
	/// test tracks as a drive is not.
	is_mount: bool,
}

impl TrackedVolume {
	fn state(&self) -> VolumeState {
		VolumeState::from_flags(self.mounted, self.locked)
	}
}

/// What the volume index tells whoever owns filesystem watching.
///
/// A root becomes watchable when its map is browsable on a mounted drive,
/// and stops being watchable when the drive goes away: the OS drops the
/// watch with the mount, and a watch the service still believes it holds
/// would stop the drive's return from being watched at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootAnnouncement {
	/// The map under this root is browsable on a mounted drive; arm a watch.
	Available(PathBuf),
	/// The drive under this root is away; drop whatever watch covered it.
	Unavailable(PathBuf),
}

/// Rows read per arena lock during a store rebuild. At the measured insert
/// cost a page holds the lock for a few milliseconds.
const REBUILD_PAGE: usize = 2_000;

/// Whether the file at `path` is the one a catalog entry was made from.
#[cfg(unix)]
fn is_recorded_file(path: &Path, entry: &sd_store::read::RebuildEntry) -> bool {
	use std::os::unix::fs::MetadataExt;

	let Ok(found) = std::fs::symlink_metadata(path) else {
		return false;
	};
	let created = found
		.created()
		.ok()
		.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
		.map(|since| since.as_millis() as i64);
	entry.inode == Some(found.ino() as i64) && created.is_some() && entry.created_ms == created
}

/// Only macOS asks.
#[cfg(not(unix))]
fn is_recorded_file(_path: &Path, _entry: &sd_store::read::RebuildEntry) -> bool {
	false
}

/// `path` under `root`, when `root` goes through a symlink and `path` leads
/// into the folder it reaches. Blocks.
fn behind_symlink(root: &Path, path: &Path) -> Option<PathBuf> {
	use crate::volume::spelling::existing_spelling;

	let folder = existing_spelling(root);
	if folder == root {
		return None;
	}
	let path = existing_spelling(path);
	// From the components, so an empty rest adds no separator.
	let rest = path.strip_prefix(&folder).ok()?;
	Some(root.components().chain(rest.components()).collect())
}

/// A stored Unix-millisecond time as the arena can hold it, or `None`.
///
/// The arena packs times as whole seconds in a `u32`; the time returned
/// here packs (`pack_secs`) to exactly what `pack_stored_millis` gives the
/// stored value, which is also what the store-path listing
/// (`store_modified_secs`) ranks the row by and what a live walk packs the
/// file's own time to. 0 is no time. A negative value is a time before the
/// epoch and comes back as one, so it packs to the pre-epoch marker; past
/// what the platform's `SystemTime` holds it is the epoch's last
/// millisecond before, which packs the same. A value past the last second
/// 32 bits hold is that second, which is what `pack_secs` clamps a later
/// time to, so it never wraps. Bounding first also keeps the arithmetic
/// inside every platform's `SystemTime`: Windows' is narrower than Unix's,
/// and an unchecked add of an extreme stored value panics there.
fn stored_time(ms: Option<i64>) -> Option<std::time::SystemTime> {
	let ms = ms?;
	if ms < 0 {
		let before = std::time::Duration::from_millis(ms.unsigned_abs());
		return std::time::UNIX_EPOCH
			.checked_sub(before)
			.or_else(|| std::time::UNIX_EPOCH.checked_sub(std::time::Duration::from_millis(1)));
	}
	let ms = u64::try_from(ms).ok().filter(|&ms| ms != 0)?;
	let last = u64::from(u32::MAX);
	let since = if ms / 1_000 > last {
		std::time::Duration::from_secs(last)
	} else {
		std::time::Duration::from_millis(ms)
	};
	std::time::UNIX_EPOCH.checked_add(since)
}

/// Add every filesystem row of a store to an arena, rooted at `root`.
///
/// Ancestors are synthesized by the arena itself and content kinds derive
/// from extensions the way a fresh walk derives them, which is what makes a
/// database browsable and searchable through the same paths an arena
/// snapshot is. The arena is locked one store page at a time, so a
/// multi-million-record rebuild never holds a listing on the same drive
/// for longer than one page of inserts. Returns how many entries were added.
pub(crate) async fn fill_arena_from_store(
	index: &TokioRwLock<Arena>,
	db: &sd_store::SourceDb,
	root: &Path,
) -> anyhow::Result<usize> {
	fill_around_nested(index, db, root, &[]).await
}

/// [`fill_arena_from_store`] into an arena that may hold entries already.
///
/// The store's id replaces whatever id an entry carried. `nested` are the
/// roots of sources inside this one: a row this store still has for something
/// in one of them never overrides what the arena holds there, since the
/// innermost source keeps it. The nested root itself is this store's record.
async fn fill_around_nested(
	index: &TokioRwLock<Arena>,
	db: &sd_store::SourceDb,
	root: &Path,
	nested: &[PathBuf],
) -> anyhow::Result<usize> {
	use crate::ops::indexing::metadata::EntryMetadata;
	use crate::ops::indexing::state::EntryKind;

	let mut added = 0usize;
	let mut after_rowid = 0i64;
	loop {
		let (entries, last, more) =
			sd_store::read::rebuild_entries_page(db.pool(), after_rowid, REBUILD_PAGE)
				.await
				.map_err(|e| anyhow::anyhow!("database page failed: {e}"))?;
		let done = !more;
		after_rowid = last;

		let mut index = index.write().await;
		for entry in entries {
			let path = root.join(&entry.relative_path);
			let metadata = EntryMetadata {
				path: path.clone(),
				kind: match entry.kind {
					sd_store::FileKind::File => EntryKind::File,
					sd_store::FileKind::Directory => EntryKind::Directory,
					sd_store::FileKind::Symlink => EntryKind::Symlink,
				},
				size: entry.size.unwrap_or(0).max(0) as u64,
				modified: stored_time(entry.mtime_ms),
				accessed: stored_time(entry.atime_ms),
				created: stored_time(entry.created_ms),
				inode: entry.inode.and_then(|inode| u64::try_from(inode).ok()),
				permissions: entry.mode.and_then(|mode| u32::try_from(mode).ok()),
				uid: entry.uid.and_then(|uid| u32::try_from(uid).ok()),
				gid: entry.gid.and_then(|gid| u32::try_from(gid).ok()),
				link_target: entry.link_target.clone(),
				is_hidden: entry.is_hidden,
			};
			added += 1;
			if nested
				.iter()
				.any(|inner| path.starts_with(inner) && path != *inner)
				&& index.has_entry(&path)
			{
				continue;
			}
			let (_, held) = index.add_entry(path.clone(), entry.uuid, metadata)?;
			if held != entry.uuid {
				index.set_uuid(&path, entry.uuid);
			}
		}
		drop(index);
		#[cfg(test)]
		{
			use crate::ops::indexing::job::held;
			held::wait(root, held::Stage::Filling).await;
		}

		if done {
			break;
		}
	}
	Ok(added)
}

/// Fill a source's subtree of a partition from its store and, when the
/// store held anything, mark the root indexed and the partition restored.
/// Announcing the root is the caller's: it decides whether a watch should
/// follow. `None` when the store could not be read.
async fn fill_source_from_store(
	slot: &Partition,
	db: &sd_store::SourceDb,
	root: &Path,
	nested: &[PathBuf],
) -> Option<usize> {
	let loaded = match fill_around_nested(&slot.index, db, root, nested).await {
		Ok(loaded) => loaded,
		Err(error) => {
			tracing::warn!(root = %root.display(), %error, "could not rebuild the map from the store");
			return None;
		}
	};
	if loaded > 0 {
		slot.indexed_paths.write().insert(root.to_path_buf());
		slot.restored.store(true, Ordering::Release);
	}
	Some(loaded)
}

/// Whether a store has any row to rebuild a map from.
async fn has_rows(db: &sd_store::SourceDb) -> bool {
	sd_store::read::rebuild_entries_page(db.pool(), 0, 1)
		.await
		.map(|(rows, _, more)| !rows.is_empty() || more)
		.unwrap_or(false)
}

/// Whether a volume root is a service prefix rather than a filesystem path.
///
/// A cloud volume mounts at `s3://bucket` or `gdrive://id`: nothing on this
/// machine's mount table, nothing `Path::exists` can answer for, and never
/// something an unmount leaves a directory behind for. It is reachable as
/// long as its row says so.
pub(crate) fn is_cloud_root(root: &Path) -> bool {
	root.to_string_lossy().contains("://")
}

/// What volume detection reports at the moment a library attaches.
///
/// `attach_library` resolves every anchored source against this rather than
/// the `is_online` flag stored with the volume row, because the flag is
/// written by the monitor's refreshes and a drive that vanished while the
/// daemon was down still reads online. With detection off there is nothing
/// live to consult and the stored flag is the fallback.
pub enum LiveVolumes<'a> {
	/// Volume monitoring is disabled; trust the rows.
	Unavailable,
	/// Every volume detection currently returns.
	Detected(&'a [crate::volume::Volume]),
}

/// Where a path belongs: the drive that maps it, and the source that keeps it.
#[derive(Debug, Clone)]
struct Resolved {
	volume: VolumeKey,
	volume_root: PathBuf,
	source: Option<SourceRecord>,
}

/// Summary of one source for status surfaces.
#[derive(Debug, Clone)]
pub struct SourceStatus {
	pub id: Uuid,
	/// The library that registered this source; `None` for a registration
	/// made before any library was open.
	pub library: Option<Uuid>,
	pub root: PathBuf,
	/// The drive this source sits on, when it sits on one Spacedrive tracks.
	pub volume_uuid: Option<Uuid>,
	pub attached: bool,
	/// How the drive under the source stands, for a source on a drive this
	/// machine maps. A locked drive is one whose key is not loaded; it reads
	/// as detached, and this is why.
	pub volume_state: Option<VolumeState>,
	pub restored: bool,
	pub last_seen_secs: u64,
	pub entry_count: Option<u64>,
	pub total_bytes: Option<u64>,
	/// The source's directory in the per-source layout, when persistence is on.
	pub directory: Option<PathBuf>,
	/// The source's thumbnail cache file within that directory.
	pub thumbs_path: Option<PathBuf>,
}

/// Below this many entries a partition is small enough that losing it costs
/// nothing worth a refusal, and shrinking is ordinary.
const COLLAPSE_FLOOR: u64 = 1_000;

/// How much smaller a save has to be than what it replaces before it is treated
/// as a collapse rather than a deletion someone actually performed.
const COLLAPSE_FACTOR: u64 = 10;

/// Snapshot bytes the watcher's periodic flush may write per drive per hour.
///
/// Every save rewrites the whole arena, so a drive with steady background
/// churn (caches under a home folder) would otherwise rewrite a 100 MB file
/// on every flush tick. A crash between saves loses nothing durable: the
/// store is written live and the warm-start reconcile brings a stale map up
/// to date on the next launch.
const SNAPSHOT_BYTES_PER_HOUR: u64 = 512 * 1024 * 1024;

/// How long after writing a snapshot of `bytes` the periodic flush waits
/// before writing the drive's snapshot again.
fn snapshot_flush_gap(bytes: u64) -> Duration {
	Duration::from_secs_f64(bytes as f64 * 3600.0 / SNAPSHOT_BYTES_PER_HOUR as f64)
}

/// Which guards a snapshot save applies before writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveMode {
	/// Write whenever the arena changed.
	Any,
	/// Write only when no walk or fill has the arena partway.
	Settled,
	/// Settled, and no sooner than [`snapshot_flush_gap`] after the last save.
	Paced,
}

/// A directory waiting on access: how many listings of it are still
/// blocked, and how long the slowest one that answered took.
#[derive(Debug, Default, Clone, Copy)]
struct AwaitingAccess {
	blocked: usize,
	took: Duration,
	/// A walk, reconcile or browse needs it read. A directory only a subtree
	/// count reached is held here so nothing opens it a second time, but it is
	/// not reported or revisited: its contents are not kept.
	reported: bool,
}

/// A cached read-only handle and which file it reads.
#[derive(Clone)]
struct ReadHandle {
	db: Arc<sd_store::SourceDb>,
	/// The handle reads the library's offline copy because the origin store
	/// is unreachable; see [`VolumeIndex::offline_copy_wanted`].
	offline_copy: bool,
}

/// Keeps a set of sources' stores closed; see [`VolumeIndex::quiesce_stores`].
pub struct StoreHold {
	_guards: Vec<tokio::sync::OwnedMutexGuard<()>>,
}

/// What a restore has to clear in memory and on disk for a set of sources:
/// the drive partitions that map them and the drive snapshots that would
/// restore those partitions. See [`VolumeIndex::quiesce_targets`].
#[derive(Debug, Default)]
pub struct QuiesceTargets {
	partitions: Vec<VolumeKey>,
	snapshots: Vec<PathBuf>,
}

/// One library's registrations and where they are written.
///
/// A registration made before any library is open has nowhere durable to
/// go; it lives in the session registry, whose `library` is `None`, for as
/// long as the process does.
struct LibrarySources {
	library: Option<Uuid>,
	db: Option<Arc<Database>>,
	registry: SourceRegistry,
}

/// A registered source together with the drive that maps it.
struct Located {
	record: SourceRecord,
	volume: VolumeKey,
	volume_root: PathBuf,
}

pub struct VolumeIndex {
	/// Registered sources, in memory, one registry per open library. The
	/// durable copy of each is the `sources` table in that library.
	///
	/// This cache is machine-scoped and a source registration is library
	/// metadata, so the two do not have the same lifetime. Each library
	/// attaches its own registry when it opens and takes it away when it
	/// closes; the drives underneath are mapped once and shared, since a
	/// mount is a fact about the machine and not about any library. A path
	/// resolves across every attached library, because a source belongs to
	/// exactly one of them.
	libraries: Mutex<Vec<LibrarySources>>,
	/// Per-source directory layout; `None` means no persistence.
	dirs: Option<SourceDirs>,
	/// Live partitions by source id.
	/// Live indexes by drive. One drive, one arena, however many sources
	/// are registered over it.
	slots: RwLock<HashMap<VolumeKey, Arc<Partition>>>,
	/// Durable stores by source id. One drive can host several, since a source
	/// nested inside another persists its own subtree.
	stores: RwLock<HashMap<Uuid, Arc<SourceStore>>>,
	/// Read-only store handles by source id. The write handle above exists to
	/// ingest; these exist to answer when no arena covers a source, and they
	/// open without DDL, ledger or writer task. A handle remembers whether
	/// it reads the origin or the library's offline copy, so a drive coming
	/// or going retires it on the next read instead of serving a file that
	/// is no longer the one to read.
	read_stores: RwLock<HashMap<Uuid, ReadHandle>>,
	/// One async gate per source, so concurrent first opens coalesce into a
	/// single pool, ledger load, and writer task. See [`Self::store_for`].
	store_open_gates: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
	/// One relocation at a time, from reading the old root to refilling
	/// the new one, so two moves of a source never clean up after a root
	/// the other already replaced.
	relocating: tokio::sync::Mutex<()>,
	/// One partition is created at a time, so two first looks at a drive do
	/// not each take over what scratch holds. Held only on the slow path,
	/// and only while path sets are read; the copy itself runs after it is
	/// let go, on its own task.
	creating: Mutex<()>,
	/// Handoffs from scratch and discards of scratch copies still running.
	adoptions: Arc<tokio::sync::watch::Sender<usize>>,
	/// Fallback partition for paths on no tracked drive.
	scratch: Arc<Partition>,
	/// Drives this machine maps, whether or not anything is kept off them.
	///
	/// A drive is mapped by tracking it and persisted by registering a source
	/// over it, and those are different acts. Holding them apart is what lets
	/// the whole machine be searchable while only a home folder is kept.
	volumes: Mutex<Vec<TrackedVolume>>,
	/// Roots that have just become browsable, announced so whoever owns
	/// filesystem watching can arm them.
	///
	/// An index arrives two ways and only one of them used to arm a watch. A
	/// walk finishes and the indexing job watches what it walked; a restore
	/// rebuilds the same index from a snapshot and armed nothing, so every
	/// restart left a fully browsable drive that reported no changes. A channel
	/// rather than a handle because the watcher service holds this cache, and
	/// holding it back would be a cycle.
	restored_roots: RwLock<Option<mpsc::UnboundedSender<RootAnnouncement>>>,
	/// Summarised directories something changed under.
	///
	/// A change under one cannot be applied to a tree that was never kept, and
	/// the event carries a path and a kind but no size, so the totals cannot be
	/// adjusted from it either. What the change does say is that the count is
	/// now wrong, which is enough: the directory is recounted.
	dirty_stubs: Mutex<HashSet<PathBuf>>,
	/// Roots whose OS watch subscription was refused, with the reason.
	///
	/// A root is either here or in a partition's `watched_paths`, never
	/// both: an active watch is one the OS accepted, and a refusal is what
	/// the status surface shows instead until a retry succeeds.
	refused_watches: Mutex<HashMap<PathBuf, String>>,
	/// Directories whose listing did not answer within the read bound, with
	/// how many of their listings are still blocked and how long the slowest
	/// one that answered took.
	///
	/// On macOS this is a folder behind a privacy prompt nobody answered: the
	/// open blocks until someone does. Walks and reconciles move on without
	/// it, and [`crate::ops::indexing::reconcile::revisit_awaiting_access`]
	/// reads it again when the blocked listing returns or on a timer.
	awaiting_access: Mutex<BTreeMap<PathBuf, AwaitingAccess>>,
	/// Woken when a blocked listing returns, which is what answering the
	/// prompt looks like from here.
	access_answered: tokio::sync::Notify,
	/// Opens [`Self::opens_in_time`] has under way, each with the answer its
	/// callers wait for, so concurrent looks at one folder share one open.
	opening: Mutex<HashMap<PathBuf, tokio::sync::watch::Receiver<Option<bool>>>>,
	created_at: Instant,
}

impl VolumeIndex {
	pub fn new() -> std::io::Result<Self> {
		Self::with_sources_dir(
			SourceDirs::from_default_data_dir()
				.ok()
				.map(|d| d.root().to_path_buf()),
		)
	}

	/// Build a cache backed by an explicit sources directory.
	///
	/// `None` means no persistence: sources work for the session but
	/// registrations and snapshots are not written anywhere.
	pub fn with_sources_dir(root: Option<PathBuf>) -> std::io::Result<Self> {
		let dirs = match root {
			Some(root) => Some(SourceDirs::new(root).map_err(std::io::Error::other)?),
			None => None,
		};
		Ok(Self {
			libraries: Mutex::new(Vec::new()),
			dirs,
			slots: RwLock::new(HashMap::new()),
			scratch: Partition::new(VolumeKey::Scratch, None)?,
			volumes: Mutex::new(Vec::new()),
			stores: RwLock::new(HashMap::new()),
			read_stores: RwLock::new(HashMap::new()),
			store_open_gates: Mutex::new(HashMap::new()),
			relocating: tokio::sync::Mutex::new(()),
			creating: Mutex::new(()),
			adoptions: Arc::new(tokio::sync::watch::Sender::new(0)),
			restored_roots: RwLock::new(None),
			dirty_stubs: Mutex::new(HashSet::new()),
			refused_watches: Mutex::new(HashMap::new()),
			awaiting_access: Mutex::new(BTreeMap::new()),
			access_answered: tokio::sync::Notify::new(),
			opening: Mutex::new(HashMap::new()),
			created_at: Instant::now(),
		})
	}

	/// Adopt the source rows of a library that just opened, and write
	/// registrations there from now on.
	///
	/// Absolute roots resolve against wherever each anchoring volume is mounted
	/// right now, so a drive that came back somewhere else needs no repair. A
	/// row whose volume is absent keeps its record and its counts; only its
	/// path is unavailable, which is what is true of a drive in a drawer.
	pub async fn attach_library(&self, library: Uuid, db: Arc<Database>) -> anyhow::Result<usize> {
		self.attach_library_with(library, db, None, LiveVolumes::Unavailable)
			.await
	}

	/// [`Self::attach_library`], resolving this device's volume rows against
	/// what detection reports now.
	///
	/// A row detection cannot see is offline whatever its flag says, and the
	/// flag is corrected in place so `sources.list` and the next attach agree
	/// with the sources adopted here. A row detection sees is mounted at the
	/// mount point detection reports, which is what lets a drive that came back
	/// elsewhere resolve without repair.
	pub async fn attach_library_with(
		&self,
		library: Uuid,
		db: Arc<Database>,
		device_id: Option<Uuid>,
		live: LiveVolumes<'_>,
	) -> anyhow::Result<usize> {
		use crate::infra::db::entities::volume;
		use sea_orm::ActiveModelTrait;

		let rows = source::Entity::find()
			.filter(source::Column::DataType.eq(source::FILESYSTEM_DATA_TYPE))
			.all(db.conn())
			.await?;

		// The volumes table holds every device's rows; only this device's
		// drives are mounted here, and only its rows may be corrected.
		// `None` is for tests that build a library without a device.
		let mut volume_query = volume::Entity::find();
		if let Some(device_id) = device_id {
			volume_query = volume_query.filter(volume::Column::DeviceId.eq(device_id));
		}
		let volume_rows = volume_query.all(db.conn()).await?;

		// Every drive with a known mount point is mapped, mounted or not, so a
		// source on a drive that is away still resolves to the root it had and
		// its map can be read there; whether anything may be dispatched at
		// that root is the partition's detached flag, set below.
		let mut mounts: HashMap<Uuid, PathBuf> = HashMap::new();
		for row in volume_rows {
			let (state, mount_point) = match &live {
				LiveVolumes::Unavailable => (
					VolumeState::from_flags(row.is_online, false),
					row.mount_point.as_ref().map(PathBuf::from),
				),
				LiveVolumes::Detected(volumes) => {
					let detected = volumes
						.iter()
						.find(|volume| volume.fingerprint.0 == row.fingerprint);
					match detected {
						Some(volume) if volume.is_mounted => {
							(VolumeState::Mounted, Some(volume.mount_point.clone()))
						}
						Some(volume) => {
							(volume.state(), row.mount_point.as_ref().map(PathBuf::from))
						}
						None => (
							VolumeState::Unmounted,
							row.mount_point.as_ref().map(PathBuf::from),
						),
					}
				}
			};
			let mounted = state.is_mounted();

			let Some(mount_point) = mount_point else {
				continue;
			};
			mounts.insert(row.uuid, mount_point.clone());
			// Detection lists filesystems; a cloud volume is restored from
			// its row by the volume manager and is not away for being
			// absent here.
			if is_cloud_root(&mount_point) {
				self.track_volume(row.uuid, mount_point);
				continue;
			}
			self.track_volume_state(
				row.uuid,
				Some(VolumeFingerprint(row.fingerprint.clone())),
				mount_point,
				state,
			);

			if row.is_online != mounted {
				tracing::info!(
					volume = %row.uuid,
					mounted,
					"stored volume state disagrees with detection; correcting it"
				);
				let uuid = row.uuid;
				let mut active: volume::ActiveModel = row.into();
				active.is_online = Set(mounted);
				if let Err(e) = active.update(db.conn()).await {
					tracing::warn!(volume = %uuid, %e, "could not persist the volume's state");
				}
			}
		}

		let registry = SourceRegistry::from_rows(rows, |uuid| mounts.get(&uuid).cloned());
		let adopted = registry.all().len();

		for record in registry.all() {
			let (volume, volume_root) = registry.volume_of(record);
			let resolved = Resolved {
				volume,
				volume_root: volume_root.clone(),
				source: Some(record.clone()),
			};
			let slot = self.slot_for(&resolved);
			*slot.root.write() = Some(volume_root.clone());
			slot.set_detached(!self.root_attached(&slot.volume, &volume_root));
		}

		// Only this library's registrations are replaced; every other open
		// library keeps serving its own sources.
		let mut libraries = self.libraries.lock();
		libraries.retain(|attached| attached.library != Some(library));
		libraries.push(LibrarySources {
			library: Some(library),
			db: Some(db),
			registry,
		});
		Ok(adopted)
	}

	/// Whether a partition's root is reachable: its drive is mounted, as far as
	/// this process knows, and the root exists.
	///
	/// Existence alone is not attachment. A drive that is away leaves its
	/// mount point behind as an empty directory on the parent filesystem, and
	/// treating that directory as the drive is how an index of a locked
	/// dataset came to be walked as an empty source.
	fn root_attached(&self, volume: &VolumeKey, root: &Path) -> bool {
		if is_cloud_root(root) {
			return true;
		}
		let mounted = match volume {
			VolumeKey::Id(uuid) => self.volume_mounted(*uuid).unwrap_or(true),
			_ => true,
		};
		mounted && root.exists()
	}

	/// Every drive this machine maps, with the fingerprint detection knows
	/// it by when it came from a row or from detection.
	pub fn mapped_volumes(&self) -> Vec<(Uuid, Option<VolumeFingerprint>)> {
		self.volumes
			.lock()
			.iter()
			.filter(|tracked| !is_cloud_root(&tracked.mount_point))
			.map(|tracked| (tracked.uuid, tracked.fingerprint.clone()))
			.collect()
	}

	/// Whether a mapped drive is mounted, or `None` for one this machine does
	/// not map.
	pub fn volume_mounted(&self, uuid: Uuid) -> Option<bool> {
		Self::volume_mounted_locked(&self.volumes.lock(), uuid)
	}

	fn volume_mounted_locked(volumes: &[TrackedVolume], uuid: Uuid) -> Option<bool> {
		volumes
			.iter()
			.find(|tracked| tracked.uuid == uuid)
			.map(|tracked| tracked.mounted)
	}

	/// The mapped drive detection knows by `fingerprint`, with its last
	/// mount point, for an event that names a drive and nothing else.
	pub fn volume_by_fingerprint(
		&self,
		fingerprint: &VolumeFingerprint,
	) -> Option<(Uuid, PathBuf)> {
		self.volumes
			.lock()
			.iter()
			.find(|tracked| tracked.fingerprint.as_ref() == Some(fingerprint))
			.map(|tracked| (tracked.uuid, tracked.mount_point.clone()))
	}

	/// Which library each source on a drive belongs to, with its root.
	fn sources_on_volume(&self, uuid: Uuid) -> Vec<(Option<Uuid>, Uuid, PathBuf)> {
		self.all_sources()
			.into_iter()
			.filter(|(_, located)| located.volume == VolumeKey::Id(uuid))
			.map(|(library, located)| (library, located.record.id, located.record.root))
			.collect()
	}

	/// Record that a mapped drive mounted, unmounted or locked while the
	/// daemon runs, and return the roots of the sources that just came
	/// back, with the library each belongs to.
	///
	/// Every source on the drive follows. A drive that is away keeps its
	/// map readable and its partition detaches, so nothing dispatches at
	/// the mount point left behind, and the watcher is told to drop the
	/// watches the OS already dropped with the mount. A drive that returns
	/// resolves its sources to their roots under the mount point detection
	/// reports, which also covers a drive that was away at attach and
	/// whose records had no root to give; the map restores if it has not,
	/// and every root the map covers is announced so the watcher arms it
	/// on the mounted filesystem rather than the directory it covered.
	pub async fn volume_state_changed(
		&self,
		uuid: Uuid,
		mount_point: &Path,
		state: VolumeState,
	) -> Vec<(Option<Uuid>, Uuid, PathBuf)> {
		let key = VolumeKey::Id(uuid);
		let mounted = state.is_mounted();
		let was_attached: Vec<bool> = self
			.sources_on_volume(uuid)
			.iter()
			.map(|(_, _, root)| self.root_attached(&key, root))
			.collect();
		{
			let mut volumes = self.volumes.lock();
			match volumes.iter_mut().find(|tracked| tracked.uuid == uuid) {
				Some(tracked) => {
					tracked.mounted = mounted;
					tracked.locked = state.is_locked();
					tracked.is_mount = !is_cloud_root(&tracked.mount_point);
					if mounted {
						tracked.mount_point = mount_point.to_path_buf();
					}
				}
				None if mounted => volumes.push(TrackedVolume {
					uuid,
					fingerprint: None,
					mount_point: mount_point.to_path_buf(),
					mounted: true,
					locked: false,
					is_mount: !is_cloud_root(mount_point),
				}),
				None => return Vec::new(),
			}
		}
		if mounted {
			for attached in self.libraries.lock().iter_mut() {
				attached.registry.remount(uuid, mount_point);
			}
		}
		let slot = self.slots.read().get(&key).cloned();
		if let Some(slot) = &slot {
			if mounted {
				*slot.root.write() = Some(mount_point.to_path_buf());
			}
			if let Some(root) = slot.root() {
				slot.set_detached(!self.root_attached(&key, &root));
			}
		}

		let sources = self.sources_on_volume(uuid);
		if !mounted {
			// The OS dropped these watches with the mount. Forgetting them
			// here is what lets the drive's return arm fresh ones; a watch
			// the service still believed it held would make `watch_root`
			// a no-op on the mounted filesystem.
			for (_, _, root) in &sources {
				if let Some(slot) = &slot {
					slot.watched_paths.write().remove(root);
				}
				self.refused_watches.lock().remove(root);
				self.announce(RootAnnouncement::Unavailable(root.clone()));
			}
			return Vec::new();
		}

		// A session whose one restore attempt ran while the drive was away
		// found nothing to rebuild from, and that answer is cached; the
		// stores are readable now, so the rebuild runs here and announces
		// each source as it lands.
		if let Some(slot) = &slot {
			if slot.restore_once.get() == Some(&RestoreOutcome::Nothing)
				&& !slot.restored.load(Ordering::Acquire)
			{
				self.rebuild_sources_from_stores(slot).await;
			}
		}

		let mut returned = Vec::new();
		for (index, (library, id, root)) in sources.into_iter().enumerate() {
			if !self.root_attached(&key, &root) {
				continue;
			}
			// A map restored or walked while the drive was mounted before, or
			// restored while it was away, was announced for watching on a
			// filesystem that is gone or never; a restore that happens now
			// announces itself.
			let announced_before = slot.as_ref().is_some_and(|slot| {
				slot.restored.load(Ordering::Acquire) || slot.indexed_paths.read().contains(&root)
			});
			if self.ensure_restored(&root).await && announced_before {
				self.announce(RootAnnouncement::Available(root.clone()));
			}
			if !was_attached.get(index).copied().unwrap_or(false) {
				returned.push((library, id, root));
			}
		}
		returned
	}

	/// Forget a closing library's registrations.
	///
	/// Drives and their partitions stay: they belong to the machine, another
	/// open library may keep sources on them, and the OS watches armed over
	/// their roots outlive the close, so the registrations those watches
	/// depend on have to as well. Once no library is attached at all the
	/// drives and partitions go too, so a core that closes everything starts
	/// the next library from nothing. A restore, which must not serve the
	/// arena it just replaced, drops its partitions through
	/// [`Self::quiesce_stores`].
	pub fn detach_library(&self, library: Uuid) {
		let mut libraries = self.libraries.lock();
		libraries.retain(|attached| attached.library != Some(library));
		if libraries.iter().all(|attached| attached.library.is_none()) {
			drop(libraries);
			self.volumes.lock().clear();
			self.slots.write().clear();
		}
	}

	/// The registry that holds a source, with the record and its drive.
	fn find_source(&self, id: Uuid) -> Option<Located> {
		let libraries = self.libraries.lock();
		libraries.iter().find_map(|attached| {
			let record = attached.registry.by_id(id)?.clone();
			let (volume, volume_root) = attached.registry.volume_of(&record);
			Some(Located {
				record,
				volume,
				volume_root,
			})
		})
	}

	/// The innermost source owning `path` across every attached library.
	///
	/// Each registry answers with its own innermost match; the deepest root
	/// among them wins, the same rule one registry applies between a source
	/// and one nested inside it.
	fn resolve_source(&self, path: &Path) -> Option<Located> {
		let libraries = self.libraries.lock();
		libraries
			.iter()
			.filter_map(|attached| {
				let record = attached.registry.resolve(path)?.clone();
				let (volume, volume_root) = attached.registry.volume_of(&record);
				Some(Located {
					record,
					volume,
					volume_root,
				})
			})
			.max_by_key(|located| located.record.root.as_os_str().len())
	}

	/// Every registered source across the attached libraries, each with the
	/// library it belongs to and the drive that maps it.
	fn all_sources(&self) -> Vec<(Option<Uuid>, Located)> {
		let libraries = self.libraries.lock();
		libraries
			.iter()
			.flat_map(|attached| {
				attached.registry.all().iter().map(move |record| {
					let (volume, volume_root) = attached.registry.volume_of(record);
					(
						attached.library,
						Located {
							record: record.clone(),
							volume,
							volume_root,
						},
					)
				})
			})
			.collect()
	}

	/// The roots of the sources inside the one at `root` on the same drive.
	fn sources_inside(&self, volume: &VolumeKey, root: &Path) -> Vec<PathBuf> {
		self.all_sources()
			.into_iter()
			.filter(|(_, other)| other.volume == *volume)
			.map(|(_, other)| other.record.root)
			.filter(|other| other.starts_with(root) && other != root)
			.collect()
	}

	/// Apply a change to the registry that holds a source, returning what
	/// the registry returned.
	fn update_registry<R>(
		&self,
		id: Uuid,
		update: impl FnOnce(&mut SourceRegistry) -> Option<R>,
	) -> Option<R> {
		let mut libraries = self.libraries.lock();
		let attached = libraries
			.iter_mut()
			.find(|attached| attached.registry.by_id(id).is_some())?;
		update(&mut attached.registry)
	}

	/// Register a root as a source, or refresh an existing registration.
	///
	/// `volume` anchors the source to the drive under it, which is what lets a
	/// remount cost nothing. Pass `None` for a root on media Spacedrive does not
	/// track; the source then stands on its absolute path.
	///
	/// Fails when the registration cannot be written to an open library: a
	/// source that is not durable is one that will not be recognised at next
	/// launch, and the snapshot it goes on to write would then belong to
	/// nothing. With no library open at all there is nothing to write to and
	/// the registration is in-memory by definition, which `persist` reports.
	///
	/// The registration goes to the one attached library. With several open
	/// the caller has to say which, through [`Self::register_source_in`].
	pub async fn register_source(
		&self,
		root: &Path,
		volume: Option<VolumeAnchor>,
	) -> anyhow::Result<Uuid> {
		let library = {
			let libraries = self.libraries.lock();
			let mut attached = libraries.iter().filter_map(|attached| attached.library);
			let library = attached.next();
			if attached.next().is_some() {
				anyhow::bail!("several libraries are open; the registration needs to name one");
			}
			library
		};
		self.register_source_in(library, root, volume).await
	}

	/// [`Self::register_source`] into a named library, or into the session
	/// registry with `None`.
	pub async fn register_source_in(
		&self,
		library: Option<Uuid>,
		root: &Path,
		volume: Option<VolumeAnchor>,
	) -> anyhow::Result<Uuid> {
		Ok(self
			.register_source_with(library, root, volume, None)
			.await?
			.0)
	}

	/// [`Self::register_source_in`], adopting `adopt` as the new source's id
	/// when a store on disk already carries that identity for this root. See
	/// [`Self::portable_identity`]. The flag says whether the source was
	/// already registered.
	pub async fn register_source_with(
		&self,
		library: Option<Uuid>,
		root: &Path,
		volume: Option<VolumeAnchor>,
		adopt: Option<Uuid>,
	) -> anyhow::Result<(Uuid, bool)> {
		let (record, existed, volume, volume_root) = {
			let mut libraries = self.libraries.lock();
			let position = libraries
				.iter()
				.position(|attached| attached.library == library);
			let attached = match position {
				Some(position) => &mut libraries[position],
				None if library.is_some() => {
					anyhow::bail!("library {} is not open", library.unwrap_or_default())
				}
				None => {
					libraries.push(LibrarySources {
						library: None,
						db: None,
						registry: SourceRegistry::default(),
					});
					libraries.last_mut().expect("just pushed")
				}
			};
			let (record, existed) = attached
				.registry
				.register_with(root, volume.as_ref(), adopt);
			let (volume, volume_root) = attached.registry.volume_of(&record);
			(record, existed, volume, volume_root)
		};
		self.persist(&record).await?;

		// The partition belongs to the drive, so registering a source over an
		// already-mapped one joins it rather than starting a second.
		let slot = self.slot_for(&Resolved {
			volume,
			volume_root: volume_root.clone(),
			source: Some(record.clone()),
		});
		*slot.root.write() = Some(volume_root.clone());
		slot.set_detached(!self.root_attached(&slot.volume, &volume_root));
		// The first source on a drive answers once what was browsed there
		// has moved over, so a listing after it reads the partition. The
		// wait is on a task that copies a piece at a time; listings on this
		// drive and every other go on meanwhile.
		slot.handed_over().await;
		Ok((record.id, existed))
	}

	/// The directory a source's store lives in on this machine, resolved
	/// from its placement and its current root. `None` for a source this
	/// machine does not register, a cache with no persistence, or an
	/// on-source store whose drive is away.
	pub fn store_dir(&self, id: Uuid) -> Option<PathBuf> {
		let record = self.find_source(id)?.record;
		self.store_dir_of(&record)
	}

	fn store_dir_of(&self, record: &SourceRecord) -> Option<PathBuf> {
		let dirs = self.dirs.as_ref()?;
		super::sources::store_dir(record.config.placement, dirs, record.id, &record.root)
	}

	/// The identity a store already on disk holds for `root`, and where that
	/// store is placed, when one was written by `library_id` for the same
	/// volume and path. Both placements are searched, because a drive that
	/// arrives with its catalog on it is added with whatever the library's
	/// default placement is, and the catalog is the one to reopen whichever
	/// placement the add asked for. When both exist the one under `placement`
	/// wins. `None` when no store binds, which includes a store from another
	/// library or another drive, and one whose identity is registered at
	/// another root.
	pub async fn portable_identity(
		&self,
		root: &Path,
		volume: Option<&VolumeAnchor>,
		placement: super::sources::StorePlacement,
		library_id: Uuid,
	) -> Option<(Uuid, super::sources::StorePlacement)> {
		let dirs = self.dirs.as_ref()?;
		let (key, anchor) = SourceRegistry::key_for(root, volume);
		let volume_uuid = anchor.map(|a| a.uuid);
		let mut candidates = [StorePlacement::InLibrary, StorePlacement::OnSource];
		if placement == StorePlacement::OnSource {
			candidates.reverse();
		}
		// A catalog written in this spelling comes before one an older version
		// wrote in the short one.
		let registered_elsewhere = |descriptor: &SourceDescriptor| {
			self.find_source(descriptor.source_id).is_some_and(|held| {
				held.record.volume_uuid != volume_uuid || held.record.relative_root != key
			})
		};
		for short in [false, true] {
			if short && (volume_uuid.is_some() || !cfg!(target_os = "macos")) {
				break;
			}
			for candidate in candidates {
				let stores_dir = match candidate {
					StorePlacement::InLibrary => dirs.root().to_path_buf(),
					StorePlacement::OnSource => super::sources::on_source_stores_dir(root),
				};
				let found = SourceDescriptor::find_bound(&stores_dir, |descriptor| {
					let binds = if short {
						descriptor.binds_in_short_spelling(library_id, &key)
					} else {
						descriptor.binds(library_id, volume_uuid, &key)
					};
					binds && !registered_elsewhere(descriptor)
				})
				.await;
				if let Some((id, _)) = found {
					return Some((id, candidate));
				}
			}
		}
		None
	}

	/// The source of `library` that is the folder at `root`, saved with a volume
	/// when none is found now, or without one when there is one now. Ask only
	/// when no kept catalog matches exactly, since that one comes first.
	///
	/// The path does not show it is the same folder, so two things have to:
	/// `root` is on the startup data volume and that is the volume in question,
	/// and something the source's catalog holds is still there, by inode and
	/// creation time. A source whose catalog cannot show that is left alone.
	pub async fn source_found_otherwise(
		&self,
		library: Uuid,
		root: &Path,
		volume: Option<&VolumeAnchor>,
	) -> Option<Uuid> {
		let candidates = self
			.libraries
			.lock()
			.iter()
			.find(|attached| attached.library == Some(library))?
			.registry
			.registered_otherwise(root, volume);
		if candidates.is_empty() {
			return None;
		}
		let asked = root.to_path_buf();
		let on_data_volume =
			tokio::task::spawn_blocking(move || crate::volume::utils::on_data_volume(&asked))
				.await
				.unwrap_or(false);
		if !on_data_volume {
			return None;
		}
		for candidate in candidates {
			if self.catalog_is_of(&candidate).await {
				return Some(candidate.id);
			}
		}
		None
	}

	/// Whether anything in a source's catalog is still at its path under the
	/// source's root, as the same file: the same inode, created at the same
	/// time.
	async fn catalog_is_of(&self, record: &SourceRecord) -> bool {
		// What a walk just found may still be queued for the catalog.
		let open = self.stores.read().get(&record.id).cloned();
		if let Some(store) = open {
			if let Err(error) = store.flush().await {
				tracing::warn!(source = %record.id, %error, "could not flush a source's catalog");
			}
		}
		let Some(db) = self.read_store(record.id).await else {
			return false;
		};
		let mut after_rowid = 0i64;
		loop {
			let (entries, last, more) =
				match sd_store::read::rebuild_entries_page(db.pool(), after_rowid, REBUILD_PAGE)
					.await
				{
					Ok(page) => page,
					Err(error) => {
						tracing::warn!(source = %record.id, %error, "could not read a source's catalog");
						return false;
					}
				};
			let root = record.root.clone();
			let found = tokio::task::spawn_blocking(move || {
				entries
					.iter()
					.any(|entry| is_recorded_file(&root.join(&entry.relative_path), entry))
			})
			.await
			.unwrap_or(false);
			if found || !more {
				return found;
			}
			after_rowid = last;
		}
	}

	/// `given` as the index spells it, when `library_id` has a source or a
	/// kept catalog saved under that path and the path goes through a symlink.
	///
	/// An older version saved the path as it was given. An add through it goes
	/// on with what is saved there, under the same path: the symlink may lead
	/// to another folder by now, and that folder must not keep the source.
	/// Only macOS resolves the roots it registers, so only there does this
	/// differ from the root the add would take. Called when no volume is found.
	pub async fn saved_behind_symlink(&self, given: &Path, library_id: Uuid) -> Option<PathBuf> {
		if !cfg!(target_os = "macos") {
			return None;
		}
		// Without the trailing separator a caller may have typed.
		let given: PathBuf = crate::volume::spelling::index_spelling(given)
			.components()
			.collect();
		let folder = crate::volume::spelling::resolved_spelling(&given);
		if folder == given {
			return None;
		}
		let registered = self
			.sources_of(library_id)
			.into_iter()
			.any(|source| source.volume_uuid.is_none() && source.root == given);
		if registered
			|| self
				.portable_identity(&given, None, StorePlacement::InLibrary, library_id)
				.await
				.is_some()
		{
			return Some(given);
		}
		None
	}

	/// Write the source's descriptor beside its store, so the store can say
	/// what it is wherever it ends up. Called after every registration and
	/// settings change by the operation that knows which library it acts for.
	pub async fn write_descriptor(&self, id: Uuid, library_id: Uuid) -> anyhow::Result<()> {
		let record = self
			.find_source(id)
			.map(|located| located.record)
			.ok_or_else(|| anyhow::anyhow!("source {id} is not registered"))?;
		let Some(dir) = self.store_dir_of(&record) else {
			return Ok(());
		};
		SourceDescriptor::for_record(&record, library_id)
			.write(&dir)
			.await
			.map_err(|e| anyhow::anyhow!("write descriptor for {id}: {e}"))
	}

	/// Drop a source's registration and retire its store handles, answering
	/// with the record and the store directory it resolved to.
	///
	/// The store itself stays on disk: removal from the library is not
	/// deletion of the catalog, and the caller decides whether anything is
	/// deleted. The handles go because a writer left open over a directory
	/// the caller may delete, or a later add may reopen under a new
	/// registration, would keep writing into a file nothing reads.
	pub async fn forget_source(&self, id: Uuid) -> Option<(SourceRecord, Option<PathBuf>)> {
		let record = self.update_registry(id, |registry| registry.remove(id))?;
		let dir = self.store_dir_of(&record);
		self.release_store(id).await;
		Some((record, dir))
	}

	/// Flush and close a source's open store handles. The next use opens
	/// them again from wherever the registration then puts the store.
	async fn release_store(&self, id: Uuid) {
		self.close_store_handles(id).await;
		self.store_open_gates.lock().remove(&id);
	}

	/// Flush and close a source's open handles, keeping its open gate.
	async fn close_store_handles(&self, id: Uuid) {
		let store = self.stores.write().remove(&id);
		let reader = self.read_stores.write().remove(&id);
		if let Some(store) = store {
			if let Err(error) = store.flush().await {
				tracing::warn!(source = %id, %error, "store released without a clean flush");
			}
			store.db().pool().close().await;
		}
		if let Some(reader) = reader {
			reader.db.pool().close().await;
		}
	}

	/// Point a registered source at a new root on this machine, keeping its
	/// identity, store, settings and derived media, and answer with the
	/// record before and after.
	///
	/// This is how a library that was moved or copied finds its files again.
	/// Its source still names the volume and path of the machine it came
	/// from, which resolve to nothing here. The store holds records relative
	/// to the root, so nothing in it is rewritten: the registration changes,
	/// the drive's map is refilled from the store under the new root, and the
	/// watch moves with it.
	///
	/// When the old drive's map served no other source and that drive is not
	/// mounted here, its directory (thumbnail tiles keyed by record) moves to
	/// the new drive's key, unless the new drive already has one. The old
	/// map's snapshot is dropped on the way, since its paths name the old
	/// root; the store refills the map.
	pub async fn relocate_source(
		&self,
		id: Uuid,
		root: &Path,
		volume: Option<VolumeAnchor>,
	) -> anyhow::Result<(SourceRecord, SourceRecord)> {
		let _relocating = self.relocating.lock().await;
		let before = self
			.find_source(id)
			.ok_or_else(|| anyhow::anyhow!("source {id} is not registered on this machine"))?;

		// Sources nested in one another share a drive's map, and moving one
		// would clear or overwrite the other's entries there. Only the maps
		// the move touches count: the old root's drive and the new one's.
		let root = &*crate::volume::spelling::index_spelling(root);
		let destination = volume.as_ref().map(|anchor| VolumeKey::Id(anchor.uuid));
		let overlaps = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
		if let Some((_, other)) = self.all_sources().into_iter().find(|(_, other)| {
			let other_root = &other.record.root;
			other.record.id != id
				&& other.record.is_locatable()
				&& ((before.record.is_locatable()
					&& other.volume == before.volume
					&& overlaps(other_root, &before.record.root))
					|| (destination.as_ref().is_none_or(|key| *key == other.volume)
						&& overlaps(other_root, root)))
		}) {
			anyhow::bail!(
				"source {} at {} shares the folder tree this move changes; a source with another source inside or around it cannot be relocated",
				other.record.name,
				other.record.root.display()
			);
		}

		// A store handle is bound to the root it was opened under. The open
		// gate is held while the root changes, so an open in flight finishes
		// first and is closed here, and the next one reads the new root.
		let gate = self
			.store_open_gates
			.lock()
			.entry(id)
			.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
			.clone();
		let after = {
			let _open = gate.lock().await;
			self.close_store_handles(id).await;
			let after = self
				.update_registry(id, |registry| registry.relocate(id, root, volume.as_ref()))
				.ok_or_else(|| {
					anyhow::anyhow!(
						"another source of this library is already registered at {}",
						root.display()
					)
				})?;
			if let Err(error) = self.persist(&after).await {
				self.update_registry(id, |registry| registry.restore(before.record.clone()));
				return Err(error.context("could not save the new root"));
			}
			after
		};

		let located = self
			.find_source(id)
			.ok_or_else(|| anyhow::anyhow!("source {id} vanished while it was relocated"))?;

		if before.record.is_locatable() && before.record.root != after.root {
			self.announce(RootAnnouncement::Unavailable(before.record.root.clone()));
			// The old folder's entries carry the source's record ids, which
			// now belong under the new root. A folder that was copied rather
			// than moved is walked afresh if it is browsed again.
			let old_slot = self.slots.read().get(&before.volume).cloned();
			if let Some(old_slot) = old_slot {
				let index = old_slot.index();
				index
					.write()
					.await
					.remove_directory_tree(&before.record.root);
				old_slot.indexed_paths.write().remove(&before.record.root);
			}
		}

		if before.volume != located.volume {
			let old_in_use = self
				.all_sources()
				.iter()
				.any(|(_, other)| other.record.id != id && other.volume == before.volume)
				|| matches!(before.volume, VolumeKey::Id(uuid) if self.volume_mounted(uuid) == Some(true));
			if !old_in_use {
				self.slots.write().remove(&before.volume);
				if let Some(dirs) = &self.dirs {
					let from = dirs.volume_dir(before.volume.id());
					let to = dirs.volume_dir(located.volume.id());
					if before.volume != VolumeKey::Scratch
						&& tokio::fs::try_exists(&from).await.unwrap_or(false)
						&& !tokio::fs::try_exists(&to).await.unwrap_or(true)
					{
						match tokio::fs::rename(&from, &to).await {
							Ok(()) => {
								let _ =
									tokio::fs::remove_file(dirs.snapshot_file(located.volume.id()))
										.await;
							}
							Err(error) => tracing::warn!(
								source = %id,
								%error,
								"could not carry the old drive's thumbnails to the new root; they are made again on demand"
							),
						}
					}
				}
			}
		}

		let fresh = !self.slots.read().contains_key(&located.volume);
		let resolved = Resolved {
			volume: located.volume.clone(),
			volume_root: located.volume_root.clone(),
			source: Some(after.clone()),
		};
		let slot = self.slot_for(&resolved);
		*slot.root.write() = Some(located.volume_root.clone());
		slot.set_detached(!self.root_attached(&slot.volume, &located.volume_root));
		let clearing = slot.hold_walks();

		// A drive new to this session restores first, which refills the
		// stores of the sources on it unless a snapshot answers. A snapshot,
		// or a drive restored earlier, knows nothing under the new root, so
		// the source refills its part of the map itself.
		if fresh {
			self.ensure_restored(&after.root).await;
		}
		// Whatever a browse already mapped at the new root carries ids the
		// store does not know; the store's ids are the source's. A handoff
		// from scratch may still be adding such entries, so it ends first. A
		// fill already running clears them itself.
		slot.handoff_ended().await;
		let filling = slot.filling_from_store.read().contains(&after.root);
		if !filling && self.root_attached(&slot.volume, &after.root) {
			let _filling = Filling::mark(&slot, &after.root);
			slot.reclaimed.write().insert(after.root.clone());
			adopt::clear_source(&slot, &after.root, Vec::new()).await;
			drop(clearing);
			self.rebuild_from_store(id).await;
		}

		Ok((before.record, after))
	}

	/// Write a record to the open library, if one is open.
	///
	/// With no library open there is nowhere durable to put it, and the
	/// registration lives only as long as the process. That is legitimate for a
	/// cache serving paths before a library exists, and a silent loss anywhere
	/// else, so it says so.
	async fn persist(&self, record: &SourceRecord) -> anyhow::Result<()> {
		let db = self
			.libraries
			.lock()
			.iter()
			.find(|attached| attached.registry.by_id(record.id).is_some())
			.and_then(|attached| attached.db.clone());
		let Some(db) = db else {
			tracing::warn!(
				source = %record.id,
				root = %record.root.display(),
				"no library open; this registration will not survive the session"
			);
			return Ok(());
		};

		let existing = source::Entity::find()
			.filter(source::Column::Uuid.eq(record.id))
			.one(db.conn())
			.await?;

		let mut row = match existing {
			Some(row) => source::ActiveModel::from(row),
			None => source::ActiveModel {
				uuid: Set(record.id),
				data_type: Set(source::FILESYSTEM_DATA_TYPE.to_string()),
				adapter_id: Set(None),
				config: Set("{}".to_string()),
				status: Set("idle".to_string()),
				// A person's own drive is the authored tier by definition; an
				// adapter's manifest declares its own.
				trust_tier: Set(sd_store::TrustTier::Authored.to_string()),
				created_at: Set(record.created_at),
				..Default::default()
			},
		};

		row.name = Set(record.name.clone());
		row.root = Set(Some(record.relative_root.clone()));
		row.volume_uuid = Set(record.volume_uuid);
		row.record_count = Set(record.record_count.map(|c| c as i64));
		row.directory_count = Set(record.directory_count.map(|c| c as i64));
		row.total_bytes = Set(record.total_bytes.map(|b| b as i64));
		row.content_count = Set(record.content_count.map(|c| c as i64));
		row.unique_bytes = Set(record.unique_bytes.map(|b| b as i64));
		row.config = Set(record.config.to_json());
		row.last_seen_at = Set(record.last_seen_at);

		source::Entity::insert(row)
			.on_conflict(
				sea_orm::sea_query::OnConflict::column(source::Column::Uuid)
					.update_columns([
						source::Column::Name,
						source::Column::Root,
						source::Column::VolumeUuid,
						source::Column::RecordCount,
						source::Column::DirectoryCount,
						source::Column::TotalBytes,
						source::Column::ContentCount,
						source::Column::UniqueBytes,
						source::Column::Config,
						source::Column::LastSeenAt,
					])
					.to_owned(),
			)
			.exec(db.conn())
			.await?;

		Ok(())
	}

	/// Every registered source across the attached libraries, with its live
	/// state. A surface that answers for one library asks
	/// [`Self::sources_of`] instead.
	pub fn sources(&self) -> Vec<SourceStatus> {
		self.source_statuses(None)
	}

	/// One library's registered sources with their live state.
	pub fn sources_of(&self, library: Uuid) -> Vec<SourceStatus> {
		self.source_statuses(Some(library))
	}

	fn source_statuses(&self, library: Option<Uuid>) -> Vec<SourceStatus> {
		let located = self.all_sources();
		let slots = self.slots.read();
		located
			.into_iter()
			.filter(|(owner, _)| library.is_none_or(|library| *owner == Some(library)))
			.map(|(owner, located)| {
				let Located { record, volume, .. } = located;
				let slot = slots.get(&volume);
				SourceStatus {
					library: owner,
					attached: self.root_attached(&volume, &record.root),
					volume_state: match &volume {
						VolumeKey::Id(uuid) => self.volume_state(*uuid),
						_ => None,
					},
					restored: slot
						.map(|s| s.restored.load(Ordering::Acquire))
						.unwrap_or(false),
					directory: self.store_dir_of(&record),
					// The hot tier belongs to the map, so it is the drive's.
					thumbs_path: self.dirs.as_ref().map(|d| d.thumbs_file(volume.id())),
					id: record.id,
					root: record.root,
					volume_uuid: record.volume_uuid,
					last_seen_secs: record.last_seen_at.timestamp().max(0) as u64,
					entry_count: record.record_count,
					total_bytes: record.total_bytes,
				}
			})
			.collect()
	}

	/// A source of a library other than `library` whose root is `root`, is
	/// under it, or contains it.
	///
	/// Paths resolve to one source whatever library asks, so two libraries
	/// covering one path would share a store and a capture policy by attach
	/// order. The track action refuses that; this is how it looks.
	pub fn overlapping_source_of_another_library(
		&self,
		library: Uuid,
		root: &Path,
	) -> Option<SourceStatus> {
		// A source whose drive is away has an empty root, and every path
		// starts with the empty path.
		self.sources().into_iter().find(|source| {
			source.library != Some(library)
				&& source.library.is_some()
				&& !source.root.as_os_str().is_empty()
				&& (root.starts_with(&source.root) || source.root.starts_with(root))
		})
	}

	/// Where a source's index snapshot lives on disk. The snapshot belongs to
	/// the drive's volume index rather than the source's own directory, so
	/// resolving it goes through the registry's volume assignment.
	pub fn source_snapshot_path(&self, source_id: Uuid) -> Option<PathBuf> {
		let dirs = self.dirs.as_ref()?;
		let located = self.find_source(source_id)?;
		Some(dirs.snapshot_file(located.volume.id()))
	}

	/// Where the restart cache covering `path` lives, when the path belongs to
	/// a mapped drive. Scratch paths deliberately have no on-disk copy.
	pub fn snapshot_path_for(&self, path: &Path) -> Option<PathBuf> {
		let dirs = self.dirs.as_ref()?;
		let resolved = self.locate(path)?;
		match resolved.volume {
			VolumeKey::Scratch => None,
			_ => Some(dirs.snapshot_file(resolved.volume.id())),
		}
	}

	/// Start mapping a drive. Idempotent; a remount moves its mount point.
	///
	/// Tracking is not registration: nothing appears in the sources list and
	/// nothing is persisted to a store. What it buys is a partition, a
	/// snapshot, and a place for every file on the drive to be found.
	///
	/// For a root that is not where a filesystem mounts: a cloud volume's
	/// prefix, or a directory a test stands in for a drive. A drive detection
	/// found goes through [`Self::track_detected_volume`] so the mount point
	/// check applies to it.
	pub fn track_volume(&self, uuid: Uuid, mount_point: PathBuf) {
		let mut volumes = self.volumes.lock();
		match volumes.iter_mut().find(|tracked| tracked.uuid == uuid) {
			Some(tracked) => {
				tracked.mount_point = mount_point;
				tracked.mounted = true;
			}
			None => volumes.push(TrackedVolume {
				uuid,
				fingerprint: None,
				mount_point,
				mounted: true,
				locked: false,
				is_mount: false,
			}),
		}
	}

	/// Start mapping a drive detection returned, at the mount point and in
	/// the state detection reports, under the row uuid the volume carries.
	pub fn track_detected_volume(&self, volume: &Volume) {
		self.track_volume_state(
			volume.id,
			Some(volume.fingerprint.clone()),
			volume.mount_point.clone(),
			volume.state(),
		);
	}

	fn track_volume_state(
		&self,
		uuid: Uuid,
		fingerprint: Option<VolumeFingerprint>,
		mount_point: PathBuf,
		state: VolumeState,
	) {
		let is_mount = !is_cloud_root(&mount_point);
		let mut volumes = self.volumes.lock();
		match volumes.iter_mut().find(|tracked| tracked.uuid == uuid) {
			Some(tracked) => {
				tracked.mount_point = mount_point;
				tracked.mounted = state.is_mounted();
				tracked.locked = state.is_locked();
				tracked.is_mount = is_mount;
				if fingerprint.is_some() {
					tracked.fingerprint = fingerprint;
				}
			}
			None => volumes.push(TrackedVolume {
				uuid,
				fingerprint,
				mount_point,
				mounted: state.is_mounted(),
				locked: state.is_locked(),
				is_mount,
			}),
		}
	}

	/// How a mapped drive stands, or `None` for one this machine does not map.
	pub fn volume_state(&self, uuid: Uuid) -> Option<VolumeState> {
		self.volumes
			.lock()
			.iter()
			.find(|tracked| tracked.uuid == uuid)
			.map(TrackedVolume::state)
	}

	/// Which drive a path sits on, and which source keeps it, if any.
	///
	/// A registered source answers both, since it knows its own drive. A path
	/// on a tracked drive with nothing registered over it still has a map to
	/// belong to, which is the case that used to have no answer at all.
	fn locate(&self, path: &Path) -> Option<Resolved> {
		let path = &*crate::volume::spelling::index_spelling(path);
		// One acquisition, because a guard held in an `if let` scrutinee lives
		// to the end of the block and taking the lock again inside it is a
		// deadlock rather than a re-entry.
		let located = self.resolve_source(path).map(|located| Resolved {
			volume: located.volume,
			volume_root: located.volume_root,
			source: Some(located.record),
		});

		let volumes = self.volumes.lock();
		// Longest mount point wins, and at the same mount point the drive
		// that is mounted there wins over one that is away: the directory a
		// drive left behind is a window onto whatever is mounted over it. A
		// drive that is away stays resolvable, so its map serves read-only.
		let drive = volumes
			.iter()
			.filter(|tracked| path.starts_with(&tracked.mount_point))
			.max_by_key(|tracked| (tracked.mount_point.as_os_str().len(), tracked.mounted));

		if let Some(located) = located {
			let swapped = match &located.volume {
				VolumeKey::Id(uuid) => drive.is_some_and(|tracked| {
					tracked.uuid != *uuid
						&& tracked.mounted && Self::volume_mounted_locked(&volumes, *uuid)
						== Some(false) && tracked.mount_point.as_os_str().len()
						>= located.volume_root.as_os_str().len()
				}),
				_ => false,
			};
			if !swapped {
				return Some(located);
			}
		}

		drive.map(|tracked| Resolved {
			volume: VolumeKey::Id(tracked.uuid),
			volume_root: tracked.mount_point.clone(),
			source: None,
		})
	}

	/// Get (or lazily create) the live index for a drive. Two sources on
	/// one drive get the same one, and so does a path with no source at all.
	///
	/// A drive's partition is created the first time anything routes a path
	/// to it. Until then everything browsed on the drive sat in scratch; the
	/// new partition takes that over without holding anyone up. See
	/// [`Self::hand_over_from_scratch`].
	fn slot_for(&self, resolved: &Resolved) -> Arc<Partition> {
		if let Some(slot) = self.slots.read().get(&resolved.volume) {
			return slot.clone();
		}
		let creating = self.creating.lock();
		let others = {
			let slots = self.slots.read();
			if let Some(slot) = slots.get(&resolved.volume) {
				return slot.clone();
			}
			slots.clone()
		};
		let fresh = Partition::new(resolved.volume.clone(), Some(resolved.volume_root.clone()))
			.expect("create arena for drive");
		fresh.set_detached(!self.root_attached(&resolved.volume, &resolved.volume_root));
		let handoff = self.hand_over_from_scratch(&fresh, &others);
		let slot = self
			.slots
			.write()
			.entry(resolved.volume.clone())
			.or_insert_with(|| fresh.clone())
			.clone();
		drop(creating);
		if let Some(handoff) = handoff.filter(|_| Arc::ptr_eq(&slot, &fresh)) {
			adopt::spawn(adopt::adopt(handoff));
		}
		slot
	}

	/// Prepare a new partition to take over what scratch holds under its
	/// drive, and answer what is left to do once it is published.
	///
	/// With no source on a drive, a browse indexes into scratch. The first
	/// source (or tracked drive) creates the drive's partition, and from then
	/// on every path under the drive resolves to it, so without this the
	/// folders already browsed stay behind in scratch where nothing reaches
	/// them, and listing one looks like an empty folder until a fresh walk
	/// lands.
	///
	/// Only path sets are read here. The folders to take over are marked as
	/// still adopting, so they keep resolving to scratch, and the copy runs
	/// on its own task a piece at a time; each folder switches to the
	/// partition once its copy is whole (see [`adopt`]). A folder whose copy
	/// cannot land (a walk of it is still writing into scratch) is left to
	/// what the partition restored for it, or walked afresh: never served
	/// from a partition that lacks it, and never left behind in scratch. A
	/// handoff never removes what the partition holds. A path is taken only
	/// when it is this drive's: under its root, and not under a deeper
	/// tracked drive or a longer partition, so entries of another volume are
	/// neither copied here nor dropped from scratch.
	///
	/// A walk still writing into scratch is not moved. When it ends, its
	/// completion knows the arena it wrote to and leaves the partition alone
	/// (see [`Self::mark_walk_complete`]).
	fn hand_over_from_scratch(
		&self,
		slot: &Arc<Partition>,
		others: &HashMap<VolumeKey, Arc<Partition>>,
	) -> Option<adopt::Handoff> {
		let volume_root = slot.root()?;
		if slot.is_detached() || matches!(slot.volume, VolumeKey::Scratch) {
			return None;
		}
		let own_len = volume_root.as_os_str().len();
		let mut boundaries: Vec<PathBuf> = self
			.volumes
			.lock()
			.iter()
			.filter(|tracked| tracked.mount_point.as_os_str().len() > own_len)
			.map(|tracked| tracked.mount_point.clone())
			.collect();
		boundaries.extend(
			others
				.values()
				.filter(|other| other.root_len() > own_len)
				.filter_map(|other| other.root()),
		);
		let ours = |path: &Path| {
			path.starts_with(&volume_root)
				&& !boundaries.iter().any(|boundary| path.starts_with(boundary))
		};

		let mut roots: Vec<PathBuf> = self
			.scratch
			.indexed_paths
			.read()
			.iter()
			.filter(|path| ours(path))
			.cloned()
			.collect();
		if roots.is_empty() {
			return None;
		}
		// Parents sort before what they hold, so a root inside another is
		// taken over with the outer one.
		roots.sort();
		let mut outermost: Vec<PathBuf> = Vec::new();
		for root in roots {
			if !outermost
				.last()
				.is_some_and(|outer| root.starts_with(outer))
			{
				outermost.push(root);
			}
		}

		self.scratch
			.handing_over
			.write()
			.extend(outermost.iter().cloned());
		slot.adopting.write().extend(outermost.iter().cloned());
		slot.handed_over.send_replace(false);
		Some(adopt::Handoff {
			slot: slot.clone(),
			scratch: self.scratch.clone(),
			volume_root,
			roots: outermost,
			boundaries,
			pending: adopt::Pending::new(&self.adoptions),
		})
	}

	/// Where other drives begin: every tracked mount point and every
	/// partition root. What scratch holds under one of them is that drive's.
	fn boundaries(&self) -> Vec<PathBuf> {
		let mut boundaries: Vec<PathBuf> = self
			.volumes
			.lock()
			.iter()
			.map(|tracked| tracked.mount_point.clone())
			.collect();
		boundaries.extend(self.slots.read().values().filter_map(|slot| slot.root()));
		boundaries
	}

	/// Wait until every handoff from scratch, and every discard of a scratch
	/// copy, has finished.
	pub(crate) async fn handoffs_settled(&self) {
		let mut pending = self.adoptions.subscribe();
		let _ = pending.wait_for(|pending| *pending == 0).await;
	}

	/// Resolve the partition owning `path`: the drive it sits on, else scratch.
	///
	/// A folder the drive's new partition is still taking over from scratch
	/// resolves to scratch until its copy lands.
	pub fn resolve(&self, path: &Path) -> Arc<Partition> {
		match self.locate(path) {
			Some(resolved) => {
				let slot = self.slot_for(&resolved);
				if slot.serves_from_scratch(path) {
					return self.scratch.clone();
				}
				slot
			}
			None => self.scratch.clone(),
		}
	}

	/// Resolve a persisted work scope after its drive has moved to another mount.
	pub fn volume_index_root(&self, id: Uuid) -> Option<PathBuf> {
		if let Some(volume) = self
			.volumes
			.lock()
			.iter()
			.find(|volume| VolumeKey::Id(volume.uuid).id() == id)
		{
			return Some(volume.mount_point.clone());
		}
		for source in self.sources() {
			let slot = self.resolve(&source.root);
			if slot.id() == Some(id) && !slot.is_detached() {
				return slot.root();
			}
		}
		None
	}

	/// Why nothing may be dispatched at `path` right now, or `None` when a
	/// walk, hash or thumbnail job over it is allowed.
	///
	/// A detached partition refuses by definition. A partition that reads as
	/// attached is still refused when its drive's mount point is not a mount
	/// point: the stored state can lag a lock or an unmount by a refresh
	/// interval, and the directory left behind must never be walked as the
	/// drive, whatever the state says.
	pub fn dispatch_refusal(&self, path: &Path) -> Option<String> {
		let resolved = self.locate(path)?;
		if is_cloud_root(&resolved.volume_root) {
			return None;
		}
		let slot = self.slot_for(&resolved);
		if slot.is_detached() {
			return Some(format!(
				"{} is on a volume that is not mounted",
				resolved.volume_root.display()
			));
		}
		let is_mount = match &resolved.volume {
			VolumeKey::Id(uuid) => self
				.volumes
				.lock()
				.iter()
				.any(|tracked| tracked.uuid == *uuid && tracked.is_mount),
			_ => false,
		};
		if is_mount && !crate::volume::utils::is_mount_point(&resolved.volume_root) {
			return Some(format!(
				"{} is not a mount point; its volume is not mounted",
				resolved.volume_root.display()
			));
		}
		None
	}

	/// The mapped drive whose mount point is `path` while the drive is away,
	/// by the stored state or by the directory itself.
	///
	/// Tracking that directory would register a second source over the
	/// parent volume, and a listing of it would read as an empty drive.
	pub fn unmounted_volume_at(&self, path: &Path) -> Option<Uuid> {
		let known = self
			.volumes
			.lock()
			.iter()
			.find(|tracked| tracked.is_mount && tracked.mount_point == path)
			.map(|tracked| (tracked.uuid, tracked.mounted))?;
		match known {
			(uuid, false) => Some(uuid),
			(uuid, true) if !crate::volume::utils::is_mount_point(path) => Some(uuid),
			_ => None,
		}
	}

	/// Whether `path` belongs to a detached source (data may be restorable,
	/// but the filesystem underneath is gone — never dispatch indexing).
	pub fn is_detached(&self, path: &Path) -> bool {
		let slot = self.resolve(path);
		slot.is_detached()
	}

	/// The on-disk layout for per-source storage, when this machine keeps one.
	pub fn source_dirs(&self) -> Option<&SourceDirs> {
		self.dirs.as_ref()
	}

	/// How the source owning `path` captures: rules off for an archival
	/// source, the defaults otherwise, including for paths no source owns,
	/// where the background map's policy applies.
	pub fn rule_toggles_for(&self, path: &Path) -> crate::ops::indexing::rules::RuleToggles {
		let unfiltered = self
			.resolve_source(path)
			.map(|located| located.record.config.unfiltered)
			.unwrap_or(false);
		if unfiltered {
			crate::ops::indexing::rules::RuleToggles::none()
		} else {
			crate::ops::indexing::rules::RuleToggles::default()
		}
	}

	/// A registered source's display name, by id.
	pub fn source_name(&self, id: Uuid) -> Option<String> {
		self.find_source(id).map(|located| located.record.name)
	}

	/// A registered source's capture policy, by id.
	pub fn source_config(&self, id: Uuid) -> Option<SourceConfig> {
		self.find_source(id).map(|located| located.record.config)
	}

	/// The settings of the source whose root holds `path`, for a job that
	/// knows a root and nothing else.
	pub fn source_config_at(&self, path: &Path) -> Option<SourceConfig> {
		self.resolve_source(path)
			.map(|located| located.record.config)
	}

	/// Update a source's settings, persisting the change. An error means the
	/// row did not take the change; the in-memory record did, so the caller
	/// reports the add or update as failed rather than as saved.
	pub async fn set_source_config(&self, id: Uuid, config: SourceConfig) -> anyhow::Result<()> {
		let updated = self.update_registry(id, |registry| registry.set_config(id, config));
		match updated {
			Some(updated) => self.persist(&updated).await,
			None => anyhow::bail!("source {id} is not registered"),
		}
	}

	/// Rename a source, persisting the change.
	pub async fn set_source_name(&self, id: Uuid, name: String) -> anyhow::Result<()> {
		let updated = self.update_registry(id, |registry| registry.set_name(id, name));
		match updated {
			Some(updated) => self.persist(&updated).await,
			None => anyhow::bail!("source {id} is not registered"),
		}
	}

	/// The root of the source owning `path`, when one does.
	pub fn source_root_for(&self, path: &Path) -> Option<PathBuf> {
		self.resolve_source(path).map(|located| located.record.root)
	}

	/// The id of the source owning `path`, when one does. The innermost
	/// registered source wins, as it does for [`Self::store_for`].
	pub fn source_id_for(&self, path: &Path) -> Option<Uuid> {
		self.resolve_source(path).map(|located| located.record.id)
	}

	/// `path` under the root of the source that owns it, when that root was
	/// saved through a symlink by an older version and the file or folder is
	/// in it. Its entries are mapped there, not where the symlink leads.
	async fn path_behind_symlink(&self, path: &Path) -> Option<PathBuf> {
		let root = self.unanchored_root_of(path)?;
		let path = path.to_path_buf();
		tokio::task::spawn_blocking(move || behind_symlink(&root, &path))
			.await
			.ok()
			.flatten()
	}

	/// The root of the source that owns `path`, when it can be one saved
	/// through a symlink: on macOS, with no volume.
	fn unanchored_root_of(&self, path: &Path) -> Option<PathBuf> {
		if !cfg!(target_os = "macos") {
			return None;
		}
		let record = self.resolve_source(path)?.record;
		record.volume_uuid.is_none().then_some(record.root)
	}

	/// `path` as the index spells it, whether or not a volume answers for it.
	/// See [`VolumeManager::spelled_path`]. With no volume, a path through a
	/// symlink that a source is saved under stays under it.
	///
	/// [`VolumeManager::spelled_path`]: crate::volume::VolumeManager::spelled_path
	pub async fn spelled_path(
		&self,
		volumes: &crate::volume::VolumeManager,
		path: &Path,
	) -> PathBuf {
		let linked = self.path_behind_symlink(path).await;
		Self::spelled_or(linked, volumes, path).await
	}

	/// [`Self::spelled_path`] for a caller already on a blocking thread, which
	/// must not wait there for a second one.
	pub async fn spelled_path_blocking(
		&self,
		volumes: &crate::volume::VolumeManager,
		path: &Path,
	) -> PathBuf {
		let linked = self
			.unanchored_root_of(path)
			.and_then(|root| behind_symlink(&root, path));
		Self::spelled_or(linked, volumes, path).await
	}

	async fn spelled_or(
		linked: Option<PathBuf>,
		volumes: &crate::volume::VolumeManager,
		path: &Path,
	) -> PathBuf {
		if let Some(linked) = linked {
			if volumes.locate_path(path).await.is_none() {
				return linked;
			}
		}
		volumes.spelled_path(path).await
	}

	/// The source owning the file or folder `path` leads to, and `path` as
	/// that source spells it.
	///
	/// On macOS a source is rooted at the folder itself, whatever symlink it
	/// was tracked through, so the path is resolved before it is looked up,
	/// unless an older version saved the source under that symlink. A symlink
	/// inside one source can lead into another, so the path as given is only
	/// the fallback. Elsewhere a source keeps the path it was tracked by and
	/// the path as given is the only one tried.
	pub async fn source_reached_by(&self, path: &Path) -> Option<(Uuid, PathBuf)> {
		if cfg!(target_os = "macos") {
			let spelled = match self.path_behind_symlink(path).await {
				Some(linked) => Some(linked),
				None => {
					let given = path.to_path_buf();
					tokio::task::spawn_blocking(move || {
						crate::volume::spelling::existing_spelling(&given)
					})
					.await
					.ok()
				}
			};
			if let Some(found) = spelled.and_then(|path| Some((self.source_id_for(&path)?, path))) {
				return Some(found);
			}
		}
		Some((self.source_id_for(path)?, path.to_path_buf()))
	}

	/// `path`, or where it leads when no source owns it as given and one owns
	/// that. A symlink inside a source stays itself.
	pub async fn path_in_source(&self, path: PathBuf) -> PathBuf {
		if self.source_id_for(&path).is_some() {
			return path;
		}
		match self.source_reached_by(&path).await {
			Some((_, spelled)) => spelled,
			None => path,
		}
	}

	/// The library that registered the source owning `path`, when one did.
	/// The innermost registered source wins, as it does for
	/// [`Self::source_id_for`]. Work for a source, such as its hashing pass,
	/// belongs in this library's job queue, whichever library opened first.
	pub fn library_for(&self, path: &Path) -> Option<Uuid> {
		let libraries = self.libraries.lock();
		libraries
			.iter()
			.filter_map(|attached| {
				let record = attached.registry.resolve(path)?;
				Some((record.root.as_os_str().len(), attached.library))
			})
			.max_by_key(|(depth, _)| *depth)
			.and_then(|(_, library)| library)
	}

	/// A registered source's current absolute root, by id.
	///
	/// The registry is the authority: the library row stores the root
	/// relative to its volume, so anything that turns a source id into a
	/// path to open must ask here rather than read the row.
	pub fn source_root(&self, id: Uuid) -> Option<PathBuf> {
		self.find_source(id).map(|located| located.record.root)
	}

	/// The volume a registered source is saved on, when it is saved on one.
	pub fn source_volume(&self, id: Uuid) -> Option<Uuid> {
		self.find_source(id)?.record.volume_uuid
	}

	/// The durable store that should hold `path`, opened on first use.
	///
	/// The innermost registered source wins, which is what makes a source
	/// inside another persist its own subtree without the outer one writing it
	/// twice. Keyed by source rather than by drive for the same reason: one
	/// drive, one map, any number of things kept off it.
	///
	/// `None` for a path under no source and for a cache with no sources
	/// directory. Browsing keeps working in both cases, which is what makes the
	/// arena the read path and the store an addition to it.
	pub async fn store_for(&self, path: &Path) -> Option<Arc<SourceStore>> {
		let id = self.resolve_source(path)?.record.id;
		if let Some(store) = self.stores.read().get(&id) {
			return Some(store.clone());
		}

		// One open per source, even for concurrent first callers. Without the
		// gate, simultaneous callers each open the pool, load the ledger, and
		// spawn a writer task before one wins the map insertion; the losers'
		// writers run until their queues drop.
		let gate = {
			let mut gates = self.store_open_gates.lock();
			gates
				.entry(id)
				.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
				.clone()
		};
		let _open = gate.lock().await;

		if let Some(store) = self.stores.read().get(&id) {
			return Some(store.clone());
		}

		// Read the registration under the gate: a relocation holds it while
		// it moves the root, and a store opened on the old root would reject
		// every path under the new one.
		let record = self.find_source(id)?.record;
		let store_dir = self.store_dir_of(&record)?;
		let stores_dir = store_dir.parent()?.to_path_buf();

		let store = match SourceStore::open(&stores_dir, record.id, record.root.clone()).await {
			Ok(store) => store,
			Err(error) => {
				tracing::error!(source = %record.id, %error, "source store unavailable");
				return None;
			}
		};

		self.stores.write().insert(record.id, store.clone());
		Some(store)
	}

	/// Persist what a source's store now holds on its registry row.
	///
	/// Listings and library statistics read these figures off the row, and a
	/// snapshot save is not the only thing that changes them: content
	/// identification fills in contents and unique bytes after the walk's save
	/// has run, so without this the row reports no contents until the next
	/// walk. A store holding nothing leaves the row as it is, the same rule a
	/// snapshot save applies.
	pub async fn refresh_source_counts(&self, root: &Path) -> anyhow::Result<()> {
		let Some(located) = self.resolve_source(root) else {
			return Ok(());
		};
		let Some(store) = self.store_for(root).await else {
			return Ok(());
		};
		let Some(counts) = store.counts().await.filter(|counts| counts.records > 0) else {
			return Ok(());
		};
		let id = located.record.id;
		let Some(updated) = self.update_registry(id, |registry| registry.update_stats(id, counts))
		else {
			return Ok(());
		};
		self.persist(&updated).await
	}

	/// Every writable store this machine has opened so far.
	pub fn open_stores(&self) -> Vec<Arc<SourceStore>> {
		self.stores.read().values().cloned().collect()
	}

	/// A read-only handle to a source's store, cached per source.
	///
	/// `None` means the source has no store on disk or it refused to open,
	/// which includes a generation too old to address; nothing is created on
	/// this path. The open shares the per-source gate with [`Self::store_for`]
	/// so a read never races a writer's first open.
	pub async fn read_store(&self, source_id: Uuid) -> Option<Arc<sd_store::SourceDb>> {
		let dirs = self.dirs.as_ref()?;
		let offline_copy = self.offline_copy_wanted(source_id);
		if let Some(handle) = self.cached_read_handle(source_id, offline_copy) {
			return Some(handle);
		}

		let gate = {
			let mut gates = self.store_open_gates.lock();
			gates
				.entry(source_id)
				.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
				.clone()
		};
		let _open = gate.lock().await;

		if let Some(handle) = self.cached_read_handle(source_id, offline_copy) {
			return Some(handle);
		}

		// A handle on the file that is no longer the one to read is closed
		// before the other is opened, so a drive's departure never leaves a
		// pool on its unmounted store.
		let stale = self.read_stores.write().remove(&source_id);
		if let Some(stale) = stale {
			stale.db.pool().close().await;
		}

		let opened = if offline_copy {
			sd_store::SourceManager::open_file_read_only(&dirs.offline_copy_file(source_id)).await
		} else {
			// A registered source reads from wherever its placement put the
			// store; one this machine does not register, a replica being
			// inspected by id, reads from the in-library layout.
			let stores_dir = self
				.find_source(source_id)
				.and_then(|located| self.store_dir_of(&located.record))
				.and_then(|dir| dir.parent().map(Path::to_path_buf))
				.unwrap_or_else(|| dirs.root().to_path_buf());
			sd_store::SourceManager::new(stores_dir)
				.open_read_only(&source_id.simple().to_string())
				.await
		};
		match opened {
			Ok(db) => {
				let db = Arc::new(db);
				self.read_stores.write().insert(
					source_id,
					ReadHandle {
						db: db.clone(),
						offline_copy,
					},
				);
				Some(db)
			}
			Err(error) => {
				tracing::debug!(source = %source_id, %error, "no readable store for source");
				None
			}
		}
	}

	fn cached_read_handle(
		&self,
		source_id: Uuid,
		offline_copy: bool,
	) -> Option<Arc<sd_store::SourceDb>> {
		let stores = self.read_stores.read();
		let handle = stores.get(&source_id)?;
		(handle.offline_copy == offline_copy).then(|| handle.db.clone())
	}

	/// Close a source's cached read-only handle when it reads the offline
	/// copy, so the copy's file can be replaced or removed; Windows refuses
	/// the rename while SQLite holds the file. A handle on the origin is
	/// left alone: other readers hold the same pool, and closing it would
	/// fail their queries mid-flight. The next read reopens whichever file
	/// is then the one to read.
	pub async fn retire_offline_copy_reader(&self, source_id: Uuid) {
		let handle = {
			let mut stores = self.read_stores.write();
			match stores.get(&source_id) {
				Some(handle) if handle.offline_copy => stores.remove(&source_id),
				_ => None,
			}
		};
		if let Some(handle) = handle {
			handle.db.pool().close().await;
		}
	}

	/// The on-disk file of a source's own store, when this machine can reach
	/// it right now: the origin of an offline copy. `None` for a source this
	/// machine does not register, for an on-source store whose drive is
	/// away, and for a store that has not been written yet.
	pub fn origin_store_file(&self, source_id: Uuid) -> Option<PathBuf> {
		let located = self.find_source(source_id)?;
		if located.record.config.placement == StorePlacement::OnSource
			&& !self.root_attached(&located.volume, &located.record.root)
		{
			return None;
		}
		let file = self.store_dir_of(&located.record)?.join("data.db");
		file.is_file().then_some(file)
	}

	/// Whether reads of a source should answer from the library's offline
	/// copy: the store lives on the source, the drive is away, and a copy is
	/// on disk. The copy is served whenever it exists, whatever the setting
	/// now says, since a copy is only ever removed once the origin answers.
	pub fn offline_copy_wanted(&self, source_id: Uuid) -> bool {
		let Some(dirs) = self.dirs.as_ref() else {
			return false;
		};
		let Some(located) = self.find_source(source_id) else {
			return false;
		};
		located.record.config.placement == StorePlacement::OnSource
			&& !self.root_attached(&located.volume, &located.record.root)
			&& dirs.offline_copy_file(source_id).is_file()
	}

	/// The partitions and drive snapshots a restore of these sources has to
	/// clear, resolved while their library is still attached.
	///
	/// Resolution goes through the registry, and closing the library takes
	/// its registry away, so a restore asks this before it closes the
	/// library and hands the answer to [`Self::quiesce_stores`] after.
	pub fn quiesce_targets(&self, ids: &[Uuid]) -> QuiesceTargets {
		let mut partitions: Vec<VolumeKey> = ids
			.iter()
			.filter_map(|id| self.find_source(*id))
			.map(|located| located.volume)
			.collect();
		partitions.sort_by_key(|key| key.id());
		partitions.dedup();
		let mut snapshots: Vec<PathBuf> = self
			.dirs
			.iter()
			.flat_map(|dirs| partitions.iter().map(|key| dirs.snapshot_file(key.id())))
			.collect();
		snapshots.sort();
		snapshots.dedup();
		QuiesceTargets {
			partitions,
			snapshots,
		}
	}

	/// Close every handle on these sources' stores and keep them closed until
	/// the returned hold drops, so the files can be replaced on disk.
	///
	/// A restore swaps `data.db` underneath a running daemon. A pool still
	/// open on the old inode would keep writing to a file nothing reads any
	/// more, and a watcher event arriving mid-swap would reopen the old file
	/// and cache that handle. So the per-source open gates are taken first,
	/// which parks every `store_for` and `read_store` caller behind the hold,
	/// then the cached handles are flushed, dropped and closed. The drive
	/// partitions mapping these sources are dropped, whether or not another
	/// open library shares the drive, and the drive snapshots covering them
	/// are removed, so nothing in memory or on disk outlives the files it
	/// indexed: the reopened library re-adopts its sources and rebuilds the
	/// arena from the restored stores. The library's own registrations are
	/// the close's to take away. Returns the hold and the snapshot files
	/// removed.
	pub async fn quiesce_stores(
		&self,
		ids: &[Uuid],
		targets: &QuiesceTargets,
	) -> (StoreHold, Vec<PathBuf>) {
		// One gate per source; locking the same gate twice would wait on
		// itself.
		let mut ids = ids.to_vec();
		ids.sort();
		ids.dedup();
		let ids = &ids;
		let gates: Vec<Arc<tokio::sync::Mutex<()>>> = {
			let mut all = self.store_open_gates.lock();
			ids.iter()
				.map(|id| {
					all.entry(*id)
						.or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
						.clone()
				})
				.collect()
		};
		let mut guards = Vec::with_capacity(gates.len());
		for gate in gates {
			guards.push(gate.lock_owned().await);
		}

		let writers: Vec<Arc<SourceStore>> = {
			let mut stores = self.stores.write();
			ids.iter().filter_map(|id| stores.remove(id)).collect()
		};
		let readers: Vec<ReadHandle> = {
			let mut stores = self.read_stores.write();
			ids.iter().filter_map(|id| stores.remove(id)).collect()
		};
		for store in writers {
			if let Err(error) = store.flush().await {
				tracing::warn!(source = %store.id(), %error, "store released without a clean flush");
			}
			if !crate::infra::db::close_pool(store.db().pool()).await {
				tracing::warn!(source = %store.id(), "store released with connections still open");
			}
		}
		for reader in readers {
			if !crate::infra::db::close_pool(reader.db.pool()).await {
				tracing::warn!("read store released with connections still open");
			}
		}

		// The partition goes so nothing restores the replaced arena from
		// memory; its watch registrations stay, because the OS watch the
		// service armed over each root survives the swap and the handler
		// drops every event from a root the index no longer lists. The
		// fresh arena is empty until the restore re-walks the sources, which
		// is what fills it under the watched roots again.
		{
			let mut slots = self.slots.write();
			for key in &targets.partitions {
				let Some(old) = slots.remove(key) else {
					continue;
				};
				match Partition::new(key.clone(), old.root()) {
					Ok(fresh) => {
						*fresh.watched_paths.write() = old.watched_paths.read().clone();
						fresh.set_detached(old.is_detached());
						slots.insert(key.clone(), fresh);
					}
					Err(error) => {
						tracing::warn!(%error, "could not replace a quiesced drive partition");
					}
				}
			}
		}
		let mut removed = Vec::new();
		for path in &targets.snapshots {
			match tokio::fs::remove_file(path).await {
				Ok(()) => removed.push(path.clone()),
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
				Err(error) => {
					tracing::warn!(path = %path.display(), %error, "stale drive snapshot was not removed");
				}
			}
		}
		(StoreHold { _guards: guards }, removed)
	}

	/// The mount point of the volume a path resolves to. A source whose root
	/// differs from this is nested inside its volume, which is what decides
	/// whether its replica travels as its own database or as the volume's
	/// arena snapshot.
	pub fn volume_root_of(&self, path: &Path) -> Option<PathBuf> {
		self.locate(path).map(|resolved| resolved.volume_root)
	}

	/// Whether a loaded arena can answer a whole-scope query at this path:
	/// its partition restored from a snapshot, or a walk this session covers
	/// the path. A partition that merely exists is not an answer — an empty
	/// result from it would read as an empty source rather than an unloaded
	/// one, which is exactly the distinction the store fallback exists for.
	pub fn arena_answers(&self, path: &Path) -> bool {
		let Some(resolved) = self.locate(path) else {
			return false;
		};
		let slots = self.slots.read();
		let Some(slot) = slots.get(&resolved.volume) else {
			return false;
		};
		slot.restored.load(Ordering::Acquire)
			|| slot
				.indexed_paths
				.read()
				.iter()
				.any(|indexed| path.starts_with(indexed))
	}

	/// Every open store on this machine, one per source.
	///
	/// A detached drive is included: its records are still true, and a question
	/// about what exists is answerable while the drive is in a drawer even
	/// though a question about opening a file is not.
	pub async fn stores(&self) -> Vec<Arc<SourceStore>> {
		let roots: Vec<PathBuf> = self
			.all_sources()
			.into_iter()
			.map(|(_, located)| located.record.root)
			.collect();

		let mut stores = Vec::with_capacity(roots.len());
		for root in roots {
			if let Some(store) = self.store_for(&root).await {
				stores.push(store);
			}
		}
		stores
	}

	/// Where a record uuid lives, asked of every partition.
	///
	/// A uuid carries no path to route by, so this is a scan. It is over
	/// in-memory maps rather than the filesystem, which is what makes it
	/// affordable.
	pub async fn path_of_record(&self, record_uuid: Uuid) -> Option<PathBuf> {
		for index in self.all_indexes() {
			let index = index.read().await;
			if let Some(path) = index.get_path_by_uuid(record_uuid) {
				return Some(path);
			}
		}
		None
	}

	/// The identity of the bytes behind a record, asked of whichever source
	/// holds it.
	///
	/// `None` means either that no source has this record or that its bytes
	/// have not been hashed yet, and the caller cannot tell those apart because
	/// the answer is the same either way: there is nothing to key content by.
	pub async fn content_of(&self, record_uuid: Uuid) -> Option<Uuid> {
		for store in self.stores().await {
			if let Some(content) = store.content_of(record_uuid).await {
				return Some(content);
			}
		}
		None
	}

	/// Every copy of the given bytes this machine holds, across all sources.
	///
	/// Deduplicated by record, since a caller wants each copy once and a source
	/// nested inside another can report the same record twice.
	pub async fn copies_of_content(&self, content_uuid: Uuid) -> Vec<DuplicateCopy> {
		let mut seen = HashSet::new();
		let mut copies = Vec::new();

		for store in self.stores().await {
			for copy in store.copies_of_content(content_uuid).await {
				if seen.insert(copy.record_uuid) {
					copies.push(copy);
				}
			}
		}
		copies
	}

	/// The index owning `path`, unconditionally (scratch fallback).
	pub fn resolve_index(&self, path: &Path) -> Arc<TokioRwLock<Arena>> {
		self.resolve(path).index()
	}

	/// The watched root that should receive a change at `path`, if any.
	///
	/// Two questions, and the second is the one that was missing. Territory:
	/// which watched root contains this path, longest match winning. Then
	/// depth: does the index hold the directory the change landed in.
	///
	/// Depth belongs to the index rather than to the watch. A source is walked
	/// to whatever depth it was walked to, so requiring a change to sit
	/// directly under a watched root only ever worked for a browse of a single
	/// directory. A source rooted at the whole drive registers one watched path
	/// and every change arrives from somewhere below it. Asking whether the
	/// parent is indexed admits those, and still refuses a change under a
	/// directory nothing walked, which would otherwise graft a second tree
	/// beside the real one.
	pub async fn watched_root_for_change(&self, path: &Path) -> Option<PathBuf> {
		let parent = path.parent()?;
		let root = self.find_watched_root(path)?;

		let index = self.resolve_index(parent);
		let index = index.read().await;

		// A change under a summarised directory has no tree to land in, and
		// dropping it would leave the drive's totals quietly wrong for as long
		// as the session lasts. Climbing to the nearest ancestor the index does
		// hold is what finds the directory standing in for it.
		//
		// The watched root is held by definition: it was walked to completion.
		// A walk that found nothing under it wrote no entry for it, and the
		// writer creates that entry with the first change to land there.
		for ancestor in parent.ancestors() {
			if ancestor != root && index.get_entry_ref(&ancestor.to_path_buf()).is_none() {
				continue;
			}
			if index.is_summarised(ancestor) {
				self.dirty_stubs.lock().insert(ancestor.to_path_buf());
				return None;
			}
			return (ancestor == parent).then_some(root);
		}

		None
	}

	/// The summarised directories something has changed under since this was
	/// last asked, emptied as it answers.
	///
	/// Recounting them is somebody else's job: a change to the arena has to
	/// reach the clients drawing it, and this cache has no way to tell them.
	pub fn take_dirty_stubs(&self) -> Vec<PathBuf> {
		std::mem::take(&mut *self.dirty_stubs.lock())
			.into_iter()
			.collect()
	}

	/// Every live index, scratch included. For global lookups (uuid → entry)
	/// and aggregate stats.
	pub fn all_indexes(&self) -> Vec<Arc<TokioRwLock<Arena>>> {
		let mut indexes: Vec<_> = self
			.slots
			.read()
			.values()
			.map(|slot| slot.index())
			.collect();
		indexes.push(self.scratch.index());
		indexes
	}

	/// Get the owning index if the given path has been indexed.
	///
	/// Exact-match only (for directory listing); `get_for_search` also accepts
	/// descendants of indexed roots.
	pub fn get_for_path(&self, path: &Path) -> Option<Arc<TokioRwLock<Arena>>> {
		let slot = self.resolve(path);
		if slot.indexed_paths.read().contains(path) {
			Some(slot.index())
		} else {
			None
		}
	}

	/// Get the owning index for searching within a path.
	///
	/// Accepts the path itself or any indexed ancestor, resolving symlinks
	/// (e.g. /Users → /System/Volumes/Data/Users).
	pub fn get_for_search(&self, path: &Path) -> Option<Arc<TokioRwLock<Arena>>> {
		let slot = self.resolve(path);
		// A source partway through its fill is not covered by a walked folder
		// around it; the store answers for it until the fill lands.
		let filling = slot
			.filling_from_store
			.read()
			.iter()
			.filter(|root| path.starts_with(root))
			.max_by_key(|root| root.as_os_str().len())
			.cloned();
		let indexed = slot.indexed_paths.read();
		if filling.is_some_and(|root| {
			!indexed
				.iter()
				.any(|walked| walked.starts_with(&root) && path.starts_with(walked))
		}) {
			return None;
		}

		if indexed.contains(path) {
			return Some(slot.index());
		}

		let canonical_path = path.canonicalize().ok();

		for indexed_path in indexed.iter() {
			if path.starts_with(indexed_path) {
				return Some(slot.index());
			}
			if let Some(ref canon) = canonical_path {
				if canon.starts_with(indexed_path) {
					return Some(slot.index());
				}
			}
			if let Ok(canonical_indexed) = indexed_path.canonicalize() {
				if path.starts_with(&canonical_indexed) {
					return Some(slot.index());
				}
				if let Some(ref canon) = canonical_path {
					if canon.starts_with(&canonical_indexed) {
						return Some(slot.index());
					}
				}
			}
		}
		drop(indexed);

		// The canonical form of the path may resolve into a different
		// partition (a symlinked volume root); try that partition too.
		if let Some(canon) = canonical_path {
			if canon != path {
				let canon_slot = self.resolve(&canon);
				if !Arc::ptr_eq(&canon_slot, &slot) {
					let indexed = canon_slot.indexed_paths.read();
					if indexed.contains(&canon) || indexed.iter().any(|p| canon.starts_with(p)) {
						return Some(canon_slot.index());
					}
				}
			}
		}

		None
	}

	pub fn is_indexed(&self, path: &Path) -> bool {
		self.resolve(path).indexed_paths.read().contains(path)
	}

	pub fn is_indexing(&self, path: &Path) -> bool {
		self.resolve(path)
			.indexing_in_progress
			.read()
			.contains_key(path)
	}

	/// Whether `path` sits under a source root being filled from its store.
	/// The fill covers everything beneath the root and the store answers for
	/// all of it, so a browse dispatched into that tree would only clear what
	/// the fill has already placed. A walk in progress makes no such promise
	/// and is not consulted here.
	pub fn is_filling_from_store(&self, path: &Path) -> bool {
		self.resolve(path)
			.filling_from_store
			.read()
			.iter()
			.any(|filling| path.starts_with(filling))
	}

	/// Restore a registered source's snapshot into its partition, if it has
	/// one and hasn't been restored this session. Returns true when the
	/// source's data is available afterwards (restored now or already live).
	///
	/// Detached sources restore read-only: their entries become queryable but
	/// `is_detached` stays true so nothing dispatches indexing at them.
	pub async fn ensure_restored(&self, path: &Path) -> bool {
		let Some(resolved) = self.locate(path) else {
			return false;
		};
		let slot = self.slot_for(&resolved);

		// Exactly one restore attempt per session, shared by all callers.
		// Data written by jobs before/while the attempt runs is merged over
		// afterwards by those jobs' own writes, never silently replaced.
		let already_restored = slot.restored.load(Ordering::Acquire);
		let root = resolved.volume_root.clone();
		let mounted = match &resolved.volume {
			VolumeKey::Id(uuid) => self.volume_mounted(*uuid).unwrap_or(true),
			_ => true,
		};
		let outcome = *slot
			.restore_once
			.get_or_init(|| async {
				// A library restore fills the drive's fresh partition through
				// `rebuild_quiesced` before anything asks here; reading the
				// stores again would only repeat it.
				if slot.restored.load(Ordering::Acquire) {
					return RestoreOutcome::Stores;
				}
				if Self::attempt_restore(self.dirs.clone(), slot.clone(), mounted).await {
					return RestoreOutcome::Snapshot;
				}
				// A missing, quarantined or outdated snapshot costs a walk of
				// every source on the drive, and every format bump produces
				// exactly that. The stores hold the same records with the same
				// uuids, so they refill the arena instead, off this request:
				// every reader on the drive funnels through this gate, so the
				// fill runs on its own task and each source announces itself
				// as it lands, which flips its routing and arms its watch. A
				// detached drive keeps nothing to rebuild for.
				if slot.is_detached() || !self.rebuild_sources_from_stores(&slot).await {
					return RestoreOutcome::Nothing;
				}
				RestoreOutcome::Stores
			})
			.await;

		if outcome == RestoreOutcome::Snapshot && !already_restored {
			self.announce_restored(&root);
		}

		outcome != RestoreOutcome::Nothing || !slot.indexed_paths.read().is_empty()
	}

	/// Whether the drive under `path` was restored from its snapshot this
	/// session. A store rebuild does not count: it covers the registered
	/// sources and nothing else on the drive.
	pub fn restored_from_snapshot(&self, path: &Path) -> bool {
		let Some(resolved) = self.locate(path) else {
			return false;
		};
		let slots = self.slots.read();
		slots
			.get(&resolved.volume)
			.and_then(|slot| slot.restore_once.get())
			.is_some_and(|outcome| *outcome == RestoreOutcome::Snapshot)
	}

	/// Start rebuilding every attached source on a drive partition from its
	/// store, on one background task, and say whether anything was started.
	///
	/// Only a source whose row records a count is rebuilt. The count is
	/// written when a snapshot is saved, so it is the evidence that a map
	/// existed and was lost; a source nothing has walked to completion keeps
	/// answering from its store without an arena, as R6 routes it, and a
	/// source with no readable store is left for the coverage heal to walk.
	///
	/// Each root is marked in progress until its fill lands, so the heal
	/// does not dispatch a walk over it, a listing serves its store in the
	/// meantime, and the status surface shows the work. The stores are
	/// opened here, before the task starts, so the caller learns at once
	/// whether the drive has anything to rebuild from.
	async fn rebuild_sources_from_stores(&self, slot: &Arc<Partition>) -> bool {
		let mut pending = Vec::new();
		for (_, located) in self.all_sources() {
			if located.volume != slot.volume
				|| located.record.record_count.unwrap_or(0) == 0
				|| !self.root_attached(&located.volume, &located.record.root)
			{
				continue;
			}
			let db = self.read_store(located.record.id).await;
			let first_row = match &db {
				Some(db) => has_rows(db).await,
				None => false,
			};
			let (Some(db), true) = (db, first_row) else {
				tracing::warn!(
					source = %located.record.id,
					root = %located.record.root.display(),
					"no usable snapshot and no store records; the source will be walked"
				);
				continue;
			};
			let fill = InProgress::unclaimed();
			let fill_id = fill.id;
			slot.indexing_in_progress
				.write()
				.insert(located.record.root.clone(), fill);
			slot.filling_from_store
				.write()
				.insert(located.record.root.clone());
			let nested = self.sources_inside(&slot.volume, &located.record.root);
			pending.push((located.record.id, located.record.root, nested, db, fill_id));
		}
		if pending.is_empty() {
			return false;
		}

		let slot = slot.clone();
		let announce = self.restored_roots.read().clone();
		let clearing = slot.hold_walks();
		tokio::spawn(async move {
			// What the partition takes over from scratch carries the browse
			// walk's ids, so it lands and is cleared before any store fills.
			slot.handoff_ended().await;
			for (_, root, nested, ..) in &pending {
				slot.reclaim(root, nested).await;
			}
			drop(clearing);
			for (source_id, root, nested, db, fill_id) in pending {
				let started = Instant::now();
				let filled = fill_source_from_store(&slot, &db, &root, &nested).await;
				slot.release(&root, fill_id);
				slot.filling_from_store.write().remove(&root);
				match filled {
					Some(loaded) if loaded > 0 => {
						if let Some(sender) = &announce {
							let _ = sender.send(RootAnnouncement::Available(root.clone()));
						}
						tracing::info!(
							source = %source_id,
							root = %root.display(),
							loaded,
							took = ?started.elapsed(),
							"no usable snapshot; map rebuilt from the source store"
						);
					}
					_ => {
						tracing::warn!(
							source = %source_id,
							root = %root.display(),
							"no usable snapshot and no store records; the source will be walked"
						);
					}
				}
			}
		});
		true
	}

	/// Rebuild a source's map from its store, without walking the disk.
	///
	/// A restore drops the drive partition and the snapshot that would
	/// refill it, and a walk would re-hash what the store already knows. The
	/// store holds exactly the source's records, so they are read back into
	/// the arena, the root is marked indexed and announced the way a snapshot
	/// restore announces it, which is what arms the watch over it again.
	/// Returns how many entries were loaded, or `None` when the source has
	/// no readable store. A store with no records marks nothing: an empty
	/// arena has no parent to file a change under, so the root is left for
	/// a walk to claim.
	///
	/// A handoff from scratch ends first, and what it copied into the source
	/// is cleared, so the store's ids are the ones the map carries. Sources
	/// nested in this one keep what they hold.
	pub async fn rebuild_from_store(&self, source_id: Uuid) -> Option<usize> {
		let root = self.source_root(source_id)?;
		let db = self.read_store(source_id).await?;
		// Not `resolve`, which answers scratch while the handoff runs.
		let slot = match self.locate(&root) {
			Some(resolved) => self.slot_for(&resolved),
			None => self.scratch.clone(),
		};
		let nested = self.sources_inside(&slot.volume, &root);
		let clearing = slot.hold_walks();
		slot.handoff_ended().await;
		let _filling = Filling::mark(&slot, &root);
		if has_rows(&db).await {
			slot.reclaim(&root, &nested).await;
		}
		drop(clearing);
		let loaded = fill_source_from_store(&slot, &db, &root, &nested).await?;
		if loaded > 0 {
			self.announce_restored(&root);
		}
		Some(loaded)
	}

	/// Rebuild the map of every attached source whose drive partition a
	/// restore dropped, whichever library holds it.
	///
	/// A partition is the drive's, so quiescing one library's sources takes
	/// the arena away from every other open library's sources on that
	/// drive too; they get theirs back from their own stores here. Returns
	/// how many sources were rebuilt.
	pub async fn rebuild_quiesced(&self, targets: &QuiesceTargets) -> usize {
		let mut rebuilt = 0usize;
		for (_, located) in self.all_sources() {
			if !targets.partitions.contains(&located.volume)
				|| !self.root_attached(&located.volume, &located.record.root)
			{
				continue;
			}
			match self.rebuild_from_store(located.record.id).await {
				Some(loaded) => {
					rebuilt += 1;
					tracing::debug!(source = %located.record.id, loaded, "map rebuilt from its store");
				}
				None => tracing::warn!(
					source = %located.record.id,
					"source has no readable store; its map stays empty until walked"
				),
			}
		}
		rebuilt
	}

	/// Restore every drive this machine maps, and every source registered over
	/// one, so a query that fans out across partitions sees all of them.
	///
	/// A query that wants the whole picture cannot ask the sources list for it
	/// any more. A machine can map several drives and keep nothing, which is the
	/// default now, and the collections a person sees are on the drives rather
	/// than in the registrations.
	pub async fn restore_everything(&self) {
		let mut roots: Vec<PathBuf> = self
			.volumes
			.lock()
			.iter()
			.map(|tracked| tracked.mount_point.clone())
			.collect();
		roots.extend(
			self.all_sources()
				.into_iter()
				.map(|(_, located)| located.record)
				.filter(|source| source.is_locatable())
				.map(|source| source.root),
		);

		for root in roots {
			self.ensure_restored(&root).await;
		}
	}

	/// Receive the root of every source whose index becomes browsable from a
	/// snapshot or a store, and of every source whose drive goes away. One
	/// subscriber; a second call replaces the first.
	pub fn subscribe_restored_roots(&self) -> mpsc::UnboundedReceiver<RootAnnouncement> {
		let (tx, rx) = mpsc::unbounded_channel();
		*self.restored_roots.write() = Some(tx);
		rx
	}

	fn announce_restored(&self, root: &Path) {
		self.announce(RootAnnouncement::Available(root.to_path_buf()));
	}

	fn announce(&self, announcement: RootAnnouncement) {
		let sender = self.restored_roots.read().clone();
		if let Some(sender) = sender {
			let _ = sender.send(announcement);
		}
	}

	/// The single restore attempt for a slot. Returns whether the snapshot
	/// was loaded; the result is cached by `restore_once` for the session.
	///
	/// `mounted` is what the caller knows about the drive; the snapshot's root
	/// existing on disk is not enough on its own, since an unmounted drive
	/// leaves its mount point behind as an empty directory.
	async fn attempt_restore(
		dirs: Option<SourceDirs>,
		slot: Arc<Partition>,
		mounted: bool,
	) -> bool {
		let Some(dirs) = dirs else {
			return false;
		};
		// The snapshot is the arena's durable copy, so it belongs to the drive
		// rather than to whatever is registered over it.
		let volume_index_id = slot.volume.id();
		let Some(volume_root) = slot.root() else {
			return false;
		};
		let snapshot_path = dirs.snapshot_file(volume_index_id);
		let loaded = match Arena::load_snapshot(&snapshot_path) {
			Ok(Some((index, meta))) => Some((index, meta)),
			Ok(None) => None,
			Err(err) => {
				tracing::warn!(
					"Snapshot restore failed for {}: {err}",
					volume_root.display()
				);
				None
			}
		};
		let Some((loaded_index, meta)) = loaded else {
			return false;
		};

		// The snapshot names the drive it was taken for. The file is keyed by
		// volume index id in its path, so a mismatch means the cache directory was
		// copied or edited from outside; adopting it would bind one drive's
		// contents to another's identity.
		if meta.source_id != volume_index_id {
			tracing::warn!(
				"Snapshot at {} belongs to volume index {}, not {}; ignoring",
				snapshot_path.display(),
				meta.source_id,
				volume_index_id
			);
			return false;
		}

		// A drive that came back at a different mount point has absolute
		// paths from the old mount baked into the snapshot. Reindexing the
		// present drive is cheaper than being subtly wrong, but a root
		// disagreement can also mean this resolver picked a different root
		// than the one that wrote the snapshot. The artifact moves aside
		// rather than being deleted, so a resolution bug cannot destroy the
		// only copy; the next save still lands clean at the original path.
		if volume_root.exists() && meta.root_path != volume_root {
			let aside = snapshot_path.with_extension("mismatched-root");
			tracing::warn!(
				"Snapshot for {} was taken at {}; moving aside to {} for reindex",
				volume_root.display(),
				meta.root_path.display(),
				aside.display()
			);
			if aside.exists() {
				// A repeating mismatch keeps regenerating snapshots; the one
				// already aside is the oldest and stays. This copy was written
				// after the disagreement began and adds nothing.
				let _ = std::fs::remove_file(&snapshot_path);
			} else if let Err(e) = std::fs::rename(&snapshot_path, &aside) {
				tracing::warn!(
					"Could not move mismatched snapshot {} aside: {e}",
					snapshot_path.display()
				);
			}
			return false;
		}

		{
			let mut index = slot.index.write().await;
			// Entries written before the restore completed (a browse job that
			// raced the load) are re-applied on top of the snapshot so neither
			// side's data is lost. add_entry keeps existing identities on
			// duplicate paths, so snapshot entries win their uuids.
			let mut fresh = std::mem::replace(&mut *index, loaded_index);
			// A handoff from scratch may be partway into the arena this
			// replaces. It may still take back what it added, and only that,
			// so what the snapshot holds itself is no longer the copy's.
			let adopted = fresh.adopted_paths().map(|(root, mut paths)| {
				paths.retain(|path| !index.has_entry(path));
				(root, paths)
			});
			let fresh_paths: Vec<PathBuf> = fresh.snapshot_data().3.keys().cloned().collect();
			for path in fresh_paths {
				let uuid = fresh.get_entry_uuid(&path).unwrap_or_else(Uuid::now_v7);
				if let Some(entry_meta) = fresh.get_entry(&path) {
					let _ = index.add_entry(path, uuid, entry_meta);
				}
			}
			if let Some((root, paths)) = adopted {
				index.resume_adoption(root, paths);
			}
		}
		slot.indexed_paths.write().insert(meta.root_path.clone());
		slot.restored.store(true, Ordering::Release);
		slot.set_detached(!(mounted && meta.root_path.exists()));

		tracing::info!(
			"Restored volume index {} from snapshot ({}, {})",
			volume_index_id,
			meta.root_path.display(),
			if slot.is_detached() {
				"detached"
			} else {
				"attached"
			}
		);
		true
	}

	/// Try to load a snapshot before indexing. Only registered sources have
	/// snapshots; scratch paths return false and index fresh.
	pub async fn try_load_snapshot_or_create(&self, path: &Path) -> anyhow::Result<bool> {
		if self.is_indexed(path) {
			return Ok(true);
		}
		Ok(self.ensure_restored(path).await)
	}

	/// Save the owning partition to its drive's snapshot file. A path on no
	/// tracked drive has no snapshot and skips silently.
	pub async fn save_snapshot(&self, path: &Path) -> anyhow::Result<()> {
		self.save_snapshot_inner(path, SaveMode::Any).await
	}

	/// Save the owning partition's snapshot only if its arena is whole: no
	/// walk or store fill running, and no tree a walk cleared or left partway
	/// that a later walk has not rebuilt.
	///
	/// A walk clears the arena before rebuilding it, so a save in between
	/// would replace a complete snapshot with part of the drive. The check
	/// runs under the arena's write lock, which a walk needs to clear it, so
	/// a walk starting after the check finds the save already done.
	pub async fn save_settled_snapshot(&self, path: &Path) -> anyhow::Result<()> {
		self.save_snapshot_inner(path, SaveMode::Settled).await
	}

	/// Save a settled snapshot unless the drive's last save is too recent for
	/// its size.
	///
	/// The watcher flushes on a short tick so a small source stays current,
	/// but each save rewrites the whole arena. Spacing saves by size caps the
	/// bytes a drive writes per hour at [`SNAPSHOT_BYTES_PER_HOUR`] however
	/// often its files change.
	pub async fn save_paced_snapshot(&self, path: &Path) -> anyhow::Result<()> {
		self.save_snapshot_inner(path, SaveMode::Paced).await
	}

	async fn save_snapshot_inner(&self, path: &Path, mode: SaveMode) -> anyhow::Result<()> {
		let Some(resolved) = self.locate(path) else {
			tracing::debug!("No tracked drive for {}; skipping snapshot", path.display());
			return Ok(());
		};
		let Some(dirs) = &self.dirs else {
			return Ok(());
		};
		let slot = self.slot_for(&resolved);
		let volume_index_id = slot.volume.id();
		let volume_root = resolved.volume_root.clone();
		let snapshot_path = dirs.snapshot_file(volume_index_id);

		// Funnel through the restore gate so a save can never precede the
		// session's restore attempt.
		self.ensure_restored(path).await;

		// A partition that was not seeded from the existing snapshot must not
		// overwrite it: a fresh session's few browsed directories would
		// replace a full drive index. Failed or skipped restores forfeit
		// saving; the durable artifact outlives the session that couldn't
		// read it. A snapshot this session wrote itself carries no data the
		// partition lacks, so overwriting it is always safe — without this
		// exemption, the first save after a failed restore would freeze the
		// source at that save for the rest of the session.
		let wrote_this_session = slot.last_saved_entries.load(Ordering::Acquire) != u64::MAX;
		if snapshot_path.exists() && !slot.restored.load(Ordering::Acquire) && !wrote_this_session {
			tracing::warn!(
				"Skipping snapshot save for {}: existing snapshot was not restored this session",
				volume_root.display()
			);
			return Ok(());
		}

		// A folder partway through its copy from scratch must not be written
		// as the whole of it. The other modes skip such a save and are asked
		// again; this one is asked for once, so it waits.
		if mode == SaveMode::Any {
			slot.handed_over().await;
		}

		let _save_guard = slot.save_lock.lock().await;
		if mode == SaveMode::Paced {
			let last_save = *slot.last_save.lock();
			let due = match last_save {
				Some((at, bytes)) => at.elapsed() >= snapshot_flush_gap(bytes),
				// The file restored at launch is the last save as far as pacing
				// goes, so a restart does not rewrite it at once.
				None => match tokio::fs::metadata(&snapshot_path).await {
					Ok(metadata) => {
						*slot.last_save.lock() = Some((Instant::now(), metadata.len()));
						false
					}
					Err(_) => true,
				},
			};
			if !due {
				return Ok(());
			}
		}
		let (entry_count, total_bytes) = {
			let mut index = slot.index.clone().write_owned().await;
			if mode != SaveMode::Any
				&& !(slot.indexing_in_progress.read().is_empty()
					&& slot.filling_from_store.read().is_empty()
					&& slot.incomplete_trees.read().is_empty()
					&& slot.adopting.read().is_empty())
			{
				tracing::debug!(
					"Snapshot for {} held: a walk left the tree partway",
					volume_root.display()
				);
				return Ok(());
			}
			let stats = index.get_stats();
			let entry_count = stats.total_entries as u64;

			// The snapshot is the arena's only copy, and more than one path can
			// leave a partition holding a single browsed directory: a whole
			// drive's index has been replaced by the twenty entries of the
			// folder someone happened to open. A collapse of this size is that
			// bug rather than a drive that actually emptied, so refuse it and
			// name both counts. The records themselves are in the source store,
			// so what this costs is a re-index; what it prevents is a silent
			// overwrite that a re-index cannot undo.
			//
			// The guard above this one only stops a session that never restored
			// from clobbering. It exempts any partition that has already saved
			// once, which is exactly when a full index is present to lose.
			let previous = match slot.last_saved_entries.load(Ordering::Acquire) {
				u64::MAX => resolved.source.as_ref().and_then(|s| s.record_count),
				saved => Some(saved),
			};
			if let Some(previous) = previous {
				if previous >= COLLAPSE_FLOOR
					&& entry_count.saturating_mul(COLLAPSE_FACTOR) < previous
				{
					tracing::error!(
						"Refusing to save snapshot for {}: {} entries would replace {}. \
						 The partition lost its contents without the drive emptying; \
						 re-index to rebuild it.",
						volume_root.display(),
						entry_count,
						previous
					);
					return Ok(());
				}
			}

			// Entry count cannot answer "did anything change": a rename, or a
			// delete balanced by an add, leaves it identical while changing what
			// has to persist. The index tracks its own mutations instead.
			if snapshot_path.exists() && !index.is_dirty() {
				tracing::debug!(
					"Snapshot for {} unchanged ({} entries); skipping rewrite",
					volume_root.display(),
					entry_count
				);
				return Ok(());
			}
			// Serializing and compressing a large arena takes seconds, so it runs
			// on a blocking thread; the write guard moves with it so no change
			// lands between the save and clearing the dirty flag.
			let snapshot_file = snapshot_path.clone();
			let root = volume_root.clone();
			let bytes = tokio::task::spawn_blocking(move || -> anyhow::Result<u64> {
				index
					.save_snapshot(&snapshot_file, volume_index_id, &root)
					.map_err(|error| {
						error.context(format!("save snapshot {}", snapshot_file.display()))
					})?;
				index.clear_dirty();
				Ok(std::fs::metadata(&snapshot_file).map_or(0, |metadata| metadata.len()))
			})
			.await??;
			*slot.last_save.lock() = Some((Instant::now(), bytes));
			slot.last_saved_entries
				.store(entry_count, Ordering::Release);
			(entry_count, stats.total_file_bytes)
		};
		// Persist counts on the registry row so listings can show a size without
		// loading a snapshot. What a source reports is what its store holds,
		// not what the partition around it does: the arena maps the whole
		// drive, and a source is a scope over part of it. The arena's figures
		// stand in only when a source spans its whole drive, which is the case
		// that has no store to ask yet.
		//
		// A store holding nothing has not been written yet, and a source over an
		// already-mapped drive is in exactly that state until its adoption walk
		// runs. Reporting zero there would empty a listing that has a full drive
		// behind it, so the partition's figure stands until the store has one of
		// its own.
		//
		// A drive with nothing registered over it has no row to write to, which
		// is the ordinary case for a machine that is mapped but keeps nothing.
		let Some(record) = resolved.source else {
			tracing::info!(
				"Saved snapshot for volume index {} ({})",
				volume_index_id,
				volume_root.display()
			);
			return Ok(());
		};

		// The store's own count is the durable one. The arena's is the fallback
		// for a source whose store has not been written yet, and it can only
		// answer two of the four.
		let counts = match self.store_for(&record.root).await {
			Some(store) => store.counts().await.filter(|counts| counts.records > 0),
			None => None,
		}
		.unwrap_or(crate::ops::indexing::SourceCounts {
			records: entry_count,
			bytes: total_bytes,
			..Default::default()
		});

		// The snapshot itself is already on disk, so a failure here costs a
		// stale count in listings rather than the index: report it and keep the
		// save successful.
		let updated = self.update_registry(record.id, |registry| {
			registry.update_stats(record.id, counts)
		});
		if let Some(updated) = updated {
			if let Err(err) = self.persist(&updated).await {
				tracing::error!(
					"Saved snapshot for source {} but could not persist its counts: {err}",
					record.id
				);
			}
		}
		tracing::info!(
			"Saved snapshot for source {} ({})",
			record.id,
			record.root.display()
		);
		Ok(())
	}

	/// Wait for the handoff `path` is part of, when a new partition is still
	/// taking it over from scratch, or for a store refill that is about to
	/// clear part of the drive, and say whether there was either.
	pub async fn handed_over(&self, path: &Path) -> bool {
		let Some(resolved) = self.locate(path) else {
			return false;
		};
		let slot = self.slot_for(&resolved);
		if !slot.serves_from_scratch(path) && *slot.clearing.borrow() == 0 {
			return false;
		}
		slot.handed_over().await;
		true
	}

	/// Prepare the drive under `path` for a walk that is to outlast this
	/// session, and claim it.
	///
	/// The partition is seeded from its snapshot first: duplicate paths keep
	/// their identities, and a partition that skipped restore is barred from
	/// saving over an existing snapshot. Then everything it is taking over
	/// from scratch lands. Until it has, `path` can resolve to scratch, and a
	/// walk that started there would be dropped with the scratch copy.
	pub async fn prepare_walk(&self, path: &Path) -> Arc<Walk> {
		self.ensure_restored(path).await;
		if let Some(resolved) = self.locate(path) {
			self.slot_for(&resolved).handed_over().await;
		}
		self.claim_walk(path)
	}

	/// How many callers are waiting for the handoff on the drive of `path`.
	#[cfg(test)]
	pub(crate) fn handoff_waiters(&self, path: &Path) -> usize {
		self.locate(path).map_or(0, |resolved| {
			self.slot_for(&resolved).handed_over.receiver_count()
		})
	}

	/// Claim a walk of `path` in the partition it resolves to, marking it in
	/// progress, or share the claim of the walk that already has it.
	pub fn claim_walk(&self, path: &Path) -> Arc<Walk> {
		let slot = self.resolve(path);
		let mut in_progress = slot.indexing_in_progress.write();
		if let Some(walk) = in_progress.get(path).and_then(|entry| entry.walk.upgrade()) {
			return walk;
		}
		slot.claim(path, &mut in_progress)
	}

	/// The claim of the walk `path` is in progress for, when it has one.
	pub fn running_walk(&self, path: &Path) -> Option<Arc<Walk>> {
		let slot = self.resolve(path);
		let in_progress = slot.indexing_in_progress.read();
		in_progress.get(path)?.walk.upgrade()
	}

	/// Claim a walk of `path` for a browse that found nothing to serve.
	///
	/// `was_walked` is whether the folder counted as walked when the browse
	/// began. One that counts as walked only now was finished in between, and
	/// is there to be listed.
	pub fn claim_browse(&self, path: &Path, was_walked: bool) -> BrowseClaim {
		let slot = self.resolve(path);
		let mut in_progress = slot.indexing_in_progress.write();
		if in_progress.contains_key(path) {
			return BrowseClaim::Walking;
		}
		if !was_walked && slot.indexed_paths.read().contains(path) {
			return BrowseClaim::Walked;
		}
		BrowseClaim::Walk(slot.claim(path, &mut in_progress))
	}

	/// Mark `path` in progress for a test that plays the walk itself.
	#[cfg(test)]
	pub fn create_for_indexing(&self, path: PathBuf) -> Arc<TokioRwLock<Arena>> {
		let slot = self.resolve(&path);
		let mut in_progress = slot.indexing_in_progress.write();
		slot.indexed_paths.write().remove(&path);
		in_progress.insert(path, InProgress::unclaimed());
		slot.index()
	}

	/// Drop what the arena holds under `path`, outside any walk. A walk clears
	/// for itself, in [`Walk::begin`].
	pub async fn clear_for_reindex(&self, path: &Path) -> usize {
		self.resolve(path).clear_for_reindex(path).await
	}

	/// Indexing finished and the arena holds the result.
	pub fn mark_indexing_complete(&self, path: &Path) {
		self.resolve(path).settle(path, None, true);
	}

	/// A walk ran and failed. Whatever it wrote is part of the tree, so the
	/// snapshot keeps its last whole copy until a walk of the tree lands.
	pub fn mark_walk_failed(&self, path: &Path) {
		self.resolve(path).settle(path, None, false);
	}

	/// Settle a claimed walk that ended, `landed` when it finished. From here
	/// on nothing joins it: the next claim of the folder is a new walk.
	///
	/// A walk whose folder moved to another partition while it ran settles in
	/// its own, as in [`Self::mark_walk_complete`].
	pub fn settle_walk(&self, walk: &Walk, landed: bool) {
		if Arc::ptr_eq(&self.resolve(&walk.path), &walk.slot) {
			walk.slot.settle(&walk.path, Some(walk.id), landed);
		} else {
			self.settle_orphan(&walk.slot, &walk.path, Some(walk.id));
		}
	}

	/// A walk that wrote into `arena` finished. When `arena` is still the
	/// one `path` resolves to, this is [`Self::mark_indexing_complete`].
	///
	/// Otherwise the folder moved while the walk ran: a drive's first
	/// partition took it over from scratch, and the walk finished into the
	/// arena that no longer answers for it. Its completion then belongs to
	/// that arena alone. It clears its own flag there, and its output, now
	/// unreachable, is dropped from scratch; the partition, its flags and
	/// any walk of the same folder running in it are left as they are.
	pub fn mark_walk_complete(&self, path: &Path, arena: Option<&Arc<TokioRwLock<Arena>>>) {
		match self.orphaned_by(path, arena) {
			Some(owner) => self.settle_orphan(&owner, path, None),
			None => self.mark_indexing_complete(path),
		}
	}

	/// [`Self::mark_walk_failed`] for a walk that wrote into `arena`, with
	/// the same rule as [`Self::mark_walk_complete`].
	pub fn mark_walk_failed_in(&self, path: &Path, arena: Option<&Arc<TokioRwLock<Arena>>>) {
		match self.orphaned_by(path, arena) {
			Some(owner) => self.settle_orphan(&owner, path, None),
			None => self.mark_walk_failed(path),
		}
	}

	/// The partition a walk into `arena` belongs to, when that is no longer
	/// the one `path` resolves to. `None` for a walk that is current, or
	/// whose arena no live partition holds.
	fn orphaned_by(
		&self,
		path: &Path,
		arena: Option<&Arc<TokioRwLock<Arena>>>,
	) -> Option<Arc<Partition>> {
		let arena = arena?;
		if Arc::ptr_eq(&self.resolve(path).index, arena) {
			return None;
		}
		if Arc::ptr_eq(&self.scratch.index, arena) {
			return Some(self.scratch.clone());
		}
		self.slots
			.read()
			.values()
			.find(|slot| Arc::ptr_eq(&slot.index, arena))
			.cloned()
	}

	/// Close the books on a walk whose folder moved to another partition
	/// while it ran.
	fn settle_orphan(&self, owner: &Arc<Partition>, path: &Path, id: Option<u64>) {
		{
			let mut in_progress = owner.indexing_in_progress.write();
			if !settles(&in_progress, path, id) {
				return;
			}
			in_progress.remove(path);
			owner.indexed_paths.write().remove(path);
		}
		owner
			.incomplete_trees
			.write()
			.retain(|cleared| !cleared.starts_with(path));
		if !Arc::ptr_eq(owner, &self.scratch) {
			return;
		}
		let scratch = self.scratch.clone();
		let boundaries = self.boundaries();
		let pending = adopt::Pending::new(&self.adoptions);
		let root = path.to_path_buf();
		adopt::spawn(async move {
			let _pending = pending;
			adopt::discard_orphan(&scratch, &root, &boundaries).await;
		});
	}

	pub fn invalidate_path(&self, path: &Path) {
		self.resolve(path).indexed_paths.write().remove(path);
	}

	fn fold_slots<T>(&self, mut f: impl FnMut(&Partition) -> T) -> Vec<T> {
		let mut out: Vec<T> = self.slots.read().values().map(|s| f(s)).collect();
		out.push(f(&self.scratch));
		out
	}

	pub fn len(&self) -> usize {
		self.fold_slots(|s| s.indexed_paths.read().len())
			.into_iter()
			.sum()
	}

	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	pub fn indexed_paths(&self) -> Vec<PathBuf> {
		self.fold_slots(|s| s.indexed_paths.read().iter().cloned().collect::<Vec<_>>())
			.into_iter()
			.flatten()
			.collect()
	}

	pub fn paths_in_progress(&self) -> Vec<PathBuf> {
		self.fold_slots(|s| {
			s.indexing_in_progress
				.read()
				.keys()
				.cloned()
				.collect::<Vec<_>>()
		})
		.into_iter()
		.flatten()
		.collect()
	}

	/// Register a path for filesystem watching. The path must already be
	/// indexed in its partition; detached partitions refuse.
	pub fn register_for_watching(&self, path: PathBuf) -> bool {
		let slot = self.resolve(&path);
		if slot.is_detached() {
			return false;
		}
		// A walked-to-completion root and a registered source root are both
		// watchable. `indexed_paths` is session state: a source nested inside
		// its volume's partition is not re-listed there by the partition's
		// restore, so after a restart the registration is the only durable
		// evidence the root deserves a watch. Events over a sparser arena
		// still file correctly; the writer synthesizes missing ancestors.
		let indexed = slot.indexed_paths.read().contains(&path);
		let registered = self
			.libraries
			.lock()
			.iter()
			.flat_map(|attached| attached.registry.all())
			.any(|record| record.root == path && record.root.exists());
		if !indexed && !registered {
			return false;
		}
		self.refused_watches.lock().remove(&path);
		slot.watched_paths.write().insert(path);
		true
	}

	pub fn unregister_from_watching(&self, path: &Path) {
		self.resolve(path).watched_paths.write().remove(path);
		self.refused_watches.lock().remove(path);
	}

	/// Record that the OS refused to watch a root, so status reports the
	/// failure instead of an active watch and the watcher knows what to
	/// retry.
	pub fn record_watch_refusal(&self, path: PathBuf, reason: String) {
		self.resolve(&path).watched_paths.write().remove(&path);
		self.refused_watches.lock().insert(path, reason);
	}

	/// Roots whose watch was refused, with the reason, sorted by path.
	pub fn refused_watches(&self) -> Vec<(PathBuf, String)> {
		let mut refused: Vec<(PathBuf, String)> = self
			.refused_watches
			.lock()
			.iter()
			.map(|(path, reason)| (path.clone(), reason.clone()))
			.collect();
		refused.sort();
		refused
	}

	/// Record a directory whose listing did not answer in time. `listing`
	/// is that read, still blocked after `waited`; when it returns the
	/// directory is marked ready to read again, with how long the listing
	/// took, and the revisit loop wakes.
	///
	/// While a listing is outstanding nothing reads the directory again, so
	/// a prompt left unanswered for hours holds one blocked thread rather
	/// than one per retry.
	pub fn await_access<T: Send + 'static>(
		self: &Arc<Self>,
		dir: PathBuf,
		waited: Duration,
		listing: tokio::task::JoinHandle<T>,
	) {
		self.hold_blocked(dir, waited, listing, true);
	}

	/// Record a directory a subtree count could not read in time.
	///
	/// Its read is held like any other, so no later count or walk opens it
	/// again while it is blocked, but nothing reports it or reads it again:
	/// a count keeps no contents to bring up to date.
	pub fn hold_uncounted<T: Send + 'static>(
		self: &Arc<Self>,
		dir: PathBuf,
		waited: Duration,
		listing: tokio::task::JoinHandle<T>,
	) {
		self.hold_blocked(dir, waited, listing, false);
	}

	fn hold_blocked<T: Send + 'static>(
		self: &Arc<Self>,
		dir: PathBuf,
		waited: Duration,
		listing: tokio::task::JoinHandle<T>,
		reported: bool,
	) {
		{
			let mut awaiting = self.awaiting_access.lock();
			let waiting = awaiting.entry(dir.clone()).or_default();
			waiting.blocked += 1;
			waiting.reported |= reported;
		}
		let cache = Arc::downgrade(self);
		let since = Instant::now();
		tokio::spawn(async move {
			let _ = listing.await;
			let Some(cache) = cache.upgrade() else {
				return;
			};
			{
				let mut awaiting = cache.awaiting_access.lock();
				if let Some(waiting) = awaiting.get_mut(&dir) {
					waiting.blocked = waiting.blocked.saturating_sub(1);
					waiting.took = waiting.took.max(waited + since.elapsed());
					if !waiting.reported && waiting.blocked == 0 {
						awaiting.remove(&dir);
					}
				}
			}
			cache.access_answered.notify_one();
		});
	}

	/// Whether `dir` opens within `bound`, trying the open `open` starts.
	///
	/// Concurrent callers share one open, and none starts while an earlier
	/// open of the folder is still blocked, so however many listings ask
	/// about a folder behind an unanswered prompt it holds one blocked
	/// thread. The open runs on its own task, so a caller that gives up does
	/// not strand the others. One that does not answer is recorded as
	/// waiting on access.
	pub async fn opens_in_time<T: Send + 'static>(
		self: &Arc<Self>,
		dir: &Path,
		bound: Duration,
		open: impl FnOnce() -> tokio::task::JoinHandle<T>,
	) -> bool {
		use crate::ops::indexing::reconcile::{bounded, Bounded};

		let mut answer = {
			// Checked under the opening lock: a timed-out open records itself
			// as blocked before it gives up its reservation, so no caller can
			// slip between the two and start a second open.
			let mut opening = self.opening.lock();
			if self.access_blocked_needed(dir) {
				return false;
			}
			match opening.get(dir) {
				Some(answer) => answer.clone(),
				None => {
					let (tell, answer) = tokio::sync::watch::channel(None);
					opening.insert(dir.to_path_buf(), answer.clone());
					let cache = self.clone();
					let dir = dir.to_path_buf();
					let listing = open();
					tokio::spawn(async move {
						let answered = match bounded(bound, listing).await {
							Bounded::Answered(_) => true,
							Bounded::Unanswered(listing) => {
								cache.await_access(dir.clone(), bound, listing);
								false
							}
						};
						cache.opening.lock().remove(&dir);
						let _ = tell.send(Some(answered));
					});
					answer
				}
			}
		};
		matches!(
			answer
				.wait_for(Option::is_some)
				.await
				.map(|answered| *answered),
			Ok(Some(true))
		)
	}

	/// A directory read in full, or gone: it no longer waits on anything.
	pub fn access_settled(&self, dir: &Path) {
		self.awaiting_access.lock().remove(dir);
	}

	/// Whether a listing of `dir` is still blocked, recording that a walk,
	/// reconcile or browse needs it read.
	///
	/// A read a subtree count left blocked is not reported or revisited on
	/// its own, so a caller that needs the contents promotes it here, and the
	/// folder is reported and read again once that read returns.
	pub fn access_blocked_needed(&self, dir: &Path) -> bool {
		self.awaiting_access
			.lock()
			.get_mut(dir)
			.filter(|waiting| waiting.blocked > 0)
			.map(|waiting| waiting.reported = true)
			.is_some()
	}

	/// Whether a listing of `dir` is still blocked, so opening it again
	/// would only add another blocked thread.
	pub fn access_blocked(&self, dir: &Path) -> bool {
		self.awaiting_access
			.lock()
			.get(dir)
			.is_some_and(|waiting| waiting.blocked > 0)
	}

	/// Directories at or under `root` waiting on access, sorted.
	pub fn awaiting_access_under(&self, root: &Path) -> Vec<PathBuf> {
		self.awaiting_access
			.lock()
			.iter()
			.filter(|(dir, waiting)| waiting.reported && dir.starts_with(root))
			.map(|(dir, _)| dir.clone())
			.collect()
	}

	/// Directories waiting on access with no listing still blocked on them,
	/// so reading them again costs at most one more blocked thread each,
	/// with how long their last listing took to answer.
	pub fn awaiting_access_unblocked(&self) -> Vec<(PathBuf, Duration)> {
		self.awaiting_access
			.lock()
			.iter()
			.filter(|(_, waiting)| waiting.reported && waiting.blocked == 0)
			.map(|(dir, waiting)| (dir.clone(), waiting.took))
			.collect()
	}

	/// Resolves when a blocked listing returns.
	pub async fn access_answered(&self) {
		self.access_answered.notified().await;
	}

	pub fn is_watched(&self, path: &Path) -> bool {
		self.resolve(path).watched_paths.read().contains(path)
	}

	pub fn watched_paths(&self) -> Vec<PathBuf> {
		self.fold_slots(|s| s.watched_paths.read().iter().cloned().collect::<Vec<_>>())
			.into_iter()
			.flatten()
			.collect()
	}

	/// Find the watched root that contains the given path, across all
	/// partitions; longest match wins.
	pub fn find_watched_root(&self, path: &Path) -> Option<PathBuf> {
		self.fold_slots(|s| {
			s.watched_paths
				.read()
				.iter()
				.filter(|w| path.starts_with(w))
				.max_by_key(|w| w.as_os_str().len())
				.cloned()
		})
		.into_iter()
		.flatten()
		.max_by_key(|w| w.as_os_str().len())
	}

	pub fn find_watched_root_for_any<'a, I>(&self, paths: I) -> Option<PathBuf>
	where
		I: IntoIterator<Item = &'a Path>,
	{
		for path in paths {
			if let Some(root) = self.find_watched_root(path) {
				return Some(root);
			}
		}
		None
	}

	/// Clear every partition (registrations survive; snapshots on disk
	/// survive — this resets in-memory state only).
	///
	/// Slots are dropped rather than emptied so each source gets a fresh
	/// restore gate: the next touch re-restores from its snapshot instead of
	/// carrying a spent gate over an empty arena.
	pub async fn clear_all(&self) -> usize {
		let old_slots: Vec<Arc<Partition>> = {
			let mut slots = self.slots.write();
			let old: Vec<_> = slots.values().cloned().collect();
			slots.clear();
			old
		};

		let mut cleared = 0usize;
		for slot in old_slots {
			cleared += slot.indexing_in_progress.read().len();
			cleared += slot.indexed_paths.read().len();
		}

		{
			// In the order a walk's claim and settling take them.
			let mut in_progress = self.scratch.indexing_in_progress.write();
			let mut indexed = self.scratch.indexed_paths.write();
			let mut watched = self.scratch.watched_paths.write();
			cleared += indexed.len() + in_progress.len();
			indexed.clear();
			in_progress.clear();
			self.refused_watches.lock().clear();
			watched.clear();
		}
		{
			let mut index = self.scratch.index.write().await;
			*index = Arena::new().expect("Failed to create new arena");
		}

		cleared
	}

	pub fn stats(&self) -> VolumeIndexStats {
		VolumeIndexStats {
			indexed_paths: self.len(),
			indexing_in_progress: self
				.fold_slots(|s| s.indexing_in_progress.read().len())
				.into_iter()
				.sum(),
			watched_paths: self
				.fold_slots(|s| s.watched_paths.read().len())
				.into_iter()
				.sum(),
			sources: self
				.libraries
				.lock()
				.iter()
				.map(|attached| attached.registry.all().len())
				.sum(),
		}
	}

	pub fn age(&self) -> std::time::Duration {
		self.created_at.elapsed()
	}

	pub fn get_age(&self, _path: &Path) -> Option<f64> {
		Some(self.created_at.elapsed().as_secs_f64())
	}
}

impl Default for VolumeIndex {
	fn default() -> Self {
		Self::new().expect("Failed to create default VolumeIndex")
	}
}

/// Statistics about the volume index
#[derive(Debug, Clone)]
pub struct VolumeIndexStats {
	pub indexed_paths: usize,
	pub indexing_in_progress: usize,
	pub watched_paths: usize,
	pub sources: usize,
}

impl VolumeIndexStats {
	pub fn total_entries(&self) -> usize {
		self.indexed_paths
	}

	pub fn indexing_count(&self) -> usize {
		self.indexing_in_progress
	}
}

#[cfg(test)]
pub(crate) mod tests {
	use super::*;

	/// The one library most tests attach; a second one is minted where a
	/// test is about two.
	const LIBRARY: Uuid = Uuid::from_u128(0x1);

	fn isolated_cache() -> VolumeIndex {
		VolumeIndex::with_sources_dir(None).expect("failed to create cache")
	}

	/// A source saved without its volume is the same folder once the startup
	/// data volume is found, but only while its catalog holds something that is
	/// still there. A drive mounted inside that volume, at the same path and not
	/// found, would have left other files. No other volume qualifies.
	#[cfg(target_os = "macos")]
	#[tokio::test]
	async fn a_source_saved_without_its_volume_is_found_by_its_catalog() {
		let dir = tempfile::tempdir().expect("dir");
		let base = crate::volume::spelling::resolved_spelling(dir.path());
		let root = base.join("folder");
		for name in ["folder", "other"] {
			std::fs::create_dir(base.join(name)).expect("mkdir");
			std::fs::write(base.join(name).join("a.txt"), name).expect("write");
		}
		let db = test_library(dir.path()).await;
		let cache = VolumeIndex::with_sources_dir(Some(base.join("sources"))).expect("cache");
		cache.attach_library(LIBRARY, db).await.expect("attach");
		let id = cache.register_source(&root, None).await.expect("register");
		let store = cache.store_for(&root).await.expect("store");
		let file = crate::ops::indexing::metadata::extract_metadata(&root.join("a.txt"), None)
			.await
			.expect("metadata");
		store.identify_one(&file, None).await.expect("recorded");

		let at = |mount_point: &Path| VolumeAnchor {
			uuid: Uuid::from_u128(7),
			mount_point: mount_point.to_path_buf(),
		};
		let data = at(Path::new(crate::volume::spelling::DATA_VOLUME));
		let elsewhere = at(&base);
		let found = |anchor| {
			let (cache, root) = (&cache, &root);
			async move { cache.source_found_otherwise(LIBRARY, root, anchor).await }
		};
		assert_eq!(found(Some(&data)).await, Some(id));
		assert_eq!(found(Some(&elsewhere)).await, None, "another volume");
		assert_eq!(
			found(None).await,
			None,
			"matches exactly, so nothing else is asked"
		);

		std::fs::rename(&root, base.join("parked")).expect("take the folder away");
		std::fs::rename(base.join("other"), &root).expect("put another there");
		assert_eq!(
			found(Some(&data)).await,
			None,
			"other files at the same path"
		);
	}

	/// A read a count left blocked is forgotten when it returns, unless a
	/// walk needed the folder meanwhile, which makes it one to report and
	/// read again.
	#[tokio::test]
	async fn a_count_hold_is_revisited_only_once_a_walk_needs_it() {
		let cache = Arc::new(isolated_cache());
		let counted = PathBuf::from("/vol/Library/counted");
		let needed = PathBuf::from("/vol/Library/needed");
		let (answer_counted, counted_read) = tokio::sync::oneshot::channel::<()>();
		let (answer_needed, needed_read) = tokio::sync::oneshot::channel::<()>();
		cache.hold_uncounted(counted.clone(), Duration::ZERO, tokio::spawn(counted_read));
		cache.hold_uncounted(needed.clone(), Duration::ZERO, tokio::spawn(needed_read));

		assert!(cache.access_blocked(&counted));
		assert!(cache.awaiting_access_under(Path::new("/vol")).is_empty());
		assert!(cache.access_blocked_needed(&needed));
		assert_eq!(
			cache.awaiting_access_under(Path::new("/vol")),
			vec![needed.clone()]
		);

		answer_counted.send(()).expect("answer");
		answer_needed.send(()).expect("answer");
		tokio::time::timeout(Duration::from_secs(10), async {
			while cache.access_blocked(&counted) || cache.access_blocked(&needed) {
				tokio::time::sleep(Duration::from_millis(10)).await;
			}
		})
		.await
		.expect("both reads returned");
		let unblocked: Vec<PathBuf> = cache
			.awaiting_access_unblocked()
			.into_iter()
			.map(|(dir, _)| dir)
			.collect();
		assert_eq!(
			unblocked,
			vec![needed],
			"only the needed folder is read again"
		);
	}

	#[test]
	fn test_scratch_workflow() {
		let cache = isolated_cache();
		let path = PathBuf::from("/test/path");

		assert!(cache.is_empty());
		assert!(cache.get_for_path(&path).is_none());

		let _index = cache.create_for_indexing(path.clone());
		assert!(cache.is_indexing(&path));
		assert!(!cache.is_indexed(&path));

		cache.mark_indexing_complete(&path);
		assert!(!cache.is_indexing(&path));
		assert!(cache.is_indexed(&path));
		assert!(cache.get_for_path(&path).is_some());

		cache.invalidate_path(&path);
		assert!(!cache.is_indexed(&path));
	}

	/// A library database for tests that rebuild the cache: registrations live
	/// in `library.db`, so a session boundary needs one to cross.
	pub(crate) async fn test_library(dir: &Path) -> Arc<Database> {
		let db = Database::create(&dir.join("library.db"))
			.await
			.expect("create library");
		db.migrate().await.expect("migrate");
		Arc::new(db)
	}

	/// A source anchors to a volume, and its absolute root is rebuilt from
	/// that volume's mount point on every attach. A test that skips this
	/// gets a source with no root after a restart, which is a different
	/// bug than the one being measured.
	pub(crate) async fn tracked_volume(db: &Arc<Database>, mount_point: &Path) -> VolumeAnchor {
		use crate::infra::db::entities::volume;
		use sea_orm::{ActiveModelTrait, ActiveValue::Set};

		use crate::infra::db::entities::device;

		// `volume.device_id` is a foreign key, so the machine has to exist
		// before a drive can be attached to it.
		let device_id = Uuid::now_v7();
		device::ActiveModel {
			uuid: Set(device_id),
			name: Set("test".to_string()),
			slug: Set(format!("test-{}", device_id.simple())),
			os: Set("macos".to_string()),
			network_addresses: Set(serde_json::json!([])),
			capabilities: Set(serde_json::json!({})),
			is_online: Set(true),
			sync_enabled: Set(false),
			last_seen_at: Set(chrono::Utc::now()),
			created_at: Set(chrono::Utc::now()),
			updated_at: Set(chrono::Utc::now()),
			..Default::default()
		}
		.insert(db.conn())
		.await
		.expect("insert device");

		let uuid = Uuid::now_v7();
		volume::ActiveModel {
			uuid: Set(uuid),
			device_id: Set(device_id),
			fingerprint: Set(uuid.to_string()),
			tracked_at: Set(chrono::Utc::now()),
			last_seen_at: Set(chrono::Utc::now()),
			is_online: Set(true),
			mount_point: Set(Some(mount_point.to_string_lossy().into_owned())),
			..Default::default()
		}
		.insert(db.conn())
		.await
		.expect("insert volume");

		VolumeAnchor {
			uuid,
			mount_point: mount_point.to_path_buf(),
		}
	}

	/// A registered source root is watchable after a restart even though no
	/// walk has run this session: the partition restore does not re-list a
	/// nested source in `indexed_paths`, and the registration is the durable
	/// evidence the root deserves a watch. A path with neither evidence stays
	/// refused.
	#[tokio::test]
	async fn a_registered_root_is_watchable_without_a_walk_this_session() {
		let cache = isolated_cache();
		let volume = tempfile::tempdir().expect("volume");
		let nested = volume.path().join("kept");
		std::fs::create_dir(&nested).expect("nested source dir");

		cache.track_volume(Uuid::now_v7(), volume.path().to_path_buf());
		cache
			.register_source(&nested, None)
			.await
			.expect("register");

		assert!(
			cache.register_for_watching(nested.clone()),
			"the registration alone earns the watch"
		);
		assert!(cache.is_watched(&nested));
		assert!(
			!cache.register_for_watching(volume.path().join("stray")),
			"an unregistered, unwalked path is still refused"
		);
	}

	#[tokio::test]
	async fn test_partition_isolation() {
		let cache = isolated_cache();

		let a = cache
			.register_source(Path::new("/test/vol-a"), None)
			.await
			.unwrap();
		let b = cache
			.register_source(Path::new("/test/vol-b"), None)
			.await
			.unwrap();
		assert_ne!(a, b);

		let index_a = cache.create_for_indexing(PathBuf::from("/test/vol-a/dir"));
		let index_b = cache.create_for_indexing(PathBuf::from("/test/vol-b/dir"));
		let scratch = cache.create_for_indexing(PathBuf::from("/elsewhere"));

		// Distinct partitions get distinct indexes.
		assert!(!Arc::ptr_eq(&index_a, &index_b));
		assert!(!Arc::ptr_eq(&index_a, &scratch));

		// Same partition shares one index.
		let index_a2 = cache.create_for_indexing(PathBuf::from("/test/vol-a/other"));
		assert!(Arc::ptr_eq(&index_a, &index_a2));
	}

	#[tokio::test]
	async fn test_longest_prefix_resolution() {
		let cache = isolated_cache();

		cache
			.register_source(Path::new("/mnt"), None)
			.await
			.unwrap();
		let nested = cache
			.register_source(Path::new("/mnt/drive"), None)
			.await
			.unwrap();

		// Both sources sit on one drive, because nesting narrows what is
		// persisted rather than which map a file belongs to.
		let outer = cache.resolve(Path::new("/mnt/other.txt"));
		let inner = cache.resolve(Path::new("/mnt/drive/file.txt"));
		assert!(Arc::ptr_eq(&outer, &inner));
		assert_eq!(inner.volume, VolumeKey::Path(PathBuf::from("/mnt")));

		// The innermost source is still the one that persists it.
		assert_eq!(
			cache.source_id_for(Path::new("/mnt/drive/file.txt")),
			Some(nested)
		);
	}

	#[test]
	fn test_watch_registration_and_root_lookup() {
		let cache = isolated_cache();

		let root = PathBuf::from("/mnt/nas");
		let child = PathBuf::from("/mnt/nas/documents/report.pdf");

		assert!(!cache.register_for_watching(root.clone()));

		let _index = cache.create_for_indexing(root.clone());
		cache.mark_indexing_complete(&root);
		assert!(cache.register_for_watching(root.clone()));
		assert!(cache.is_watched(&root));
		assert_eq!(cache.find_watched_root(&child), Some(root.clone()));
		assert_eq!(cache.find_watched_root(Path::new("/other/path")), None);

		cache.unregister_from_watching(&root);
		assert!(!cache.is_watched(&root));
	}

	#[tokio::test]
	async fn test_stats_aggregate_across_partitions() {
		let cache = isolated_cache();

		cache
			.register_source(Path::new("/test/vol-a"), None)
			.await
			.unwrap();

		let ready = PathBuf::from("/test/vol-a/ready");
		let in_progress = PathBuf::from("/scratch/in_progress");

		let _i = cache.create_for_indexing(ready.clone());
		cache.mark_indexing_complete(&ready);
		let _i = cache.create_for_indexing(in_progress);

		let stats = cache.stats();
		assert_eq!(stats.indexed_paths, 1);
		assert_eq!(stats.indexing_in_progress, 1);
	}

	/// Work that shares a claim is one walk, and the folder is released when
	/// the last claim goes without a walk having settled it.
	#[test]
	fn a_claim_nobody_walks_releases_the_folder() {
		let cache = VolumeIndex::new().expect("cache");
		let path = PathBuf::from("/scratch/claimed");
		let first = cache.claim_walk(&path);
		let joined = cache.claim_walk(&path);
		assert_eq!(first.id(), joined.id());
		drop(first);
		assert!(cache.is_indexing(&path), "the other dispatch still has it");
		drop(joined);
		assert!(!cache.is_indexing(&path) && !cache.is_indexed(&path));
	}

	/// A settled walk is not joined, and its claim going away afterwards
	/// leaves the next walk's alone.
	#[test]
	fn a_settled_walk_leaves_the_next_one_alone() {
		let cache = VolumeIndex::new().expect("cache");
		let path = PathBuf::from("/scratch/settled");
		let settled = cache.claim_walk(&path);
		cache.settle_walk(&settled, true);
		assert!(cache.is_indexed(&path) && !cache.is_indexing(&path));

		let next = cache.claim_walk(&path);
		assert_ne!(settled.id(), next.id());
		cache.settle_walk(&settled, true);
		drop(settled);
		assert!(cache.is_indexing(&path) && !cache.is_indexed(&path));
		cache.settle_walk(&next, false);
		assert!(!cache.is_indexing(&path) && !cache.is_indexed(&path));
	}

	/// The real lifecycle, driven the way the app drives it.
	///
	/// These exist because every bug in this file was found by hand, in a
	/// running daemon, after the index was already gone. The sequences below are
	/// the ones that actually happened.
	mod lifecycle {
		use super::*;
		use crate::ops::indexing::metadata::EntryMetadata;
		use crate::ops::indexing::state::EntryKind;

		fn directory(path: &Path) -> EntryMetadata {
			EntryMetadata {
				kind: EntryKind::Directory,
				..entry(path)
			}
		}

		fn entry(path: &Path) -> EntryMetadata {
			EntryMetadata {
				kind: EntryKind::File,
				path: path.to_path_buf(),
				size: 1,
				modified: None,
				accessed: None,
				created: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
				is_hidden: false,
			}
		}

		/// A store rebuild lands on its own task; wait for the root to leave
		/// the in-progress set.
		async fn wait_for_rebuild(cache: &VolumeIndex, root: &Path) {
			for _ in 0..600 {
				if !cache.is_indexing(root) {
					return;
				}
				tokio::time::sleep(std::time::Duration::from_millis(50)).await;
			}
			panic!("the rebuild of {} did not finish", root.display());
		}

		/// Index `count` files under an already registered source and save
		/// its snapshot, the way a completed walk leaves it. Store records
		/// written before this call land on the registry row's count.
		async fn walked_and_saved(cache: &VolumeIndex, root: &Path, count: u64) {
			let index = cache.create_for_indexing(root.to_path_buf());
			{
				let mut index = index.write().await;
				for i in 0..count {
					let path = root.join(format!("file-{i}"));
					index
						.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
						.expect("add");
				}
			}
			cache.mark_indexing_complete(root);
			cache.save_snapshot(root).await.expect("save");
		}

		/// A source whose partition holds `count` files, indexed and saved the
		/// way a completed walk leaves it.
		async fn indexed_source(
			cache: &VolumeIndex,
			root: &Path,
			anchor: VolumeAnchor,
			count: u64,
		) -> Uuid {
			let id = cache
				.register_source(root, Some(anchor))
				.await
				.expect("register");
			let index = cache.create_for_indexing(root.to_path_buf());
			{
				let mut index = index.write().await;
				for i in 0..count {
					let path = root.join(format!("file-{i}"));
					index
						.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
						.expect("add");
				}
			}
			cache.mark_indexing_complete(root);
			cache.save_snapshot(root).await.expect("save");
			id
		}

		/// What `directory_listing` does when someone opens a folder: take the
		/// partition, clear the folder's stale children, index what is there
		/// now, and save.
		async fn browse(cache: &VolumeIndex, dir: &Path, names: &[&str]) {
			let index = cache.create_for_indexing(dir.to_path_buf());
			cache.clear_for_reindex(dir).await;
			{
				let mut index = index.write().await;
				for name in names {
					let path = dir.join(name);
					index
						.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
						.expect("add");
				}
			}
			cache.mark_indexing_complete(dir);
			cache.save_snapshot(dir).await.expect("save");
		}

		fn counted(cache: &VolumeIndex, id: Uuid) -> u64 {
			cache
				.sources()
				.into_iter()
				.find(|s| s.id == id)
				.and_then(|s| s.entry_count)
				.expect("source has a count")
		}

		/// A snapshot has to survive its own round trip at real sizes. If it
		/// does not, a restart restores nothing and the first browse afterwards
		/// writes its handful of entries over a whole drive's index.
		#[tokio::test]
		async fn a_snapshot_round_trips_at_size() {
			for count in [8_u64, 2_000] {
				let dir = tempfile::tempdir().unwrap();
				let root = dir.path().to_path_buf();
				let file = root.join("snap.bin");
				let source_id = Uuid::now_v7();

				let mut index = Arena::new().unwrap();
				for i in 0..count {
					let path = root.join(format!("file-{i}"));
					index
						.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
						.unwrap();
				}
				let saved = index.get_stats().total_entries;
				index.save_snapshot(&file, source_id, &root).unwrap();

				let loaded = Arena::load_snapshot(&file)
					.unwrap_or_else(|e| panic!("{count} entries: load errored: {e}"));
				let (loaded, meta) =
					loaded.unwrap_or_else(|| panic!("{count} entries: snapshot did not read back"));

				assert_eq!(loaded.get_stats().total_entries, saved, "{count} entries");
				assert_eq!(meta.source_id, source_id);
			}
		}

		/// A snapshot whose saved root disagrees with the resolved root is
		/// evidence, and evidence moves aside instead of being deleted. The
		/// disagreement can mean a genuine remount, but it can also mean the
		/// root resolver changed its answer, and a resolution bug must not be
		/// able to destroy the only artifact.
		#[tokio::test]
		async fn a_root_mismatched_snapshot_moves_aside_instead_of_deleting() {
			use sea_orm::{
				ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter,
			};

			use crate::infra::db::entities::volume;

			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let old_dir = tempfile::tempdir().unwrap();
			let new_dir = tempfile::tempdir().unwrap();

			// Session one indexes the drive at its original mount.
			let anchor = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, old_dir.path()).await;
				indexed_source(&cache, old_dir.path(), anchor.clone(), 4).await;
				anchor
			};

			// The drive comes back mounted somewhere else.
			let row = volume::Entity::find()
				.filter(volume::Column::Uuid.eq(anchor.uuid))
				.one(library.conn())
				.await
				.expect("query")
				.expect("volume row");
			let mut remounted: volume::ActiveModel = row.into();
			remounted.mount_point = Set(Some(new_dir.path().to_string_lossy().into_owned()));
			remounted.update(library.conn()).await.expect("remount");

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");

			let snapshot_path = cache
				.snapshot_path_for(new_dir.path())
				.expect("snapshot path");

			assert!(
				!cache.ensure_restored(new_dir.path()).await,
				"a mismatched snapshot must not restore"
			);
			assert!(
				!snapshot_path.exists(),
				"the mismatched snapshot must leave its slot for the next save"
			);
			assert!(
				snapshot_path.with_extension("mismatched-root").exists(),
				"the mismatched snapshot must survive as an aside artifact"
			);
		}

		/// A restored index has to announce itself so something can watch it.
		///
		/// An index arrives two ways and only one of them used to arm a watch.
		/// A walk finishes and the indexing job watches what it walked; a
		/// restart rebuilds the same index from a snapshot and armed nothing,
		/// so a drive that browsed perfectly reported no changes at all until
		/// it was indexed again. Measured on a live daemon: 2.1 million entries
		/// restored, zero watched roots, a new file on the desktop producing no
		/// event.
		#[tokio::test]
		async fn a_restored_source_announces_itself_for_watching() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			{
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				indexed_source(&cache, &root, anchor, 8).await;
			}

			// A new session, as a restarted daemon sees it.
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			let mut restored_roots = cache.subscribe_restored_roots();

			assert!(
				cache.ensure_restored(&root).await,
				"snapshot did not restore"
			);
			assert_eq!(
				restored_roots.try_recv().ok(),
				Some(RootAnnouncement::Available(root.clone())),
				"a restored source was never offered for watching"
			);

			// Already restored, so nothing further to announce; arming twice
			// would leave the watch with a reference count it never sheds.
			assert!(cache.ensure_restored(&root).await);
			assert!(
				restored_roots.try_recv().is_err(),
				"a second look at the same source announced it again"
			);
		}

		/// A drive is mapped by tracking it and kept by registering a source
		/// over it, and those are different acts.
		///
		/// Indexing a whole machine and choosing what to keep off it were one
		/// operation, so every drive that got walked appeared in the sources
		/// list as a side effect. A tracked drive now gets a partition and a
		/// snapshot and stays out of that list, which is what lets the whole
		/// machine be searchable while only a home folder is persisted.
		#[tokio::test]
		async fn a_tracked_drive_maps_without_appearing_as_a_source() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			let volume = Uuid::now_v7();

			let count = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				cache.track_volume(volume, root.clone());

				// It has a map of its own rather than falling into scratch.
				let slot = cache.resolve(&root.join("a.txt"));
				assert_eq!(slot.volume, VolumeKey::Id(volume));

				let index = cache.create_for_indexing(root.clone());
				{
					let mut index = index.write().await;
					for i in 0..COLLAPSE_FLOOR * 2 {
						let path = root.join(format!("file-{i}"));
						index
							.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
							.expect("add");
					}
				}
				cache.mark_indexing_complete(&root);
				cache.save_snapshot(&root).await.expect("save");

				assert!(
					cache.sources().is_empty(),
					"mapping a drive is not choosing to keep it"
				);
				let count = index.read().await.get_stats().total_entries;
				count
			};

			// And it comes back, because the snapshot belongs to the drive.
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			cache.track_volume(volume, root.clone());
			assert!(
				cache.ensure_restored(&root).await,
				"snapshot did not restore"
			);
			assert_eq!(
				cache
					.resolve_index(&root)
					.read()
					.await
					.get_stats()
					.total_entries,
				count
			);
			assert!(cache.sources().is_empty());
		}

		/// A listing of `dir` as `directory_listing` reaches it: the covering
		/// arena by search, then its direct children.
		async fn listed(cache: &VolumeIndex, dir: &Path) -> Option<usize> {
			let index = cache.get_for_search(dir)?;
			let index = index.read().await;
			index.list_directory(dir).map(|children| children.len())
		}

		fn names(count: usize) -> Vec<String> {
			(0..count).map(|i| format!("file-{i}")).collect()
		}

		async fn browse_all(cache: &VolumeIndex, dir: &Path, count: usize) {
			let names = names(count);
			let refs: Vec<&str> = names.iter().map(String::as_str).collect();
			browse(cache, dir, &refs).await;
		}

		/// With no source on a drive, a browse indexes into scratch. The first
		/// source over the drive creates the drive's partition, and every path
		/// under the drive resolves to it from then on. The folder browsed
		/// before must come with it: left in scratch it resolved to nothing,
		/// and listing it read as an empty folder until a fresh walk landed
		/// (about 47s at a million entries).
		#[tokio::test]
		async fn the_first_source_on_a_drive_keeps_what_scratch_browsed() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let big = drive.path().join("big");
			let sibling = drive.path().join("sibling");
			std::fs::create_dir_all(&big).unwrap();
			std::fs::create_dir_all(&sibling).unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			browse_all(&cache, &big, 50).await;
			assert_eq!(cache.resolve(&big).volume, VolumeKey::Scratch);
			assert_eq!(listed(&cache, &big).await, Some(50));
			let stamp_before = {
				let index = cache.resolve_index(&big);
				let index = index.read().await;
				let (id, _) = index.child_ids(&big).expect("browsed");
				(index.children_stamp(id), index.layout())
			};

			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");

			let slot = cache.resolve(&big);
			assert_ne!(slot.volume, VolumeKey::Scratch, "the drive has a partition");
			assert_eq!(
				listed(&cache, &big).await,
				Some(50),
				"the folder browsed before the first source is still listed"
			);
			assert!(cache.is_indexed(&big), "and still counts as walked");

			// The copy is the partition's own: its entries are there, with the
			// uuids they had, and a stamp and layout nothing cached can match.
			let index = slot.index();
			let index = index.read().await;
			assert_eq!(index.count_entries_under_path(&big), 51);
			let (id, _) = index.child_ids(&big).expect("adopted");
			let stamp_after = (index.children_stamp(id), index.layout());
			assert_ne!(stamp_after.0, stamp_before.0, "a fresh directory stamp");
			assert!(stamp_after.0.is_some_and(|stamp| stamp != 0));
			assert_ne!(stamp_after.1, stamp_before.1, "a layout of its own");
		}

		/// Adopting is bounded by what the new partition owns: scratch entries
		/// on no tracked drive stay in scratch, and a folder on a deeper
		/// tracked drive goes to that drive's partition, not to the shallower
		/// one that happens to be created first.
		#[tokio::test]
		async fn adoption_takes_only_the_new_drives_own_paths() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let outer = tempfile::tempdir().unwrap();
			let elsewhere = tempfile::tempdir().unwrap();
			let inner_root = outer.path().join("inner");
			let inner = inner_root.join("browsed");
			let browsed = outer.path().join("browsed");
			let sibling = outer.path().join("sibling");
			for dir in [&inner, &browsed, &sibling] {
				std::fs::create_dir_all(dir).unwrap();
			}
			let foreign = elsewhere.path().join("browsed");
			std::fs::create_dir_all(&foreign).unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			browse_all(&cache, &browsed, 5).await;
			browse_all(&cache, &inner, 7).await;
			browse_all(&cache, &foreign, 9).await;

			// A second drive sits inside the first and is tracked, but nothing
			// has created its partition yet.
			let inner_drive = Uuid::now_v7();
			cache.track_volume(inner_drive, inner_root.clone());

			let anchor = tracked_volume(&library, outer.path()).await;
			cache.track_volume(anchor.uuid, outer.path().to_path_buf());
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");

			let outer_slot = cache.resolve(&browsed);
			assert_ne!(outer_slot.volume, VolumeKey::Scratch);
			assert_eq!(listed(&cache, &browsed).await, Some(5));
			{
				let index = outer_slot.index();
				let index = index.read().await;
				assert!(
					index.child_ids(&inner).is_none() && index.child_ids(&foreign).is_none(),
					"another drive's folders are not served from this partition"
				);
			}

			// A folder on no tracked drive is where it was, and is still
			// answered from scratch.
			assert_eq!(cache.resolve(&foreign).volume, VolumeKey::Scratch);
			assert_eq!(listed(&cache, &foreign).await, Some(9));
			assert!(Arc::ptr_eq(
				&cache.get_for_search(&foreign).unwrap(),
				&cache.scratch.index()
			));

			// The deeper drive takes what is under it when its own partition
			// appears. Until the copy lands the folder is answered by scratch.
			cache.resolve(&inner);
			cache.handoffs_settled().await;
			let inner_slot = cache.resolve(&inner);
			assert_eq!(inner_slot.volume, VolumeKey::Id(inner_drive));
			assert_eq!(listed(&cache, &inner).await, Some(7));
		}

		/// Registering the first source races the listings of a folder browsed
		/// before it. A listing that runs during the handoff reads the folder
		/// whole from the arena that answers it, never empty and never part of
		/// it, and the copy left in scratch is dropped once nothing reads it.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_listing_during_the_first_registration_never_reads_empty() {
			const COUNT: usize = 20_000;
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let big = drive.path().join("big");
			let sibling = drive.path().join("sibling");
			std::fs::create_dir_all(&big).unwrap();
			std::fs::create_dir_all(&sibling).unwrap();

			let cache = Arc::new(
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
			);
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			browse_all(&cache, &big, COUNT).await;
			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());

			let done = Arc::new(AtomicBool::new(false));
			let readers: Vec<_> = (0..3)
				.map(|_| {
					let (cache, big, done) = (cache.clone(), big.clone(), done.clone());
					tokio::spawn(async move {
						let mut reads = 0u64;
						while !done.load(Ordering::Acquire) {
							assert_eq!(
								listed(&cache, &big).await,
								Some(COUNT),
								"a listing during the handoff read the folder empty or in part"
							);
							reads += 1;
							tokio::task::yield_now().await;
						}
						reads
					})
				})
				.collect();

			tokio::time::sleep(Duration::from_millis(20)).await;
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");
			// Let the readers cross the handoff and the discard of the copy.
			tokio::time::sleep(SCRATCH_GRACE * 3).await;
			done.store(true, Ordering::Release);
			for reader in readers {
				assert!(reader.await.expect("reader") > 0);
			}

			assert_eq!(
				cache
					.scratch
					.index()
					.read()
					.await
					.count_entries_under_path(&big),
				0,
				"the scratch copy is dropped once the partition holds the folder"
			);
			assert_eq!(listed(&cache, &big).await, Some(COUNT));
		}

		/// A walk still writing into scratch when the partition takes over
		/// cannot be moved. When it ends it must not mark its root indexed in
		/// the partition, which holds none of what it wrote.
		#[tokio::test]
		async fn a_walk_in_flight_at_the_handoff_does_not_claim_the_new_partition() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let walking = drive.path().join("walking");
			let sibling = drive.path().join("sibling");
			std::fs::create_dir_all(&walking).unwrap();
			std::fs::create_dir_all(&sibling).unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let scratch_index = cache.create_for_indexing(walking.clone());
			assert!(cache.is_indexing(&walking));
			{
				let mut index = scratch_index.write().await;
				let path = walking.join("first");
				index
					.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
					.expect("add");
			}

			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");
			assert!(
				!cache.is_indexing(&walking),
				"the walk's flag is not carried over; the next listing walks afresh"
			);

			// The walk goes on writing into scratch, then ends.
			{
				let mut index = scratch_index.write().await;
				let path = walking.join("second");
				index
					.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
					.expect("add");
			}
			// The job names the arena it wrote to, as `IndexerJob::run` does.
			cache.mark_walk_complete(&walking, Some(&scratch_index));
			assert!(
				!cache.is_indexed(&walking),
				"the partition holds none of what that walk wrote"
			);
			assert_eq!(listed(&cache, &walking).await, None);
		}

		/// A source inside another narrows what is kept, not which map a file
		/// belongs to.
		///
		/// Keyed by source id, a nested registration forked the index: paths
		/// under the inner root resolved to a second partition, the outer one
		/// kept an unreachable copy of them, and each ledger minted its own
		/// uuid for the same file, so a tag applied through one root was
		/// invisible through the other.
		#[tokio::test]
		async fn a_nested_source_shares_the_drive_it_sits_on() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			let inner = root.join("Photos");
			std::fs::create_dir_all(&inner).unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			let drive = cache
				.register_source(&root, Some(anchor.clone()))
				.await
				.expect("drive");
			let photos = cache
				.register_source(&inner, Some(anchor))
				.await
				.expect("photos");
			assert_ne!(drive, photos, "two registrations, two sources");

			// One drive, one arena.
			let outside = cache.resolve(&root.join("notes.txt"));
			let inside = cache.resolve(&inner.join("a.jpg"));
			assert!(
				Arc::ptr_eq(&outside, &inside),
				"a nested source forked the map of its own drive"
			);

			// And one snapshot, so a browse of either cannot overwrite the
			// other's copy of the same drive.
			let dirs = SourceDirs::new(data.path().join("sources")).expect("layout");
			assert_eq!(
				dirs.snapshot_file(inside.volume.id()),
				dirs.snapshot_file(outside.volume.id())
			);

			// What differs is what each one keeps.
			let outer_store = cache.store_for(&root.join("notes.txt")).await;
			let inner_store = cache.store_for(&inner.join("a.jpg")).await;
			assert!(outer_store.is_some() && inner_store.is_some());
			assert!(
				!Arc::ptr_eq(outer_store.as_ref().unwrap(), inner_store.as_ref().unwrap()),
				"the innermost source persists its own subtree"
			);
		}

		/// R8 "Same volume, nested roots, reversed registration order", the
		/// map half: with the inner source registered first, both still share
		/// the drive's one arena, and a file's identity is the same whether it
		/// is reached through the map or the innermost store.
		#[tokio::test]
		async fn nested_sources_registered_inner_first_share_one_map_and_identity() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			let inner = root.join("Photos");
			std::fs::create_dir_all(&inner).unwrap();
			std::fs::write(inner.join("a.jpg"), b"jpeg").unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			let anchor = tracked_volume(&library, &root).await;

			let photos = cache
				.register_source(&inner, Some(anchor.clone()))
				.await
				.expect("photos");
			let drive = cache
				.register_source(&root, Some(anchor))
				.await
				.expect("drive");
			assert_ne!(drive, photos);

			let outside = cache.resolve(&root.join("notes.txt"));
			let inside = cache.resolve(&inner.join("a.jpg"));
			assert!(
				Arc::ptr_eq(&outside, &inside),
				"registration order forked the drive's map"
			);
			assert_eq!(
				inside.root(),
				Some(root.clone()),
				"the volume root is the mount, not the first registered source"
			);

			// The map hands out the identity; both stores adopt it.
			let path = inner.join("a.jpg");
			let mapped = Uuid::now_v7();
			inside
				.index()
				.write()
				.await
				.add_entry(path.clone(), mapped, entry(&path))
				.expect("map");
			let store = cache.store_for(&path).await.expect("innermost store");
			assert_eq!(store.id(), photos, "the innermost source keeps the file");
			let identified = store
				.identify_one(&entry(&path), Some(mapped))
				.await
				.expect("identified");
			assert_eq!(identified, mapped, "one file, one identity");
			store.flush().await.expect("flush");
			assert_eq!(
				store.db().resolve_path("a.jpg").await.expect("query"),
				Some(mapped)
			);
		}

		/// R8 "Missing or invalid restart snapshot".
		///
		/// A snapshot that will not parse restores nothing from the file, but
		/// the source it belonged to stays registered and listed, and its map
		/// comes back from its store with the store's uuids, so no walk is
		/// needed to list it again.
		#[tokio::test]
		async fn an_invalid_snapshot_leaves_the_source_visible_and_rebuilt_from_its_store() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			std::fs::write(root.join("kept.txt"), b"kept").unwrap();

			let (id, snapshot_path, kept_uuid) = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				let id = cache
					.register_source(&root, Some(anchor))
					.await
					.expect("register");
				let store = cache
					.store_for(&root.join("kept.txt"))
					.await
					.expect("store");
				let kept_uuid = store
					.identify_one(&entry(&root.join("kept.txt")), None)
					.await
					.expect("identified");
				store.flush().await.expect("flush");
				walked_and_saved(&cache, &root, 4).await;
				(
					id,
					cache.snapshot_path_for(&root).expect("snapshot path"),
					kept_uuid,
				)
			};
			assert!(snapshot_path.exists());
			std::fs::write(&snapshot_path, b"this is not a snapshot").unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			assert!(
				cache.ensure_restored(&root).await,
				"the store refills the map the junk could not"
			);
			wait_for_rebuild(&cache, &root).await;
			assert!(
				!cache.restored_from_snapshot(&root),
				"nothing came from the snapshot file"
			);
			assert!(
				cache.sources().iter().any(|s| s.id == id),
				"the source stays registered without its cache"
			);
			let db = cache.read_store(id).await.expect("the store still opens");
			assert_eq!(
				db.resolve_path("kept.txt").await.expect("query"),
				Some(kept_uuid),
				"retained records answer from the store"
			);
			assert!(
				cache.arena_answers(&root),
				"a query over this source routes to the rebuilt arena"
			);
			let index = cache.get_for_search(&root).expect("rebuilt index");
			let index = index.read().await;
			assert_eq!(
				index.get_entry_uuid(&root.join("kept.txt")),
				Some(kept_uuid),
				"the rebuilt map carries the store's identity"
			);
			assert!(
				index.get_entry_uuid(&root.join("file-0")).is_none(),
				"entries the snapshot alone held are gone with it"
			);
		}

		/// A v3-shaped artifact after the v4 bump: the header decodes, the
		/// version check refuses it, and the slot is quarantined like any
		/// other unreadable snapshot. The map is rebuilt from the store
		/// rather than walked, and the artifact is kept for diagnosis.
		#[tokio::test]
		async fn an_older_format_snapshot_is_quarantined_and_the_map_rebuilt_from_the_store() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			for name in ["a.txt", "b.txt", "sub/c.txt"] {
				let path = root.join(name);
				std::fs::create_dir_all(path.parent().unwrap()).unwrap();
				std::fs::write(&path, name).unwrap();
			}

			let (id, snapshot_path, volume_index_id, uuids) = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				let volume_index_id = VolumeKey::Id(anchor.uuid).id();
				let id = cache
					.register_source(&root, Some(anchor))
					.await
					.expect("register");
				let store = cache.store_for(&root.join("a.txt")).await.expect("store");
				let mut uuids = Vec::new();
				for name in ["a.txt", "b.txt", "sub/c.txt"] {
					let path = root.join(name);
					let uuid = store
						.identify_one(&entry(&path), None)
						.await
						.expect("identified");
					uuids.push((path, uuid));
				}
				store.flush().await.expect("flush");
				walked_and_saved(&cache, &root, 0).await;
				(
					id,
					cache.snapshot_path_for(&root).expect("snapshot path"),
					volume_index_id,
					uuids,
				)
			};

			// The previous build's artifact: the same container and header
			// layout, stamped with the format it was written in.
			crate::ops::indexing::snapshot::write_artifact_with_version(
				&snapshot_path,
				3,
				volume_index_id,
				&root,
			);

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			assert!(
				cache.ensure_restored(&root).await,
				"the map is rebuilt without a walk"
			);
			assert!(
				cache.is_indexing(&root) || cache.arena_answers(&root),
				"the rebuild is in progress or landed"
			);
			wait_for_rebuild(&cache, &root).await;
			assert!(!cache.restored_from_snapshot(&root));
			assert!(cache.sources().iter().any(|s| s.id == id));
			assert!(
				!snapshot_path.exists(),
				"the slot is cleared so the next save lands clean"
			);
			let name = snapshot_path.file_name().unwrap().to_string_lossy();
			let retained = std::fs::read_dir(snapshot_path.parent().unwrap())
				.unwrap()
				.filter_map(|entry| entry.ok().map(|entry| entry.path()))
				.filter(|path| {
					path.file_name()
						.map(|n| n.to_string_lossy().starts_with(&format!("{name}.corrupt-")))
						.unwrap_or(false)
				})
				.count();
			assert_eq!(retained, 1, "the v3 artifact is kept beside the slot");

			let index = cache.get_for_search(&root).expect("rebuilt index");
			let index = index.read().await;
			for (path, uuid) in uuids {
				assert_eq!(
					index.get_entry_uuid(&path),
					Some(uuid),
					"{} keeps the store's uuid",
					path.display()
				);
			}
			assert!(
				index
					.list_directory(&root)
					.is_some_and(|children| !children.is_empty()),
				"the source root has coverage, so the heal has nothing to walk"
			);
		}

		/// What the arena ranks a rebuilt row's modification time by: the
		/// time `stored_time` reads, packed by `with_times` exactly as
		/// `add_entry` packs it.
		fn rebuilt_rank(ms: Option<i64>) -> Option<u32> {
			use crate::ops::indexing::types::{FileType, NodeState, PackedMetadata};
			PackedMetadata::new(NodeState::Accessible, FileType::File, 1)
				.with_times(stored_time(ms), None)
				.modified_secs()
		}

		/// The last millisecond of the last second 32 bits hold.
		const LAST_MS: i64 = u32::MAX as i64 * 1_000 + 999;
		/// Every stored value these tests probe, oldest first as stored.
		const PROBES: [i64; 17] = [
			i64::MIN,
			-62_135_596_800_000, // 0001-01-01
			-86_400_000,
			-1_000,
			-999,
			-1,
			0,
			999,
			1_000,
			1_999,
			2_000,
			1_700_000_000_123,
			u32::MAX as i64 * 1_000 - 1,
			u32::MAX as i64 * 1_000,
			LAST_MS,
			LAST_MS + 1,
			i64::MAX,
		];

		/// A stored time never panics (Windows' `SystemTime` overflows on an
		/// unchecked add) or wraps: 0 is no time, a negative one is before
		/// the epoch (exactly, where the platform holds it), one past the
		/// last second 32 bits hold is that second, and one inside the
		/// range converts exactly as before.
		#[test]
		fn a_stored_time_out_of_range_never_panics_or_wraps() {
			let last = std::time::UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX));
			let before_epoch =
				|ms: i64| stored_time(Some(ms)).is_some_and(|time| time < std::time::UNIX_EPOCH);
			assert_eq!(stored_time(None), None);
			assert_eq!(stored_time(Some(0)), None);
			assert!(before_epoch(i64::MIN));
			assert!(before_epoch(-62_135_596_800_000));
			assert_eq!(
				stored_time(Some(-1_000)),
				Some(std::time::UNIX_EPOCH - Duration::from_secs(1))
			);
			assert_eq!(
				stored_time(Some(-1)),
				Some(std::time::UNIX_EPOCH - Duration::from_millis(1))
			);
			assert_eq!(stored_time(Some(i64::MAX)), Some(last));
			assert_eq!(stored_time(Some(LAST_MS + 1)), Some(last));

			assert_eq!(
				stored_time(Some(LAST_MS)),
				Some(std::time::UNIX_EPOCH + Duration::from_millis(LAST_MS as u64))
			);
			assert_eq!(
				stored_time(Some(999)),
				Some(std::time::UNIX_EPOCH + Duration::from_millis(999))
			);
			assert_eq!(
				stored_time(Some(1_700_000_000_123)),
				Some(std::time::UNIX_EPOCH + Duration::from_millis(1_700_000_000_123))
			);
		}

		/// A rebuilt row ranks exactly as the store-path listing ranks the
		/// same row (`store_modified_secs`), and as `pack_secs` packs the
		/// time read, across negatives, the epoch's first seconds and the
		/// 32-bit boundary. A negative row is the pre-epoch marker; a row in
		/// the epoch's first two seconds is the first dated second, never a
		/// marker. `pre_epoch_times` pins the same against a live walk.
		#[test]
		fn a_rebuilt_rank_matches_the_store_listing_and_pack_secs() {
			use crate::ops::files::query::directory_listing::store_modified_secs;
			use crate::ops::indexing::types::{pack_secs, FIRST_DATED_SECS, PRE_EPOCH_SECS};

			for ms in PROBES.map(Some).into_iter().chain([None]) {
				let rank = rebuilt_rank(ms);
				assert_eq!(
					rank.map(i64::from),
					store_modified_secs(ms),
					"rebuild and store listing disagree on {ms:?}"
				);
				let packed = pack_secs(stored_time(ms));
				assert_eq!(rank, (packed != 0).then_some(packed), "{ms:?}");
			}

			let expect = [
				(i64::MIN, Some(PRE_EPOCH_SECS)),
				(-62_135_596_800_000, Some(PRE_EPOCH_SECS)),
				(-1_000, Some(PRE_EPOCH_SECS)),
				(-1, Some(PRE_EPOCH_SECS)),
				(0, None),
				(999, Some(FIRST_DATED_SECS)),
				(1_000, Some(FIRST_DATED_SECS)),
				(1_999, Some(FIRST_DATED_SECS)),
				(2_000, Some(2)),
				(u32::MAX as i64 * 1_000 - 1, Some(u32::MAX - 1)),
				(u32::MAX as i64 * 1_000, Some(u32::MAX)),
				(LAST_MS, Some(u32::MAX)),
				(LAST_MS + 1, Some(u32::MAX)),
				(i64::MAX, Some(u32::MAX)),
			];
			for (ms, rank) in expect {
				assert_eq!(rebuilt_rank(Some(ms)), rank, "{ms}");
			}
		}

		/// Sorted by the rebuilt rank, rows come out in the order the
		/// store-path listing sorts them: undated first, then every
		/// pre-epoch row, then the dated ones.
		#[test]
		fn rebuilt_rows_sort_as_the_store_listing_sorts_them() {
			use crate::ops::files::query::directory_listing::store_modified_secs;

			let mut rebuilt: Vec<i64> = PROBES.to_vec();
			rebuilt.reverse();
			rebuilt.sort_by_key(|&ms| (rebuilt_rank(Some(ms)), ms));
			let mut listed: Vec<i64> = PROBES.to_vec();
			listed.reverse();
			listed.sort_by_key(|&ms| (store_modified_secs(Some(ms)), ms));
			assert_eq!(rebuilt, listed);
			let mut expected: Vec<i64> = vec![0];
			expected.extend(PROBES.iter().copied().filter(|&ms| ms != 0));
			assert_eq!(rebuilt, expected);
		}

		/// The same through a real store: rows whose mtime is `i64::MAX`
		/// or negative rebuild as the last 32-bit second and as undated,
		/// beside a normally dated one, without panicking.
		#[tokio::test]
		async fn a_store_row_with_an_extreme_mtime_rebuilds_bounded() {
			use sd_store::file::{FileKind, FileWrite, Ledger, Observation};

			let dir = tempfile::tempdir().unwrap();
			let manager = sd_store::SourceManager::new(dir.path().to_path_buf());
			manager
				.create("source-1", &sd_store::filesystem_schema())
				.await
				.expect("create");
			let db = manager.open("source-1").await.expect("open");
			db.begin_sync().await.expect("epoch");
			let mut ledger = Ledger::load(db.pool()).await.expect("ledger");
			let observe = |name: &str, mtime: i64| Observation {
				external_id: name.to_string(),
				kind: FileKind::File,
				name: name.to_string(),
				size: 1_000,
				mtime,
				created: Some(mtime),
				accessed: Some(mtime),
				inode: None,
				mode: Some(0o644),
				uid: None,
				gid: None,
				link_target: None,
				extension: Some("dat".to_string()),
				is_hidden: false,
				identity: None,
			};
			let writes: Vec<FileWrite> = [
				observe("extreme.dat", i64::MAX),
				observe("negative.dat", i64::MIN),
				observe("normal.dat", 1_700_000_000_123),
			]
			.into_iter()
			.map(|observation| FileWrite {
				resolution: ledger.resolve(&observation),
				parent_uuid: None,
				observation,
			})
			.collect();
			db.apply_files(&writes, &[], &[], None)
				.await
				.expect("apply");

			let index = TokioRwLock::new(Arena::new().expect("arena"));
			let root = PathBuf::from("/volume/source");
			let loaded = fill_arena_from_store(&index, &db, &root)
				.await
				.expect("rebuild");
			assert_eq!(loaded, 3);

			let mut index = index.write().await;
			let extreme = index
				.get_entry(&root.join("extreme.dat"))
				.expect("extreme row rebuilt");
			assert_eq!(
				extreme.modified,
				Some(std::time::UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX)))
			);
			let negative = index
				.get_entry(&root.join("negative.dat"))
				.expect("negative row rebuilt");
			assert_eq!(negative.modified, None);
			let normal = index
				.get_entry(&root.join("normal.dat"))
				.expect("normal row rebuilt");
			assert_eq!(
				normal.modified,
				Some(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
			);

			let (_, ids) = index.child_ids(&root).expect("root");
			let rank = |name: &str| {
				ids.iter()
					.filter_map(|&id| index.child_facts(id))
					.find(|facts| facts.name == name)
					.expect("child")
					.modified_secs
			};
			assert_eq!(
				rank("negative.dat"),
				Some(crate::ops::indexing::types::PRE_EPOCH_SECS),
				"a time before the epoch ranks oldest, shown undated"
			);
			assert_eq!(rank("normal.dat"), Some(1_700_000_000));
			assert_eq!(rank("extreme.dat"), Some(u32::MAX));
		}

		/// The rebuild time behind the missing-snapshot path: a store of
		/// `SD_REBUILD_RECORDS` files (one million by default) in directories
		/// of a hundred, the way a walk lays them out, read back into an
		/// empty arena. Run with
		/// `cargo test -p sd-core --release --lib
		///   a_million_record_store_rebuilds -- --ignored --nocapture`.
		#[tokio::test]
		#[ignore = "measurement, not regression; run with --ignored --nocapture"]
		async fn a_million_record_store_rebuilds_in_seconds() {
			use sd_store::file::{FileKind, FileWrite, Ledger, Observation};

			let records: usize = std::env::var("SD_REBUILD_RECORDS")
				.ok()
				.and_then(|v| v.parse().ok())
				.unwrap_or(1_000_000);
			let dir = tempfile::tempdir().unwrap();
			let manager = sd_store::SourceManager::new(dir.path().to_path_buf());
			manager
				.create("source-1", &sd_store::filesystem_schema())
				.await
				.expect("create");
			let db = manager.open("source-1").await.expect("open");
			db.begin_sync().await.expect("epoch");
			let mut ledger = Ledger::load(db.pool()).await.expect("ledger");
			let observe = |external_id: String, kind: FileKind| {
				let name = external_id.rsplit('/').next().unwrap().to_string();
				Observation {
					extension: (kind == FileKind::File).then(|| "dat".to_string()),
					external_id,
					kind,
					name,
					size: 1_000,
					mtime: 1_700_000_000_000,
					created: None,
					accessed: None,
					inode: None,
					mode: Some(0o644),
					uid: None,
					gid: None,
					link_target: None,
					is_hidden: false,
					identity: None,
				}
			};
			let built = Instant::now();
			let mut written = 0usize;
			let mut top = 0usize;
			while written < records {
				let mut writes = Vec::with_capacity(10_100);
				let top_obs = observe(format!("dir-{top}"), FileKind::Directory);
				let top_res = ledger.resolve(&top_obs);
				let top_uuid = top_res.uuid();
				writes.push(FileWrite {
					resolution: top_res,
					parent_uuid: None,
					observation: top_obs,
				});
				for sub in 0..100 {
					let sub_obs = observe(format!("dir-{top}/sub-{sub}"), FileKind::Directory);
					let sub_res = ledger.resolve(&sub_obs);
					let sub_uuid = sub_res.uuid();
					writes.push(FileWrite {
						resolution: sub_res,
						parent_uuid: Some(top_uuid),
						observation: sub_obs,
					});
					for file in 0..100 {
						if written >= records {
							break;
						}
						let obs = observe(
							format!("dir-{top}/sub-{sub}/file-{written}.dat"),
							FileKind::File,
						);
						let resolution = ledger.resolve(&obs);
						writes.push(FileWrite {
							resolution,
							parent_uuid: Some(sub_uuid),
							observation: obs,
						});
						written += 1;
					}
				}
				db.apply_files(&writes, &[], &[], None)
					.await
					.expect("apply");
				top += 1;
			}
			let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM record")
				.fetch_one(db.pool())
				.await
				.expect("count");
			println!(
				"built a store of {total} records ({records} files) in {:?}",
				built.elapsed()
			);

			let read_only = Instant::now();
			let mut rows = 0usize;
			let mut after = 0i64;
			loop {
				let (entries, last, more) =
					sd_store::read::rebuild_entries_page(db.pool(), after, REBUILD_PAGE)
						.await
						.expect("page");
				rows += entries.len();
				after = last;
				if !more {
					break;
				}
			}
			println!(
				"read {rows} rows in {:?} (store pages alone)",
				read_only.elapsed()
			);

			let index = TokioRwLock::new(Arena::new().expect("arena"));
			let root = PathBuf::from("/volume/source");
			let started = Instant::now();
			let loaded = fill_arena_from_store(&index, &db, &root)
				.await
				.expect("rebuild");
			let elapsed = started.elapsed();
			let stats = index.read().await.get_stats();
			println!(
				"rebuilt {loaded} records ({} live entries) in {elapsed:?}",
				stats.total_entries
			);
			assert_eq!(loaded as i64, total);
		}

		/// R8 "Missing or invalid restart snapshot", the diagnosis half: an
		/// artifact that will not parse is evidence and must stay on disk
		/// until a validated replacement lands.
		#[tokio::test]
		async fn an_invalid_snapshot_is_retained_for_diagnosis() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let snapshot_path = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				indexed_source(&cache, &root, anchor, 4).await;
				cache.snapshot_path_for(&root).expect("snapshot path")
			};
			std::fs::write(&snapshot_path, b"this is not a snapshot").unwrap();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			cache.ensure_restored(&root).await;
			assert!(
				!cache.restored_from_snapshot(&root),
				"junk must not restore as an index"
			);
			assert!(
				!snapshot_path.exists(),
				"the slot is cleared so the next save lands clean"
			);
			let name = snapshot_path.file_name().unwrap().to_string_lossy();
			let retained: Vec<PathBuf> = std::fs::read_dir(snapshot_path.parent().unwrap())
				.unwrap()
				.filter_map(|entry| entry.ok().map(|entry| entry.path()))
				.filter(|path| {
					path.file_name()
						.map(|n| n.to_string_lossy().starts_with(&format!("{name}.corrupt-")))
						.unwrap_or(false)
				})
				.collect();
			assert_eq!(retained.len(), 1, "one retained artifact beside the slot");
			assert_eq!(
				std::fs::read(&retained[0]).ok().as_deref(),
				Some(&b"this is not a snapshot"[..]),
				"the unreadable artifact is kept for diagnosis"
			);
		}

		/// R8 "Mapped volume with no source", the watcher half: a walked
		/// tracked drive is watchable without being registered as a source.
		/// The browse and snapshot halves are
		/// `a_tracked_drive_maps_without_appearing_as_a_source`.
		#[tokio::test]
		async fn a_mapped_drive_without_a_source_is_watchable() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			cache.track_volume(Uuid::now_v7(), root.clone());

			assert!(
				!cache.register_for_watching(root.clone()),
				"an unwalked drive has nothing to watch yet"
			);
			let index = cache.create_for_indexing(root.clone());
			let path = root.join("a.txt");
			index
				.write()
				.await
				.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
				.expect("add");
			cache.mark_indexing_complete(&root);

			assert!(cache.register_for_watching(root.clone()));
			assert!(cache.is_watched(&root));
			assert_eq!(cache.find_watched_root(&path), Some(root));
			assert!(cache.sources().is_empty(), "still not a source");
		}

		/// A change deep inside a watched source has to route to that source.
		///
		/// A source rooted at the whole drive registers exactly one watched
		/// path, and every event it receives arrives from somewhere below it.
		/// Matching an event's parent against the watched root admitted only
		/// the root's own children, so a screenshot landing on the desktop of a
		/// fully indexed drive was dropped as unmatched and the UI never moved.
		/// These are the two questions the handler asks of a routed event.
		#[tokio::test]
		async fn a_change_deep_in_a_source_routes_to_it() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			cache
				.register_source(&root, Some(anchor))
				.await
				.expect("register");

			// A walk that went all the way down, as a source walk does.
			let desktop = root.join("Users").join("me").join("Desktop");
			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				for dir in [
					root.join("Users"),
					root.join("Users").join("me"),
					desktop.clone(),
				] {
					index
						.add_entry(dir.clone(), Uuid::now_v7(), directory(&dir))
						.expect("add");
				}
				let existing = desktop.join("already-here.png");
				index
					.add_entry(existing.clone(), Uuid::now_v7(), entry(&existing))
					.expect("add");
			}
			cache.mark_indexing_complete(&root);

			// The index job watches the root it just walked, and only that.
			assert!(
				cache.register_for_watching(root.clone()),
				"a completed walk registers its root for watching"
			);

			let screenshot = desktop.join("Screenshot.png");
			assert_eq!(
				cache.watched_root_for_change(&screenshot).await,
				Some(root.clone()),
				"a file several levels down belongs to the source that indexed it"
			);
		}

		/// A change under a summarised directory has no tree to land in
		/// either, but it does say the count standing in for that subtree is
		/// now wrong, so the directory is marked for recounting.
		#[tokio::test]
		async fn a_change_under_a_summary_marks_it_for_recounting() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			cache
				.register_source(&root, Some(anchor))
				.await
				.expect("register");

			// A directory the walk turned back at, standing in for whatever is
			// under it.
			let summarised = root.join("Library");
			std::fs::create_dir_all(&summarised).expect("mkdir");

			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				index
					.add_entry(summarised.clone(), Uuid::now_v7(), directory(&summarised))
					.expect("add");
				index.summarise(
					&summarised,
					crate::ops::indexing::Rollup {
						bytes: 4_096,
						files: 9,
					},
				);
			}
			cache.mark_indexing_complete(&root);
			assert!(cache.register_for_watching(root.clone()));

			assert_eq!(
				cache
					.watched_root_for_change(&summarised.join("cache.bin"))
					.await,
				None,
				"there is no tree under a summary for the change to land in"
			);

			assert_eq!(
				cache.take_dirty_stubs(),
				vec![summarised],
				"the summary standing in for it is what needs counting again"
			);
			assert!(
				cache.take_dirty_stubs().is_empty(),
				"and it is handed over once, not on every pass"
			);
		}

		/// The other half: a directory nothing walked has nowhere to put a
		/// change, and grafting one on would build a tree beside the real one.
		#[tokio::test]
		async fn a_change_under_an_unwalked_directory_is_not_grafted_on() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			cache
				.register_source(&root, Some(anchor))
				.await
				.expect("register");

			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				let shallow = root.join("visible.txt");
				index
					.add_entry(shallow.clone(), Uuid::now_v7(), entry(&shallow))
					.expect("add");
			}
			cache.mark_indexing_complete(&root);
			assert!(cache.register_for_watching(root.clone()));

			let unwalked = root.join("Deep").join("Nested");
			assert_eq!(
				cache.find_watched_root(&unwalked.join("file.txt")),
				Some(root.clone()),
				"it is still this source's territory"
			);
			assert_eq!(
				cache
					.watched_root_for_change(&unwalked.join("file.txt"))
					.await,
				None,
				"but nothing walked it, so the change has nowhere to land"
			);
		}

		/// A walk of an empty directory writes no entry for it, since nothing
		/// under it synthesizes it as an ancestor. The first file dropped into
		/// it still has to land.
		#[tokio::test]
		async fn a_change_under_an_empty_walked_root_lands() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			cache
				.register_source(&root, Some(anchor))
				.await
				.expect("register");

			// The walk found nothing, so the index holds nothing, the root included.
			let _index = cache.create_for_indexing(root.clone());
			cache.mark_indexing_complete(&root);
			assert!(cache.register_for_watching(root.clone()));

			assert_eq!(
				cache
					.watched_root_for_change(&root.join("dropped-in.txt"))
					.await,
				Some(root.clone()),
				"a file dropped into the empty root belongs to it"
			);
			assert_eq!(
				cache
					.watched_root_for_change(&root.join("Deep").join("file.txt"))
					.await,
				None,
				"while a change deeper down still has nowhere to land"
			);
		}

		/// Observed in a running daemon: a full drive index of 2.1 million
		/// entries was replaced by the 29 entries of a folder opened four
		/// minutes later, because opening a folder saves the whole partition.
		#[tokio::test]
		async fn opening_a_folder_does_not_shrink_the_drive_index() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let anchor = tracked_volume(&library, &root).await;
			let id = indexed_source(&cache, &root, anchor, COLLAPSE_FLOOR * 3).await;
			let full = counted(&cache, id);

			let folder = root.join("Desktop");
			std::fs::create_dir_all(&folder).unwrap();
			browse(&cache, &folder, &["a.png", "b.png"]).await;

			// Growing is fine: the folder's own entries join the partition.
			// Shrinking is the bug.
			assert!(
				counted(&cache, id) >= full,
				"opening a folder replaced the drive's index with its contents: {} then {}",
				full,
				counted(&cache, id)
			);
		}

		/// The index has to still be there tomorrow. A snapshot that saves but
		/// does not restore is the same as no snapshot, and the arena is the
		/// only thing the client reads.
		#[tokio::test]
		async fn a_full_index_survives_a_restart() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();

			let (id, before) = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				let id = indexed_source(&cache, &root, anchor, COLLAPSE_FLOOR * 2).await;
				let before = counted(&cache, id);
				(id, before)
			};

			// A new session, as a restarted daemon sees it.
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			assert!(
				cache.ensure_restored(&root).await,
				"snapshot did not restore"
			);

			let restored = cache
				.resolve_index(&root)
				.read()
				.await
				.get_stats()
				.total_entries as u64;
			assert_eq!(
				restored, before,
				"the arena came back smaller than it was saved"
			);
			assert_eq!(counted(&cache, id), before);
		}

		/// A restart followed by opening one folder is the ordinary way a day
		/// starts, and it must not cost the drive's index. This is the pair of
		/// the two sequences above, which is how it actually happened.
		#[tokio::test]
		async fn a_restart_then_a_browse_keeps_the_index() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let root_dir = tempfile::tempdir().unwrap();
			let root = root_dir.path().to_path_buf();
			let folder = root.join("Desktop");
			std::fs::create_dir_all(&folder).unwrap();

			let (id, full) = {
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, &root).await;
				let id = indexed_source(&cache, &root, anchor, COLLAPSE_FLOOR * 3).await;
				let full = counted(&cache, id);
				(id, full)
			};

			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library)
				.await
				.expect("attach");
			cache.ensure_restored(&root).await;
			browse(&cache, &folder, &["one.txt"]).await;

			assert!(
				counted(&cache, id) >= full,
				"a browse after a restart shrank the drive's index: {} then {}",
				full,
				counted(&cache, id)
			);
		}
	}

	/// A whole drive's index must survive whatever the app does next.
	///
	/// The failure this pins is real and was observed: a full volume index of
	/// 2.1 million entries was replaced by the 29 entries of a directory
	/// someone browsed four minutes later, because a save only has to clear the
	/// "did this session restore" gate, and by then it had.
	#[tokio::test]
	async fn a_collapsed_partition_does_not_replace_a_full_index() {
		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let root = tempfile::tempdir().unwrap();
		let root = root.path().to_path_buf();

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library.clone())
			.await
			.expect("attach");
		let source_id = cache
			.register_source(&root, Some(tracked_volume(&library, &root).await))
			.await
			.unwrap();

		use crate::ops::indexing::metadata::EntryMetadata;
		use crate::ops::indexing::state::EntryKind;
		let meta = |path: &Path| EntryMetadata {
			kind: EntryKind::File,
			path: path.to_path_buf(),
			size: 1,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};

		// A full index lands and persists.
		let index = cache.create_for_indexing(root.clone());
		{
			let mut index = index.write().await;
			for i in 0..(COLLAPSE_FLOOR * 3) {
				let path = root.join(format!("file-{i}"));
				index
					.add_entry(path.clone(), Uuid::now_v7(), meta(&path))
					.unwrap();
			}
		}
		cache.mark_indexing_complete(&root);
		cache.save_snapshot(&root).await.unwrap();

		let full = cache
			.sources()
			.into_iter()
			.find(|s| s.id == source_id)
			.and_then(|s| s.entry_count)
			.expect("counted");
		assert!(full >= COLLAPSE_FLOOR * 3);

		// Something empties the partition and asks to save the remains.
		{
			let mut index = index.write().await;
			*index = Arena::new().unwrap();
			let path = root.join("only-this");
			index
				.add_entry(path.clone(), Uuid::now_v7(), meta(&path))
				.unwrap();
		}
		cache.save_snapshot(&root).await.unwrap();

		let after = cache
			.sources()
			.into_iter()
			.find(|s| s.id == source_id)
			.and_then(|s| s.entry_count)
			.expect("counted");
		assert_eq!(
			after, full,
			"a collapsed partition overwrote a full index instead of being refused"
		);
	}

	/// The watcher's flush writes a drive's snapshot no sooner than its size
	/// allows, while a shutdown or walk save still writes at once.
	#[tokio::test]
	async fn a_paced_flush_spaces_saves_by_snapshot_size() {
		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let root = tempfile::tempdir().unwrap();
		let root = root.path().to_path_buf();

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library.clone())
			.await
			.expect("attach");
		cache
			.register_source(&root, Some(tracked_volume(&library, &root).await))
			.await
			.unwrap();

		use crate::ops::indexing::metadata::EntryMetadata;
		use crate::ops::indexing::state::EntryKind;
		let index = cache.create_for_indexing(root.clone());
		let add = |name: &str| {
			let path = root.join(name);
			let index = index.clone();
			async move {
				let meta = EntryMetadata {
					kind: EntryKind::File,
					path: path.clone(),
					size: 1,
					modified: None,
					accessed: None,
					created: None,
					inode: None,
					permissions: None,
					uid: None,
					gid: None,
					link_target: None,
					is_hidden: false,
				};
				index
					.write()
					.await
					.add_entry(path, Uuid::now_v7(), meta)
					.unwrap();
			}
		};
		add("first").await;
		cache.mark_indexing_complete(&root);

		// With nothing on disk yet, the first flush writes.
		cache.save_paced_snapshot(&root).await.unwrap();
		assert!(!index.read().await.is_dirty(), "the first flush saved");

		// A snapshot this size earns two seconds between flushes.
		let slot = cache.slot_for(&cache.locate(&root).unwrap());
		let two_seconds = SNAPSHOT_BYTES_PER_HOUR * 2 / 3600;
		*slot.last_save.lock() = Some((Instant::now(), two_seconds));
		add("second").await;
		cache.save_paced_snapshot(&root).await.unwrap();
		assert!(
			index.read().await.is_dirty(),
			"a flush inside the gap left the change for later"
		);

		// Shutdown saves whatever pacing held back.
		cache.save_settled_snapshot(&root).await.unwrap();
		assert!(!index.read().await.is_dirty(), "the shutdown save wrote");

		// Once the gap has passed, the next flush writes.
		*slot.last_save.lock() = Some((Instant::now(), two_seconds));
		add("third").await;
		tokio::time::sleep(snapshot_flush_gap(two_seconds) + Duration::from_millis(100)).await;
		cache.save_paced_snapshot(&root).await.unwrap();
		assert!(
			!index.read().await.is_dirty(),
			"a flush after the gap saved"
		);
	}

	/// Bytes the watcher's flush writes per hour for a 1M-node arena under a
	/// steady trickle of changes, under the old fixed 30 s flush and under
	/// pacing. Every write is a real save of the arena; only the clock is
	/// simulated. Run with
	/// `cargo test -p sd-core --release --lib snapshot_flush_bytes_per_hour -- --ignored --nocapture`.
	#[test]
	#[ignore = "bench: builds a 1M-node arena and saves it repeatedly"]
	fn snapshot_flush_bytes_per_hour() {
		use crate::ops::indexing::metadata::EntryMetadata;
		use crate::ops::indexing::state::EntryKind;

		const DIRS: usize = 1_000;
		const FILES_PER_DIR: usize = 1_000;
		const TICK: Duration = Duration::from_secs(30);
		const HOUR: Duration = Duration::from_secs(3600);

		let _ = tracing_subscriber::fmt()
			.with_max_level(tracing::Level::INFO)
			.with_test_writer()
			.try_init();

		let meta = |path: &Path, kind: EntryKind| EntryMetadata {
			kind,
			path: path.to_path_buf(),
			size: 4096,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};
		let root = PathBuf::from("/bench");
		let mut arena = Arena::new().unwrap();
		let built = Instant::now();
		for d in 0..DIRS {
			let dir = root.join(format!("dir-{d:04}"));
			arena
				.add_entry(
					dir.clone(),
					Uuid::now_v7(),
					meta(&dir, EntryKind::Directory),
				)
				.unwrap();
			for f in 0..FILES_PER_DIR {
				let file = dir.join(format!("file-{f:04}.dat"));
				arena
					.add_entry(file.clone(), Uuid::now_v7(), meta(&file, EntryKind::File))
					.unwrap();
			}
		}
		let nodes = arena.get_stats().total_entries;
		tracing::info!("built {nodes} nodes in {:?}", built.elapsed());

		let out = tempfile::tempdir().unwrap();
		let snapshot = out.path().join("bench.snapshot");
		let source_id = Uuid::now_v7();
		let mut churn = 0usize;

		// One simulated hour of 30 s flush ticks. `trickle` touches one file
		// before each tick, as a cache directory under a home folder does.
		let mut run = |label: &str, trickle: bool, paced: bool| {
			arena.save_snapshot(&snapshot, source_id, &root).unwrap();
			arena.clear_dirty();
			let mut last = (Duration::ZERO, std::fs::metadata(&snapshot).unwrap().len());
			let (mut writes, mut bytes, mut busy) = (0u64, 0u64, Duration::ZERO);
			let mut now = Duration::ZERO;
			while now < HOUR {
				now += TICK;
				if trickle {
					let file = root.join(format!("dir-0000/churn-{churn}.tmp"));
					churn += 1;
					arena
						.add_entry(file.clone(), Uuid::now_v7(), meta(&file, EntryKind::File))
						.unwrap();
					arena.remove_entry(&file);
				}
				if !arena.is_dirty() || (paced && now - last.0 < snapshot_flush_gap(last.1)) {
					continue;
				}
				let started = Instant::now();
				arena.save_snapshot(&snapshot, source_id, &root).unwrap();
				busy += started.elapsed();
				arena.clear_dirty();
				let size = std::fs::metadata(&snapshot).unwrap().len();
				last = (now, size);
				writes += 1;
				bytes += size;
			}
			tracing::info!(
				"{label}: {writes} writes/h, {:.1} MB/h, {:.1} s of save time/h (snapshot {:.1} MB)",
				bytes as f64 / 1e6,
				busy.as_secs_f64(),
				last.1 as f64 / 1e6
			);
			bytes
		};
		let before_churn = run("fixed 30 s, trickle", true, false);
		let after_churn = run("paced, trickle", true, true);
		let before_idle = run("fixed 30 s, idle", false, false);
		let after_idle = run("paced, idle", false, true);

		assert!(
			after_churn < 1_000_000_000,
			"paced trickle stays under 1 GB/h"
		);
		assert!(
			after_churn <= SNAPSHOT_BYTES_PER_HOUR,
			"paced trickle stays within the hourly budget"
		);
		assert!(after_churn * 5 < before_churn, "pacing cuts trickle writes");
		assert_eq!(
			(before_idle, after_idle),
			(0, 0),
			"an idle arena writes nothing"
		);
	}

	/// L1 of the locked volumes plan: a drive detection cannot see is away,
	/// whatever its row says and whatever is left at its mount point.
	///
	/// The monitor only ever wrote `is_online` for drives it still saw, so a
	/// drive that vanished while the daemon was down read online forever, and
	/// an unmounted drive leaves its mount point behind as an empty directory
	/// that `Path::exists` is happy with. Attaching against live detection
	/// corrects the row, keeps the map readable, and refuses the watch; the
	/// drive returning attaches it again without a restart.
	#[tokio::test]
	async fn a_volume_detection_cannot_see_comes_up_detached_whatever_its_row_says() {
		use crate::infra::db::entities::volume;
		use crate::ops::indexing::state::EntryKind;
		use crate::ops::indexing::EntryMetadata;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();
		let photo = root.join("photo.jpg");

		let anchor = tracked_volume(&library, &root).await;
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache
				.register_source(&root, Some(anchor.clone()))
				.await
				.unwrap();
			let index = cache.create_for_indexing(root.clone());
			index
				.write()
				.await
				.add_entry(
					photo.clone(),
					Uuid::now_v7(),
					EntryMetadata {
						kind: EntryKind::File,
						path: photo.clone(),
						size: 42,
						modified: None,
						accessed: None,
						created: None,
						inode: None,
						permissions: None,
						uid: None,
						gid: None,
						link_target: None,
						is_hidden: false,
					},
				)
				.unwrap();
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.expect("save snapshot");
		}

		// The drive is unmounted: its directory is still there, and empty,
		// and its row still says online. Detection returns nothing.
		assert!(root.exists());
		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library_with(LIBRARY, library.clone(), None, LiveVolumes::Detected(&[]))
			.await
			.expect("attach");

		let source = &cache.sources()[0];
		assert!(!source.attached, "an empty mount point is not the drive");
		assert_eq!(source.root, root, "the record keeps the root it had");
		assert_eq!(cache.volume_mounted(anchor.uuid), Some(false));
		assert!(cache.is_detached(&root));
		assert!(
			!cache.register_for_watching(root.clone()),
			"no watch is armed on the directory left behind"
		);
		assert!(cache.ensure_restored(&photo).await, "the map restores");
		assert!(cache.is_detached(&photo), "and stays read-only");
		assert!(cache
			.get_for_search(&photo)
			.expect("restored index")
			.read()
			.await
			.get_entry_uuid(&photo)
			.is_some());

		let row = volume::Entity::find()
			.filter(volume::Column::Uuid.eq(anchor.uuid))
			.one(library.conn())
			.await
			.unwrap()
			.expect("volume row");
		assert!(!row.is_online, "the stale flag is corrected in place");

		// The drive returns at the same mount point. The map restored while
		// it was away, so the return is what announces the root for watching.
		let mut announced = cache.subscribe_restored_roots();
		let returned = cache
			.volume_state_changed(anchor.uuid, &root, VolumeState::Mounted)
			.await;
		assert_eq!(returned.len(), 1, "the source came back");
		assert!(cache.sources()[0].attached);
		assert_eq!(cache.sources()[0].volume_state, Some(VolumeState::Mounted));
		assert!(!cache.is_detached(&photo));
		assert_eq!(
			announced.try_recv().ok(),
			Some(RootAnnouncement::Available(root.clone()))
		);
		assert!(cache.register_for_watching(root.clone()));

		// And is locked under the running daemon: the watch goes with it.
		cache
			.volume_state_changed(anchor.uuid, &root, VolumeState::Locked)
			.await;
		assert!(!cache.sources()[0].attached);
		assert_eq!(cache.sources()[0].volume_state, Some(VolumeState::Locked));
		assert!(cache.is_detached(&photo));
		assert!(!cache.is_watched(&root));
		assert_eq!(
			announced.try_recv().ok(),
			Some(RootAnnouncement::Unavailable(root.clone()))
		);
	}

	/// A mapped drive with no source over it is still reachable while it is
	/// away: its map serves read-only from the drive's partition rather than
	/// falling through to scratch, and nothing may be dispatched at it.
	#[tokio::test]
	async fn a_mapped_drive_that_is_away_keeps_its_partition() {
		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();
		let anchor = tracked_volume(&library, &root).await;

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library_with(LIBRARY, library.clone(), None, LiveVolumes::Detected(&[]))
			.await
			.expect("attach");

		let slot = cache.resolve(&root.join("photo.jpg"));
		assert_eq!(slot.id(), Some(VolumeKey::Id(anchor.uuid).id()));
		assert!(slot.is_detached());
		assert!(cache.dispatch_refusal(&root).is_some());

		// A drive detection found at a directory that is not a mount point
		// is refused whatever its state says; a directory a test stands in
		// for a drive is not held to that.
		let other = tempfile::tempdir().unwrap();
		cache.track_detected_volume(&Volume::new(
			Uuid::nil(),
			VolumeFingerprint("other".into()),
			"other".into(),
			other.path().to_path_buf(),
		));
		assert!(cache.dispatch_refusal(other.path()).is_some());
		let fixture = tempfile::tempdir().unwrap();
		cache.track_volume(Uuid::now_v7(), fixture.path().to_path_buf());
		assert!(cache.dispatch_refusal(fixture.path()).is_none());
	}

	/// A cloud volume's root is a service prefix, not a directory: detection
	/// never lists it, nothing exists at it, and it is never away for that.
	#[tokio::test]
	async fn a_cloud_root_is_never_refused_for_not_being_mounted() {
		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let bucket = PathBuf::from("s3://bucket");
		let anchor = tracked_volume(&library, &bucket).await;

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library_with(LIBRARY, library.clone(), None, LiveVolumes::Detected(&[]))
			.await
			.expect("attach");
		assert_eq!(cache.volume_mounted(anchor.uuid), Some(true));
		assert!(!cache.resolve(&bucket.join("photos")).is_detached());
		assert!(cache.dispatch_refusal(&bucket).is_none());

		let mut detected = Volume::new(
			Uuid::nil(),
			VolumeFingerprint("bucket".into()),
			"bucket".into(),
			bucket.clone(),
		);
		detected.id = anchor.uuid;
		cache.track_detected_volume(&detected);
		assert!(cache.dispatch_refusal(&bucket).is_none());
	}

	/// With detection off there is nothing live to consult, and the row's
	/// flag is what there is.
	#[tokio::test]
	async fn without_detection_the_stored_flag_decides_attachment() {
		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();

		let anchor = tracked_volume(&library, &root).await;
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache.register_source(&root, Some(anchor)).await.unwrap();
		}

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library_with(LIBRARY, library.clone(), None, LiveVolumes::Unavailable)
			.await
			.expect("attach");
		assert!(cache.sources()[0].attached);
	}

	/// A daemon with two libraries serves both. Each library's registry is
	/// its own, so the second to attach adds to the index instead of
	/// replacing what the first adopted, whichever order `read_dir` hands
	/// them to the library manager on a given machine.
	#[tokio::test]
	async fn two_libraries_each_list_their_own_sources_in_either_load_order() {
		let first_dir = tempfile::tempdir().unwrap();
		let second_dir = tempfile::tempdir().unwrap();
		let first_library = test_library(first_dir.path()).await;
		let second_library = test_library(second_dir.path()).await;
		let first_id = Uuid::from_u128(0xa);
		let second_id = Uuid::from_u128(0xb);
		let first_root = tempfile::tempdir().unwrap();
		let second_root = tempfile::tempdir().unwrap();

		let cache_dir = tempfile::tempdir().unwrap();
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			let anchor = tracked_volume(&first_library, first_root.path()).await;
			cache
				.attach_library(first_id, first_library.clone())
				.await
				.expect("attach");
			cache
				.register_source_in(Some(first_id), first_root.path(), Some(anchor))
				.await
				.unwrap();
			let anchor = tracked_volume(&second_library, second_root.path()).await;
			cache
				.attach_library(second_id, second_library.clone())
				.await
				.expect("attach");
			cache
				.register_source_in(Some(second_id), second_root.path(), Some(anchor))
				.await
				.unwrap();
		}

		let roots = |cache: &VolumeIndex, library: Uuid| -> Vec<PathBuf> {
			cache
				.sources_of(library)
				.into_iter()
				.map(|source| source.root)
				.collect()
		};

		for order in [[first_id, second_id], [second_id, first_id]] {
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			for library in order {
				let db = if library == first_id {
					&first_library
				} else {
					&second_library
				};
				cache
					.attach_library(library, db.clone())
					.await
					.expect("attach");
			}

			assert_eq!(
				roots(&cache, first_id),
				vec![first_root.path().to_path_buf()],
				"load order {order:?}"
			);
			assert_eq!(
				roots(&cache, second_id),
				vec![second_root.path().to_path_buf()],
				"load order {order:?}"
			);
			assert_eq!(cache.sources().len(), 2, "load order {order:?}");
			assert!(cache.sources().iter().all(|source| source.attached));
			assert_eq!(
				cache.library_for(&first_root.path().join("a/b.txt")),
				Some(first_id),
				"load order {order:?}"
			);
			assert_eq!(
				cache.library_for(&second_root.path().join("c.txt")),
				Some(second_id),
				"load order {order:?}"
			);
			assert_eq!(
				cache.source_id_for(second_root.path()),
				cache.sources_of(second_id).first().map(|source| source.id)
			);

			// Closing one library takes only its sources away.
			cache.detach_library(first_id);
			assert!(roots(&cache, first_id).is_empty());
			assert_eq!(
				roots(&cache, second_id),
				vec![second_root.path().to_path_buf()]
			);
			assert!(cache.source_id_for(second_root.path()).is_some());
			assert!(cache.source_id_for(first_root.path()).is_none());
			assert_ne!(cache.resolve(second_root.path()).volume, VolumeKey::Scratch);
		}
	}

	#[tokio::test]
	async fn test_snapshot_roundtrip_and_detached_restore() {
		use crate::ops::indexing::state::EntryKind;
		use crate::ops::indexing::EntryMetadata;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();

		let file_meta = |path: &Path| EntryMetadata {
			kind: EntryKind::File,
			path: path.to_path_buf(),
			size: 42,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};

		// Session one: register the drive, index some entries, snapshot.
		let saved_uuid;
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache
				.register_source(&root, Some(tracked_volume(&library, &root).await))
				.await
				.unwrap();

			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				let file_path = root.join("photo.jpg");
				let (_, uuid) = index
					.add_entry(
						file_path,
						uuid::Uuid::now_v7(),
						file_meta(&root.join("photo.jpg")),
					)
					.unwrap();
				saved_uuid = uuid;
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.expect("save snapshot");
		}

		// The drive is "unplugged": its root no longer exists.
		let unplugged_root = root.clone();
		drop(drive_dir);
		assert!(!unplugged_root.exists());

		// Session two: fresh cache, same registry dir. The source is known,
		// restores from its snapshot, and serves read-only as detached.
		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library.clone())
			.await
			.expect("attach");
		assert_eq!(cache.sources().len(), 1);

		let child = unplugged_root.join("photo.jpg");
		assert!(
			!cache.arena_answers(&unplugged_root),
			"before the restore, the arena cannot answer and reads route to the store"
		);
		assert!(cache.ensure_restored(&child).await);
		assert!(cache.is_detached(&child));
		assert!(
			cache.arena_answers(&unplugged_root),
			"a restored partition answers, so an empty result from it is final"
		);

		let index = cache
			.get_for_search(&child)
			.expect("restored index should cover the drive");
		let index = index.read().await;
		assert_eq!(index.get_entry_uuid(&child), Some(saved_uuid));
	}

	#[tokio::test]
	async fn test_session_can_overwrite_its_own_snapshot() {
		use crate::ops::indexing::state::EntryKind;
		use crate::ops::indexing::EntryMetadata;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();

		let meta = |path: &Path| EntryMetadata {
			kind: EntryKind::File,
			path: path.to_path_buf(),
			size: 1,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};

		// One session, no pre-existing snapshot: a shallow browse saves a few
		// entries, then a full scan of the same source saves many more. The
		// second save must replace the first — the existing file is this
		// session's own artifact, not a prior session's index.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache
				.register_source(&root, Some(tracked_volume(&library, &root).await))
				.await
				.unwrap();

			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				let p = root.join("shallow.txt");
				index
					.add_entry(p.clone(), Uuid::now_v7(), meta(&p))
					.unwrap();
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.unwrap();

			{
				let mut index = index.write().await;
				for name in ["a.txt", "b.txt", "c.txt"] {
					let p = root.join(name);
					index
						.add_entry(p.clone(), Uuid::now_v7(), meta(&p))
						.unwrap();
				}
			}
			cache.save_snapshot(&root).await.unwrap();
		}

		// A fresh session restores everything the scan found.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			assert!(cache.ensure_restored(&root.join("a.txt")).await);
			let index = cache.resolve_index(&root);
			let index = index.read().await;
			for name in ["shallow.txt", "a.txt", "b.txt", "c.txt"] {
				assert!(
					index.get_entry_uuid(&root.join(name)).is_some(),
					"{name} missing from overwritten snapshot"
				);
			}
		}
	}

	#[tokio::test]
	async fn test_unrestored_session_cannot_clobber_snapshot() {
		use crate::ops::indexing::state::EntryKind;
		use crate::ops::indexing::EntryMetadata;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();

		let meta = |path: &Path| EntryMetadata {
			kind: EntryKind::File,
			path: path.to_path_buf(),
			size: 1,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};

		// Session one: a full index of three entries, snapshotted.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache
				.register_source(&root, Some(tracked_volume(&library, &root).await))
				.await
				.unwrap();
			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				for name in ["a.txt", "b.txt", "c.txt"] {
					let p = root.join(name);
					index
						.add_entry(p.clone(), Uuid::now_v7(), meta(&p))
						.unwrap();
				}
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.unwrap();
		}

		// Session two writes one entry and saves. The restore gate runs inside
		// save_snapshot, seeding the partition first, so the save merges the
		// snapshot's three entries with the new one instead of replacing them.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				let p = root.join("d.txt");
				index
					.add_entry(p.clone(), Uuid::now_v7(), meta(&p))
					.unwrap();
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.unwrap();
		}

		// Session three: the snapshot holds the union, not the last writer.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			assert!(cache.ensure_restored(&root.join("a.txt")).await);
			let index = cache.resolve_index(&root);
			let index = index.read().await;
			for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
				assert!(
					index.get_entry_uuid(&root.join(name)).is_some(),
					"{name} missing from merged snapshot"
				);
			}
		}
	}

	/// A rename changes no counts. The snapshot has to notice anyway, and the
	/// drive that comes back at a familiar mount point has to stay itself.
	#[tokio::test]
	async fn test_rename_persists_and_foreign_drive_keeps_its_distance() {
		use crate::ops::indexing::state::EntryKind;
		use crate::ops::indexing::EntryMetadata;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();

		let meta = |path: &Path| EntryMetadata {
			kind: EntryKind::File,
			path: path.to_path_buf(),
			size: 3,
			modified: None,
			accessed: None,
			created: None,
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: false,
		};

		let before = root.join("before.txt");
		let after = root.join("after.txt");
		let source_id;
		let renamed_uuid;

		// Session one: index one file, snapshot it.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			source_id = cache
				.register_source(&root, Some(tracked_volume(&library, &root).await))
				.await
				.unwrap();
			let index = cache.create_for_indexing(root.clone());
			{
				let mut index = index.write().await;
				index
					.add_entry(before.clone(), Uuid::now_v7(), meta(&before))
					.unwrap();
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.unwrap();
		}

		// Session two: rename it. The entry count is identical either side, so
		// only a real change signal gets this to disk.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			cache.ensure_restored(&root).await;
			let index = cache.resolve_index(&root);
			{
				let mut index = index.write().await;
				let uuid = index.get_entry_uuid(&before).expect("restored entry");
				renamed_uuid = uuid;
				index.remove_entry(&before);
				index.add_entry(after.clone(), uuid, meta(&after)).unwrap();
			}
			cache.mark_indexing_complete(&root);
			cache.save_snapshot(&root).await.unwrap();
		}

		// Session three: the rename survived, under the same identity.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			assert!(cache.ensure_restored(&after).await);
			let index = cache.resolve_index(&root);
			let mut index = index.write().await;
			assert!(index.get_entry(&before).is_none(), "old name persisted");
			assert_eq!(index.get_entry_uuid(&after), Some(renamed_uuid));
		}

		// A different drive mounted where that one lives is a different source,
		// so it can never be served the first drive's snapshot.
		{
			let cache =
				VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			let other = cache
				.register_source(&root, Some(tracked_volume(&library, &root).await))
				.await
				.unwrap();
			assert_ne!(other, source_id);

			let statuses = cache.sources();
			let original = statuses.iter().find(|s| s.id == source_id).unwrap();
			let replacement = statuses.iter().find(|s| s.id == other).unwrap();
			assert_ne!(
				original.volume_uuid, replacement.volume_uuid,
				"the displaced drive kept its own identity"
			);
		}
	}
	/// Add to Library placement: an on-source store resolves beneath the
	/// root under `.spacedrive/sources/<id>`, opens there, and is reported
	/// there, while an in-library store stays under the data directory. The
	/// placement travels in the registration, so a fresh session resolves
	/// the same directory from the row.
	#[tokio::test]
	async fn placement_resolves_the_store_directory() {
		use crate::ops::indexing::sources::{SourceConfig, StorePlacement};

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();
		let anchor = tracked_volume(&library, &root).await;

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library.clone())
			.await
			.expect("attach");
		let id = cache
			.register_source(&root, Some(anchor.clone()))
			.await
			.unwrap();
		assert_eq!(
			cache.store_dir(id),
			Some(cache_dir.path().join(id.simple().to_string())),
			"the default placement is the data directory"
		);

		cache
			.set_source_config(
				id,
				SourceConfig {
					placement: StorePlacement::OnSource,
					..SourceConfig::default()
				},
			)
			.await
			.unwrap();
		let expected = root
			.join(".spacedrive")
			.join("sources")
			.join(id.simple().to_string());
		assert_eq!(cache.store_dir(id), Some(expected.clone()));

		let store = cache.store_for(&root.join("a.txt")).await.expect("store");
		assert_eq!(store.id(), id);
		assert!(
			expected.join("data.db").exists(),
			"the store was created beneath the source root"
		);
		assert!(
			!cache_dir.path().join(id.simple().to_string()).exists(),
			"nothing was created in the library for an on-source store"
		);
		let status = cache
			.sources()
			.into_iter()
			.find(|status| status.id == id)
			.unwrap();
		assert_eq!(status.directory, Some(expected.clone()));

		// A restarted daemon resolves the same directory from the row.
		drop(store);
		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library)
			.await
			.expect("attach");
		assert_eq!(cache.store_dir(id), Some(expected));
		assert!(
			cache.read_store(id).await.is_some(),
			"the on-source store reads back from where placement put it"
		);
	}

	/// Removing a source retires its handles and leaves its catalog on
	/// disk; adding the same scope again finds the catalog through its
	/// descriptor and registers under the identity the store carries, so
	/// the records and assertions it holds are the new registration's.
	#[tokio::test]
	async fn a_removed_source_is_readopted_from_its_descriptor() {
		use crate::ops::indexing::sources::StorePlacement;

		let cache_dir = tempfile::tempdir().unwrap();
		let library = test_library(cache_dir.path()).await;
		let library_id = Uuid::now_v7();
		let drive_dir = tempfile::tempdir().unwrap();
		let root = drive_dir.path().to_path_buf();
		let anchor = tracked_volume(&library, &root).await;

		let cache =
			VolumeIndex::with_sources_dir(Some(cache_dir.path().to_path_buf())).expect("cache");
		cache
			.attach_library(LIBRARY, library.clone())
			.await
			.expect("attach");
		let id = cache
			.register_source(&root, Some(anchor.clone()))
			.await
			.unwrap();
		cache.write_descriptor(id, library_id).await.unwrap();
		let store = cache.store_for(&root).await.expect("store");
		let dir = cache.store_dir(id).unwrap();
		assert!(dir.join("source.json").exists());
		drop(store);

		let (record, forgotten) = cache.forget_source(id).await.expect("registered");
		assert_eq!(record.id, id);
		assert_eq!(forgotten, Some(dir.clone()));
		assert!(dir.join("data.db").exists(), "removal keeps the catalog");
		assert!(cache.source_root(id).is_none(), "the registration is gone");
		assert!(cache.store_for(&root).await.is_none());

		// The same scope, the same library: the store's identity is adopted.
		let found = cache
			.portable_identity(&root, Some(&anchor), StorePlacement::InLibrary, library_id)
			.await;
		assert_eq!(found, Some((id, StorePlacement::InLibrary)));
		let (again, existed) = cache
			.register_source_with(
				Some(LIBRARY),
				&root,
				Some(anchor.clone()),
				found.map(|(id, _)| id),
			)
			.await
			.unwrap();
		assert_eq!(again, id);
		assert!(!existed);

		// Another library, another drive, or another placement: not adopted.
		assert!(cache
			.portable_identity(
				&root,
				Some(&anchor),
				StorePlacement::InLibrary,
				Uuid::now_v7()
			)
			.await
			.is_none());
		let other = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: root.clone(),
		};
		assert!(cache
			.portable_identity(&root, Some(&other), StorePlacement::InLibrary, library_id)
			.await
			.is_none());
		// An add asking for the other placement still finds the catalog that
		// exists, and learns where it is.
		assert_eq!(
			cache
				.portable_identity(&root, Some(&anchor), StorePlacement::OnSource, library_id)
				.await,
			Some((id, StorePlacement::InLibrary))
		);
	}

	/// SD-180: the handoff of what scratch browsed to a drive's first
	/// partition, the walks it orphans, and what it costs others while it
	/// runs.
	mod scratch_handoff {
		use super::*;
		use crate::ops::indexing::metadata::EntryMetadata;
		use crate::ops::indexing::state::EntryKind;

		fn entry(path: &Path) -> EntryMetadata {
			EntryMetadata {
				kind: EntryKind::File,
				path: path.to_path_buf(),
				size: 1,
				modified: None,
				accessed: None,
				created: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
				is_hidden: false,
			}
		}

		/// A completed browse walk of `dir`, as `directory_listing` runs it.
		async fn browse(cache: &VolumeIndex, dir: &Path, names: &[&str]) {
			let index = cache.create_for_indexing(dir.to_path_buf());
			cache.clear_for_reindex(dir).await;
			{
				let mut index = index.write().await;
				for name in names {
					let path = dir.join(name);
					index
						.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
						.expect("add");
				}
			}
			cache.mark_indexing_complete(dir);
		}

		async fn browse_all(cache: &VolumeIndex, dir: &Path, count: usize) {
			let names: Vec<String> = (0..count).map(|i| format!("file-{i}")).collect();
			let refs: Vec<&str> = names.iter().map(String::as_str).collect();
			browse(cache, dir, &refs).await;
		}

		/// A listing of `dir` as `directory_listing` reaches it.
		async fn listed(cache: &VolumeIndex, dir: &Path) -> Option<usize> {
			let index = cache.get_for_search(dir)?;
			let index = index.read().await;
			index.list_directory(dir).map(|children| children.len())
		}

		/// What `IndexerJob::run` does when a walk into `arena` ends.
		fn finish_walk(cache: &VolumeIndex, dir: &Path, arena: &Arc<TokioRwLock<Arena>>) {
			cache.mark_walk_complete(dir, Some(arena));
		}

		async fn add_files(arena: &Arc<TokioRwLock<Arena>>, dir: &Path, names: &[&str]) {
			let mut index = arena.write().await;
			for name in names {
				let path = dir.join(name);
				index
					.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
					.expect("add");
			}
		}

		async fn scratch_count(cache: &VolumeIndex, dir: &Path) -> usize {
			cache
				.scratch
				.index()
				.read()
				.await
				.count_entries_under_path(dir)
		}

		/// A drive with a walk into scratch still running at `walking` when
		/// its first source is registered, and a second walk of the same
		/// folder dispatched into the new partition afterwards.
		async fn two_walks_of_one_root() -> (
			tempfile::TempDir,
			tempfile::TempDir,
			VolumeIndex,
			PathBuf,
			Arc<TokioRwLock<Arena>>,
			Arc<TokioRwLock<Arena>>,
		) {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let walking = drive.path().join("walking");
			let sibling = drive.path().join("sibling");
			std::fs::create_dir_all(&walking).unwrap();
			std::fs::create_dir_all(&sibling).unwrap();
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");

			let old = cache.create_for_indexing(walking.clone());
			add_files(&old, &walking, &["old-1"]).await;

			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");

			let new = cache.create_for_indexing(walking.clone());
			assert!(
				!Arc::ptr_eq(&old, &new),
				"the second walk is the partition's"
			);
			add_files(&new, &walking, &["new-1", "new-2", "new-3"]).await;
			assert!(cache.is_indexing(&walking));
			(data, drive, cache, walking, old, new)
		}

		/// B1, the orphaned walk ending first: it must not clear the flag of
		/// the walk of the same folder still running in the partition, nor
		/// mark the folder walked there.
		#[tokio::test]
		async fn an_orphaned_walk_ending_first_leaves_the_new_walk_alone() {
			let (_data, _drive, cache, walking, old, new) = two_walks_of_one_root().await;

			finish_walk(&cache, &walking, &old);
			assert!(
				cache.is_indexing(&walking),
				"the partition's walk of the folder is still running"
			);
			assert!(!cache.is_indexed(&walking));

			finish_walk(&cache, &walking, &new);
			assert!(cache.is_indexed(&walking));
			assert!(!cache.is_indexing(&walking));
			assert_eq!(listed(&cache, &walking).await, Some(3));

			cache.handoffs_settled().await;
			assert_eq!(
				scratch_count(&cache, &walking).await,
				0,
				"the orphaned walk's output is dropped from scratch"
			);
		}

		/// B1, the new walk ending first: it marks the folder walked in the
		/// partition, and the orphaned walk ending later changes nothing
		/// there. What the orphan wrote after the new walk ended is dropped
		/// from scratch too.
		#[tokio::test]
		async fn a_new_walk_ending_first_is_not_taken_for_the_orphan() {
			let (_data, _drive, cache, walking, old, new) = two_walks_of_one_root().await;

			finish_walk(&cache, &walking, &new);
			assert!(cache.is_indexed(&walking), "the partition's walk landed");
			assert_eq!(listed(&cache, &walking).await, Some(3));

			add_files(&old, &walking, &["old-2", "old-3"]).await;
			finish_walk(&cache, &walking, &old);
			assert!(cache.is_indexed(&walking));
			assert!(!cache.is_indexing(&walking));
			assert_eq!(listed(&cache, &walking).await, Some(3));

			cache.handoffs_settled().await;
			assert_eq!(
				scratch_count(&cache, &walking).await,
				0,
				"everything the orphaned walk wrote is dropped from scratch"
			);
		}

		/// B1, the orphaned walk failing: its failure is not recorded as an
		/// unfinished tree of the partition, which would hold its snapshot.
		#[tokio::test]
		async fn an_orphaned_walk_failing_leaves_the_partition_alone() {
			let (_data, _drive, cache, walking, old, new) = two_walks_of_one_root().await;

			cache.mark_walk_failed_in(&walking, Some(&old));
			let slot = cache.resolve(&walking);
			assert!(!slot.incomplete_trees.read().contains(&walking));
			assert!(cache.is_indexing(&walking));

			finish_walk(&cache, &walking, &new);
			assert!(cache.is_indexed(&walking));
			cache.handoffs_settled().await;
			assert_eq!(scratch_count(&cache, &walking).await, 0);
		}

		/// B2: a scratch writer holding the arena while the first source is
		/// registered delays the handoff; it never drops it. The folder
		/// browsed before is still adopted, the walk in flight still ends
		/// without claiming the partition, and nothing of the drive is left
		/// behind in scratch.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_busy_scratch_delays_the_handoff_without_losing_it() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let browsed = drive.path().join("browsed");
			let walking = drive.path().join("walking");
			let sibling = drive.path().join("sibling");
			for dir in [&browsed, &walking, &sibling] {
				std::fs::create_dir_all(dir).unwrap();
			}
			let cache = Arc::new(
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
			);
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			browse_all(&cache, &browsed, 50).await;
			let walk = cache.create_for_indexing(walking.clone());
			add_files(&walk, &walking, &["first"]).await;
			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());
			let volume = VolumeKey::Id(anchor.uuid);

			// A scratch writer holds the arena across the registration.
			let writer = cache.scratch.index().write_owned().await;
			let register = {
				let (cache, sibling) = (cache.clone(), sibling.clone());
				tokio::spawn(async move { cache.register_source(&sibling, Some(anchor)).await })
			};
			while !cache.slots.read().contains_key(&volume) {
				tokio::task::yield_now().await;
			}
			drop(writer);
			register.await.expect("task").expect("register");

			assert_eq!(listed(&cache, &browsed).await, Some(50));
			assert!(cache.is_indexed(&browsed));
			let slot = cache.resolve(&browsed);
			assert_ne!(slot.volume, VolumeKey::Scratch);
			assert_eq!(
				slot.index().read().await.stats.files,
				50,
				"the walk's counts come with the folder"
			);

			add_files(&walk, &walking, &["second"]).await;
			finish_walk(&cache, &walking, &walk);
			assert!(
				!cache.is_indexed(&walking),
				"the partition holds none of what that walk wrote"
			);

			cache.handoffs_settled().await;
			assert!(
				!cache
					.scratch
					.indexed_paths
					.read()
					.iter()
					.any(|path| path.starts_with(drive.path())),
				"no walked root of the drive is left in scratch"
			);
			// Only the drive root's own placeholder, an ancestor every browse
			// under it creates, may stay.
			assert!(
				cache
					.scratch
					.index()
					.read()
					.await
					.entries_beneath(drive.path())
					.is_empty(),
				"nothing of the drive is left behind in scratch"
			);
			assert_eq!(scratch_count(&cache, &browsed).await, 0);
			assert_eq!(scratch_count(&cache, &walking).await, 0);
		}

		/// B3: a scratch folder that contains a deeper tracked drive gives
		/// the shallower partition nothing of that drive, and dropping its
		/// scratch copy keeps the deeper drive's entries for its own
		/// partition. This is `/Volumes/*` under the data volume.
		#[tokio::test]
		async fn a_containing_root_leaves_a_deeper_drive_its_own() {
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let outer = tempfile::tempdir().unwrap();
			let mounts = outer.path().join("Volumes");
			let x = mounts.join("X");
			let sibling = outer.path().join("sibling");
			for dir in [&x, &sibling] {
				std::fs::create_dir_all(dir).unwrap();
			}
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			browse(&cache, &mounts, &["a", "b"]).await;
			browse_all(&cache, &x, 7).await;

			let inner_drive = Uuid::now_v7();
			cache.track_volume(inner_drive, x.clone());
			let anchor = tracked_volume(&library, outer.path()).await;
			cache.track_volume(anchor.uuid, outer.path().to_path_buf());
			cache
				.register_source(&sibling, Some(anchor))
				.await
				.expect("register");
			cache.handoffs_settled().await;

			let outer_slot = cache.resolve(&mounts);
			assert_ne!(outer_slot.volume, VolumeKey::Scratch);
			assert!(cache.is_indexed(&mounts));
			{
				let index = outer_slot.index();
				let index = index.read().await;
				assert_eq!(
					index
						.list_directory(&x)
						.map_or(0, |children| children.len()),
					0,
					"the outer partition holds nothing of the deeper drive"
				);
			}

			cache.resolve(&x);
			cache.handoffs_settled().await;
			assert_eq!(cache.resolve(&x).volume, VolumeKey::Id(inner_drive));
			assert_eq!(
				listed(&cache, &x).await,
				Some(7),
				"the deeper drive's entries were kept for its own partition"
			);
			assert!(cache.is_indexed(&x));
		}

		/// B4: while the copy is partway (held between two of its pieces by
		/// a hook, not by timing), the registration has not answered, no
		/// lock a listing needs is held, and listings on the same drive and
		/// on another untracked drive, and a scratch write, all go through.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn the_handoff_holds_no_lock_between_its_pieces() {
			const COUNT: usize = 20_000;
			let data = tempfile::tempdir().unwrap();
			let library = test_library(data.path()).await;
			let drive = tempfile::tempdir().unwrap();
			let elsewhere = tempfile::tempdir().unwrap();
			let big = drive.path().join("big");
			let sibling = drive.path().join("sibling");
			let other = elsewhere.path().join("other");
			let written = elsewhere.path().join("written");
			for dir in [&big, &sibling, &other, &written] {
				std::fs::create_dir_all(dir).unwrap();
			}
			let cache = Arc::new(
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
			);
			cache
				.attach_library(LIBRARY, library.clone())
				.await
				.expect("attach");
			browse_all(&cache, &big, COUNT).await;
			browse_all(&cache, &other, 9).await;
			let anchor = tracked_volume(&library, drive.path()).await;
			cache.track_volume(anchor.uuid, drive.path().to_path_buf());

			use super::super::adopt::held;
			held::hold(drive.path());
			let register = {
				let (cache, sibling) = (cache.clone(), sibling.clone());
				tokio::spawn(async move { cache.register_source(&sibling, Some(anchor)).await })
			};
			// A failsafe so a broken hook fails the test instead of hanging it.
			tokio::time::timeout(Duration::from_secs(120), held::reached(drive.path()))
				.await
				.expect("the copy reached its hold");

			let scratch_writable = cache.scratch.index().try_write().is_ok();
			let creating_free = cache.creating.try_lock().is_some();
			let pending = !register.is_finished();
			let mut served = None;
			if scratch_writable && creating_free {
				let limit = Duration::from_secs(30);
				let same = tokio::time::timeout(limit, listed(&cache, &big)).await;
				let elsewhere = tokio::time::timeout(limit, listed(&cache, &other)).await;
				let write = tokio::time::timeout(limit, browse_all(&cache, &written, 3)).await;
				served = Some((same.ok().flatten(), elsewhere.ok().flatten(), write.is_ok()));
			}
			held::release(drive.path());
			register.await.expect("task").expect("register");

			assert!(scratch_writable, "no scratch lock is held between pieces");
			assert!(creating_free, "resolving a path never waits on the copy");
			assert!(pending, "the registration answers once the folder moved");
			assert_eq!(served, Some((Some(COUNT), Some(9), true)));

			cache.handoffs_settled().await;
			assert_ne!(cache.resolve(&big).volume, VolumeKey::Scratch);
			assert_eq!(listed(&cache, &big).await, Some(COUNT));
			assert_eq!(listed(&cache, &written).await, Some(3));
		}

		/// A drive whose copy of `parent/big` out of scratch is held after its
		/// first piece, with the registration that started it still waiting.
		struct HeldCopy {
			_data: tempfile::TempDir,
			drive: tempfile::TempDir,
			cache: Arc<VolumeIndex>,
			parent: PathBuf,
			big: PathBuf,
			/// The arena of a walk of `parent` that was writing into scratch
			/// when the partition was created, when the test asked for one.
			orphan: Option<Arc<TokioRwLock<Arena>>>,
			register: tokio::task::JoinHandle<()>,
		}

		impl HeldCopy {
			async fn start(count: usize, parent_walking: bool) -> Self {
				use super::super::adopt::held;
				let data = tempfile::tempdir().unwrap();
				let library = test_library(data.path()).await;
				let drive = tempfile::tempdir().unwrap();
				let parent = drive.path().join("parent");
				let big = parent.join("big");
				let sibling = drive.path().join("sibling");
				for dir in [&big, &sibling] {
					std::fs::create_dir_all(dir).unwrap();
				}
				let cache = Arc::new(
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
				);
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				browse_all(&cache, &big, count).await;
				let orphan = if parent_walking {
					let arena = cache.create_for_indexing(parent.clone());
					add_files(&arena, &parent, &["loose"]).await;
					Some(arena)
				} else {
					None
				};
				let anchor = tracked_volume(&library, drive.path()).await;
				cache.track_volume(anchor.uuid, drive.path().to_path_buf());

				held::hold(drive.path());
				let register = {
					let cache = cache.clone();
					tokio::spawn(async move {
						cache
							.register_source(&sibling, Some(anchor))
							.await
							.expect("register");
					})
				};
				// A failsafe so a broken hook fails the test instead of hanging it.
				tokio::time::timeout(Duration::from_secs(120), held::reached(drive.path()))
					.await
					.expect("the copy reached its hold");
				assert_eq!(cache.resolve(&big).volume, VolumeKey::Scratch);
				assert_ne!(cache.resolve(&parent).volume, VolumeKey::Scratch);
				Self {
					_data: data,
					drive,
					cache,
					parent,
					big,
					orphan,
					register,
				}
			}

			/// List `parent` as `directory_listing` does when nothing covers
			/// it: clear what is stale, then walk it one level.
			async fn list_parent(&self) {
				let arena = self.cache.create_for_indexing(self.parent.clone());
				self.cache.clear_for_reindex(&self.parent).await;
				{
					let mut index = arena.write().await;
					let mut dir = entry(&self.big);
					dir.kind = EntryKind::Directory;
					index
						.add_entry(self.big.clone(), Uuid::now_v7(), dir)
						.expect("add");
				}
				add_files(&arena, &self.parent, &["loose"]).await;
				finish_walk(&self.cache, &self.parent, &arena);
			}

			async fn release(&mut self) {
				super::super::adopt::held::release(self.drive.path());
				(&mut self.register).await.expect("register task");
			}
		}

		/// B5: a parent listed while a folder in it is being copied leaves the
		/// copy whole, whether the folder is mid-copy or fully read.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn listing_the_parent_during_the_copy_keeps_every_entry() {
			for count in [20_000, 10] {
				let mut held = HeldCopy::start(count, false).await;
				held.list_parent().await;
				assert_eq!(listed(&held.cache, &held.big).await, Some(count));
				held.release().await;

				assert_ne!(held.cache.resolve(&held.big).volume, VolumeKey::Scratch);
				assert_eq!(listed(&held.cache, &held.big).await, Some(count));
				assert!(held.cache.is_indexed(&held.big));
				assert_eq!(listed(&held.cache, &held.parent).await, Some(2));

				held.cache.handoffs_settled().await;
				assert_eq!(listed(&held.cache, &held.big).await, Some(count));
			}
		}

		/// B5, any other writer: entries removed from the partition under the
		/// copy are noticed before it lands, and the folder is copied again.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_copy_that_lost_entries_is_not_published_short() {
			for count in [20_000, 10] {
				let mut held = HeldCopy::start(count, false).await;
				let slot = held.cache.resolve(&held.parent);
				let removed = slot
					.index()
					.write()
					.await
					.remove_directory_tree(&held.parent);
				assert!(removed > 0);
				held.release().await;

				assert_ne!(held.cache.resolve(&held.big).volume, VolumeKey::Scratch);
				assert_eq!(listed(&held.cache, &held.big).await, Some(count));
				assert!(held.cache.is_indexed(&held.big));
			}
		}

		/// A copy given up after its parent was listed takes back what it
		/// copied, not the folder's own row in the parent's listing.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn giving_up_a_copy_keeps_the_folder_in_its_parents_listing() {
			let mut held = HeldCopy::start(20_000, false).await;
			held.list_parent().await;
			// A walk of the folder into scratch is what makes the copy give up.
			held.cache.create_for_indexing(held.big.clone());
			held.release().await;

			assert_eq!(listed(&held.cache, &held.parent).await, Some(2));
			assert!(!held.cache.is_indexed(&held.big), "it is walked afresh");
			let slot = held.cache.resolve(&held.big);
			assert_ne!(slot.volume, VolumeKey::Scratch);
			assert_eq!(slot.index().read().await.child_count(&held.big), Some(0));
		}

		/// A snapshot asked for during the copy is written once the copy has
		/// landed, never with the folder partway.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_snapshot_saved_during_the_copy_holds_the_whole_folder() {
			const COUNT: usize = 20_000;
			let mut held = HeldCopy::start(COUNT, false).await;
			held.list_parent().await;
			let slot = held.cache.resolve(&held.parent);
			let save = {
				let (cache, parent) = (held.cache.clone(), held.parent.clone());
				tokio::spawn(async move { cache.save_snapshot(&parent).await })
			};
			held.release().await;
			save.await.expect("task").expect("save");
			let saved = slot.last_saved_entries.load(Ordering::Acquire);
			assert_ne!(saved, u64::MAX, "the snapshot was written");
			assert!(saved >= COUNT as u64, "saved {saved} entries");
		}

		/// B6: a walk of the parent that was writing into scratch when the
		/// partition was created ends during the copy. What it wrote is
		/// dropped; the folder scratch still serves is not.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn an_orphaned_parent_walk_ending_mid_copy_keeps_the_folder_served() {
			const COUNT: usize = 20_000;
			let mut held = HeldCopy::start(COUNT, true).await;
			let orphan = held.orphan.take().expect("a walk of the parent");
			finish_walk(&held.cache, &held.parent, &orphan);
			// The held copy is the one still pending once the orphan's discard
			// has run.
			let mut pending = held.cache.adoptions.subscribe();
			tokio::time::timeout(
				Duration::from_secs(120),
				pending.wait_for(|pending| *pending <= 1),
			)
			.await
			.expect("the orphan's discard ran")
			.expect("counter");
			assert!(
				!orphan.read().await.has_entry(&held.parent.join("loose")),
				"the orphaned walk's own output is dropped"
			);
			assert_eq!(held.cache.resolve(&held.big).volume, VolumeKey::Scratch);
			assert_eq!(listed(&held.cache, &held.big).await, Some(COUNT));
			assert!(held.cache.is_indexed(&held.big));

			held.release().await;
			assert_ne!(held.cache.resolve(&held.big).volume, VolumeKey::Scratch);
			assert_eq!(listed(&held.cache, &held.big).await, Some(COUNT));
			assert!(held.cache.is_indexed(&held.big));

			held.cache.handoffs_settled().await;
			assert_eq!(listed(&held.cache, &held.big).await, Some(COUNT));
			assert_eq!(scratch_count(&held.cache, &held.big).await, 0);
		}

		/// Files in `deep/` of the drive [`SnapshotDrive`] sets up.
		const DEEP: usize = 5_000;

		/// A drive with a saved snapshot: ten loose files, `deep/` with
		/// [`DEEP`] files and `sub/` with three.
		struct SnapshotDrive {
			data: tempfile::TempDir,
			drive: tempfile::TempDir,
			uuid: Uuid,
		}

		impl SnapshotDrive {
			async fn new() -> Self {
				let this = Self {
					data: tempfile::tempdir().unwrap(),
					drive: tempfile::tempdir().unwrap(),
					uuid: Uuid::now_v7(),
				};
				std::fs::create_dir(this.deep()).unwrap();
				std::fs::create_dir(this.sub()).unwrap();
				let cache = this.session();
				cache.track_volume(this.uuid, this.root().to_path_buf());
				let arena = cache.create_for_indexing(this.root().to_path_buf());
				this.list_root_into(&arena).await;
				let names: Vec<String> = (0..DEEP).map(|i| format!("file-{i}")).collect();
				let names: Vec<&str> = names.iter().map(String::as_str).collect();
				add_files(&arena, &this.deep(), &names).await;
				add_files(&arena, &this.sub(), &["a", "b", "c"]).await;
				finish_walk(&cache, this.root(), &arena);
				cache.save_snapshot(this.root()).await.expect("save");
				this
			}

			fn root(&self) -> &Path {
				self.drive.path()
			}

			fn deep(&self) -> PathBuf {
				self.root().join("deep")
			}

			fn sub(&self) -> PathBuf {
				self.root().join("sub")
			}

			/// A new session over the same data directory, tracking nothing.
			fn session(&self) -> Arc<VolumeIndex> {
				Arc::new(
					VolumeIndex::with_sources_dir(Some(self.data.path().to_path_buf()))
						.expect("cache"),
				)
			}

			/// What a one-level walk of the root finds.
			async fn list_root_into(&self, arena: &Arc<TokioRwLock<Arena>>) {
				let names: Vec<String> = (0..10).map(|i| format!("loose-{i}")).collect();
				let names: Vec<&str> = names.iter().map(String::as_str).collect();
				add_files(arena, self.root(), &names).await;
				let mut index = arena.write().await;
				for dir in [self.deep(), self.sub()] {
					let mut dir = entry(&dir);
					dir.kind = EntryKind::Directory;
					index
						.add_entry(dir.path.clone(), Uuid::now_v7(), dir)
						.expect("add");
				}
			}

			/// A session that browsed the root into scratch, then tracked the
			/// drive and restored its snapshot with the copy held.
			async fn restored_mid_copy(&self) -> (Arc<VolumeIndex>, Arc<Partition>) {
				use super::super::adopt::held;
				let cache = self.session();
				let arena = cache.create_for_indexing(self.root().to_path_buf());
				self.list_root_into(&arena).await;
				finish_walk(&cache, self.root(), &arena);
				assert_eq!(cache.resolve(self.root()).volume, VolumeKey::Scratch);

				held::hold(self.root());
				cache.track_volume(self.uuid, self.root().to_path_buf());
				assert_eq!(cache.resolve(self.root()).volume, VolumeKey::Scratch);
				// A failsafe so a broken hook fails the test instead of hanging it.
				tokio::time::timeout(Duration::from_secs(120), held::reached(self.root()))
					.await
					.expect("the copy reached its hold");
				assert!(cache.ensure_restored(self.root()).await);
				assert!(cache.restored_from_snapshot(self.root()));
				let slot = cache.slots.read()[&VolumeKey::Id(self.uuid)].clone();
				(cache, slot)
			}

			async fn release(&self, slot: &Partition) {
				super::super::adopt::held::release(self.root());
				tokio::time::timeout(Duration::from_secs(120), slot.handed_over())
					.await
					.expect("the handoff ended");
			}

			/// What the root, `deep/` and `sub/` list.
			async fn counts(&self, cache: &VolumeIndex) -> [Option<usize>; 3] {
				[
					listed(cache, self.root()).await,
					listed(cache, &self.deep()).await,
					listed(cache, &self.sub()).await,
				]
			}

			/// Save the drive and list it from a new session.
			async fn counts_next_session(&self, cache: &VolumeIndex) -> [Option<usize>; 3] {
				cache.save_snapshot(self.root()).await.expect("save");
				let next = self.session();
				next.track_volume(self.uuid, self.root().to_path_buf());
				assert!(next.ensure_restored(self.root()).await);
				assert!(next.is_indexed(self.root()));
				self.counts(&next).await
			}
		}

		/// B7: a drive whose root was browsed is mapped, with the cache calls
		/// `map_volume` makes. The walk belongs to the drive's partition, so
		/// what it found is listed, and listed again in the next session.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn mapping_a_drive_whose_root_was_browsed_keeps_the_walk() {
			use super::super::adopt::held;
			const COUNT: usize = 5_000;
			let data = tempfile::tempdir().unwrap();
			let drive = tempfile::tempdir().unwrap();
			let root = drive.path().to_path_buf();
			let deep = root.join("deep");
			std::fs::create_dir(&deep).unwrap();
			let session = || {
				Arc::new(
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
				)
			};
			let uuid = Uuid::now_v7();
			let cache = session();
			browse_all(&cache, &root, 10).await;

			held::hold(&root);
			cache.track_volume(uuid, root.clone());
			let prepare = {
				let (cache, root) = (cache.clone(), root.clone());
				tokio::spawn(async move { cache.prepare_walk(&root).await })
			};
			tokio::time::timeout(Duration::from_secs(120), held::reached(&root))
				.await
				.expect("the copy reached its hold");
			// Held until the walk has its arena or is seen waiting for one.
			while !prepare.is_finished() && cache.handoff_waiters(&root) == 0 {
				tokio::task::yield_now().await;
			}
			held::release(&root);
			let arena = prepare.await.expect("task").arena();
			let names: Vec<String> = (0..COUNT).map(|i| format!("file-{i}")).collect();
			let names: Vec<&str> = names.iter().map(String::as_str).collect();
			add_files(&arena, &deep, &names).await;
			finish_walk(&cache, &root, &arena);
			cache.save_snapshot(&root).await.expect("save");
			cache.handoffs_settled().await;

			let next = session();
			next.track_volume(uuid, root.clone());
			next.ensure_restored(&root).await;
			assert_eq!(
				[
					listed(&cache, &root).await,
					listed(&cache, &deep).await,
					listed(&next, &root).await,
					listed(&next, &deep).await,
				],
				[Some(11), Some(COUNT), Some(11), Some(COUNT)],
				"root and deep, in this session and the next"
			);
			assert!(cache.is_indexed(&root));
			assert!(next.is_indexed(&root));
		}

		/// B8: a file added to the folder during the copy has the copy made
		/// again, which takes nothing the snapshot restored.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_file_added_during_the_copy_keeps_the_restored_snapshot() {
			let drive = SnapshotDrive::new().await;
			let (cache, slot) = drive.restored_mid_copy().await;
			add_files(&cache.scratch.index(), drive.root(), &["late"]).await;
			drive.release(&slot).await;

			let whole = [Some(13), Some(DEEP), Some(3)];
			assert_eq!(drive.counts(&cache).await, whole);
			assert!(cache.is_indexed(drive.root()));
			assert_eq!(drive.counts_next_session(&cache).await, whole);
		}

		/// B8: a folder inside the one being copied is opened during the copy.
		/// Its walk is into scratch, so it is left out, and the rest lands over
		/// what the snapshot restored.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_subfolder_opened_during_the_copy_keeps_the_restored_snapshot() {
			let drive = SnapshotDrive::new().await;
			let (cache, slot) = drive.restored_mid_copy().await;
			let walk = cache.create_for_indexing(drive.sub());
			cache.clear_for_reindex(&drive.sub()).await;
			add_files(&walk, &drive.sub(), &["a"]).await;
			drive.release(&slot).await;

			let whole = [Some(12), Some(DEEP), Some(3)];
			assert_eq!(drive.counts(&cache).await, whole);
			assert!(cache.is_indexed(drive.root()));
			finish_walk(&cache, &drive.sub(), &walk);
			assert_eq!(drive.counts(&cache).await, whole);
			assert_eq!(drive.counts_next_session(&cache).await, whole);
		}

		/// A copy given up over a restored snapshot takes back what it added
		/// and nothing else.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn giving_up_a_copy_takes_back_only_what_it_added() {
			let drive = SnapshotDrive::new().await;
			let cache = drive.session();
			let arena = cache.create_for_indexing(drive.root().to_path_buf());
			drive.list_root_into(&arena).await;
			add_files(&arena, &drive.root().join("new"), &["x", "y"]).await;
			finish_walk(&cache, drive.root(), &arena);

			use super::super::adopt::held;
			held::hold(drive.root());
			cache.track_volume(drive.uuid, drive.root().to_path_buf());
			cache.resolve(drive.root());
			tokio::time::timeout(Duration::from_secs(120), held::reached(drive.root()))
				.await
				.expect("the copy reached its hold");
			assert!(cache.ensure_restored(drive.root()).await);
			let slot = cache.slots.read()[&VolumeKey::Id(drive.uuid)].clone();
			assert!(slot
				.index()
				.read()
				.await
				.has_entry(&drive.root().join("new/x")));
			// A walk of the folder itself into scratch is what gives it up.
			cache.create_for_indexing(drive.root().to_path_buf());
			drive.release(&slot).await;

			assert_eq!(drive.counts(&cache).await, [Some(12), Some(DEEP), Some(3)]);
			let index = slot.index();
			let index = index.read().await;
			assert!(!index.has_entry(&drive.root().join("new")));
			assert_eq!(
				index.subtree_file_count(drive.root()),
				Some(DEEP as u32 + 13),
				"the totals went with what was taken back"
			);
		}

		/// A folder that changes under every copy made a piece at a time still
		/// lands whole, over what the snapshot restored.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_folder_that_keeps_changing_still_lands() {
			use super::super::adopt::held;
			let drive = SnapshotDrive::new().await;
			let (cache, slot) = drive.restored_mid_copy().await;
			let scratch = cache.scratch.index();
			add_files(&scratch, drive.root(), &["late-1"]).await;
			held::step(drive.root());
			tokio::time::timeout(Duration::from_secs(120), held::reached(drive.root()))
				.await
				.expect("the copy is made again");
			add_files(&scratch, drive.root(), &["late-2"]).await;
			drive.release(&slot).await;

			let whole = [Some(14), Some(DEEP), Some(3)];
			assert_eq!(drive.counts(&cache).await, whole);
			assert!(cache.is_indexed(drive.root()));
			assert_eq!(drive.counts_next_session(&cache).await, whole);
		}

		/// With no snapshot, a folder walked into scratch during the copy is
		/// not recorded as walked; the folder around it lands without it.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_subfolder_walked_during_the_copy_is_left_to_be_walked_afresh() {
			let mut held = HeldCopy::start(20_000, false).await;
			let sub = held.big.join("sub");
			let walk = held.cache.create_for_indexing(sub.clone());
			add_files(&walk, &sub, &["a"]).await;
			held.release().await;

			assert_eq!(listed(&held.cache, &held.big).await, Some(20_001));
			assert!(held.cache.is_indexed(&held.big));
			let slot = held.cache.resolve(&sub);
			assert_ne!(slot.volume, VolumeKey::Scratch);
			assert!(!held.cache.is_indexed(&sub));
			assert_eq!(slot.index().read().await.child_count(&sub), Some(0));

			finish_walk(&held.cache, &sub, &walk);
			held.cache.handoffs_settled().await;
			assert!(!held.cache.is_indexed(&sub));
			assert_eq!(scratch_count(&held.cache, &held.big).await, 0);
		}

		/// A handoff that panics lets go of everything that waits on it, and
		/// leaves nothing of a half-made copy to be served.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_handoff_that_panics_releases_the_drive() {
			let data = tempfile::tempdir().unwrap();
			let drive = tempfile::tempdir().unwrap();
			let root = drive.path().to_path_buf();
			let cache =
				VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
			browse_all(&cache, &root, 20_000).await;
			super::super::adopt::held::fail(&root);
			cache.track_volume(Uuid::now_v7(), root.clone());
			cache.resolve(&root);

			let limit = Duration::from_secs(60);
			tokio::time::timeout(limit, cache.save_snapshot(&root))
				.await
				.expect("a save does not wait forever")
				.expect("save");
			tokio::time::timeout(limit, cache.handoffs_settled())
				.await
				.expect("settled");
			assert!(cache.scratch.handing_over.read().is_empty());
			let slot = cache.resolve(&root);
			assert_ne!(slot.volume, VolumeKey::Scratch);
			assert!(slot.adopting.read().is_empty());
			assert!(!cache.is_indexed(&root), "it is walked afresh");
			assert_eq!(slot.index().read().await.child_count(&root).unwrap_or(0), 0);
		}

		/// Files in each source of the B9 tests.
		const STORED: usize = 200;

		/// Every file under `root` in the partition of drive `volume`, with
		/// the id it carries there.
		async fn file_ids(
			cache: &VolumeIndex,
			volume: Uuid,
			root: &Path,
		) -> BTreeMap<PathBuf, Option<Uuid>> {
			let slot = cache.slots.read()[&VolumeKey::Id(volume)].clone();
			let index = slot.index();
			let index = index.read().await;
			index
				.entries_beneath(root)
				.into_iter()
				.filter(|path| {
					index
						.get_entry_ref(path)
						.is_some_and(|entry| entry.kind == EntryKind::File)
				})
				.map(|path| {
					let uuid = index.get_entry_uuid(&path);
					(path, uuid)
				})
				.collect()
		}

		/// How many of `stored`'s files carry their store's id, and how many
		/// files `held` has that the store does not know.
		fn kept(
			held: &BTreeMap<PathBuf, Option<Uuid>>,
			stored: &BTreeMap<PathBuf, Option<Uuid>>,
		) -> (usize, usize) {
			(
				stored
					.iter()
					.filter(|(path, uuid)| held.get(*path) == Some(*uuid))
					.count(),
				held.keys()
					.filter(|path| !stored.contains_key(*path))
					.count(),
			)
		}

		/// Write [`STORED`] files under the source at `root` to its store,
		/// and record its counts the way a finished walk does. Answers the
		/// store's id of each file.
		async fn stored_source(
			cache: &VolumeIndex,
			root: &Path,
		) -> BTreeMap<PathBuf, Option<Uuid>> {
			let store = cache.store_for(root).await.expect("store");
			assert_eq!(store.root(), root);
			let mut ids = BTreeMap::new();
			for i in 0..STORED {
				let path = root.join(format!("file-{i}"));
				let uuid = store.identify_one(&entry(&path), None).await;
				ids.insert(path, Some(uuid.expect("identified")));
			}
			store.flush().await.expect("flush");
			let arena = cache.create_for_indexing(root.to_path_buf());
			add_files(&arena, root, &["walked"]).await;
			finish_walk(cache, root, &arena);
			cache.save_snapshot(root).await.expect("save");
			ids
		}

		/// Browse `dir`, where the walk also finds a file no store knows.
		async fn browse_stored(cache: &VolumeIndex, dir: &Path) {
			let mut names: Vec<String> = (0..STORED).map(|i| format!("file-{i}")).collect();
			names.push("unstored".to_string());
			let names: Vec<&str> = names.iter().map(String::as_str).collect();
			browse(cache, dir, &names).await;
		}

		/// Wait until the handoffs and the store fills of a drive are over.
		async fn refilled(cache: &VolumeIndex, volume: Uuid) {
			let slot = cache.slots.read()[&VolumeKey::Id(volume)].clone();
			tokio::time::timeout(Duration::from_secs(120), async {
				cache.handoffs_settled().await;
				while !slot.filling_from_store.read().is_empty() {
					tokio::task::yield_now().await;
				}
			})
			.await
			.expect("the handoff and the fill ended");
		}

		/// A library with an outer source, and one nested two folders down
		/// when `nested`, both with records in their stores and a drive
		/// snapshot that cannot be read.
		struct StoredDrive {
			data: tempfile::TempDir,
			_drive: tempfile::TempDir,
			library: Arc<Database>,
			volume: Uuid,
			outer: PathBuf,
			inner: PathBuf,
			outer_id: Uuid,
			inner_id: Option<Uuid>,
			outer_files: BTreeMap<PathBuf, Option<Uuid>>,
			inner_files: BTreeMap<PathBuf, Option<Uuid>>,
			/// The outer store's id of the inner source's own folder.
			inner_folder: Option<Uuid>,
		}

		impl StoredDrive {
			async fn new(nested: bool) -> Self {
				let data = tempfile::tempdir().unwrap();
				let library = test_library(data.path()).await;
				let drive = tempfile::tempdir().unwrap();
				let outer = drive.path().join("outer");
				let inner = outer.join("deep").join("inner");
				std::fs::create_dir_all(&inner).unwrap();
				let cache =
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache");
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				let anchor = tracked_volume(&library, drive.path()).await;
				let volume = anchor.uuid;
				let outer_id = cache
					.register_source(&outer, Some(anchor.clone()))
					.await
					.expect("outer");
				let (mut inner_id, mut inner_folder) = (None, None);
				let mut inner_files = BTreeMap::new();
				if nested {
					// The outer source was kept first, so its store has rows
					// for what the inner one keeps now.
					let store = cache.store_for(&outer).await.expect("store");
					for dir in [outer.join("deep"), inner.clone()] {
						let mut dir = entry(&dir);
						dir.kind = EntryKind::Directory;
						inner_folder = store.identify_one(&dir, None).await;
					}
					store
						.identify_one(&entry(&inner.join("file-0")), None)
						.await
						.expect("identified");
					store.flush().await.expect("flush");
					inner_id = Some(
						cache
							.register_source(&inner, Some(anchor))
							.await
							.expect("inner"),
					);
					inner_files = stored_source(&cache, &inner).await;
				}
				let outer_files = stored_source(&cache, &outer).await;
				let snapshot = cache.snapshot_path_for(&outer).expect("snapshot path");
				assert!(snapshot.exists());
				std::fs::write(&snapshot, b"this is not a snapshot").unwrap();
				Self {
					data,
					_drive: drive,
					library,
					volume,
					outer,
					inner,
					outer_id,
					inner_id,
					outer_files,
					inner_files,
					inner_folder,
				}
			}

			/// A session that browsed both folders before the library opened,
			/// with the copy out of scratch held after its first piece.
			async fn browsed_then_attached(&self) -> Arc<VolumeIndex> {
				use super::super::adopt::held;
				let cache = Arc::new(
					VolumeIndex::with_sources_dir(Some(self.data.path().to_path_buf()))
						.expect("cache"),
				);
				browse_stored(&cache, &self.outer).await;
				if self.inner_id.is_some() {
					browse_stored(&cache, &self.inner).await;
				}
				held::hold(self._drive.path());
				cache
					.attach_library(LIBRARY, self.library.clone())
					.await
					.expect("attach");
				tokio::time::timeout(Duration::from_secs(120), held::reached(self._drive.path()))
					.await
					.expect("the copy reached its hold");
				cache
			}

			fn release(&self) {
				super::super::adopt::held::release(self._drive.path());
			}

			/// [`kept`] for the outer source without the inner one, and for
			/// the inner one.
			async fn kept(&self, cache: &VolumeIndex) -> [(usize, usize); 2] {
				let mut outer = file_ids(cache, self.volume, &self.outer).await;
				let inner = file_ids(cache, self.volume, &self.inner).await;
				outer.retain(|path, _| !path.starts_with(&self.inner));
				[
					kept(&outer, &self.outer_files),
					kept(&inner, &self.inner_files),
				]
			}
		}

		/// B9: a source moved onto a folder that was browsed, on a drive with
		/// no partition yet, keeps its store's ids there, in this session and
		/// out of the snapshot in the next.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn relocating_onto_a_browsed_folder_keeps_the_stores_ids() {
			use super::super::adopt::held;
			let stored = StoredDrive::new(false).await;
			let destination = tempfile::tempdir().unwrap();
			let moved = destination.path().join("moved");
			std::fs::create_dir(&moved).unwrap();
			let session = || {
				Arc::new(
					VolumeIndex::with_sources_dir(Some(stored.data.path().to_path_buf()))
						.expect("cache"),
				)
			};
			let cache = session();
			cache
				.attach_library(LIBRARY, stored.library.clone())
				.await
				.expect("attach");
			browse_stored(&cache, &moved).await;
			assert_eq!(cache.resolve(&moved).volume, VolumeKey::Scratch);
			let anchor = tracked_volume(&stored.library, destination.path()).await;
			let volume = anchor.uuid;

			held::hold(destination.path());
			let relocate = {
				let (cache, moved, id) = (cache.clone(), moved.clone(), stored.outer_id);
				tokio::spawn(async move { cache.relocate_source(id, &moved, Some(anchor)).await })
			};
			tokio::time::timeout(Duration::from_secs(120), held::reached(destination.path()))
				.await
				.expect("the copy reached its hold");
			// Held until the move is done or something waits for the copy.
			while !relocate.is_finished() && cache.handoff_waiters(&moved) == 0 {
				tokio::task::yield_now().await;
			}
			held::release(destination.path());
			relocate.await.expect("task").expect("relocate");
			refilled(&cache, volume).await;

			let expected: BTreeMap<PathBuf, Option<Uuid>> = stored
				.outer_files
				.iter()
				.map(|(path, uuid)| (moved.join(path.file_name().unwrap()), *uuid))
				.collect();
			let now = kept(&file_ids(&cache, volume, &moved).await, &expected);
			cache.save_snapshot(&moved).await.expect("save");
			let next = session();
			next.attach_library(LIBRARY, stored.library.clone())
				.await
				.expect("attach");
			assert!(next.ensure_restored(&moved).await);
			assert!(next.restored_from_snapshot(&moved));
			let later = kept(&file_ids(&next, volume, &moved).await, &expected);
			assert_eq!(
				[now, later],
				[(STORED, 0); 2],
				"(files with the store's id, files the store lacks), now and next session"
			);
			assert!(cache.is_indexed(&moved));
		}

		/// B9, on a drive whose partition exists and is mid-handoff when the
		/// source moves: the store fills the partition, never scratch.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn relocating_during_a_handoff_fills_the_partition() {
			use super::super::adopt::held;
			let stored = StoredDrive::new(false).await;
			let destination = tempfile::tempdir().unwrap();
			let moved = destination.path().join("moved");
			std::fs::create_dir(&moved).unwrap();
			let cache = Arc::new(
				VolumeIndex::with_sources_dir(Some(stored.data.path().to_path_buf()))
					.expect("cache"),
			);
			cache
				.attach_library(LIBRARY, stored.library.clone())
				.await
				.expect("attach");
			browse_stored(&cache, &moved).await;
			let anchor = tracked_volume(&stored.library, destination.path()).await;
			let volume = anchor.uuid;
			held::hold(destination.path());
			cache.track_volume(volume, destination.path().to_path_buf());
			cache.resolve(&moved);
			tokio::time::timeout(Duration::from_secs(120), held::reached(destination.path()))
				.await
				.expect("the copy reached its hold");
			let relocate = {
				let (cache, moved, id) = (cache.clone(), moved.clone(), stored.outer_id);
				tokio::spawn(async move { cache.relocate_source(id, &moved, Some(anchor)).await })
			};
			while !relocate.is_finished() && cache.handoff_waiters(&moved) == 0 {
				tokio::task::yield_now().await;
			}
			held::release(destination.path());
			relocate.await.expect("task").expect("relocate");
			refilled(&cache, volume).await;
			let expected: BTreeMap<PathBuf, Option<Uuid>> = stored
				.outer_files
				.iter()
				.map(|(path, uuid)| (moved.join(path.file_name().unwrap()), *uuid))
				.collect();
			assert_eq!(
				kept(&file_ids(&cache, volume, &moved).await, &expected),
				(STORED, 0)
			);
		}

		/// B9: a library opened over folders already browsed, with a drive
		/// snapshot that cannot be read, rebuilds each source from its store
		/// with the store's ids, one nested in another included.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_rebuild_over_browsed_folders_keeps_the_stores_ids() {
			for nested in [false, true] {
				let stored = StoredDrive::new(nested).await;
				let cache = stored.browsed_then_attached().await;
				assert!(cache.ensure_restored(&stored.outer).await);
				stored.release();
				refilled(&cache, stored.volume).await;
				let inner = if nested { STORED } else { 0 };
				assert_eq!(
					stored.kept(&cache).await,
					[(STORED, 0), (inner, 0)],
					"outer and inner, nested: {nested}"
				);
				assert!(cache.is_indexed(&stored.outer));
			}
		}

		/// B9: `rebuild_from_store`, which a backup restore uses, asked while
		/// the folder is being handed over. The outer source is rebuilt after
		/// the inner one was filled, and takes nothing from it.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn rebuilding_an_outer_source_keeps_the_filled_inner_one() {
			for inner_first in [true, false] {
				let stored = StoredDrive::new(true).await;
				let cache = stored.browsed_then_attached().await;
				let inner_id = stored.inner_id.expect("nested");
				let order = if inner_first {
					[inner_id, stored.outer_id]
				} else {
					[stored.outer_id, inner_id]
				};
				let rebuild = {
					let cache = cache.clone();
					tokio::spawn(async move {
						for id in order {
							cache.rebuild_from_store(id).await.expect("rebuilt");
						}
					})
				};
				while !rebuild.is_finished() && cache.handoff_waiters(&stored.outer) == 0 {
					tokio::task::yield_now().await;
				}
				stored.release();
				rebuild.await.expect("task");
				refilled(&cache, stored.volume).await;
				assert_eq!(
					stored.kept(&cache).await,
					[(STORED, 0), (STORED, 0)],
					"outer and inner, inner first: {inner_first}"
				);
				assert!(cache.is_indexed(&stored.outer) && cache.is_indexed(&stored.inner));
				let index = cache.resolve_index(&stored.inner);
				assert_eq!(
					index.read().await.get_entry_uuid(&stored.inner),
					stored.inner_folder,
					"the inner source's folder is a record of the outer one"
				);
			}
		}

		/// B9: a walk that waited for the same handoff as a refill starts
		/// after the refill cleared the copy, so what it finds stays.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		async fn a_walk_waiting_on_the_handoff_outlives_the_refills_clear() {
			let stored = StoredDrive::new(false).await;
			let cache = stored.browsed_then_attached().await;
			assert!(cache.ensure_restored(&stored.outer).await);
			let mut walk = Box::pin(async {
				let arena = cache.prepare_walk(&stored.outer).await.arena();
				add_files(&arena, &stored.outer, &["added"]).await;
			});
			assert!(
				futures::poll!(&mut walk).is_pending(),
				"the walk waits for the handoff"
			);
			stored.release();
			walk.await;
			refilled(&cache, stored.volume).await;
			assert_eq!(
				stored.kept(&cache).await[0],
				(STORED, 1),
				"the store's files, and the one the walk added"
			);
		}

		/// B9: a source emptied for its fill is not served out of a walked
		/// folder around it, where it would list as short or empty.
		#[tokio::test]
		async fn a_source_being_filled_is_not_served_by_a_walked_parent() {
			let drive = tempfile::tempdir().unwrap();
			let source = drive.path().join("source");
			std::fs::create_dir(&source).unwrap();
			let cache = isolated_cache();
			cache.track_volume(Uuid::now_v7(), drive.path().to_path_buf());
			browse(&cache, drive.path(), &["loose"]).await;
			let slot = cache.resolve(&source);
			slot.filling_from_store.write().insert(source.clone());
			assert!(cache.get_for_search(&source).is_none());
			assert!(cache.get_for_search(drive.path()).is_some());
			slot.indexed_paths.write().insert(source.clone());
			assert!(cache.get_for_search(&source).is_some());
		}

		/// Release-build timings for the handoff: how long `track` (the first
		/// source's registration) takes at 200k and 1M browsed entries, and the
		/// longest a listing waited on its arena's lock meanwhile, on the same
		/// drive and on another untracked drive, with a scratch writer running.
		/// Not part of the suite: `cargo test --release -- --ignored
		/// handoff_timings --nocapture`.
		#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
		#[ignore]
		async fn handoff_timings() {
			for count in [200_000usize, 1_000_000] {
				let data = tempfile::tempdir().unwrap();
				let library = test_library(data.path()).await;
				let drive = tempfile::tempdir().unwrap();
				let elsewhere = tempfile::tempdir().unwrap();
				let big = drive.path().join("big");
				let sibling = drive.path().join("sibling");
				let other = elsewhere.path().join("other");
				let written = elsewhere.path().join("written");
				for dir in [&big, &sibling, &other, &written] {
					std::fs::create_dir_all(dir).unwrap();
				}
				let cache = Arc::new(
					VolumeIndex::with_sources_dir(Some(data.path().to_path_buf())).expect("cache"),
				);
				cache
					.attach_library(LIBRARY, library.clone())
					.await
					.expect("attach");
				browse_all(&cache, &big, count).await;
				browse_all(&cache, &other, 100).await;
				let anchor = tracked_volume(&library, drive.path()).await;
				cache.track_volume(anchor.uuid, drive.path().to_path_buf());

				let done = Arc::new(AtomicBool::new(false));
				let probe = |dir: PathBuf| {
					let (cache, done) = (cache.clone(), done.clone());
					tokio::spawn(async move {
						let mut worst = Duration::ZERO;
						let mut reads = 0u64;
						while !done.load(Ordering::Acquire) {
							let started = Instant::now();
							let index = cache.get_for_search(&dir).expect("covered");
							let children = index.read().await.child_count(&dir);
							worst = worst.max(started.elapsed());
							assert!(children.is_some());
							reads += 1;
							tokio::task::yield_now().await;
						}
						(worst, reads)
					})
				};
				let same = probe(big.clone());
				let other_drive = probe(other.clone());
				let writer = {
					let (cache, done, written) = (cache.clone(), done.clone(), written.clone());
					tokio::spawn(async move {
						let mut worst = Duration::ZERO;
						let mut round = 0usize;
						while !done.load(Ordering::Acquire) {
							let index = cache.resolve_index(&written);
							let started = Instant::now();
							let mut index = index.write().await;
							worst = worst.max(started.elapsed());
							let path = written.join(format!("w-{round}"));
							index
								.add_entry(path.clone(), Uuid::now_v7(), entry(&path))
								.expect("add");
							drop(index);
							round += 1;
							tokio::time::sleep(Duration::from_millis(1)).await;
						}
						worst
					})
				};
				tokio::time::sleep(Duration::from_millis(50)).await;

				let started = Instant::now();
				cache
					.register_source(&sibling, Some(anchor))
					.await
					.expect("register");
				let track = started.elapsed();
				cache.handoffs_settled().await;
				let settled = started.elapsed();
				done.store(true, Ordering::Release);
				let (same_worst, same_reads) = same.await.unwrap();
				let (other_worst, other_reads) = other_drive.await.unwrap();
				let writer_worst = writer.await.unwrap();
				assert_ne!(cache.resolve(&big).volume, VolumeKey::Scratch);
				assert_eq!(listed(&cache, &big).await, Some(count));
				println!(
					"TIMINGS count={count} track={track:?} settled(copy+grace+discard)={settled:?} \
					 same_drive_listing_max={same_worst:?} ({same_reads} reads) \
					 other_drive_listing_max={other_worst:?} ({other_reads} reads) \
					 scratch_writer_max={writer_worst:?}"
				);
			}
		}
	}
}

/// SD-182: what a binary from before negatives were stored makes of a
/// row this one writes, and what this one makes of the rows it wrote.
#[cfg(test)]
mod pre_epoch_times {
	use super::stored_time;
	use crate::ops::indexing::types::{pack_secs, pack_stored_millis, unpack_secs, PRE_EPOCH_SECS};

	/// `stored_time` as main had it at 937157f5 (#3540), verbatim.
	fn old_stored_time(ms: Option<i64>) -> Option<std::time::SystemTime> {
		let ms = u64::try_from(ms?).ok()?;
		let last = u64::from(u32::MAX);
		let since = if ms / 1_000 > last {
			std::time::Duration::from_secs(last)
		} else {
			std::time::Duration::from_millis(ms)
		};
		std::time::UNIX_EPOCH.checked_add(since)
	}

	/// `store_modified_secs` as main had it at 937157f5, verbatim.
	fn old_store_modified_secs(mtime_ms: Option<i64>) -> Option<i64> {
		let ms = u64::try_from(mtime_ms?).ok()?;
		match u32::try_from(ms / 1_000).unwrap_or(u32::MAX) {
			0 => None,
			secs => Some(i64::from(secs)),
		}
	}

	/// An old binary reads a negative row as undated on both paths and
	/// never panics: degraded, as it was before this change wrote the
	/// row. The 1–1999 ms rows the new writer stores read on the old one
	/// as they always did, and every other row reads the same on both.
	#[test]
	fn an_old_reader_reads_new_rows_degraded_never_panicking() {
		for ms in [i64::MIN, -86_400_000, -1_000, -1] {
			assert_eq!(old_stored_time(Some(ms)), None, "{ms}");
			assert_eq!(old_store_modified_secs(Some(ms)), None, "{ms}");
			assert_eq!(pack_secs(old_stored_time(Some(ms))), 0, "{ms}: undated");
		}
		for ms in [
			2_000,
			1_700_000_000_123,
			(u32::MAX as i64 + 1) * 1_000,
			i64::MAX,
		] {
			assert_eq!(
				pack_secs(old_stored_time(Some(ms))),
				pack_secs(stored_time(Some(ms))),
				"{ms}: same on both"
			);
			assert_eq!(
				old_store_modified_secs(Some(ms)),
				Some(i64::from(pack_stored_millis(Some(ms)))),
				"{ms}"
			);
		}
	}

	/// The new binary on legacy rows: 0 is no time (it cannot be told
	/// from a pre-1970 file the old writer flattened), a legacy 1000–1999
	/// ms row is dated and ranks after every pre-epoch row, and the
	/// rebuild packs every stored value as the listing ranks it.
	#[test]
	fn a_new_reader_reads_legacy_rows() {
		assert_eq!(stored_time(Some(0)), None);
		assert_eq!(pack_stored_millis(Some(0)), 0);
		for ms in [1, 999, 1_000, 1_500, 1_999] {
			let packed = pack_secs(stored_time(Some(ms)));
			assert_eq!(packed, pack_stored_millis(Some(ms)), "{ms}");
			assert!(packed > PRE_EPOCH_SECS, "{ms}");
			assert!(unpack_secs(packed).is_some(), "{ms}: dated");
		}
	}
}
