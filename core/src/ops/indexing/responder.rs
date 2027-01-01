//! Applies filesystem changes under a watched root to the volume index.
//!
//! The watcher's event handler decides which root an event belongs to; this
//! module turns the event into arena and store writes through an
//! [`ArenaWriter`], and recounts summarised directories a change fell under.

use crate::context::CoreContext;
use crate::ops::indexing::change_detection::{self, ChangeConfig};
use crate::ops::indexing::metadata::{extract_metadata, map_spelling, EntryMetadata};
use crate::ops::indexing::rules::RuleToggles;
use anyhow::Result;
use sd_fs_watcher::{FsEvent, FsEventKind};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use super::{
	sources::VolumeKey, store::SourceStore, writer::drive_is_gone, Arena, ArenaWriter, Seen,
	VolumeIndex,
};

/// Process a batch of filesystem events against the volume index.
///
/// Creates an `ArenaWriter` and processes the events using shared handler
/// logic. The arena is updated in place, the source store hears the same
/// change, and clients are told.
///
/// An event on a drive that is gone is dropped whole, except a move from a
/// drive that is there, which still takes the old row away. What happens in the
/// directory the drive left behind is not about its files, and refusing only
/// part of it would let the next event act on a row an earlier one left alone.
pub async fn apply_batch(
	context: &Arc<CoreContext>,
	root_path: &Path,
	events: Vec<FsEvent>,
	rule_toggles: RuleToggles,
) -> Result<()> {
	if events.is_empty() {
		tracing::debug!("responder::apply_batch() called with empty events");
		return Ok(());
	}

	tracing::debug!(
		"responder::apply_batch() processing {} events for root: {}",
		events.len(),
		root_path.display()
	);

	let received = events.len();
	let events = {
		let cache = context.volume_index().clone();
		let root = root_path.to_path_buf();
		tokio::task::spawn_blocking(move || on_present_drives(&cache, &root, events)).await?
	};
	// Picked after the check, which can be slow: a handoff from scratch that
	// finishes meanwhile changes which map answers.
	let index = context.volume_index().resolve_index(root_path);
	let store = context.volume_index().store_for(root_path).await;
	let (events, parked) = settle_moves(&index, store.as_deref(), events).await;
	if events.len() < received {
		tracing::warn!(
			root = %root_path.display(),
			dropped = received - events.len(),
			"dropping filesystem events: their volume is not mounted"
		);
	}
	if events.is_empty() {
		return Ok(());
	}

	let event_bus = context.events.clone();

	let mut writer = ArenaWriter::new(index, event_bus, store)
		.forgetting_walked(context.volume_index().clone())
		.parking_at(parked);

	let config = ChangeConfig {
		rule_toggles,
		root: root_path,
		volume_backend: None,
	};

	change_detection::apply_batch(&mut writer, events, &config).await
}

/// Where an event that is kept happened.
enum Ends {
	/// On drives that are there.
	Present,
	/// It moved from a drive that is there onto one that is gone.
	Left,
	/// It moved from a drive that is gone onto one that is there.
	Returned,
}

/// The `events` that may be applied, in order: those whose drive is still
/// there, and moves with one end on a drive that is. Every event is written to
/// the map and store of `root`, so none is kept when its drive is gone. A drive
/// inside `root` can also be gone on its own. Each drive is asked once.
fn on_present_drives(
	cache: &VolumeIndex,
	root: &Path,
	events: Vec<FsEvent>,
) -> Vec<(FsEvent, Ends)> {
	let mut asked: HashMap<VolumeKey, bool> = HashMap::new();
	let mut gone = |path: &Path| match cache.resolve(path).volume.clone() {
		// Not one drive, so one answer does not speak for the rest.
		VolumeKey::Scratch => drive_is_gone(cache, path),
		drive => *asked
			.entry(drive)
			.or_insert_with(|| drive_is_gone(cache, path)),
	};
	if gone(root) {
		return Vec::new();
	}
	// A drive inside `root` has a map of its own, which a move written to the
	// map of `root` leaves alone. While scratch answers for both they share one.
	let shares_map = |path: &Path| Arc::ptr_eq(&cache.resolve(root), &cache.resolve(path));
	events
		.into_iter()
		.filter_map(|event| {
			let from = match &event.kind {
				FsEventKind::Rename { from, .. } => Some(from),
				_ => None,
			};
			if gone(&event.path) {
				let left = from.is_some_and(|from| !gone(from));
				return (left && !shares_map(&event.path)).then_some((event, Ends::Left));
			}
			match from {
				Some(from) if gone(from) => Some(if shares_map(from) {
					(FsEvent::create(event.path), Ends::Present)
				} else {
					(event, Ends::Returned)
				}),
				_ => Some((event, Ends::Present)),
			}
		})
		.collect()
}

/// Decide the moves with one end on a gone drive. The map of the source around
/// that drive can hold rows of the drive's own files, when a reconcile of the
/// source read through the mount point, and those must not be overwritten or
/// lend their identity.
///
/// A move onto the drive is dropped when a row is already at its destination,
/// or when there is no old row for it to take away. With nothing at its
/// destination, the file has moved on, and its row waits there for the event
/// that says where to.
///
/// When another file is at its destination, recording that one would give it the
/// identity of the one that moved. The move is dropped and the row stays at the
/// old path, unless another file is there too and would take it over. Then the
/// row waits at the destination as it is. Those destinations are returned.
///
/// A move off it stays a move only for the file the row at its old path is
/// about. Any other file is looked for among the records: the move that took it
/// there may have been dropped because another file had its place by then, and
/// its row is still where it came from. One with no record arrives as new.
async fn settle_moves(
	index: &RwLock<Arena>,
	store: Option<&SourceStore>,
	events: Vec<(FsEvent, Ends)>,
) -> (Vec<FsEvent>, HashSet<PathBuf>) {
	let mut parked = HashSet::new();
	let mut settled = Vec::with_capacity(events.len());
	// Where moves kept from this batch end, and the path their file is still
	// recorded at. Their rows are not written yet.
	let mut carried: HashMap<PathBuf, PathBuf> = HashMap::new();
	for (event, ends) in events {
		match (&event.kind, ends) {
			(FsEventKind::Rename { from, .. }, Ends::Left) => {
				let recorded = carried.get(from).unwrap_or(from).clone();
				// Without a store there is no record to hold the file to.
				let taken = store.is_some()
					&& !is_vacant(&event.path).await
					&& !is_recorded_at(store, &recorded, &event.path).await;
				if taken && is_vacant(from).await {
					continue;
				}
				let index = index.read().await;
				let held = carried.contains_key(from) || index.has_entry(&map_spelling(from));
				if !held || index.has_entry(&map_spelling(&event.path)) {
					continue;
				}
				if taken {
					parked.insert(event.path.clone());
				} else {
					parked.remove(&event.path);
				}
				carried.remove(from);
				carried.insert(event.path.clone(), recorded);
				settled.push(event);
			}
			(FsEventKind::Rename { from, .. }, Ends::Present) => {
				let recorded = carried.remove(from).unwrap_or_else(|| from.clone());
				carried.insert(event.path.clone(), recorded);
				settled.push(event);
			}
			(FsEventKind::Rename { from, .. }, Ends::Returned) => {
				let moved = carried.remove(from);
				let recorded = moved.as_ref().unwrap_or(from);
				if (moved.is_some() && store.is_none())
					|| is_recorded_at(store, recorded, &event.path).await
				{
					settled.push(event);
					continue;
				}
				let Some(recorded) = left_behind(index, store, &event.path).await else {
					settled.push(FsEvent::create(event.path));
					continue;
				};
				// An earlier move in this batch may take its row along first, or
				// put another file's row where it was.
				let earlier = carried
					.iter()
					.find(|(_, from)| **from == recorded)
					.map(|(to, _)| to.clone());
				let from = match earlier {
					Some(to) => to,
					None if carried.contains_key(&recorded) => {
						settled.push(FsEvent::create(event.path));
						continue;
					}
					None => recorded.clone(),
				};
				carried.remove(&from);
				carried.insert(event.path.clone(), recorded);
				settled.push(FsEvent::rename(from, event.path));
			}
			_ => settled.push(event),
		}
	}
	(settled, parked)
}

/// Whether nothing is at `path`, not even a broken link. An error that leaves
/// it open counts as something.
async fn is_vacant(path: &Path) -> bool {
	matches!(
		tokio::fs::symlink_metadata(path).await,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound
	)
}

/// Whether the file now at `to` is the one `store` recorded at `from`, by inode
/// and creation time. Size and modification time may have changed since. A
/// record without an inode matches nothing: two files can be made in the same
/// second. Waits for the store and asks the filesystem, so never call it with
/// the map locked.
async fn is_recorded_at(store: Option<&SourceStore>, from: &Path, to: &Path) -> bool {
	let Some(store) = store else {
		return false;
	};
	let Some(key) = store.external_id(&map_spelling(from)) else {
		return false;
	};
	// The move that wrote the record may still be queued.
	if store.settle().await.is_err() {
		return false;
	}
	let Ok(Some(uuid)) = store.db().resolve_path(&key).await else {
		return false;
	};
	let Ok(Some(held)) = store.db().entry_by_uuid(uuid).await else {
		return false;
	};
	let Ok(now) = extract_metadata(to, None).await else {
		return false;
	};
	let created = created_second(&now);
	let same_inode = held.inode.is_some() && held.inode == now.inode.map(|now| now as i64);
	same_inode && created.is_some() && created == held.created_ms.map(|ms| ms / 1000)
}

fn created_second(metadata: &EntryMetadata) -> Option<i64> {
	let since = metadata
		.created?
		.duration_since(std::time::UNIX_EPOCH)
		.ok()?;
	Some(since.as_secs() as i64)
}

/// The path `index` and `store` still hold the file now at `to` under, by inode
/// and creation time, when it is no longer there. A file that is there too is a
/// hard link and keeps its row, and two such rows name no one file. Waits for
/// the store and asks the filesystem, so never call it with the map locked.
async fn left_behind(
	index: &RwLock<Arena>,
	store: Option<&SourceStore>,
	to: &Path,
) -> Option<PathBuf> {
	let store = store?;
	let now = extract_metadata(to, None).await.ok()?;
	let (inode, created) = (now.inode?, created_second(&now)?);
	store.settle().await.ok()?;
	let mut left = None;
	for path in store.paths_of_file(inode, created).await.ok()? {
		if !is_vacant(&path).await {
			let there = extract_metadata(&path, None).await.ok()?;
			if there.inode == Some(inode) {
				return None;
			}
		}
		if left.replace(path).is_some() {
			return None;
		}
	}
	let left = left?;
	index.read().await.has_entry(&left).then_some(left)
}

/// Process a single filesystem event against the volume index.
pub async fn apply(
	context: &Arc<CoreContext>,
	root_path: &Path,
	event: FsEvent,
	rule_toggles: RuleToggles,
) -> Result<()> {
	tracing::debug!(
		"responder::apply() called for root: {}, event: {:?}",
		root_path.display(),
		event
	);
	apply_batch(context, root_path, vec![event], rule_toggles).await
}

/// Recount every summarised directory something has changed under.
///
/// A summary keeps no children, so a change beneath one has nothing to update
/// and the event carries no size to adjust the total by. What it does say is
/// that the count is wrong, and that is enough: the directory is marked, and
/// this is where it gets counted again. Debounced by its caller, so a file
/// being written in a loop costs one count rather than one per write.
///
/// Returns how many were recounted.
pub async fn recount_summaries(context: &Arc<CoreContext>) -> usize {
	use crate::ops::indexing::summary::count_subtree;

	let cache = context.volume_index();
	let mut recounted = 0;

	for path in cache.take_dirty_stubs() {
		// The directory a drive left behind holds none of its folders, which
		// would read as every one of them deleted.
		let gone = {
			let (cache, path) = (cache.clone(), path.clone());
			tokio::task::spawn_blocking(move || drive_is_gone(&cache, &path))
				.await
				.unwrap_or(true)
		};
		if gone {
			continue;
		}

		let index = cache.resolve_index(&path);

		// A directory that has since been walked is no longer one a count can
		// speak for: it has children now, and they answer for themselves.
		if !index.read().await.is_summarised(&path) {
			continue;
		}

		let writer = ArenaWriter::new(index, context.events.clone(), cache.store_for(&path).await)
			.forgetting_walked(cache.clone());

		// The change that marked it may have been the directory itself going
		// away, which is a deletion like any other.
		if !path.is_dir() {
			writer
				.apply(Seen::Lost {
					path,
					is_directory: true,
				})
				.await;
			continue;
		}

		let totals = count_subtree(cache, path.clone()).await;
		writer.apply(Seen::Counted { path, totals }).await;
		recounted += 1;
	}

	recounted
}
