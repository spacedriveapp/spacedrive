//! Applies filesystem changes under a watched root to the volume index.
//!
//! The watcher's event handler decides which root an event belongs to; this
//! module turns the event into arena and store writes through an
//! [`ArenaWriter`], and recounts summarised directories a change fell under.

use crate::context::CoreContext;
use crate::ops::indexing::change_detection::{self, ChangeConfig};
use crate::ops::indexing::rules::RuleToggles;
use anyhow::Result;
use sd_fs_watcher::{FsEvent, FsEventKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{sources::VolumeKey, writer::drive_is_gone, ArenaWriter, Seen, VolumeIndex};

/// Process a batch of filesystem events against the volume index.
///
/// Creates an `ArenaWriter` and processes the events using shared handler
/// logic. The arena is updated in place, the source store hears the same
/// change, and clients are told.
///
/// An event on a drive that is gone is dropped whole. What happens in the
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

	let index = context.volume_index().resolve_index(root_path);
	let store = context.volume_index().store_for(root_path).await;
	let event_bus = context.events.clone();

	let mut writer =
		ArenaWriter::new(index, event_bus, store).forgetting_walked(context.volume_index().clone());

	let config = ChangeConfig {
		rule_toggles,
		root: root_path,
		volume_backend: None,
	};

	change_detection::apply_batch(&mut writer, events, &config).await
}

/// The `events` whose drive is still there, in order. Every event is written to
/// the map and store of `root`, so none is kept when its drive is gone. A drive
/// inside `root` can also be gone on its own. Each drive is asked once.
fn on_present_drives(cache: &VolumeIndex, root: &Path, events: Vec<FsEvent>) -> Vec<FsEvent> {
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
	events
		.into_iter()
		.filter_map(|event| {
			if gone(&event.path) {
				return None;
			}
			match &event.kind {
				// The file is really here now, but it is not the one the map
				// holds at the path it came from.
				FsEventKind::Rename { from, .. } if gone(from) => Some(FsEvent::create(event.path)),
				_ => Some(event),
			}
		})
		.collect()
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
