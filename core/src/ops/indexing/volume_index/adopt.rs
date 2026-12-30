//! How a drive's first partition takes over what scratch browsed on it.
//!
//! The partition is published at once, so whoever created it is never held
//! up by a copy. The folders it takes over keep resolving to scratch, which
//! answers them exactly as it did a moment before, while the copy is made a
//! piece at a time: each piece holds the scratch lock, then the partition's
//! lock, for a few thousand entries and lets go. The copy lands only when
//! scratch still holds every directory it read as it read it, and the
//! partition still holds everything that was copied; then the folder
//! switches to the partition. A copy that cannot land is
//! taken back out of the partition and the folders are walked afresh the
//! next time someone opens one, which is all a failed handoff ever costs.
//! See [`super::VolumeIndex::hand_over_from_scratch`].

use super::{Partition, SCRATCH_GRACE};
use crate::ops::indexing::arena::{SubtreeRead, SubtreeStep};
use crate::ops::indexing::Arena;
use std::{
	collections::HashSet,
	future::Future,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};
use tokio::sync::RwLock as TokioRwLock;

/// Entries read or written per acquisition of an arena's lock. At the
/// measured copy cost a piece holds a lock for a few milliseconds.
pub(super) const CHUNK: usize = 4_096;

/// How many times a copy is made before a folder that keeps changing in
/// scratch, or keeps losing entries in the partition, is given up and left
/// to be walked afresh.
const ATTEMPTS: usize = 3;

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
/// switch.
pub(super) fn publish(scratch: &Partition, slot: &Partition, root: &Path, stops: &[PathBuf]) {
	let ours = |path: &Path| within(path, root, stops);
	copy_paths(&scratch.indexed_paths, &slot.indexed_paths, ours);
	move_paths(&scratch.watched_paths, &slot.watched_paths, ours);
	move_paths(&scratch.incomplete_trees, &slot.incomplete_trees, ours);
	// Scratch keeps its own record of the walked roots until the discard,
	// so a reader that resolved to scratch just before this still finds
	// the folder walked there; nothing resolves to scratch for them now.
	slot.adopting.write().retain(|adopting| adopting != root);
}

/// Remove `root` and everything beneath it from an arena, a piece at a
/// time, keeping what lies under `keep` and, with `keep_root`, `root`'s own
/// entry.
async fn prune(index: &Arc<TokioRwLock<Arena>>, root: &Path, keep: Vec<PathBuf>, keep_root: bool) {
	let root = root.to_path_buf();
	let mut prune = write_off_runtime(index, move |arena| {
		arena.begin_prune(&root, keep, keep_root)
	})
	.await;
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
	prune(&scratch.index, root, keep, false).await;
}

/// Take every folder of a handoff over, then drop the scratch copies.
pub(super) async fn adopt(handoff: Handoff) {
	let _pending = &handoff.pending;
	let mut landed = 0usize;
	for root in &handoff.roots {
		let stops = stops_under(&handoff.boundaries, root);
		if copy(&handoff, root, &stops).await {
			landed += 1;
		} else {
			give_up(&handoff, root, &stops).await;
		}
	}
	write_off_runtime(&handoff.slot.index, Arena::end_adoption).await;
	handoff.slot.handed_over.send_replace(true);
	tracing::debug!(
		volume = %handoff.volume_root.display(),
		roots = handoff.roots.len(),
		landed,
		"new partition took over what scratch held under its drive"
	);
	discard_handed_over(&handoff, SCRATCH_GRACE).await;
}

/// Copy the folder at `root` into the partition and hand it over, and say
/// whether that happened.
async fn copy(handoff: &Handoff, root: &Path, stops: &[PathBuf]) -> bool {
	let Handoff { slot, scratch, .. } = handoff;
	// Every directory the partition's copy was read from, and its stamp then.
	let mut stamps: Vec<(PathBuf, u32)> = Vec::new();
	for _ in 0..ATTEMPTS {
		let watched = root.to_path_buf();
		write_off_runtime(&slot.index, move |arena| arena.begin_adoption(&watched)).await;
		let mut read = SubtreeRead::new(root.to_path_buf(), stops.to_vec());
		loop {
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
				SubtreeStep::Done => break,
				SubtreeStep::Lost => return false,
			}
		}

		// The partition first: a snapshot save can hold it for seconds, and
		// scratch must stay writable meanwhile. Nothing takes the two in the
		// other order.
		let into = slot.index.read().await;
		let from = scratch.index.read().await;
		// A walk still writing into the folder finishes into scratch, and
		// what it writes after the switch would be lost; the folder is
		// walked afresh instead.
		if scratch
			.indexing_in_progress
			.read()
			.iter()
			.any(|walking| walking.starts_with(root))
		{
			return false;
		}
		let source_unchanged = stamps
			.iter()
			.all(|(path, stamp)| from.stamp_of(path) == Some(*stamp));
		if source_unchanged && into.adoption_is_whole(root) {
			publish(scratch, slot, root, stops);
			return true;
		}
		drop(from);
		drop(into);
		// A partition that only lost entries is filled in by reading the
		// folder again: an entry offered twice is the same entry. If scratch
		// changed, what was copied may hold entries scratch has since
		// dropped, so it goes before the next attempt.
		if !source_unchanged {
			prune(&slot.index, root, Vec::new(), true).await;
			stamps.clear();
		}
	}
	false
}

/// Leave the folder at `root` to be walked afresh: take the copy back out
/// of the partition while the folder still resolves to scratch, so nothing
/// reads it half there, then switch the folder to the partition, where it
/// is not walked and the next listing walks it. The folder's own entry
/// stays while scratch still knows it, since a walk of its parent may have
/// listed it.
async fn give_up(handoff: &Handoff, root: &Path, stops: &[PathBuf]) {
	let Handoff { slot, scratch, .. } = handoff;
	tracing::debug!(
		root = %root.display(),
		"could not take a browsed folder over from scratch; it is walked afresh"
	);
	let exists = scratch.index.read().await.has_entry(root);
	prune(&slot.index, root, Vec::new(), exists).await;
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

	/// Let every held copy into the drive at `volume_root` go on.
	pub fn release(volume_root: &Path) {
		HELD.lock().retain(|(held, _, gate)| {
			if held == volume_root {
				gate.close();
			}
			held != volume_root
		});
	}

	pub(super) async fn wait(volume_root: &Path) {
		let gates = HELD
			.lock()
			.iter()
			.find(|(held, ..)| held == volume_root)
			.map(|(_, reached, gate)| (reached.clone(), gate.clone()));
		if let Some((reached, gate)) = gates {
			reached.add_permits(1);
			let _ = gate.acquire().await;
		}
	}
}
