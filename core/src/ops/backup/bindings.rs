//! # Binding snapshots
//!
//! `core::ops::backup::bindings` connects bindings to the worktree snapshot
//! scheduler. Every active binding entry whose space has a backup drive on
//! this device, and whose folder is a git worktree, is registered with the
//! scheduler and captured into that drive through [`DriveSnapshotStore`].
//! Nothing is registered while `backup.drives_enabled` is off, so a daemon
//! without drives keeps the local-only behavior bindings had before.
//!
//! [`sync`] runs in the background after a declare, after a release, when a
//! library opens and after a drive is created, and in line before
//! `bindings.snapshot` flushes. It registers what is missing and
//! unregisters, after one last flush, what no longer stands.
//!
//! ## Example
//! ```rust,no_run
//! # async fn run(context: std::sync::Arc<sd_core::context::CoreContext>, library: std::sync::Arc<sd_core::library::Library>, entry: uuid::Uuid) {
//! sd_core::ops::backup::bindings::sync_in_background(&context, &library);
//! let summary = sd_core::ops::backup::bindings::summary(&context, &[entry]);
//! # let _ = summary;
//! # }
//! ```

use std::{
	collections::{HashMap, HashSet},
	sync::{Arc, LazyLock},
};

use parking_lot::Mutex;
use uuid::Uuid;

use super::{drives, snapshot::DriveSnapshotStore};
use crate::{
	context::CoreContext,
	library::Library,
	ops::{
		bindings::{store, GitPolicy},
		worktree_snapshot::capture::CaptureOptions,
	},
	service::snapshotter::{
		Cadence, EntrySpec, EpochSource, FlushError, FlushOptions, FlushReceipt, RegisterError,
		SpaceEpoch,
	},
};

/// Entries this module registered, by library, each with the fingerprint
/// of the specification it was registered with.
static REGISTERED: LazyLock<Mutex<HashMap<Uuid, HashMap<Uuid, String>>>> =
	LazyLock::new(Default::default);

/// The space of each registered entry, so a retired space's marker is
/// dropped once its last entry is drained.
static ENTRY_SPACE: LazyLock<Mutex<HashMap<Uuid, Uuid>>> = LazyLock::new(Default::default);

/// One snapshot store per space, shared by every entry in it, so commits to
/// the drive's head from one daemon go through one lock.
static STORES: LazyLock<Mutex<HashMap<Uuid, Arc<DriveSnapshotStore>>>> =
	LazyLock::new(Default::default);

/// Serializes [`sync`], teardown included, so an entry is never registered
/// while its previous registration is still being removed.
static SYNC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// [`sync`] off the caller's path, since opening a drive can reach the
/// network and a binding op must not wait on it.
pub fn sync_in_background(context: &Arc<CoreContext>, library: &Arc<Library>) {
	let (context, library) = (context.clone(), library.clone());
	tokio::spawn(async move { sync(&context, &library).await });
}

/// Brings the scheduler in line with a library's active binding entries.
///
/// An entry that left, or whose folder, space or capture options changed,
/// is unregistered after one last flush before anything registers again.
/// Failures are logged and leave the entry local-only; a binding never
/// fails because its snapshots cannot start.
pub async fn sync(context: &Arc<CoreContext>, library: &Arc<Library>) {
	let _one = SYNC.lock().await;
	let wanted = wanted(context, library).await;
	let held = held(library.id());

	for (id, fingerprint) in &held {
		if wanted.get(id).is_some_and(|(want, _)| want == fingerprint) {
			continue;
		}
		if let Err(error) = context.snapshotter.unregister(*id, true).await {
			tracing::warn!(entry = %id, %error, "last snapshot before unregistering failed");
		}
		if let Some(set) = REGISTERED.lock().get_mut(&library.id()) {
			set.remove(id);
		}
		let mut spaces = ENTRY_SPACE.lock();
		if let Some(space) = spaces.remove(id) {
			if !spaces.values().any(|other| *other == space) {
				RETIRED.lock().remove(&space);
			}
		}
	}

	for (id, (fingerprint, spec)) in wanted {
		if held.get(&id) == Some(&fingerprint) {
			continue;
		}
		let Some((spec, space)) = spec else { continue };
		match context.snapshotter.register(spec).await {
			Ok(()) => {
				ENTRY_SPACE.lock().insert(id, space);
				REGISTERED
					.lock()
					.entry(library.id())
					.or_default()
					.insert(id, fingerprint);
			}
			Err(RegisterError::NotAGitWorktree | RegisterError::RootNotToplevel) => {
				tracing::debug!(entry = %id, "binding entry is not a worktree top level; not snapshotted");
			}
			Err(error) => {
				tracing::warn!(entry = %id, %error, "could not schedule snapshots for a binding entry");
			}
		}
	}
}

fn held(library: Uuid) -> HashMap<Uuid, String> {
	REGISTERED.lock().get(&library).cloned().unwrap_or_default()
}

/// The entries that should be registered, each with the fingerprint of its
/// specification. An entry already registered under the same fingerprint
/// maps to no specification, so its drive is not opened again.
async fn wanted(
	context: &Arc<CoreContext>,
	library: &Arc<Library>,
) -> HashMap<Uuid, (String, Option<(EntrySpec, Uuid)>)> {
	let mut out = HashMap::new();
	if !drives::enabled(context).await {
		return out;
	}
	let live = match store::live_entries(library.db().conn()).await {
		Ok(live) => live,
		Err(error) => {
			tracing::warn!(library = %library.id(), %error, "could not read binding entries to snapshot");
			return out;
		}
	};
	let held = held(library.id());
	let mut opened: HashMap<Uuid, Option<(Arc<DriveSnapshotStore>, String, u64)>> = HashMap::new();
	for (binding, entry) in live {
		if GitPolicy::parse(&entry.git) == GitPolicy::Off {
			continue;
		}
		let fingerprint = serde_json::json!([
			entry.path,
			entry.space_id,
			entry.scratch,
			entry.carry,
			binding.actor_label,
		])
		.to_string();
		if held.get(&entry.uuid) == Some(&fingerprint) {
			out.insert(entry.uuid, (fingerprint, None));
			continue;
		}
		if !opened.contains_key(&entry.space_id) {
			let store = store_for(context, library, entry.space_id).await;
			opened.insert(entry.space_id, store);
		}
		let Some((store, holder, epoch)) = opened[&entry.space_id].clone() else {
			continue;
		};
		let mut options = CaptureOptions::new(
			context
				.data_dir
				.join("backup")
				.join("spool")
				.join(entry.uuid.to_string()),
		);
		options.scratch = serde_json::from_str(&entry.scratch).unwrap_or_default();
		options.carry = serde_json::from_str(&entry.carry).unwrap_or_default();
		let spec = EntrySpec {
			id: entry.uuid,
			root: entry.path.clone().into(),
			options,
			cadence: Cadence::default(),
			holder,
			actor: binding.actor_label.clone(),
			epoch: Arc::new(LastKnownEpoch::new(
				SpaceEpoch::new(context.clone(), library.id(), entry.space_id),
				entry.space_id,
				epoch,
			)),
			store,
		};
		out.insert(entry.uuid, (fingerprint, Some((spec, entry.space_id))));
	}
	out
}

/// Hidden spaces a release deleted, or is deleting, while entries in them
/// were still registered, so those entries' last flush may use the epoch read before
/// the space went away. A space leaves the set once none of its entries is
/// registered.
static RETIRED: LazyLock<Mutex<HashSet<Uuid>>> = LazyLock::new(Default::default);

/// Records that a release is deleting a binding-made hidden space. Only
/// then may [`LastKnownEpoch`] answer without the space; any other lookup
/// failure still refuses the capture.
pub fn retired(space_id: Uuid) {
	RETIRED.lock().insert(space_id);
}

/// Withdraws [`retired`] for a space the release left in place.
pub fn unretired(space_id: Uuid) {
	RETIRED.lock().remove(&space_id);
}

/// A space's epoch that falls back to the last value it read, but only once
/// a release has deleted the space. The value is first read when the entry
/// registers, while the space is live, so a last flush that runs before any
/// capture still has one. The drive's head still refuses the capture if
/// authority moved on.
struct LastKnownEpoch {
	inner: SpaceEpoch,
	space_id: Uuid,
	last: Mutex<u64>,
}

impl LastKnownEpoch {
	fn new(inner: SpaceEpoch, space_id: Uuid, read_at_registration: u64) -> Self {
		Self {
			inner,
			space_id,
			last: Mutex::new(read_at_registration),
		}
	}
}

#[async_trait::async_trait]
impl EpochSource for LastKnownEpoch {
	async fn current(&self) -> Result<u64, String> {
		match self.inner.current().await {
			Ok(epoch) => {
				*self.last.lock() = epoch;
				Ok(epoch)
			}
			Err(_) if RETIRED.lock().contains(&self.space_id) => Ok(*self.last.lock()),
			Err(error) => Err(error),
		}
	}
}

/// The space's snapshot store and this device's id in its drive, or
/// `None` when the space has no drive here or it cannot be opened.
async fn store_for(
	context: &Arc<CoreContext>,
	library: &Arc<Library>,
	space_id: Uuid,
) -> Option<(Arc<DriveSnapshotStore>, String, u64)> {
	let open = match drives::open(library, context, space_id).await {
		Ok(open) => open,
		Err(error) => {
			tracing::debug!(space = %space_id, %error, "no backup drive for a bound space");
			return None;
		}
	};
	let holder = open.config.device_id.clone();
	let epoch = open.space.authority_epoch;
	let store = STORES
		.lock()
		.entry(space_id)
		.or_insert_with(|| Arc::new(DriveSnapshotStore::new(open.drive)))
		.clone();
	Some((store, holder, epoch))
}

/// Whether the scheduler holds `id` for a binding.
pub fn registered(library: Uuid, id: Uuid) -> bool {
	REGISTERED
		.lock()
		.get(&library)
		.is_some_and(|set| set.contains_key(&id))
}

/// Flushes every snapshotted entry among `ids` and returns one receipt per
/// entry, in order. Entries that are not snapshotted are skipped.
pub async fn flush(
	context: &CoreContext,
	library: Uuid,
	ids: &[Uuid],
) -> Vec<(Uuid, Result<FlushReceipt, FlushError>)> {
	let ids: Vec<Uuid> = ids
		.iter()
		.copied()
		.filter(|id| registered(library, *id))
		.collect();
	let flushes = ids
		.iter()
		.map(|id| context.snapshotter.flush(*id, FlushOptions::default()));
	ids.iter()
		.copied()
		.zip(futures::future::join_all(flushes).await)
		.collect()
}

/// The snapshot state of a binding's entries, folded into one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
	/// How many of the entries are snapshotted.
	pub entries: usize,
	pub dirty: bool,
	/// The oldest of each entry's last snapshot, as (RFC 3339 time, seq),
	/// so it never claims more than every entry holds. `None` until every
	/// snapshotted entry has one.
	pub last_snapshot: Option<(String, u64)>,
	pub pending_bytes: u64,
	pub reachable: bool,
}

/// Folds the scheduler status of the snapshotted entries among `ids`.
pub fn summary(context: &CoreContext, ids: &[Uuid]) -> Summary {
	let mut out = Summary {
		reachable: true,
		..Default::default()
	};
	let mut last: Option<Option<(String, u64)>> = None;
	for id in ids {
		let Some(status) = context.snapshotter.status(*id) else {
			continue;
		};
		out.entries += 1;
		out.dirty |= status.dirty;
		out.pending_bytes += status.pending_bytes;
		out.reachable &= status.backend_reachable;
		let this = status.last_snapshot.map(|s| (s.at, s.seq));
		last = Some(match (last, this) {
			(None, this) => this,
			(Some(Some(a)), Some(b)) => Some(if b.0 < a.0 { b } else { a }),
			_ => None,
		});
	}
	out.last_snapshot = last.flatten();
	out
}
