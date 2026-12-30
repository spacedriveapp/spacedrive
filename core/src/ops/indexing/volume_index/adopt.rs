//! How a drive's first partition takes over what scratch browsed on it.
//!
//! The partition is published at once, so whoever created it is never held
//! up by a copy. The folders it takes over keep resolving to scratch, which
//! answers them exactly as it did a moment before, while the copy is made a
//! piece at a time: each piece holds the scratch lock, then the partition's
//! lock, for a few thousand entries and lets go. The copy lands only when
//! scratch still holds every directory it read as it read it, and the
//! partition still holds everything that was copied; then the folder
//! switches to the partition. A copy that keeps being outrun is made once
//! more with both arenas locked. A copy that cannot land is taken back out of
//! the partition, which keeps everything it held on its own (a snapshot is
//! restored alongside the handoff), and a folder left empty by that is walked
//! afresh the next time someone opens it.
//! See [`super::VolumeIndex::hand_over_from_scratch`].

use super::{Partition, SCRATCH_GRACE};
use crate::ops::indexing::arena::{Prune, SubtreeRead, SubtreeStep};
use crate::ops::indexing::Arena;
use futures::FutureExt;
use std::{
	collections::HashSet,
	future::Future,
	panic::AssertUnwindSafe,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};
use tokio::sync::RwLock as TokioRwLock;

/// Entries read or written per acquisition of an arena's lock. At the
/// measured copy cost a piece holds a lock for a few milliseconds.
pub(super) const CHUNK: usize = 4_096;

/// How many times a copy is made a piece at a time before a folder that keeps
/// changing in scratch, or keeps losing entries in the partition, is copied in
/// one go with both arenas locked. See [`copy_at_once`].
const ATTEMPTS: usize = 2;

/// Counts adoptions and discards still running, so a caller can wait for
/// them. One is held for as long as its task lives.
pub(super) struct Pending(Arc<tokio::sync::watch::Sender<usize>>);

impl Pending {
	pub(super) fn new(count: &Arc<tokio::sync::watch::Sender<usize>>) -> Self {
		count.send_modify(|pending| *pending += 1);
		Self(count.clone())
	}
}

impl Drop for Pending {
	fn drop(&mut self) {
		self.0.send_modify(|pending| *pending -= 1);
	}
}

/// Run `work` on its own task, or here when there is no runtime to run it on.
pub(super) fn spawn(work: impl Future<Output = ()> + Send + 'static) {
	match tokio::runtime::Handle::try_current() {
		Ok(handle) => {
			handle.spawn(work);
		}
		Err(_) => futures::executor::block_on(work),
	}
}

/// Run `work` on an arena under its write lock, on a blocking thread when
/// there is a runtime. A piece is milliseconds of work, but one that grows
/// the arena's backing file flushes and remaps it, which takes far longer
/// and must not hold a runtime worker: every task queued on that worker,
/// listings of other drives included, would wait for it.
pub(super) async fn write_off_runtime<T: Send + 'static>(
	index: &Arc<TokioRwLock<Arena>>,
	work: impl FnOnce(&mut Arena) -> T + Send + 'static,
) -> T {
	if tokio::runtime::Handle::try_current().is_err() {
		return work(&mut *index.write().await);
	}
	let index = index.clone();
	tokio::task::spawn_blocking(move || work(&mut index.blocking_write()))
		.await
		.expect("arena write on a blocking thread")
}

/// What a new partition still has to take over from scratch, once it is
/// published.
pub(super) struct Handoff {
	pub(super) slot: Arc<Partition>,
	pub(super) scratch: Arc<Partition>,
	pub(super) volume_root: PathBuf,
	/// The outermost folders being taken over. Each resolves to scratch
	/// until its copy lands or is given up.
	pub(super) roots: Vec<PathBuf>,
	/// Where another drive begins below this one: a deeper tracked mount or
	/// the root of a longer partition. Nothing beneath one is this drive's.
	pub(super) boundaries: Vec<PathBuf>,
	pub(super) pending: Pending,
}

/// The boundaries that lie strictly under `root`.
pub(super) fn stops_under(boundaries: &[PathBuf], root: &Path) -> Vec<PathBuf> {
	boundaries
		.iter()
		.filter(|boundary| boundary.starts_with(root) && boundary.as_path() != root)
		.cloned()
		.collect()
}

/// Whether `path` is part of the folder at `root` on this drive.
fn within(path: &Path, root: &Path, stops: &[PathBuf]) -> bool {
	path.starts_with(root) && !stops.iter().any(|stop| path.starts_with(stop))
}

/// Copy the paths `take` accepts from one of scratch's path sets to the
/// partition's.
fn copy_paths(
	from: &parking_lot::RwLock<HashSet<PathBuf>>,
	to: &parking_lot::RwLock<HashSet<PathBuf>>,
	take: impl Fn(&Path) -> bool,
) {
	let taken: Vec<PathBuf> = from.read().iter().filter(|p| take(p)).cloned().collect();
	to.write().extend(taken);
}

/// Move the paths `take` accepts from one of scratch's path sets to the
/// partition's, adding before removing so neither side ever lacks them.
fn move_paths(
	from: &parking_lot::RwLock<HashSet<PathBuf>>,
	to: &parking_lot::RwLock<HashSet<PathBuf>>,
	take: impl Fn(&Path) -> bool,
) {
	let moved: Vec<PathBuf> = from.read().iter().filter(|p| take(p)).cloned().collect();
	if moved.is_empty() {
		return;
	}
	to.write().extend(moved.iter().cloned());
	let mut from = from.write();
	for path in &moved {
		from.remove(path);
	}
}

/// Hand the folder at `root` over to the partition: its walked roots, its
/// watch registrations and its unfinished trees move, then it stops
/// resolving to scratch. Run while both arenas are read-locked, so nothing
/// is written to either between the check that the copy is whole and the
/// switch. Folders in `walking` were left out of the copy, so nothing at or
/// under one is recorded as walked.
fn publish(
	scratch: &Partition,
	slot: &Partition,
	root: &Path,
	stops: &[PathBuf],
	walking: &[PathBuf],
) {
	let ours = |path: &Path| within(path, root, stops);
	let copied = |path: &Path| ours(path) && within(path, root, walking);
	slot.copied.write().insert(root.to_path_buf());
	copy_paths(&scratch.indexed_paths, &slot.indexed_paths, copied);
	move_paths(&scratch.watched_paths, &slot.watched_paths, ours);
	move_paths(&scratch.incomplete_trees, &slot.incomplete_trees, copied);
	// Scratch keeps its own record of the walked roots until the discard,
	// so a reader that resolved to scratch just before this still finds
	// the folder walked there; nothing resolves to scratch for them now.
	slot.adopting.write().retain(|adopting| adopting != root);
}

/// Remove `root` and everything beneath it from an arena, a piece at a
/// time, keeping what lies under `keep`.
async fn prune(index: &Arc<TokioRwLock<Arena>>, root: &Path, keep: Vec<PathBuf>) {
	let root = root.to_path_buf();
	let prune = write_off_runtime(index, move |arena| arena.begin_prune(&root, keep)).await;
	finish_prune(index, prune).await;
}

/// Empty the source folder at `root` in the partition before its store fills
/// it, keeping the folder's own entry and what lies under `keep`. The folder
/// stops counting as walked in the same step that cuts its contents out, so
/// no listing takes it for an empty one.
pub(super) async fn clear_source(slot: &Arc<Partition>, root: &Path, keep: Vec<PathBuf>) {
	let (cleared, root) = (slot.clone(), root.to_path_buf());
	let prune = write_off_runtime(&slot.index, move |arena| {
		let gone = |path: &PathBuf| within(path, &root, &keep);
		cleared.indexed_paths.write().retain(|path| !gone(path));
		cleared.incomplete_trees.write().retain(|path| !gone(path));
		arena.begin_prune_beneath(&root, keep.clone())
	})
	.await;
	finish_prune(&slot.index, prune).await;
}

async fn finish_prune(index: &Arc<TokioRwLock<Arena>>, mut prune: Prune) {
	loop {
		let (more, back) = write_off_runtime(index, move |arena| {
			let more = arena.prune_step(&mut prune, CHUNK);
			(more, prune)
		})
		.await;
		prune = back;
		// The storage a closing compaction replaced is dropped here, with
		// the lock already let go: at a million slots the drop is most of
		// what the compaction costs.
		if let Some(retired) = prune.take_retired() {
			retire(retired).await;
		}
		if !more {
			break;
		}
		tokio::task::yield_now().await;
	}
}

/// Drop node storage a compaction replaced, on a blocking thread when there
/// is a runtime, so neither a lock nor a runtime worker waits on it.
async fn retire(old: crate::ops::indexing::NodeArena) {
	if tokio::runtime::Handle::try_current().is_ok() {
		let _ = tokio::task::spawn_blocking(move || drop(old)).await;
	}
}

/// Drop what an orphaned walk of `root` wrote into scratch. A folder being
/// handed over, or still in its grace period, is still read from scratch, so
/// it stays; its own handoff drops it.
pub(super) async fn discard_orphan(scratch: &Partition, root: &Path, boundaries: &[PathBuf]) {
	let covered = scratch.handing_over.read().iter().any(|handed| {
		root.starts_with(handed) && within(root, handed, &stops_under(boundaries, handed))
	});
	if !covered {
		discard(scratch, root, boundaries).await;
	}
}

/// Drop the scratch copies of a handoff's folders once the grace period is
/// over.
///
/// The grace covers a listing that took the scratch arena just before the
/// folder switched and has not read it yet. One that is slower than that
/// reads the folder as missing, answers an empty page and dispatches a walk
/// of it into the partition, which lands the folder again: a stale handle
/// costs one rewalk, never a folder served as empty for good.
async fn discard_handed_over(handoff: &Handoff, grace: Duration) {
	let Handoff {
		scratch,
		roots,
		boundaries,
		..
	} = handoff;
	if tokio::runtime::Handle::try_current().is_ok() {
		tokio::time::sleep(grace).await;
	}
	// Before the walks in progress are read below: an orphaned walk clears
	// its flag before it reads this set, so one of the two drops its output.
	scratch
		.handing_over
		.write()
		.retain(|handed| !roots.contains(handed));
	for root in roots {
		discard(scratch, root, boundaries).await;
	}
}

/// Drop what scratch holds at `root`. What lies under a boundary, under a
/// folder another handoff still reads from scratch, or under a root scratch
/// still walks belongs to something else and stays.
async fn discard(scratch: &Partition, root: &Path, boundaries: &[PathBuf]) {
	let mut keep = stops_under(boundaries, root);
	keep.extend(
		scratch
			.handing_over
			.read()
			.iter()
			.filter(|handed| handed.starts_with(root))
			.cloned(),
	);
	scratch
		.indexed_paths
		.write()
		.retain(|path| !within(path, root, &keep));
	keep.extend(
		scratch
			.indexing_in_progress
			.read()
			.iter()
			.filter(|walking| walking.starts_with(root))
			.cloned(),
	);
	prune(&scratch.index, root, keep).await;
}

/// Lets go of everything that waits on a handoff when its task ends, however
/// it ends. A handoff that ran its course has let go of it all already.
struct Release<'a>(&'a Handoff);

impl Drop for Release<'_> {
	fn drop(&mut self) {
		let Handoff {
			slot,
			scratch,
			roots,
			..
		} = self.0;
		slot.adopting.write().retain(|root| !roots.contains(root));
		scratch
			.handing_over
			.write()
			.retain(|root| !roots.contains(root));
		slot.handed_over.send_replace(true);
	}
}

/// Take every folder of a handoff over, then drop the scratch copies.
pub(super) async fn adopt(handoff: Handoff) {
	let _release = Release(&handoff);
	if AssertUnwindSafe(take_over(&handoff))
		.catch_unwind()
		.await
		.is_err()
	{
		tracing::error!(
			volume = %handoff.volume_root.display(),
			"taking over what scratch held panicked; giving up the folders left"
		);
		for root in &handoff.roots {
			let left = handoff.slot.adopting.read().contains(root);
			if left {
				give_up(&handoff, root, &stops_under(&handoff.boundaries, root)).await;
			}
		}
	}
	write_off_runtime(&handoff.slot.index, Arena::end_adoption).await;
	handoff.slot.handed_over.send_replace(true);
	discard_handed_over(&handoff, SCRATCH_GRACE).await;
}

async fn take_over(handoff: &Handoff) {
	let mut landed = 0usize;
	for root in &handoff.roots {
		let stops = stops_under(&handoff.boundaries, root);
		if copy(handoff, root, &stops).await {
			landed += 1;
		} else {
			give_up(handoff, root, &stops).await;
		}
	}
	tracing::debug!(
		volume = %handoff.volume_root.display(),
		roots = handoff.roots.len(),
		landed,
		"new partition took over what scratch held under its drive"
	);
}

/// The walks still writing into scratch at or under `root`.
fn walks_under(scratch: &Partition, root: &Path) -> Vec<PathBuf> {
	scratch
		.indexing_in_progress
		.read()
		.iter()
		.filter(|walking| walking.starts_with(root))
		.cloned()
		.collect()
}

/// Copy the folder at `root` into the partition and hand it over, and say
/// whether that happened.
///
/// A folder inside it that is still being walked into scratch is taken as an
/// entry with nothing beneath it: the walk finishes into scratch, and the
/// folder is walked afresh when it is next opened. A walk of `root` itself
/// leaves nothing whole to copy.
async fn copy(handoff: &Handoff, root: &Path, stops: &[PathBuf]) -> bool {
	let Handoff { slot, scratch, .. } = handoff;
	for _ in 0..ATTEMPTS {
		let walking = walks_under(scratch, root);
		if walking.iter().any(|walk| walk == root) {
			return false;
		}
		let watched = root.to_path_buf();
		write_off_runtime(&slot.index, move |arena| arena.begin_adoption(&watched)).await;
		// Every directory the partition's copy was read from, and its stamp
		// then.
		let mut stamps: Vec<(PathBuf, u32)> = Vec::new();
		let mut read = SubtreeRead::new(root.to_path_buf(), [stops, &walking].concat());
		let read_whole = loop {
			let mut piece = Vec::with_capacity(CHUNK);
			let step = scratch
				.index
				.read()
				.await
				.read_subtree(&mut read, CHUNK, &mut piece);
			stamps.extend(
				piece
					.iter()
					.filter_map(|entry| entry.directory_stamp())
					.map(|(path, stamp)| (path.to_path_buf(), stamp)),
			);
			write_off_runtime(&slot.index, move |arena| arena.adopt_entries(piece)).await;
			#[cfg(test)]
			held::wait(&handoff.volume_root).await;
			tokio::task::yield_now().await;
			match step {
				SubtreeStep::More => {}
				SubtreeStep::Done => break true,
				SubtreeStep::Lost => break false,
			}
		};

		if read_whole {
			// The partition first: a snapshot save can hold it for seconds, and
			// scratch must stay writable meanwhile. Nothing takes the two in the
			// other order.
			let into = slot.index.read().await;
			let from = scratch.index.read().await;
			let now = walks_under(scratch, root);
			if now.iter().any(|walk| walk == root) {
				return false;
			}
			// A walk that started since may have been read partway.
			let source_unchanged = now.iter().all(|walk| walking.contains(walk))
				&& stamps
					.iter()
					.all(|(path, stamp)| from.stamp_of(path) == Some(*stamp));
			if source_unchanged && into.adoption_is_whole(root) {
				publish(scratch, slot, root, stops, &walking);
				return true;
			}
		}
		// What was copied may hold entries scratch has since dropped, so it
		// goes before the next attempt.
		take_back(slot, root).await;
	}

	let (slot, scratch) = (slot.clone(), scratch.clone());
	let (root, stops) = (root.to_path_buf(), stops.to_vec());
	let work = move || copy_at_once(&slot, &scratch, &root, &stops);
	if tokio::runtime::Handle::try_current().is_err() {
		return work();
	}
	tokio::task::spawn_blocking(work)
		.await
		.expect("copy on a blocking thread")
}

/// [`copy`] in one go, with both arenas locked throughout, for a folder that
/// changed under every copy made a piece at a time. Nothing can outrun this
/// one. It holds up writers of scratch and users of the drive's partition for
/// as long as the copy takes, which is why it comes last.
fn copy_at_once(slot: &Partition, scratch: &Partition, root: &Path, stops: &[PathBuf]) -> bool {
	let mut into = slot.index.blocking_write();
	let from = scratch.index.blocking_read();
	// Read with scratch locked: a walk is recorded before it first writes, so
	// one that is missing here has changed nothing that is read below.
	let walking = walks_under(scratch, root);
	if walking.iter().any(|walk| walk == root) {
		return false;
	}
	into.begin_adoption(root);
	let mut read = SubtreeRead::new(root.to_path_buf(), [stops, &walking].concat());
	loop {
		let mut piece = Vec::with_capacity(CHUNK);
		let step = from.read_subtree(&mut read, CHUNK, &mut piece);
		into.adopt_entries(piece);
		match step {
			SubtreeStep::More => {}
			SubtreeStep::Done => break,
			SubtreeStep::Lost => return false,
		}
	}
	// Only a failed write can make this copy short.
	if !into.adoption_is_whole(root) {
		return false;
	}
	publish(scratch, slot, root, stops, &walking);
	true
}

/// Take what the copy of `root` added back out of the partition, a piece at a
/// time. What the partition held on its own, or was given by anyone else
/// meanwhile, stays.
async fn take_back(slot: &Partition, root: &Path) {
	loop {
		let folder = root.to_path_buf();
		let (more, retired) = write_off_runtime(&slot.index, move |arena| {
			arena.take_back_step(&folder, CHUNK)
		})
		.await;
		if let Some(retired) = retired {
			retire(retired).await;
		}
		if !more {
			break;
		}
		tokio::task::yield_now().await;
	}
}

/// Leave the folder at `root` to what the partition holds without the copy:
/// take the copy back out while the folder still resolves to scratch, so
/// nothing reads it half there, then switch the folder to the partition. A
/// restored snapshot goes on answering for it there. With nothing under it the
/// folder must not count as walked, whoever recorded it, or it is served as
/// empty; the next listing walks it.
async fn give_up(handoff: &Handoff, root: &Path, stops: &[PathBuf]) {
	let Handoff { slot, scratch, .. } = handoff;
	tracing::debug!(
		root = %root.display(),
		"could not take a browsed folder over from scratch"
	);
	take_back(slot, root).await;
	{
		let index = slot.index.read().await;
		if index.child_count(root).unwrap_or(0) == 0 {
			slot.indexed_paths.write().remove(root);
		}
	}
	let ours = |path: &PathBuf| within(path, root, stops);
	scratch.watched_paths.write().retain(|path| !ours(path));
	scratch.incomplete_trees.write().retain(|path| !ours(path));
	slot.adopting.write().retain(|adopting| adopting != root);
	scratch.indexed_paths.write().retain(|path| !ours(path));
}

/// Holds a copy between its pieces, so a test can look at everything while
/// a handoff is partway.
#[cfg(test)]
pub(crate) mod held {
	use std::path::{Path, PathBuf};
	use std::sync::Arc;

	use tokio::sync::Semaphore;

	static HELD: parking_lot::Mutex<Vec<(PathBuf, Arc<Semaphore>, Arc<Semaphore>)>> =
		parking_lot::Mutex::new(Vec::new());

	/// Hold every copy into the partition of the drive at `volume_root`
	/// after its first piece, until [`release`].
	pub fn hold(volume_root: &Path) {
		HELD.lock().push((
			volume_root.to_path_buf(),
			Arc::new(Semaphore::new(0)),
			Arc::new(Semaphore::new(0)),
		));
	}

	/// Wait until a copy into the drive at `volume_root` is held.
	pub async fn reached(volume_root: &Path) {
		let reached = HELD
			.lock()
			.iter()
			.find(|(held, ..)| held == volume_root)
			.map(|(_, reached, _)| reached.clone());
		if let Some(reached) = reached {
			let _ = reached.acquire().await.map(|permit| permit.forget());
		}
	}

	/// Let a held copy into the drive at `volume_root` go on to its next
	/// hold.
	pub fn step(volume_root: &Path) {
		for (held, _, gate) in HELD.lock().iter() {
			if held == volume_root {
				gate.add_permits(1);
			}
		}
	}

	/// Let every held copy into the drive at `volume_root` go on.
	pub fn release(volume_root: &Path) {
		HELD.lock().retain(|(held, _, gate)| {
			if held == volume_root {
				gate.close();
			}
			held != volume_root
		});
	}

	static FAILING: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());

	/// Make the next copy into the drive at `volume_root` panic after its
	/// first piece.
	pub fn fail(volume_root: &Path) {
		FAILING.lock().push(volume_root.to_path_buf());
	}

	pub(super) async fn wait(volume_root: &Path) {
		let failing = {
			let mut failing = FAILING.lock();
			let at = failing.iter().position(|path| path == volume_root);
			at.map(|at| failing.remove(at)).is_some()
		};
		assert!(!failing, "a copy told to fail");
		let gates = HELD
			.lock()
			.iter()
			.find(|(held, ..)| held == volume_root)
			.map(|(_, reached, gate)| (reached.clone(), gate.clone()));
		if let Some((reached, gate)) = gates {
			reached.add_permits(1);
			let _ = gate.acquire().await.map(|permit| permit.forget());
		}
	}
}
