//! The source registry: which roots this library indexes, and what drive each
//! one sits on.
//!
//! Registrations live in `library.db` (`entities::source`). This module holds
//! the in-memory half: the matching rules, longest-prefix path resolution, and
//! the record shape the cache keys its partitions on. It performs no I/O, so
//! the arena's read path never waits on a database to answer "which source owns
//! this path".
//!
//! ## Volume-anchored roots
//!
//! A source that sits on a tracked volume stores its root *relative to that
//! volume*, and its absolute root is that path joined onto wherever the volume
//! is mounted right now. A whole-drive source has an empty relative root.
//!
//! This is what replaced fingerprint matching. The registry used to carry a
//! volume fingerprint so a returning drive could be recognised at a new mount
//! point, which duplicated an identity the volume manager already maintains.
//! Anchoring to `volume_uuid` instead makes a remount cost nothing: the volume
//! keeps its identity, the source keeps its relative root, and the absolute
//! path re-derives. A drive that comes back somewhere else is no longer a case
//! anything has to handle.
//!
//! Sources with no volume, which is ordinary for network shares and for roots
//! on media Spacedrive does not track, keep an absolute root and match on it.

use chrono::{DateTime, Utc};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::infra::db::entities::source;
use crate::volume::spelling::{index_spelling, index_spelling_owned};

/// A source's capture policy: what its walk and its watcher record.
///
/// This is the write-time policy and the only one. A filesystem source applies
/// it to both its walk and watcher. Navigation lives in Space items, and display
/// filtering belongs to lenses over a store that captured everything. Serde
/// defaults keep every field optional in the stored JSON, so rows written
/// before a field existed parse as the default.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type)]
pub struct SourceConfig {
	/// Record everything readable, skipping the default rules. The walk and
	/// the watcher both follow this.
	#[serde(default)]
	pub unfiltered: bool,
	/// Where the source's store lives. Placement is intent that travels with
	/// the registration; the serving device resolves it to a directory.
	#[serde(default)]
	pub placement: StorePlacement,
	/// For an on-source store, whether the library keeps a replica so the
	/// catalog answers while the source is disconnected. Recorded intent: the
	/// copy itself is the offline-copy phase of the Add to Library plan.
	#[serde(default = "SourceConfig::default_true")]
	pub keep_offline_copy: bool,
	/// Identify the bytes behind each record once a walk lands, so duplicates
	/// and integrity evidence exist without a separate gesture. The one
	/// processing job a source can opt out of today; the path-policy system
	/// owns finer-grained processing when it lands.
	#[serde(default = "SourceConfig::default_true")]
	pub identify_content: bool,
	/// Kept out of the library's source list because a registered client
	/// tracked it for a binding. The owner still lists it with
	/// `include_hidden`, and adding the folder by hand makes it visible.
	#[serde(default)]
	pub hidden: bool,
}

/// Written by hand so `Default` and the serde defaults agree: a row with no
/// config and a record with no settings yet are the same source.
impl Default for SourceConfig {
	fn default() -> Self {
		Self {
			unfiltered: false,
			placement: StorePlacement::InLibrary,
			keep_offline_copy: true,
			identify_content: true,
			hidden: false,
		}
	}
}

impl SourceConfig {
	fn default_true() -> bool {
		true
	}

	pub fn from_json(json: &str) -> Self {
		serde_json::from_str(json).unwrap_or_default()
	}

	pub fn to_json(&self) -> String {
		serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
	}
}

/// Where a source's catalog lives.
///
/// Both placements hold one store format under the same ingest, query and
/// durability rules. Placement selects the store's home and nothing else: a
/// source placed on its origin is still registered in the library.
#[derive(
	Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum StorePlacement {
	/// Under the daemon's data directory, in `sources/<id>/`.
	#[default]
	InLibrary,
	/// Beneath the source root, in `.spacedrive/sources/<id>/`, so the
	/// catalog travels with the drive.
	OnSource,
}

/// The directory a source's store lives in, resolved for this machine.
///
/// `root` is the source's absolute root as mounted now, so an on-source
/// store follows its volume across remounts. `None` when the placement needs
/// a root this machine does not have: an on-source store of a drive that is
/// away has no directory here.
pub fn store_dir(
	placement: StorePlacement,
	in_library: &crate::infra::source_dirs::SourceDirs,
	id: Uuid,
	root: &Path,
) -> Option<PathBuf> {
	match placement {
		StorePlacement::InLibrary => Some(in_library.source_dir(id)),
		StorePlacement::OnSource if root.as_os_str().is_empty() => None,
		StorePlacement::OnSource => Some(on_source_stores_dir(root).join(id.simple().to_string())),
	}
}

/// Where a source root keeps the stores placed on it.
pub fn on_source_stores_dir(root: &Path) -> PathBuf {
	root.join(crate::config::MANAGED_DIR).join("sources")
}

/// The drive a source is being registered against.
#[derive(Debug, Clone)]
pub struct VolumeAnchor {
	pub uuid: Uuid,
	/// Where the volume is mounted right now.
	pub mount_point: PathBuf,
}

/// A registered source, as the cache and the UI see it.
#[derive(Debug, Clone)]
pub struct SourceRecord {
	/// Stable identity. Keys the source's directory under `SourceDirs`.
	pub id: Uuid,
	pub name: String,
	/// Absolute root as currently mounted, or empty when the anchoring volume
	/// is not attached and the source therefore has no location on this machine
	/// right now. Derived, so it changes across remounts while the record does
	/// not. See [`SourceRecord::is_locatable`].
	pub root: PathBuf,
	/// The folder an unanchored root led to when this record was loaded or
	/// registered, and so the folder its catalog is taken to be of. A symlink
	/// can be pointed elsewhere later, so where it leads now does not say.
	/// `None` when the root led nowhere, and for an anchored source. Held in
	/// memory only, and only macOS resolves roots.
	pub led_to: Option<PathBuf>,
	/// The durable half of the root: a path within the volume, or the absolute
	/// path when there is no volume. Empty for a whole-drive source.
	pub relative_root: String,
	pub volume_uuid: Option<Uuid>,
	pub created_at: DateTime<Utc>,
	pub last_seen_at: DateTime<Utc>,
	/// Records at last snapshot, so a listing can show a count without
	/// restoring anything.
	pub record_count: Option<u64>,
	pub directory_count: Option<u64>,
	pub total_bytes: Option<u64>,
	/// Distinct sets of bytes, which is fewer than `record_count` wherever the
	/// source holds the same file twice.
	pub content_count: Option<u64>,
	/// Bytes remaining if every within-source duplicate collapsed to one copy.
	pub unique_bytes: Option<u64>,
	/// The capture policy, persisted in the row's config column. The watcher
	/// follows it the same as the walk: a policy that differed between the
	/// two made live changes silently vanish from directories the rules
	/// dislike (temp, cache) on archival sources.
	pub config: SourceConfig,
}

/// Which volume index a path belongs to.
///
/// A partition is a property of the drive rather than of a registration: one
/// drive, one map, whatever is persisted off it. Keying it by source id instead
/// is what made a source nested inside another fork the index rather than
/// narrow it, down to minting a second uuid for the same file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VolumeKey {
	/// A volume Spacedrive has a record for, which is every mount it can see,
	/// network shares included.
	Id(Uuid),
	/// A filesystem with no volume record, identified by where it begins. Rare
	/// enough to be a fallback rather than a second way of doing this.
	Path(PathBuf),
	/// Paths on nothing tracked at all.
	Scratch,
}

/// Namespace for volume index ids. Changing it renames every index's directory
/// on disk, so it is pinned by a test.
const VOLUME_INDEX_NAMESPACE: Uuid = Uuid::from_u128(0x9f2c_4e77_1b3a_4d58_9c21_6f0e_7a84_bd39);

impl VolumeKey {
	/// A stable id, so an index can own a directory without a registry row of
	/// its own. Derived rather than minted: the same drive is the same index on
	/// every run.
	pub fn id(&self) -> Uuid {
		match self {
			Self::Id(uuid) => Uuid::new_v5(&VOLUME_INDEX_NAMESPACE, uuid.as_bytes()),
			Self::Path(path) => {
				Uuid::new_v5(&VOLUME_INDEX_NAMESPACE, path.to_string_lossy().as_bytes())
			}
			Self::Scratch => Uuid::nil(),
		}
	}
}

impl SourceRecord {
	/// Rebuild from a stored row, resolving the absolute root against wherever
	/// the anchoring volume is mounted now.
	///
	/// A row whose volume is absent resolves to its relative root on its own,
	/// which is the drive-in-a-drawer case: the record stands, its snapshot
	/// still restores, and nothing on disk answers.
	///
	/// An unanchored root is read with its symlinks resolved and in the
	/// index's spelling, so a row written as `/Users/me` or through a symlink
	/// still matches the paths callers hand in, and tracking the folder again
	/// finds it. The row takes that spelling the next time it is saved. A
	/// root that cannot be resolved, on a drive that is away, is only
	/// respelled.
	pub fn from_row(row: source::Model, mount_point: Option<&Path>) -> Self {
		let mut relative_root = row.root.unwrap_or_default();
		let mut led_to = None;
		if row.volume_uuid.is_none() {
			let stored = Path::new(&relative_root);
			// A relative root would resolve against the working directory.
			if stored.is_absolute() {
				if cfg!(target_os = "macos") {
					led_to = stored.canonicalize().ok().map(index_spelling_owned);
				}
				let spelled = led_to
					.clone()
					.unwrap_or_else(|| index_spelling(stored).into_owned());
				if spelled != stored {
					relative_root = spelled.to_string_lossy().into_owned();
				}
			}
		}
		let root = match (row.volume_uuid, mount_point) {
			(Some(_), Some(mount)) => join_relative(mount, &relative_root),
			_ => PathBuf::from(&relative_root),
		};
		Self {
			id: row.uuid,
			name: row.name,
			root,
			led_to,
			relative_root,
			volume_uuid: row.volume_uuid,
			created_at: row.created_at,
			last_seen_at: row.last_seen_at,
			record_count: row.record_count.map(|c| c.max(0) as u64),
			directory_count: row.directory_count.map(|c| c.max(0) as u64),
			total_bytes: row.total_bytes.map(|b| b.max(0) as u64),
			content_count: row.content_count.map(|c| c.max(0) as u64),
			unique_bytes: row.unique_bytes.map(|b| b.max(0) as u64),
			config: SourceConfig::from_json(&row.config),
		}
	}
}

impl SourceRecord {
	/// Whether this source has an absolute path on this machine right now.
	///
	/// A volume-anchored source whose volume is absent has no root to give, and
	/// an empty path is not a location: `Path::starts_with` accepts it for
	/// every path on the system, so a record left in that state would capture
	/// every lookup that nothing else claimed. That is how a drive in a drawer
	/// came to own the browse of an unrelated folder, and then had its index
	/// replaced by that folder's contents.
	pub fn is_locatable(&self) -> bool {
		!self.root.as_os_str().is_empty()
	}

	/// The anchoring volume's mount point, recovered from the resolved root
	/// by removing the source-relative part. `None` for an unanchored source
	/// or one whose volume is not attached right now.
	///
	/// The root was produced by joining the mount with `relative_root`, so
	/// stripping the same number of components inverts it exactly.
	pub fn anchored_mount_point(&self) -> Option<PathBuf> {
		self.volume_uuid?;
		if !self.is_locatable() {
			return None;
		}
		if self.relative_root.is_empty() {
			return Some(self.root.clone());
		}
		let depth = self.relative_root.split('/').count();
		let mut mount = self.root.clone();
		for _ in 0..depth {
			if !mount.pop() {
				return None;
			}
		}
		Some(mount)
	}
}

fn join_relative(mount_point: &Path, relative: &str) -> PathBuf {
	if relative.is_empty() {
		mount_point.to_path_buf()
	} else {
		mount_point.join(relative)
	}
}

/// The relative root a path implies within a volume, or `None` when the path
/// is not under that mount point at all.
fn relative_to(mount_point: &Path, root: &Path) -> Option<String> {
	let relative = root.strip_prefix(mount_point).ok()?;
	Some(
		relative
			.to_string_lossy()
			.replace(std::path::MAIN_SEPARATOR, "/"),
	)
}

fn display_name(root: &Path) -> String {
	root.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_else(|| root.to_string_lossy().into_owned())
}

/// The set of registered sources, in memory.
///
/// Pure: every mutator returns the record that changed, and the caller writes
/// it. Persistence belongs to whoever holds the library, which this does not.
#[derive(Debug, Default)]
pub struct SourceRegistry {
	sources: Vec<SourceRecord>,
}

impl SourceRegistry {
	/// Seed from stored rows. `mount_point_of` resolves a volume uuid to where
	/// that volume is mounted now, and returns `None` for a volume that is not
	/// attached.
	///
	/// A root stored through a symlink is read as its target, unless another
	/// row already stands there. That row keeps answering for the folder, and
	/// the one behind the symlink keeps the path it was stored with. Of several
	/// symlinks to one folder no row stands at, the most recently seen row
	/// takes it.
	pub fn from_rows(
		rows: Vec<source::Model>,
		mount_point_of: impl Fn(Uuid) -> Option<PathBuf>,
	) -> Self {
		Self::from_rows_of(rows, mount_point_of, |_| None)
	}

	/// [`Self::from_rows`], where `folder_of` answers the folder a source's
	/// catalog is known to be of. For a root stored through a symlink that
	/// folder is used instead of the one the symlink leads to now.
	pub fn from_rows_of(
		rows: Vec<source::Model>,
		mount_point_of: impl Fn(Uuid) -> Option<PathBuf>,
		folder_of: impl Fn(Uuid) -> Option<PathBuf>,
	) -> Self {
		let (stored, mut sources): (Vec<Option<PathBuf>>, Vec<SourceRecord>) = rows
			.into_iter()
			.map(|row| {
				let stored = match (&row.root, row.volume_uuid) {
					(Some(root), None) => Some(index_spelling(Path::new(root)).into_owned()),
					_ => None,
				};
				let mount = row.volume_uuid.and_then(&mount_point_of);
				let mut record = SourceRecord::from_row(row, mount.as_deref());
				if let Some(folder) = folder_of(record.id).filter(|_| stored.is_some()) {
					if record.led_to.is_none() {
						// A symlink that leads nowhere now keeps its stored path,
						// and its folder is still known when it leads somewhere
						// again. A plain path that is missing is its own folder,
						// whatever an outdated descriptor says.
						if record.root.ancestors().any(Path::is_symlink) {
							record.led_to = Some(folder);
						}
					} else if record.led_to != stored {
						record.relative_root = folder.to_string_lossy().into_owned();
						record.root = folder.clone();
						record.led_to = Some(folder);
					}
				}
				(stored, record)
			})
			.unzip();

		// The stored path of each row that was read as another one.
		let linked = |index: usize| {
			stored[index]
				.as_ref()
				.filter(|stored| **stored != sources[index].root)
		};
		let kept: Vec<(usize, PathBuf)> = (0..sources.len())
			.filter_map(|index| Some((index, linked(index)?)))
			.filter(|(index, _)| {
				let seen = |index: usize| (sources[index].last_seen_at, index);
				(0..sources.len()).any(|other| {
					other != *index
						&& sources[other].root == sources[*index].root
						&& (linked(other).is_none() || seen(other) > seen(*index))
				})
			})
			.map(|(index, stored)| (index, stored.clone()))
			.collect();
		for (index, stored) in kept {
			sources[index].relative_root = stored.to_string_lossy().into_owned();
			sources[index].root = stored;
		}
		Self { sources }
	}

	/// Register a root, or refresh an existing registration.
	///
	/// Matching is by anchor: a volume-backed source is the same source when it
	/// is the same volume and the same path within it, whatever the mount point
	/// happens to be today. An unanchored source matches on its absolute root.
	///
	/// On macOS a volume can be found for one registration of a folder and
	/// not for another, so when only one side is anchored the absolute root
	/// decides, and the record keeps the anchor it has. When several records
	/// match, the most recently seen one answers, as in [`Self::resolve`].
	pub fn register(&mut self, root: &Path, volume: Option<&VolumeAnchor>) -> SourceRecord {
		self.register_with(root, volume, None).0
	}

	/// The durable key a root registers under: its path within the anchoring
	/// volume, or its absolute path when the anchor cannot produce it. The
	/// anchor returned is the one that applies: a root that is not under the
	/// mount point it claims to be on is a caller error, and anchoring it
	/// anyway would bind the source to a volume that cannot produce its path,
	/// so it falls back to unanchored.
	pub fn key_for<'a>(
		root: &Path,
		volume: Option<&'a VolumeAnchor>,
	) -> (String, Option<&'a VolumeAnchor>) {
		let relative_root = match volume {
			Some(anchor) => relative_to(&anchor.mount_point, root),
			None => None,
		};
		let anchor = relative_root.as_ref().and(volume);
		let key = relative_root.unwrap_or_else(|| root.to_string_lossy().into_owned());
		(key, anchor)
	}

	/// The record a root registers as, if it is registered.
	fn registered(&self, root: &Path, key: &str, volume_uuid: Option<Uuid>) -> Option<usize> {
		self.sources
			.iter()
			.enumerate()
			.filter(|(_, source)| {
				(source.volume_uuid == volume_uuid && source.relative_root == key)
					|| (cfg!(target_os = "macos")
						&& source.root == root
						&& (source.volume_uuid.is_none() || volume_uuid.is_none()))
			})
			.max_by_key(|(_, source)| source.last_seen_at)
			.map(|(position, _)| position)
	}

	/// Whether [`Self::register`] would refresh a record rather than add one.
	pub fn holds(&self, root: &Path, volume: Option<&VolumeAnchor>) -> bool {
		let root = &*index_spelling(root);
		let (key, anchor) = Self::key_for(root, volume);
		self.registered(root, &key, anchor.map(|a| a.uuid))
			.is_some()
	}

	/// [`Self::register`], minting the new record under `adopt` when a store
	/// already carries that identity for this root. An existing registration
	/// still wins: the id a library already holds is the one its policies
	/// and bookmarks point at. An identity another record already holds is
	/// not adopted, since two records with one id are one row. The flag says
	/// whether the record was already registered, so the caller can tell a
	/// refresh from a first add.
	pub fn register_with(
		&mut self,
		root: &Path,
		volume: Option<&VolumeAnchor>,
		adopt: Option<Uuid>,
	) -> (SourceRecord, bool) {
		let now = Utc::now();
		let root = &*index_spelling(root);
		let (key, anchor) = Self::key_for(root, volume);

		let volume_uuid = anchor.map(|a| a.uuid);
		if let Some(position) = self.registered(root, &key, volume_uuid) {
			let record = &mut self.sources[position];
			record.root = root.to_path_buf();
			record.led_to = record.volume_uuid.is_none().then(|| root.to_path_buf());
			record.last_seen_at = now;
			return (record.clone(), true);
		}

		let record = SourceRecord {
			id: adopt
				.filter(|id| self.by_id(*id).is_none())
				.unwrap_or_else(Uuid::now_v7),
			name: display_name(root),
			root: root.to_path_buf(),
			led_to: volume_uuid.is_none().then(|| root.to_path_buf()),
			relative_root: key,
			volume_uuid,
			created_at: now,
			last_seen_at: now,
			record_count: None,
			directory_count: None,
			total_bytes: None,
			content_count: None,
			unique_bytes: None,
			config: SourceConfig::default(),
		};
		self.sources.push(record.clone());
		(record, false)
	}

	/// The drive a source sits on, and where it begins.
	///
	/// An anchored source's volume begins at the anchor's mount point, full
	/// stop. Deriving it from the shortest registered source root made the
	/// answer depend on what happened to be registered: with only a nested
	/// source on a drive, the partition root collapsed to that source, and
	/// the snapshot written under it disagreed with the mount the tracked
	/// volume resolved on the next restore. For unanchored sources the
	/// outermost registered root still stands in, which is what makes a
	/// source inside a network share join the share's map rather than start a
	/// second one; registration order does not matter because this is asked
	/// of the registry rather than remembered on the record.
	pub fn volume_of(&self, record: &SourceRecord) -> (VolumeKey, PathBuf) {
		if let Some(uuid) = record.volume_uuid {
			let mount = record
				.anchored_mount_point()
				.or_else(|| {
					self.sources
						.iter()
						.filter(|source| source.volume_uuid == Some(uuid))
						.find_map(SourceRecord::anchored_mount_point)
				})
				.unwrap_or_else(|| record.root.clone());
			return (VolumeKey::Id(uuid), mount);
		}

		let outermost = self
			.sources
			.iter()
			.filter(|source| {
				source.volume_uuid.is_none()
					&& source.is_locatable()
					&& record.root.starts_with(&source.root)
			})
			.map(|source| source.root.clone())
			.min_by_key(|root| root.as_os_str().len())
			.unwrap_or_else(|| record.root.clone());

		(VolumeKey::Path(outermost.clone()), outermost)
	}

	/// All registered sources.
	pub fn all(&self) -> &[SourceRecord] {
		&self.sources
	}

	/// The registered source whose root is the longest prefix of `path`.
	///
	/// Two records can share a root when a volume is replaced by another at the
	/// same mount point, so the most recently seen of those wins.
	pub fn resolve(&self, path: &Path) -> Option<&SourceRecord> {
		let path = index_spelling(path);
		self.sources
			.iter()
			.filter(|source| source.is_locatable() && path.starts_with(&source.root))
			.max_by_key(|source| (source.root.as_os_str().len(), source.last_seen_at))
	}

	/// Look up a source by id.
	pub fn by_id(&self, id: Uuid) -> Option<&SourceRecord> {
		self.sources.iter().find(|source| source.id == id)
	}

	/// Point every source anchored to a volume at that volume's new mount
	/// point, returning what changed so the caller can persist it.
	///
	/// Roots also resolve at library attach, which covers a drive that moved
	/// while the daemon was down. This covers one that moves while it is up,
	/// and it wants a `VolumeEvent::VolumeMountChanged` subscriber, which
	/// nothing has yet.
	pub fn remount(&mut self, volume_uuid: Uuid, mount_point: &Path) -> Vec<SourceRecord> {
		let now = Utc::now();
		self.sources
			.iter_mut()
			.filter(|source| source.volume_uuid == Some(volume_uuid))
			.map(|source| {
				source.root = join_relative(mount_point, &source.relative_root);
				source.last_seen_at = now;
				source.clone()
			})
			.collect()
	}

	/// Point a source at a new root, keeping its identity, name, settings and
	/// counts, and return the changed record to persist.
	///
	/// The anchor is recomputed the way a registration computes it, so a root
	/// under `volume`'s mount point is stored relative to it and anything else
	/// stands on its absolute path. Refuses with `None` when another source of
	/// this registry already holds that anchor, since two records with one key
	/// are one source.
	pub fn relocate(
		&mut self,
		id: Uuid,
		root: &Path,
		volume: Option<&VolumeAnchor>,
	) -> Option<SourceRecord> {
		let root = &*index_spelling(root);
		let (key, anchor) = Self::key_for(root, volume);
		let volume_uuid = anchor.map(|a| a.uuid);
		if self.sources.iter().any(|source| {
			source.id != id && source.volume_uuid == volume_uuid && source.relative_root == key
		}) {
			return None;
		}
		let record = self.sources.iter_mut().find(|source| source.id == id)?;
		record.root = root.to_path_buf();
		record.led_to = volume_uuid.is_none().then(|| root.to_path_buf());
		record.relative_root = key;
		record.volume_uuid = volume_uuid;
		record.last_seen_at = Utc::now();
		Some(record.clone())
	}

	/// Record what the last snapshot held, so listings can show a size without
	/// loading one.
	pub fn update_stats(
		&mut self,
		id: Uuid,
		counts: crate::ops::indexing::SourceCounts,
	) -> Option<SourceRecord> {
		let record = self.sources.iter_mut().find(|source| source.id == id)?;
		record.record_count = Some(counts.records);
		record.directory_count = Some(counts.directories);
		record.total_bytes = Some(counts.bytes);
		record.content_count = Some(counts.contents);
		record.unique_bytes = Some(counts.unique_bytes);
		record.last_seen_at = Utc::now();
		Some(record.clone())
	}

	/// Update a source's capture policy, returning the changed record to
	/// persist.
	pub fn set_config(&mut self, id: Uuid, config: SourceConfig) -> Option<SourceRecord> {
		let record = self.sources.iter_mut().find(|source| source.id == id)?;
		record.config = config;
		Some(record.clone())
	}

	/// Rename a source, returning the changed record to persist.
	pub fn set_name(&mut self, id: Uuid, name: String) -> Option<SourceRecord> {
		let record = self.sources.iter_mut().find(|source| source.id == id)?;
		record.name = name;
		Some(record.clone())
	}

	/// Put a record back as it was, for a change that could not be saved.
	pub fn restore(&mut self, record: SourceRecord) -> Option<()> {
		let slot = self
			.sources
			.iter_mut()
			.find(|source| source.id == record.id)?;
		*slot = record;
		Some(())
	}

	/// Drop a registration. The caller owns deleting the source's directory.
	pub fn remove(&mut self, id: Uuid) -> Option<SourceRecord> {
		let index = self.sources.iter().position(|source| source.id == id)?;
		Some(self.sources.remove(index))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn anchor(mount: &str) -> VolumeAnchor {
		VolumeAnchor {
			uuid: Uuid::from_u128(1),
			mount_point: PathBuf::from(mount),
		}
	}

	/// A volume can be found for one add of a folder and not for the next.
	/// Either order is the same source, and the record keeps its anchor.
	#[cfg(target_os = "macos")]
	#[test]
	fn a_folder_added_with_and_without_its_volume_is_one_source() {
		let drive = anchor("/Volumes/Archive");
		let root = Path::new("/Volumes/Archive/Photos");
		for (first, second) in [(None, Some(&drive)), (Some(&drive), None)] {
			let mut registry = SourceRegistry::default();
			let (added, _) = registry.register_with(root, first, None);
			let (again, existed) = registry.register_with(root, second, None);

			assert!(existed);
			assert_eq!(again.id, added.id);
			assert_eq!(again.volume_uuid, added.volume_uuid);
			assert_eq!(again.relative_root, added.relative_root);
			assert_eq!(registry.all().len(), 1);
		}
	}

	/// A row stored through a symlink, with no volume, is read as the folder
	/// it points at, so adding the folder again finds it.
	#[cfg(target_os = "macos")]
	#[test]
	fn an_unanchored_row_stored_through_a_symlink_is_found_by_its_target() {
		let dir = tempfile::tempdir().expect("temp dir");
		let real = dir.path().join("real");
		std::fs::create_dir(&real).expect("mkdir");
		// As `sources.track` hands it over, with no symlink left in it.
		let real = real.canonicalize().expect("canonicalize");
		let alias = dir.path().join("alias");
		std::os::unix::fs::symlink(&real, &alias).expect("symlink");
		let stored = SourceRecord {
			config: SourceConfig::default(),
			..SourceRegistry::default().register(&real, None)
		};
		let row = source::Model {
			id: 1,
			uuid: stored.id,
			name: "Photos".to_string(),
			data_type: source::FILESYSTEM_DATA_TYPE.to_string(),
			adapter_id: None,
			config: "{}".to_string(),
			root: Some(alias.to_string_lossy().into_owned()),
			volume_uuid: None,
			record_count: None,
			directory_count: None,
			total_bytes: None,
			content_count: None,
			unique_bytes: None,
			last_indexed_at: None,
			status: "idle".to_string(),
			trust_tier: "authored".to_string(),
			created_at: stored.created_at,
			last_seen_at: stored.last_seen_at,
		};
		let mut registry = SourceRegistry::from_rows(vec![row], |_| None);

		let (again, existed) = registry.register_with(&real, None, None);
		assert!(existed);
		assert_eq!(again.id, stored.id);
		assert_eq!(again.root, stored.root);
	}

	/// Rows read as one folder: the row that stands there answers for it
	/// whichever was seen last, and every row stays. With only symlinks to
	/// the folder, the one seen last answers.
	#[cfg(target_os = "macos")]
	#[test]
	fn rows_that_resolve_to_one_folder_keep_one_answer() {
		let dir = tempfile::tempdir().expect("temp dir");
		let real = dir.path().join("real");
		std::fs::create_dir(&real).expect("mkdir");
		let real = real.canonicalize().expect("canonicalize");
		let row = |id: u128, root: &Path, seen: i64| source::Model {
			id: id as i32,
			uuid: Uuid::from_u128(id),
			name: "Photos".to_string(),
			data_type: source::FILESYSTEM_DATA_TYPE.to_string(),
			adapter_id: None,
			config: "{}".to_string(),
			root: Some(root.to_string_lossy().into_owned()),
			volume_uuid: None,
			record_count: None,
			directory_count: None,
			total_bytes: None,
			content_count: None,
			unique_bytes: None,
			last_indexed_at: None,
			status: "idle".to_string(),
			trust_tier: "authored".to_string(),
			created_at: Utc::now(),
			last_seen_at: DateTime::from_timestamp(seen, 0).expect("time"),
		};
		let link = |name: &str| {
			let link = dir.path().join(name);
			std::os::unix::fs::symlink(&real, &link).expect("symlink");
			link
		};
		let (a, b) = (link("a"), link("b"));
		for (rows, answers) in [
			(vec![row(1, &a, 10), row(2, &real, 20)], 2),
			(vec![row(1, &a, 20), row(2, &real, 10)], 2),
			(vec![row(1, &a, 20), row(2, &b, 10)], 1),
		] {
			let mut registry = SourceRegistry::from_rows(rows, |_| None);
			let answer = registry.resolve(&real.join("x")).expect("owned").id;
			assert_eq!(answer, Uuid::from_u128(answers));
			let (again, existed) = registry.register_with(&real, None, None);
			assert!(existed);
			assert_eq!(again.id, answer, "one rule for both lookups");
			assert_eq!(registry.all().len(), 2);
		}
	}

	/// Two records with one id would share one row and one store.
	#[test]
	fn an_identity_registered_at_another_root_is_not_adopted() {
		let mut registry = SourceRegistry::default();
		let first = registry.register(Path::new("/srv/a"), None);
		let (second, existed) = registry.register_with(Path::new("/srv/b"), None, Some(first.id));
		assert!(!existed);
		assert_ne!(second.id, first.id);
	}

	/// The config column predates the struct, so rows holding `{}` or later
	/// JSON with fields this build does not know must parse to defaults
	/// rather than fail: a policy that cannot be read would silently become
	/// a different policy.
	#[test]
	fn capture_policy_survives_the_json_round_trip() {
		assert!(!SourceConfig::from_json("{}").unfiltered);
		assert!(!SourceConfig::from_json("not json").unfiltered);
		assert!(SourceConfig::from_json(r#"{"unfiltered":true,"later_field":1}"#).unfiltered);

		let config = SourceConfig {
			unfiltered: true,
			..SourceConfig::default()
		};
		assert!(SourceConfig::from_json(&config.to_json()).unfiltered);

		// Rows written before placement existed are in-library stores that
		// keep an offline copy and identify content, which is what every
		// source did until the fields existed.
		let old = SourceConfig::from_json(r#"{"unfiltered":false}"#);
		assert_eq!(old.placement, StorePlacement::InLibrary);
		assert!(old.keep_offline_copy);
		assert!(old.identify_content);
		assert_eq!(old, SourceConfig::default(), "one notion of unset");
		let placed = SourceConfig::from_json(r#"{"placement":"on_source"}"#);
		assert_eq!(placed.placement, StorePlacement::OnSource);
	}

	/// An anchored source's volume begins at the anchor's mount, in every
	/// registration order. When the shortest registered root stood in for the
	/// mount, a machine whose only source was the home directory resolved the
	/// whole data volume's root to the home directory, and the snapshot
	/// written under that root disagreed with the mount on the next restore.
	#[test]
	fn a_nested_source_never_redefines_its_volume_root() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/System/Volumes/Data");

		let nested = registry.register(
			Path::new("/System/Volumes/Data/Users/someone"),
			Some(&drive),
		);
		let (key, mount) = registry.volume_of(&nested);
		assert_eq!(key, VolumeKey::Id(drive.uuid));
		assert_eq!(
			mount,
			PathBuf::from("/System/Volumes/Data"),
			"the anchor's mount decides the volume root, not the source"
		);

		// Registering a second, deeper source changes nothing.
		let deeper = registry.register(
			Path::new("/System/Volumes/Data/Users/someone/Downloads"),
			Some(&drive),
		);
		let (_, mount) = registry.volume_of(&deeper);
		assert_eq!(mount, PathBuf::from("/System/Volumes/Data"));
		let (_, mount) = registry.volume_of(&nested);
		assert_eq!(mount, PathBuf::from("/System/Volumes/Data"));
	}

	/// R8 "Same volume, nested roots, reversed registration order".
	///
	/// The deeper root registered first changes nothing either: the volume
	/// boundary is the anchor's mount, whichever registration came first, so
	/// the two sources share one map and one snapshot slot.
	#[test]
	fn reversed_registration_order_keeps_one_volume_boundary() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/System/Volumes/Data");

		let deeper = registry.register(
			Path::new("/System/Volumes/Data/Users/someone/Downloads"),
			Some(&drive),
		);
		let (deeper_key, deeper_mount) = registry.volume_of(&deeper);
		assert_eq!(deeper_key, VolumeKey::Id(drive.uuid));
		assert_eq!(deeper_mount, PathBuf::from("/System/Volumes/Data"));

		let outer = registry.register(
			Path::new("/System/Volumes/Data/Users/someone"),
			Some(&drive),
		);
		assert_ne!(outer.id, deeper.id, "two roots, two registrations");
		let (outer_key, outer_mount) = registry.volume_of(&outer);
		assert_eq!(outer_key, deeper_key, "one drive, one key");
		assert_eq!(outer_mount, deeper_mount);
		assert_eq!(
			registry.volume_of(&deeper).1,
			deeper_mount,
			"the earlier registration keeps its boundary once the outer root arrives"
		);
		assert_eq!(deeper.relative_root, "Users/someone/Downloads");
		assert_eq!(outer.relative_root, "Users/someone");
	}

	#[test]
	fn a_remount_keeps_the_source() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/Volumes/Archive");
		let first = registry.register(Path::new("/Volumes/Archive"), Some(&drive));
		assert_eq!(
			first.relative_root, "",
			"a whole drive has no path within itself"
		);

		// The same drive comes back one mount point over. The volume manager
		// kept its uuid, so the source needs no evidence of its own.
		let moved = anchor("/Volumes/Archive 1");
		let again = registry.register(Path::new("/Volumes/Archive 1"), Some(&moved));
		assert_eq!(again.id, first.id);
		assert_eq!(again.root, PathBuf::from("/Volumes/Archive 1"));
		assert_eq!(registry.all().len(), 1);
	}

	#[test]
	fn a_different_drive_at_the_same_mount_point_is_a_different_source() {
		let mut registry = SourceRegistry::default();
		let first = registry.register(
			Path::new("/Volumes/Archive"),
			Some(&anchor("/Volumes/Archive")),
		);

		let other = VolumeAnchor {
			uuid: Uuid::from_u128(2),
			mount_point: PathBuf::from("/Volumes/Archive"),
		};
		let second = registry.register(Path::new("/Volumes/Archive"), Some(&other));

		assert_ne!(
			second.id, first.id,
			"a mount point is where a drive is, not what it is"
		);
		assert_eq!(registry.all().len(), 2);
	}

	#[test]
	fn folders_on_one_drive_are_distinct_sources() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/Volumes/Archive");
		let photos = registry.register(Path::new("/Volumes/Archive/Photos"), Some(&drive));
		let video = registry.register(Path::new("/Volumes/Archive/Video"), Some(&drive));

		assert_ne!(photos.id, video.id);
		assert_eq!(photos.relative_root, "Photos");
		assert_eq!(video.relative_root, "Video");

		// Both follow the drive without being re-registered.
		let moved = registry.remount(drive.uuid, Path::new("/Volumes/Archive 1"));
		assert_eq!(moved.len(), 2);
		assert_eq!(
			registry.by_id(photos.id).unwrap().root,
			PathBuf::from("/Volumes/Archive 1/Photos")
		);
	}

	/// A drive in a drawer owns nothing on this machine.
	///
	/// Its record resolves to an empty root, and an empty path is a prefix of
	/// every path, so without this it claims every lookup nothing else does.
	/// Downstream that means an unrelated browse lands in the detached
	/// source's partition and its snapshot is saved from those contents.
	#[test]
	fn a_source_whose_volume_is_absent_claims_nothing() {
		let row = source::Model {
			id: 1,
			uuid: Uuid::from_u128(9),
			name: "Archive".to_string(),
			data_type: source::FILESYSTEM_DATA_TYPE.to_string(),
			adapter_id: None,
			config: "{}".to_string(),
			// A whole-drive source: its path within the volume is empty, so
			// with no mount point there is nothing to join it onto.
			root: Some(String::new()),
			volume_uuid: Some(Uuid::from_u128(1)),
			record_count: Some(2_000_000),
			directory_count: None,
			total_bytes: None,
			content_count: None,
			unique_bytes: None,
			last_indexed_at: None,
			status: "idle".to_string(),
			trust_tier: "authored".to_string(),
			created_at: Utc::now(),
			last_seen_at: Utc::now(),
		};

		let registry = SourceRegistry::from_rows(vec![row], |_| None);
		let record = &registry.all()[0];
		assert!(!record.is_locatable());
		assert_eq!(
			record.record_count,
			Some(2_000_000),
			"the record still stands"
		);

		assert!(registry.resolve(Path::new("/Users/me/Desktop")).is_none());
		assert!(registry.resolve(Path::new("/anything/at/all")).is_none());
	}

	#[test]
	fn longest_prefix_wins_resolution() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/Volumes/Archive");
		let whole = registry.register(Path::new("/Volumes/Archive"), Some(&drive));
		let photos = registry.register(Path::new("/Volumes/Archive/Photos"), Some(&drive));

		assert_eq!(
			registry
				.resolve(Path::new("/Volumes/Archive/Photos/x.jpg"))
				.unwrap()
				.id,
			photos.id
		);
		assert_eq!(
			registry
				.resolve(Path::new("/Volumes/Archive/Video/x.mov"))
				.unwrap()
				.id,
			whole.id
		);
		assert!(registry.resolve(Path::new("/elsewhere")).is_none());
	}

	#[test]
	fn a_root_outside_its_claimed_volume_is_not_anchored() {
		let mut registry = SourceRegistry::default();
		// Anchoring this would bind the source to a volume that cannot produce
		// its path, so the record stands on its absolute root instead.
		let record = registry.register(
			Path::new("/srv/me/Notes"),
			Some(&anchor("/Volumes/Archive")),
		);

		assert!(record.volume_uuid.is_none());
		assert_eq!(record.relative_root, "/srv/me/Notes");
	}

	#[test]
	fn an_unattached_volume_leaves_the_record_standing() {
		let row = source::Model {
			id: 1,
			uuid: Uuid::from_u128(9),
			name: "Archive".to_string(),
			data_type: source::FILESYSTEM_DATA_TYPE.to_string(),
			adapter_id: None,
			config: "{}".to_string(),
			root: Some("Photos".to_string()),
			volume_uuid: Some(Uuid::from_u128(1)),
			record_count: Some(12),
			directory_count: None,
			total_bytes: Some(4096),
			content_count: None,
			unique_bytes: None,
			last_indexed_at: None,
			status: "idle".to_string(),
			trust_tier: "authored".to_string(),
			created_at: Utc::now(),
			last_seen_at: Utc::now(),
		};

		let registry = SourceRegistry::from_rows(vec![row], |_| None);
		let record = &registry.all()[0];

		// The drive is in a drawer. The record and its counts survive; only the
		// absolute path is unavailable, which is exactly what is true.
		assert_eq!(record.record_count, Some(12));
		assert_eq!(record.relative_root, "Photos");
	}

	/// A copied library's source points at a folder on this machine and keeps
	/// everything else it had: identity, name, settings and counts.
	#[test]
	fn a_relocated_source_keeps_its_identity_under_the_new_anchor() {
		let mut registry = SourceRegistry::default();
		let builder = VolumeAnchor {
			uuid: Uuid::from_u128(7),
			mount_point: PathBuf::from("/"),
		};
		let original = registry.register(Path::new("/home/runner/demo/corpus"), Some(&builder));
		registry.set_name(original.id, "Demo Home".to_string());
		registry.set_config(
			original.id,
			SourceConfig {
				unfiltered: true,
				..SourceConfig::default()
			},
		);

		let here = anchor("/Volumes/Work");
		let moved = registry
			.relocate(
				original.id,
				Path::new("/Volumes/Work/demo/corpus"),
				Some(&here),
			)
			.expect("the source is registered");
		assert_eq!(moved.id, original.id);
		assert_eq!(moved.name, "Demo Home");
		assert!(moved.config.unfiltered);
		assert_eq!(moved.root, Path::new("/Volumes/Work/demo/corpus"));
		assert_eq!(moved.relative_root, "demo/corpus");
		assert_eq!(moved.volume_uuid, Some(here.uuid));
		assert_eq!(
			registry
				.resolve(Path::new("/Volumes/Work/demo/corpus/Photos"))
				.map(|source| source.id),
			Some(original.id)
		);
		assert!(registry
			.resolve(Path::new("/home/runner/demo/corpus/Photos"))
			.is_none());

		let unanchored = registry
			.relocate(original.id, Path::new("/srv/corpus"), None)
			.expect("the source is registered");
		assert_eq!(unanchored.relative_root, "/srv/corpus");
		assert_eq!(unanchored.volume_uuid, None);
	}

	/// Two records under one anchor would be one source answering twice.
	#[test]
	fn relocating_onto_another_sources_root_is_refused() {
		let mut registry = SourceRegistry::default();
		let drive = anchor("/Volumes/Work");
		let a = registry.register(Path::new("/Volumes/Work/a"), Some(&drive));
		let b = registry.register(Path::new("/Volumes/Work/b"), Some(&drive));
		assert!(registry
			.relocate(b.id, Path::new("/Volumes/Work/a"), Some(&drive))
			.is_none());
		assert_eq!(
			registry.by_id(b.id).unwrap().root,
			Path::new("/Volumes/Work/b")
		);
		assert!(registry
			.relocate(a.id, Path::new("/Volumes/Work/a"), Some(&drive))
			.is_some());
	}
}
