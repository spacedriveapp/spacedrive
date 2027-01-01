//! Live updates: daemon resource events for a folder, applied to the
//! [`RowStore`] that lists it, as React's `useNormalizedQuery` patches its
//! cache (`packages/ts-client/src/hooks/useNormalizedQuery.ts@723724b`,
//! `docs/native/ui-reference/data.md` §2.5).
//!
//! A changed file whose parent is the folder is inserted where the daemon's
//! order puts it, or moved there when it is already listed (a rename); one
//! that is no longer in the folder is removed. Where the held rows cannot
//! tell where a row goes (it falls in a page not loaded, or the sort key is
//! not one the client can compute), the store asks for a refetch, which the
//! source debounces as React debounces `Refresh`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sd_native_services::wire::{DirectorySortBy, Event, File, SdPath};

use crate::row::user_spelling;
use crate::rowstore::RowStore;
use crate::{Row, RowChange, RowId};

/// How long after the last `Refresh` the listing is fetched again, React's
/// `REFRESH_SETTLE_MS`.
pub const REFRESH_SETTLE: Duration = Duration::from_millis(100);

/// A daemon event, as far as a folder listing cares.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveEvent {
	/// `ResourceChanged` or `ResourceChangedBatch` for files.
	Changed(Vec<File>),
	/// `ResourceDeleted` for files, by id.
	Removed(Vec<RowId>),
	/// `Refresh`: read everything again.
	Refresh,
}

/// The file events in `event`.
pub fn decode(event: &Event) -> Option<LiveEvent> {
	match event {
		Event::ResourceChanged {
			resource_type,
			resource,
			..
		} if resource_type == File::RESOURCE_TYPE => serde_json::from_value(resource.clone())
			.ok()
			.map(|file| LiveEvent::Changed(vec![file])),
		Event::ResourceChangedBatch {
			resource_type,
			resources,
			..
		} if resource_type == File::RESOURCE_TYPE => {
			let files: Vec<File> = resources
				.as_array()?
				.iter()
				.filter_map(|resource| serde_json::from_value(resource.clone()).ok())
				.collect();
			(!files.is_empty()).then_some(LiveEvent::Changed(files))
		}
		Event::ResourceDeleted {
			resource_type,
			resource_id,
		} if resource_type == File::RESOURCE_TYPE => Some(LiveEvent::Removed(vec![*resource_id])),
		Event::Refresh => Some(LiveEvent::Refresh),
		_ => None,
	}
}

/// Other names the folder of a listing goes by in the daemon's events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aliases {
	/// This device's slug, which `"local"` stands for.
	pub device: Option<String>,
	/// The folder as the daemon's own rows spell it, which differs from the
	/// path asked for behind a symlink.
	pub daemon_dir: Option<PathBuf>,
}

/// The most changed files applied one at a time. Each one is placed against
/// every row held, so a first walk of a large folder, which arrives as one
/// event, would hold the UI for seconds; the listing is read again instead.
pub const MAX_APPLIED: usize = 200;

/// The device slug every daemon reads as its own.
pub const LOCAL_DEVICE: &str = "local";

/// `path` for comparing two spellings of one folder: the data volume's mount
/// point and macOS's `/private` links are left out.
fn comparable(path: &Path) -> PathBuf {
	let path = user_spelling(path);
	match path.strip_prefix("/private") {
		Ok(rest)
			if ["tmp", "var", "etc"]
				.iter()
				.any(|first| rest.starts_with(first)) =>
		{
			Path::new("/").join(rest)
		}
		_ => path,
	}
}

/// The listing a store holds: which folder, in which order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListingShape {
	pub path: SdPath,
	pub sort: DirectorySortBy,
	pub folders_first: bool,
	pub include_hidden: bool,
}

/// Where a file is, against a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
	/// Directly in it.
	In,
	/// Somewhere else.
	Out,
	/// A content or sidecar path, which names no folder.
	Unknown,
}

/// Whether `path` sits directly in `folder`: the same device, and a parent
/// equal to the folder's path, as React's `filterBatchResources` checks.
pub fn placement(path: &SdPath, folder: &SdPath) -> Placement {
	placement_with(path, folder, &Aliases::default())
}

fn placement_with(path: &SdPath, folder: &SdPath, aliases: &Aliases) -> Placement {
	match (path, folder) {
		(
			SdPath::Physical {
				device_slug: device,
				path,
			},
			SdPath::Physical {
				device_slug: folder_device,
				path: folder,
			},
		) => {
			let here = |slug: &str| slug == LOCAL_DEVICE || aliases.device.as_deref() == Some(slug);
			let same_device = device == folder_device || (here(device) && here(folder_device));
			let parent = path.parent().map(comparable);
			let same_folder = parent.as_ref().is_some_and(|parent| {
				*parent == comparable(folder)
					|| aliases
						.daemon_dir
						.as_ref()
						.is_some_and(|dir| *parent == comparable(dir))
			});
			if same_device && same_folder {
				Placement::In
			} else {
				Placement::Out
			}
		}
		(SdPath::Content { .. } | SdPath::Sidecar { .. }, _) => Placement::Unknown,
		_ => Placement::Out,
	}
}

/// A row's place in the daemon's order, the client's copy of core's
/// `RowKey` (`core/src/ops/files/query/directory_listing.rs`): folders
/// first when they lead, the sort's own value, the shown name lowercased,
/// then the exact name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OrderKey {
	folder: u8,
	rank: i128,
	name: String,
	exact: String,
}

/// The key of `row`, or none for an order the client cannot compute from a
/// row (modified and date taken need the daemon's clock and media facts).
pub fn order_key(sort: DirectorySortBy, folders_first: bool, row: &Row) -> Option<OrderKey> {
	let directories_lead = folders_first || sort == DirectorySortBy::Type;
	let rank = match sort {
		DirectorySortBy::Name | DirectorySortBy::Type => 0,
		DirectorySortBy::Size => -i128::from(row.size),
		DirectorySortBy::Modified | DirectorySortBy::DateTaken => return None,
	};
	let exact = match &row.sd_path {
		SdPath::Physical { path, .. } => path
			.file_name()
			.map(|name| name.to_string_lossy().into_owned()),
		_ => None,
	}
	.unwrap_or_else(|| row.name.to_string());
	Some(OrderKey {
		folder: u8::from(directories_lead && !row.is_dir),
		rank,
		name: shown_name(row, &exact).to_lowercase(),
		exact,
	})
}

/// A file's stem, anything else's whole name, as core's `shown_name`.
fn shown_name(row: &Row, exact: &str) -> String {
	if row.is_dir {
		return exact.to_string();
	}
	Path::new(exact)
		.file_stem()
		.and_then(|stem| stem.to_str())
		.unwrap_or(exact)
		.to_string()
}

/// What applying an event did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
	pub changes: Vec<RowChange>,
	/// Rows moved: indices past an edit shifted.
	pub shifted: bool,
	/// The held rows could not place everything; read the listing again.
	pub refetch: bool,
}

/// Apply `event` to `store`, which holds the listing `shape` names.
pub fn apply(store: &mut RowStore, shape: &ListingShape, event: &LiveEvent) -> Applied {
	apply_with(store, shape, &Aliases::default(), event)
}

/// [`apply`], knowing the folder's other names.
pub fn apply_with(
	store: &mut RowStore,
	shape: &ListingShape,
	aliases: &Aliases,
	event: &LiveEvent,
) -> Applied {
	let mut applied = Applied::default();
	if let LiveEvent::Changed(files) = event {
		if files.len() > MAX_APPLIED {
			// A file now elsewhere costs no sort keys, so its row leaves at
			// once. Anything else is read again, once. A row that left is no
			// reason to read: core may not have dropped the old path yet.
			let mut out = HashSet::new();
			for file in files {
				if placement_with(&file.sd_path, &shape.path, aliases) == Placement::Out {
					out.insert(file.id);
				} else {
					applied.refetch = true;
				}
			}
			// One look over the held rows, not one for each file.
			let held: HashSet<RowId> = (0..store.len())
				.filter_map(|index| store.get(index))
				.map(|row| row.id)
				.filter(|id| out.contains(id))
				.collect();
			for file in files.iter().filter(|file| held.contains(&file.id)) {
				changed(store, shape, aliases, file, &mut applied);
			}
			return applied;
		}
	}
	match event {
		LiveEvent::Refresh => applied.refetch = true,
		LiveEvent::Removed(ids) => {
			for id in ids {
				match store.locate(*id) {
					Some(index) => {
						store.remove(index);
						applied.removed(index);
					}
					// It may be in a page not loaded.
					None if !store.is_complete() => applied.refetch = true,
					None => {}
				}
			}
		}
		LiveEvent::Changed(files) => {
			for file in files {
				changed(store, shape, aliases, file, &mut applied);
			}
		}
	}
	applied
}

fn changed(
	store: &mut RowStore,
	shape: &ListingShape,
	aliases: &Aliases,
	file: &File,
	applied: &mut Applied,
) {
	let row = Row::from(file);
	let held = store.locate(row.id);
	let belongs = match placement_with(&file.sd_path, &shape.path, aliases) {
		Placement::In => shape.include_hidden || !row.name.starts_with('.'),
		Placement::Out => false,
		Placement::Unknown => return,
	};
	if !belongs {
		// Moved out of the folder, or hidden by the listing.
		if let Some(index) = held {
			store.remove(index);
			applied.removed(index);
		}
		return;
	}
	let key_of = |row: &Row| order_key(shape.sort, shape.folders_first, row);
	let Some(key) = key_of(&row) else {
		if let Some(index) = held {
			store.replace(index, row);
			applied.changes.push(RowChange::Updated(index..index + 1));
		}
		applied.refetch = true;
		return;
	};
	match held {
		Some(index) => {
			store.remove(index);
			match store.position(&key, key_of) {
				Some(at) if at == index => {
					store.insert(at, row);
					applied.changes.push(RowChange::Updated(index..index + 1));
				}
				Some(at) => {
					store.insert(at, row);
					applied.removed(index);
					applied.changes.push(RowChange::Inserted(at..at + 1));
				}
				None => {
					// Its new place is in a page not loaded: keep the count
					// right where it was, and read the listing again.
					store.insert(index, row);
					applied.changes.push(RowChange::Updated(index..index + 1));
					applied.refetch = true;
				}
			}
		}
		None => match store.position(&key, key_of) {
			Some(at) => {
				store.insert(at, row);
				applied.shifted = true;
				applied.changes.push(RowChange::Inserted(at..at + 1));
			}
			None => applied.refetch = true,
		},
	}
}

impl Applied {
	fn removed(&mut self, index: usize) {
		self.shifted = true;
		self.changes.push(RowChange::Removed(index..index + 1));
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	fn shape() -> ListingShape {
		ListingShape {
			path: local("/d"),
			sort: DirectorySortBy::Name,
			folders_first: true,
			include_hidden: false,
		}
	}

	fn store(names: &[(&str, EntryKind)]) -> RowStore {
		let mut store = RowStore::new();
		store.set_len(names.len());
		store.fill(
			0,
			names
				.iter()
				.map(|(name, kind)| Row::from(&file(&local("/d"), name, *kind)))
				.collect(),
		);
		store
	}

	fn names(store: &RowStore) -> Vec<String> {
		(0..store.len())
			.map(|i| store.get(i).map(|r| r.name.to_string()).unwrap_or_default())
			.collect()
	}

	#[test]
	fn decodes_file_events() {
		let photo = file(&local("/d"), "a.jpg", EntryKind::File);
		let one = Event::ResourceChanged {
			resource_type: "file".into(),
			resource: serde_json::to_value(&photo).unwrap(),
			metadata: None,
		};
		assert_eq!(decode(&one), Some(LiveEvent::Changed(vec![photo.clone()])));
		let batch = Event::ResourceChangedBatch {
			resource_type: "file".into(),
			resources: serde_json::json!([serde_json::to_value(&photo).unwrap(), {"junk": 1}]),
			metadata: None,
		};
		assert_eq!(decode(&batch), Some(LiveEvent::Changed(vec![photo])));
		let other = Event::ResourceChanged {
			resource_type: "volume".into(),
			resource: serde_json::json!({}),
			metadata: None,
		};
		assert_eq!(decode(&other), None);
	}

	#[test]
	fn decodes_deletes_and_refresh() {
		let id = RowId::from_u128(3);
		let deleted = Event::ResourceDeleted {
			resource_type: "file".into(),
			resource_id: id,
		};
		assert_eq!(decode(&deleted), Some(LiveEvent::Removed(vec![id])));
		let tag = Event::ResourceDeleted {
			resource_type: "tag".into(),
			resource_id: id,
		};
		assert_eq!(decode(&tag), None);
		assert_eq!(decode(&Event::Refresh), Some(LiveEvent::Refresh));
	}

	#[test]
	fn places_the_daemons_spelling_of_a_folder() {
		let folder = SdPath::Physical {
			device_slug: LOCAL_DEVICE.into(),
			path: "/Users/me".into(),
		};
		let row = SdPath::Physical {
			device_slug: "studio".into(),
			path: "/System/Volumes/Data/Users/me/a".into(),
		};
		assert_eq!(placement(&row, &folder), Placement::Out);
		let aliases = Aliases {
			device: Some("studio".into()),
			daemon_dir: None,
		};
		assert_eq!(placement_with(&row, &folder, &aliases), Placement::In);
	}

	/// Files moved away while nothing watched arrive as one large batch.
	#[test]
	fn a_large_batch_removes_rows_that_moved_out() {
		let elsewhere = |n: usize| file(&local("/elsewhere"), &format!("m{n}"), EntryKind::File);
		let event = |held_id: RowId, extra: Option<File>| {
			let mut files: Vec<File> = (0..=MAX_APPLIED).map(elsewhere).collect();
			files[7].id = held_id;
			files.extend(extra);
			LiveEvent::Changed(files)
		};
		let names = [("a", EntryKind::File), ("b", EntryKind::File)];
		let gone = file(&local("/d"), "a", EntryKind::File).id;

		let mut held = store(&names);
		let applied = apply(&mut held, &shape(), &event(gone, None));
		assert_eq!(held.len(), 1);
		assert_eq!(held.get(0).unwrap().name, "b");
		assert_eq!(applied.changes, [RowChange::Removed(0..1)]);
		// The old path may still be listed: reading now could bring it back.
		assert!(!applied.refetch);

		let mut held = store(&names);
		let arrived = file(&local("/d"), "c", EntryKind::File);
		let applied = apply(&mut held, &shape(), &event(gone, Some(arrived)));
		assert_eq!(held.len(), 1);
		assert_eq!(applied.changes, [RowChange::Removed(0..1)]);
		assert!(applied.refetch);
	}

	#[test]
	fn a_large_batch_removes_rows_that_are_not_neighbors() {
		let names: Vec<(&str, EntryKind)> = ["a", "b", "c", "d", "e", "f"]
			.map(|name| (name, EntryKind::File))
			.to_vec();
		let mut files: Vec<File> = (0..=MAX_APPLIED)
			.map(|n| file(&local("/elsewhere"), &format!("m{n}"), EntryKind::File))
			.collect();
		for (at, name) in [(3, "b"), (90, "d"), (150, "f")] {
			files[at].id = file(&local("/d"), name, EntryKind::File).id;
		}
		let mut held = store(&names);
		let applied = apply(&mut held, &shape(), &LiveEvent::Changed(files));
		let left: Vec<_> = (0..held.len())
			.map(|index| held.get(index).unwrap().name.to_string())
			.collect();
		assert_eq!(left, ["a", "c", "e"]);
		// Each index counts the removals before it.
		assert_eq!(
			applied.changes,
			[1, 2, 3].map(|at| RowChange::Removed(at..at + 1))
		);
		assert!(applied.shifted && !applied.refetch);
	}

	#[test]
	fn a_large_batch_is_one_refetch() {
		let files = |dir: &str, count: usize| {
			(0..count)
				.map(|n| file(&local(dir), &format!("f{n}"), EntryKind::File))
				.collect::<Vec<_>>()
		};
		let mut held = store(&[]);
		let event = LiveEvent::Changed(files("/d", MAX_APPLIED + 1));
		let applied = apply(&mut held, &shape(), &event);
		assert!(applied.refetch && applied.changes.is_empty());
		assert_eq!(held.len(), 0);

		// Another folder's walk is not this listing's business.
		let event = LiveEvent::Changed(files("/elsewhere", MAX_APPLIED + 1));
		assert!(!apply(&mut held, &shape(), &event).refetch);

		let event = LiveEvent::Changed(files("/d", 3));
		let applied = apply(&mut held, &shape(), &event);
		assert!(!applied.refetch);
		assert_eq!(held.len(), 3);
	}

	#[test]
	fn places_by_parent_and_device() {
		assert_eq!(placement(&local("/d/a"), &local("/d")), Placement::In);
		assert_eq!(placement(&local("/d/a"), &local("/d/")), Placement::In);
		assert_eq!(placement(&local("/d/e/a"), &local("/d")), Placement::Out);
		let elsewhere = SdPath::Physical {
			device_slug: "phone".into(),
			path: "/d/a".into(),
		};
		assert_eq!(placement(&elsewhere, &local("/d")), Placement::Out);
	}

	#[test]
	fn keys_follow_core_order() {
		let key = |name: &str, kind| {
			order_key(
				DirectorySortBy::Name,
				true,
				&Row::from(&file(&local("/d"), name, kind)),
			)
			.unwrap()
		};
		assert!(key("Zeta", EntryKind::Directory) < key("alpha.txt", EntryKind::File));
		assert!(key("Alpha.txt", EntryKind::File) < key("beta.txt", EntryKind::File));
		// The stem orders before the extension does.
		assert!(key("a.txt", EntryKind::File) < key("a-b.txt", EntryKind::File));
		let row = Row::from(&file(&local("/d"), "a", EntryKind::File));
		assert_eq!(order_key(DirectorySortBy::Modified, false, &row), None);
	}

	#[test]
	fn inserts_renames_and_removes_in_order() {
		let mut held = store(&[
			("Docs", EntryKind::Directory),
			("a.txt", EntryKind::File),
			("c.txt", EntryKind::File),
		]);
		let b = file(&local("/d"), "b.txt", EntryKind::File);
		let applied = apply(&mut held, &shape(), &LiveEvent::Changed(vec![b.clone()]));
		assert_eq!(applied.changes, vec![RowChange::Inserted(2..3)]);
		assert_eq!(names(&held), ["Docs", "a.txt", "b.txt", "c.txt"]);

		// Rename: same id, new name.
		let mut renamed = file(&local("/d"), "a.txt", EntryKind::File);
		renamed.name = "d.txt".into();
		renamed.sd_path = local("/d/d.txt");
		let applied = apply(&mut held, &shape(), &LiveEvent::Changed(vec![renamed]));
		assert_eq!(
			applied.changes,
			vec![RowChange::Removed(1..2), RowChange::Inserted(3..4)]
		);
		assert_eq!(names(&held), ["Docs", "b.txt", "c.txt", "d.txt"]);

		// Moved out of the folder.
		let mut moved = b.clone();
		moved.sd_path = local("/d/Docs/b.txt");
		apply(&mut held, &shape(), &LiveEvent::Changed(vec![moved]));
		assert_eq!(names(&held), ["Docs", "c.txt", "d.txt"]);

		let c = file(&local("/d"), "c.txt", EntryKind::File);
		apply(&mut held, &shape(), &LiveEvent::Removed(vec![c.id]));
		assert_eq!(names(&held), ["Docs", "d.txt"]);

		// Hidden files stay out of a listing without them.
		let hidden = file(&local("/d"), ".secret", EntryKind::File);
		let applied = apply(&mut held, &shape(), &LiveEvent::Changed(vec![hidden]));
		assert!(applied.changes.is_empty());
		assert!(!applied.refetch);
	}

	#[test]
	fn asks_for_a_refetch_when_it_cannot_place_a_row() {
		let mut held = RowStore::new();
		held.set_len(1000);
		held.fill(
			0,
			vec![Row::from(&file(&local("/d"), "a.txt", EntryKind::File))],
		);
		let far = file(&local("/d"), "m.txt", EntryKind::File);
		let applied = apply(&mut held, &shape(), &LiveEvent::Changed(vec![far]));
		assert!(applied.refetch);
		assert_eq!(held.len(), 1000);
		assert!(apply(&mut held, &shape(), &LiveEvent::Refresh).refetch);
	}
}
