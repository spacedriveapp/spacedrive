//! The arena: one drive's map, held in memory.
//!
//! Every walk and watcher change lands here, and listings and search read from
//! here while it answers. It is rebuildable from the filesystem and restored from
//! a snapshot across launches; what outlives it belongs to the source stores.
//!
//! Memory usage is ~50 bytes per entry vs ~200 bytes with a naive `HashMap<PathBuf, Entry>`
//! approach. The optimization comes from:
//! - **NodeArena:** Contiguous slab allocation with pointer-sized entry IDs
//! - **NameCache:** String interning (one copy of "index.js" for thousands of node_modules files)
//! - **NameRegistry:** Trie-based prefix search without full-text indexing overhead
//!
//! Multiple directory trees can coexist in the same arena (e.g., browsing both
//! `/mnt/nas` and `/media/usb` simultaneously), sharing the string interning pool
//! for maximum deduplication.
//!
//! ## Slots, identity and compaction
//!
//! `EntryId` is an arena slot and never leaves this module: the public API
//! speaks paths and uuids, listings page by path, search pages by offset over
//! paths, and the watcher addresses entries by path. That is what makes slot
//! reuse safe. A removed entry's slot goes on the `NodeArena` free list and the
//! next insert takes it, so a folder that is cleared and refilled reuses the
//! slots it had. When a drive shrinks for real the free list grows instead;
//! once vacant slots outnumber live entries (and there are at least
//! `COMPACT_MIN_VACANT` of them) the arena is rebuilt densely from its live
//! graph, renumbering every internal reference together. Record uuids, rollups,
//! stubs and query results survive both; only the slot numbers change. The
//! restart snapshot always writes that dense projection, so it carries live
//! nodes rather than history.
//!
//! The design is heavily inspired by Cardinal's search-cache implementation,
//! particularly the memory-mapped arena storage, string interning, and snapshot
//! persistence patterns. See: https://github.com/cardisoft/cardinal
//!
//! ```text
//! Arena
//! ├── NodeArena: Vec<FileNode>        - Contiguous node storage
//! ├── NameCache: BTreeSet<Box<str>>   - String interning pool
//! ├── NameRegistry: BTreeMap          - Fast name lookups
//! └── path_index: HashMap<PathBuf, EntryId>  - Path to node mapping
//! ```

use crate::domain::ContentKind;
use crate::filetype::FileTypeRegistry;
use crate::ops::indexing::metadata::EntryMetadata;
use crate::ops::indexing::state::{EntryKind, IndexerStats};

use super::types::{
	FileNode, FileType, MaybeEntryId, NameRef, NodeState, PackedMetadata, Rollup, RollupDelta,
};
use super::{EntryId, NameCache, NameRegistry, NodeArena};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Source of arena generations. One counter for every arena in the process,
/// so a generation names one arena in one state and a value taken from a
/// replaced arena never matches its successor.
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
	GENERATIONS.fetch_add(1, Ordering::Relaxed)
}

/// Source of directory stamps (`FileNode::children_stamp`). One counter for
/// every arena in the process, so a directory created where another was, in
/// the same slot or at the same path, never takes over its stamp. Zero is
/// skipped: it is what a node restored from a snapshot or moved by
/// compaction carries, and both of those come with a new layout. The
/// counter wraps after four billion changes; a stale order would need its
/// exact stamp to come round again while it is still cached, under the
/// same layout and path.
static STAMPS: AtomicU32 = AtomicU32::new(1);

fn next_stamp() -> u32 {
	loop {
		let stamp = STAMPS.fetch_add(1, Ordering::Relaxed);
		if stamp != 0 {
			return stamp;
		}
	}
}

/// What a listing sorts a child by, read straight from its node.
#[derive(Debug, Clone, Copy)]
pub struct ChildFacts<'a> {
	/// The entry's own name, as the walk read it.
	pub name: &'a str,
	/// The directory the entry sits in. A slot freed and reused while a
	/// listing reads in pieces can hold an entry from elsewhere.
	pub parent: Option<EntryId>,
	pub kind: EntryKind,
	pub is_hidden: bool,
	/// A directory's subtree rollup, a file's own size.
	pub size: u64,
	/// Whole seconds; `None` when the walk had no time.
	pub modified_secs: Option<u32>,
	pub uuid: Option<Uuid>,
}

/// One entry by slot, with what a listing row is built from.
#[derive(Debug, Clone)]
pub struct HeldEntry {
	pub path: PathBuf,
	pub metadata: EntryMetadata,
	pub content_kind: ContentKind,
	pub uuid: Option<Uuid>,
	pub subtree_bytes: u64,
}

/// Compaction runs once vacant slots outnumber live entries and there are at
/// least this many of them. The first half bounds allocation at twice the live
/// tree and keeps the pass amortized (a rebuild costs one walk of the live
/// graph, paid for by at least as many removals); the second keeps a small
/// arena from rebuilding over a few hundred bytes of slack.
pub const COMPACT_MIN_VACANT: usize = 4_096;

/// One entry the arena holds under a directory, as `Arena::known_children`
/// reports it.
#[derive(Debug, Clone)]
pub struct KnownChild {
	pub path: PathBuf,
	pub kind: EntryKind,
	pub size: u64,
	/// Whole seconds, the precision the arena keeps.
	pub modified: Option<std::time::SystemTime>,
	/// A directory the walk counted rather than kept, so it has no children
	/// to compare.
	pub summarised: bool,
	/// The entry plus, for a directory, the files beneath it.
	pub entries: u64,
}

/// How many times a piece-by-piece copy out of an arena starts over after
/// the arena was compacted under it, before it gives up.
const SUBTREE_RESTARTS: u32 = 8;

/// One entry read out of an arena with everything a copy of it needs, so
/// the copy can be made after the arena's lock is let go.
pub(crate) struct AdoptedEntry {
	uuid: Option<Uuid>,
	metadata: EntryMetadata,
	meta: PackedMetadata,
	content_kind: Option<ContentKind>,
	flags: Option<u32>,
	stub: Option<Rollup>,
	/// A directory's stamp when it was read, for a copy that has to tell
	/// whether the directory changed before it lands. `None` for a file and
	/// for a directory the read stops at.
	stamp: Option<u32>,
}

impl AdoptedEntry {
	/// The directory this entry is and its stamp when it was read, unless it
	/// is a file or a directory the read stopped at.
	pub(crate) fn directory_stamp(&self) -> Option<(&Path, u32)> {
		self.stamp
			.map(|stamp| (self.metadata.path.as_path(), stamp))
	}
}

/// How far a copy out of an arena has got, between the pieces it is read
/// in. See [`Arena::read_subtree`].
pub(crate) struct SubtreeRead {
	root: PathBuf,
	/// Directories that are taken without anything beneath them.
	stops: Vec<PathBuf>,
	pending: Vec<EntryId>,
	layout: Option<u64>,
	restarts: u32,
}

impl SubtreeRead {
	pub(crate) fn new(root: PathBuf, stops: Vec<PathBuf>) -> Self {
		Self {
			root,
			stops,
			pending: Vec::new(),
			layout: None,
			restarts: 0,
		}
	}
}

/// What one piece of a [`SubtreeRead`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubtreeStep {
	/// More of the subtree is left to read.
	More,
	/// The whole subtree has been read.
	Done,
	/// The copy cannot be finished: the root is gone, or the arena kept
	/// being renumbered under it.
	Lost,
}

/// A removal of part of an arena made in pieces. See [`Arena::begin_prune`].
pub(crate) struct Prune {
	root: PathBuf,
	keep: Vec<PathBuf>,
	/// The entry at `root` itself stays; only what lies beneath it goes.
	spare_root: bool,
	pending: Vec<EntryId>,
	/// `pending` is every entry left to remove, found by path, rather than
	/// the tops of subtrees that are walked as they go.
	flat: bool,
	layout: u64,
	/// Storage the closing compaction replaced, for the caller to drop once
	/// it has let go of the arena's lock. See [`Prune::take_retired`].
	retired: Option<NodeArena>,
}

impl Prune {
	/// The node storage the last piece's compaction replaced, if it
	/// compacted. Dropping it is slow at a million slots and needs no lock.
	pub(crate) fn take_retired(&mut self) -> Option<NodeArena> {
		self.retired.take()
	}
}

/// Memory-efficient index for browsing unmanaged paths.
pub struct Arena {
	arena: NodeArena,
	cache: Arc<NameCache>,
	registry: NameRegistry,
	path_index: HashMap<PathBuf, EntryId>,
	id_to_path: HashMap<EntryId, PathBuf>,
	entry_uuids: HashMap<EntryId, Uuid>,
	content_kinds: HashMap<EntryId, ContentKind>,
	/// Collection membership flags (see `collections`), derived from name +
	/// kind at add time and recomputed on restore. Only flagged entries
	/// carry a row.
	collection_flags: HashMap<EntryId, u32>,
	/// Directories the walk counted but did not keep. The entry stands for its
	/// whole subtree and has no children, so its rollups cannot be rebuilt from
	/// the tree and are held here instead.
	stubs: HashMap<EntryId, Rollup>,
	created_at: Instant,
	last_accessed: Instant,
	/// Set by every mutation, cleared when the partition is snapshotted.
	/// Entry count cannot stand in for this: a rename, or a delete balanced by
	/// an add, leaves the count identical while changing what must persist.
	dirty: bool,
	/// Changes with every mutation that can change what a directory holds,
	/// how its children sort, or which slot an entry sits in, anywhere in
	/// the arena. Listings key their orders on the directory's own
	/// `children_stamp` and the layout instead, so a change elsewhere in
	/// the partition leaves them cached.
	generation: u64,
	/// Changes only when slots are renumbered (compaction) or the arena is
	/// built. Slot numbers read under one value name the same entries, or a
	/// vacant slot, under the same value later.
	layout: u64,
	/// The folder being copied into this arena, while one is. See
	/// [`Arena::begin_adoption`].
	adoption: Option<Adoption>,
	pub stats: IndexerStats,
}

/// A folder being copied into an arena a piece at a time, whether any of it
/// has gone missing since the copy began, and which entries are the copy's.
struct Adoption {
	root: PathBuf,
	lost: bool,
	/// Entries that are here only because the copy added them. One the arena
	/// already held is not among them, and one another writer has since
	/// written is no longer: only these may be taken back.
	added: HashSet<EntryId>,
	/// The same entries as they were added, a directory before what it
	/// holds. May name entries no longer in `added`.
	order: Vec<EntryId>,
}

/// Detailed memory breakdown by component
#[derive(Debug, Clone)]
pub struct MemoryBreakdown {
	pub arena: usize,
	pub cache: usize,
	pub registry: usize,
	pub path_index_overhead: usize,
	pub path_index_entries: usize,
	pub id_to_path_overhead: usize,
	pub id_to_path_entries: usize,
	pub entry_uuids_overhead: usize,
	pub entry_uuids_entries: usize,
	pub content_kinds_overhead: usize,
	pub content_kinds_entries: usize,
}

impl MemoryBreakdown {
	pub fn total(&self) -> usize {
		self.arena
			+ self.cache
			+ self.registry
			+ self.path_index_overhead
			+ self.path_index_entries
			+ self.id_to_path_overhead
			+ self.id_to_path_entries
			+ self.entry_uuids_overhead
			+ self.entry_uuids_entries
			+ self.content_kinds_overhead
			+ self.content_kinds_entries
	}

	pub fn path_index_total(&self) -> usize {
		self.path_index_overhead + self.path_index_entries
	}

	pub fn id_to_path_total(&self) -> usize {
		self.id_to_path_overhead + self.id_to_path_entries
	}

	pub fn entry_uuids_total(&self) -> usize {
		self.entry_uuids_overhead + self.entry_uuids_entries
	}

	pub fn content_kinds_total(&self) -> usize {
		self.content_kinds_overhead + self.content_kinds_entries
	}
}

impl std::fmt::Debug for Arena {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Arena")
			.field("entry_count", &self.arena.live())
			.field("allocated_slots", &self.arena.len())
			.field("interned_names", &self.cache.len())
			.field("path_count", &self.path_index.len())
			.finish()
	}
}

impl Arena {
	pub fn new() -> std::io::Result<Self> {
		let cache = Arc::new(NameCache::new());
		let arena = NodeArena::new()?;
		let registry = NameRegistry::new();

		let now = Instant::now();

		Ok(Self {
			arena,
			cache,
			registry,
			path_index: HashMap::new(),
			id_to_path: HashMap::new(),
			entry_uuids: HashMap::new(),
			content_kinds: HashMap::new(),
			collection_flags: HashMap::new(),
			stubs: HashMap::new(),
			created_at: now,
			last_accessed: now,
			dirty: false,
			generation: next_generation(),
			layout: next_generation(),
			adoption: None,
			stats: IndexerStats::default(),
		})
	}

	fn mark_dirty(&mut self) {
		self.dirty = true;
		self.generation = next_generation();
	}

	/// Move the stamp of the directory in `id`: something a listing of it
	/// sorts on changed, so an order computed of it before is stale.
	fn touch(&mut self, id: Option<EntryId>) {
		if let Some(node) = id.and_then(|id| self.arena.get_mut(id)) {
			node.children_stamp = next_stamp();
		}
	}

	/// The stamp of the directory in `id`, as a listing keys a computed
	/// order on it with the layout. Equal values under one layout mean no
	/// direct child was added, removed, renamed or restatted, and no direct
	/// child's byte rollup moved, in between. `None` for a vacant slot.
	pub fn children_stamp(&self, id: EntryId) -> Option<u32> {
		self.arena.get(id).map(|node| node.children_stamp)
	}

	/// The arena's state, as listings key a computed order on it. Equal
	/// values mean no entry was added, removed, renamed, restatted or moved
	/// to another slot in between.
	pub fn generation(&self) -> u64 {
		self.generation
	}

	/// The arena's slot numbering, as a listing reading in pieces checks
	/// it: equal values mean a slot read earlier still names the same entry
	/// or none.
	pub fn layout(&self) -> u64 {
		self.layout
	}

	/// Whether anything has changed since the last snapshot.
	pub fn is_dirty(&self) -> bool {
		self.dirty
	}

	/// Called after a successful snapshot write.
	pub fn clear_dirty(&mut self) {
		self.dirty = false;
	}

	/// Drop every trace of one entry: its lookups, its name in the search
	/// registry, and the heap its arena node holds.
	///
	/// Returns the node's rollup contribution so the caller can decide how to
	/// settle ancestors — a caller removing a whole subtree adjusts once at the
	/// top rather than once per descendant.
	fn detach(&mut self, path: &Path, id: EntryId) -> Rollup {
		let rollup = self.arena.get(id).map(Rollup::of).unwrap_or_default();

		self.note_adoption_loss(path);
		self.disown_adopted(id);
		self.path_index.remove(path);
		self.id_to_path.remove(&id);
		self.entry_uuids.remove(&id);
		self.content_kinds.remove(&id);
		self.collection_flags.remove(&id);
		if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
			self.registry.remove(&name.to_lowercase(), id);
		}
		self.arena.vacate(id);
		self.stubs.remove(&id);

		rollup
	}

	/// Every path at or below `root`, deepest first.
	///
	/// Walks the subtree's own child links, so a delete or rename costs the
	/// subtree rather than the arena. Paths come from `id_to_path`, which
	/// `rename` relies on: it calls this after renaming the node, while the
	/// subtree is still indexed under its old paths.
	fn descendant_paths(&self, root: &Path) -> Vec<PathBuf> {
		let Some(&root_id) = self.path_index.get(root) else {
			return Vec::new();
		};
		let mut pending = vec![(root_id, 0usize)];
		let mut paths = Vec::new();
		while let Some((id, depth)) = pending.pop() {
			let Some(path) = self.id_to_path.get(&id) else {
				continue;
			};
			paths.push((depth, path.clone()));
			if let Some(node) = self.arena.get(id) {
				pending.extend(node.children.iter().map(|&child| (child, depth + 1)));
			}
		}
		paths.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
		paths.into_iter().map(|(_, path)| path).collect()
	}

	/// Ensures a directory exists, creating all missing ancestors recursively.
	///
	/// This method guarantees that `list_directory()` works immediately after
	/// `add_entry()` without a separate tree-building pass. Parent directories
	/// are created from root to leaf, so the full ancestor chain exists before
	/// any child is added.
	pub fn ensure_directory(&mut self, path: &Path) -> std::io::Result<EntryId> {
		if let Some(&id) = self.path_index.get(path) {
			return Ok(id);
		}

		let parent_id = if let Some(parent_path) = path.parent() {
			if parent_path.as_os_str().is_empty() {
				None
			} else {
				Some(self.ensure_directory(parent_path)?)
			}
		} else {
			None
		};

		// The parent is being enumerated for real, so whatever count stood in
		// for its contents is superseded by the entries now arriving.
		if let Some(parent_id) = parent_id {
			self.unsummarise(parent_id);
		}

		let name = self.cache.intern(
			path.file_name()
				.map(|s| s.to_string_lossy())
				.as_deref()
				.unwrap_or(&path.to_string_lossy()),
		);

		let parent_ref = parent_id
			.map(MaybeEntryId::some)
			.unwrap_or(MaybeEntryId::NONE);
		// A placeholder nobody has statted yet; the hidden answer has to come
		// from somewhere, and the walk corrects it when it reaches the entry.
		let meta = PackedMetadata::new(NodeState::Accessible, FileType::Directory, 0)
			.with_hidden(super::metadata::is_hidden_path(path));
		let mut node = FileNode::new(NameRef::new(name, parent_ref), meta);
		node.children_stamp = next_stamp();

		let id = self.arena.insert(node)?;

		// Add to parent's children
		if let Some(parent_id) = parent_id {
			if let Some(parent) = self.arena.get_mut(parent_id) {
				parent.add_child(id);
				parent.children_stamp = next_stamp();
			}
		}

		self.path_index.insert(path.to_path_buf(), id);
		self.id_to_path.insert(id, path.to_path_buf());
		let search_key = Self::search_key(&self.cache, name);
		self.registry.insert(search_key, id);

		self.mark_dirty();
		Ok(id)
	}

	/// The registry key for a name: Unicode lowercase, interned. Search
	/// lowercases its query, so candidate selection stays case-insensitive
	/// while arena nodes keep the original name for display.
	fn search_key<'cache>(cache: &'cache NameCache, name: &'cache str) -> &'cache str {
		let folded = name.to_lowercase();
		if folded == name {
			name
		} else {
			cache.intern(&folded)
		}
	}

	/// Adds an entry to the index, returning its content kind if successful.
	///
	/// Content kind is identified by file extension (no I/O needed), which is
	/// sufficient for a walk where speed is critical. Returns Ok(None)
	/// if the entry already exists (prevents duplicate entries when re-indexing
	/// a directory).
	/// Returns the content kind for newly inserted entries (None for a
	/// duplicate) together with the uuid that identifies the entry — the
	/// existing one when the path was already indexed, so identity is stable
	/// across rescans regardless of what the caller minted.
	pub fn add_entry(
		&mut self,
		path: PathBuf,
		uuid: Uuid,
		metadata: EntryMetadata,
	) -> std::io::Result<(Option<ContentKind>, Uuid)> {
		self.add_entry_with_registry(path, Some(uuid), metadata, &FileTypeRegistry::current())
	}

	fn add_entry_with_registry(
		&mut self,
		path: PathBuf,
		uuid: Option<Uuid>,
		metadata: EntryMetadata,
		registry: &FileTypeRegistry,
	) -> std::io::Result<(Option<ContentKind>, Uuid)> {
		if let Some(&existing_id) = self.path_index.get(&path) {
			self.disown_adopted(existing_id);
			// A repeat sighting of a known path is how a modification arrives:
			// the watcher's update handler routes through here. Adopt the new
			// size and timestamps and carry the difference up the ancestor
			// chain, so rollups stay true and the size/mtime validator that
			// keys the thumbnail and block caches actually changes when the
			// file does.
			let previous = self
				.arena
				.get(existing_id)
				.map(Rollup::of)
				.unwrap_or_default();
			// A directory keeps whatever its children have already rolled up;
			// only a file carries its own figures.
			let current = if metadata.kind == EntryKind::Directory {
				previous
			} else {
				Rollup::file(metadata.size)
			};

			let meta = PackedMetadata::new(
				NodeState::Accessible,
				FileType::from(metadata.kind),
				metadata.size,
			)
			.with_hidden(metadata.is_hidden)
			.with_times(metadata.modified, metadata.created);
			let mut restatted = false;
			if let Some(node) = self.arena.get_mut(existing_id) {
				restatted = node.meta != meta;
				node.meta = meta;
				node.subtree_bytes = current.bytes;
				node.file_count = current.files;
			}

			let parent = self.arena.get(existing_id).and_then(|node| node.parent());
			// The entry's stat is what its directory's listing sorts on; a
			// re-walk that finds it unchanged leaves the order cached.
			if restatted || previous != current {
				self.touch(parent);
			}
			self.bump_ancestors(parent, RollupDelta::between(previous, current));

			self.mark_dirty();
			self.last_accessed = Instant::now();

			// Re-use the entry's identity; assign one now if it never had one
			// (volume indexing passes None to defer uuid creation).
			let existing_uuid = *self
				.entry_uuids
				.entry(existing_id)
				.or_insert_with(Uuid::now_v7);
			return Ok((None, existing_uuid));
		}

		// Ensure parent directories exist before adding this entry, building the ancestor
		// chain from root to leaf. The &mut borrow happens before name interning to avoid
		// holding the cache lock while recursing.
		let parent_id = if let Some(parent_path) = path.parent() {
			if parent_path.as_os_str().is_empty() {
				None
			} else if let Some(&existing_id) = self.path_index.get(parent_path) {
				Some(existing_id)
			} else {
				Some(self.ensure_directory(parent_path)?)
			}
		} else {
			None
		};

		// The parent is being enumerated for real, so whatever count stood in
		// for its contents is superseded by the entries now arriving.
		if let Some(parent_id) = parent_id {
			self.unsummarise(parent_id);
		}

		let name = self.cache.intern(
			path.file_name()
				.map(|s| s.to_string_lossy())
				.as_deref()
				.unwrap_or("unknown"),
		);

		let file_type = FileType::from(metadata.kind);

		let meta = PackedMetadata::new(NodeState::Accessible, file_type, metadata.size)
			.with_hidden(metadata.is_hidden)
			.with_times(metadata.modified, metadata.created);

		let parent_ref = parent_id
			.map(MaybeEntryId::some)
			.unwrap_or(MaybeEntryId::NONE);
		let mut node = FileNode::new(NameRef::new(name, parent_ref), meta);
		node.children_stamp = next_stamp();

		let id = self.arena.insert(node)?;

		// Add to parent's children
		if let Some(parent_id) = parent_id {
			if let Some(parent) = self.arena.get_mut(parent_id) {
				parent.add_child(id);
				parent.children_stamp = next_stamp();
			}
		}

		let content_kind = if metadata.kind == EntryKind::File {
			registry.identify_by_extension(&path)
		} else if metadata.kind == EntryKind::Directory {
			ContentKind::Unknown
		} else {
			ContentKind::Unknown
		};

		self.path_index.insert(path.clone(), id);
		self.id_to_path.insert(id, path.clone());
		let search_key = Self::search_key(&self.cache, name);
		self.registry.insert(search_key, id);

		// Non-directories contribute their size, and themselves, to every
		// ancestor's rollups.
		if metadata.kind != EntryKind::Directory {
			let rollup = Rollup::file(metadata.size);
			if let Some(node) = self.arena.get_mut(id) {
				node.subtree_bytes = rollup.bytes;
				node.file_count = rollup.files;
			}
			self.bump_ancestors(parent_id, rollup.added());
		}

		// Volume indexing passes None to defer uuid creation until something
		// actually references the entry; get_or_assign_uuid covers that later.
		let entry_uuid = uuid.unwrap_or_else(Uuid::now_v7);
		if uuid.is_some() {
			self.entry_uuids.insert(id, entry_uuid);
		}

		self.content_kinds.insert(id, content_kind);

		if let Some(file_name) = path.file_name().and_then(|n| n.to_str()) {
			let flags = super::collections::classify(file_name, content_kind);
			if flags != 0 {
				self.collection_flags.insert(id, flags);
			}
		}

		self.mark_dirty();
		self.last_accessed = Instant::now();
		Ok((Some(content_kind), entry_uuid))
	}

	/// Add multiple entries in a batch (faster than individual add_entry calls)
	///
	/// Acquires write lock once for the entire batch instead of per-entry.
	/// Answers with the identity each entry ended up with, which is the one the
	/// arena holds rather than the one the caller offered: a path already
	/// present keeps the uuid it had, and anything announcing the change has to
	/// name the identity a query will resolve.
	pub fn add_entries_batch(
		&mut self,
		entries: Vec<(PathBuf, Option<Uuid>, EntryMetadata)>,
	) -> std::io::Result<Vec<(Option<ContentKind>, Uuid)>> {
		let mut results = Vec::with_capacity(entries.len());
		let registry = FileTypeRegistry::current();

		for (path, uuid, metadata) in entries {
			results.push(self.add_entry_with_registry(path, uuid, metadata, &registry)?);
		}

		Ok(results)
	}

	pub fn get_entry(&mut self, path: &PathBuf) -> Option<EntryMetadata> {
		let id = self.path_index.get(path)?;
		let node = self.arena.get(*id)?;

		self.last_accessed = Instant::now();

		Some(EntryMetadata {
			path: path.clone(),
			kind: EntryKind::from(node.meta.file_type()),
			size: node.meta.size(),
			modified: node.meta.mtime_as_system_time(),
			accessed: None,
			created: node.meta.ctime_as_system_time(),
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: node.meta.is_hidden(),
		})
	}

	/// Get entry reference for read-only access (doesn't update last_accessed)
	pub fn get_entry_ref(&self, path: &PathBuf) -> Option<EntryMetadata> {
		let id = self.path_index.get(path)?;
		let node = self.arena.get(*id)?;

		Some(EntryMetadata {
			path: path.clone(),
			kind: EntryKind::from(node.meta.file_type()),
			size: node.meta.size(),
			modified: node.meta.mtime_as_system_time(),
			accessed: None,
			created: node.meta.ctime_as_system_time(),
			inode: None,
			permissions: None,
			uid: None,
			gid: None,
			link_target: None,
			is_hidden: node.meta.is_hidden(),
		})
	}

	pub fn get_entry_uuid(&self, path: &PathBuf) -> Option<Uuid> {
		let entry_id = self.path_index.get(path)?;
		self.entry_uuids.get(entry_id).copied()
	}

	/// Get or assign a UUID for the given path (lazy generation).
	///
	/// Returns the cached UUID if one exists, otherwise assigns and caches a
	/// v7 — the same identity later persisted when the entry is promoted to a
	/// durable record. An unknown path yields a transient uuid the index never
	/// records; callers must not persist it.
	pub fn get_or_assign_uuid(&mut self, path: &PathBuf) -> Uuid {
		// Look up EntryId for this path
		let entry_id = match self.path_index.get(path) {
			Some(&id) => id,
			None => return Uuid::now_v7(),
		};

		// Check if UUID already exists for this EntryId
		if let Some(&uuid) = self.entry_uuids.get(&entry_id) {
			return uuid;
		}

		// Generate and cache new UUID
		let uuid = Uuid::now_v7();
		self.entry_uuids.insert(entry_id, uuid);
		uuid
	}

	/// Give the entry at `path` the identity its source's store has for it,
	/// whatever it carried before.
	pub(crate) fn set_uuid(&mut self, path: &Path, uuid: Uuid) {
		let Some(&id) = self.path_index.get(path) else {
			return;
		};
		if self.entry_uuids.insert(id, uuid) != Some(uuid) {
			let parent = self.arena.get(id).and_then(|node| node.parent());
			self.touch(parent);
			self.mark_dirty();
		}
	}

	/// Get the path for an entry by its UUID
	pub fn get_path_by_uuid(&self, uuid: Uuid) -> Option<PathBuf> {
		// Find the EntryId that has this UUID
		let entry_id = self
			.entry_uuids
			.iter()
			.find(|(_, &entry_uuid)| entry_uuid == uuid)
			.map(|(&id, _)| id)?;

		// Look up the path for this EntryId
		self.path_index
			.iter()
			.find(|(_, &id)| id == entry_id)
			.map(|(path, _)| path.clone())
	}

	/// The paths of the regular files with these UUIDs, in one pass over the
	/// map. Links and folders are left out.
	pub fn files_by_uuids(&self, uuids: &HashSet<Uuid>) -> HashMap<Uuid, PathBuf> {
		self.path_index
			.iter()
			.filter_map(|(path, id)| {
				let uuid = self
					.entry_uuids
					.get(id)
					.filter(|uuid| uuids.contains(uuid))?;
				let is_file = self.arena.get(*id)?.meta.file_type() == FileType::File;
				is_file.then(|| (*uuid, path.clone()))
			})
			.collect()
	}

	pub fn get_content_kind(&self, path: &PathBuf) -> ContentKind {
		let entry_id = match self.path_index.get(path) {
			Some(&id) => id,
			None => return ContentKind::Unknown,
		};

		self.content_kinds
			.get(&entry_id)
			.copied()
			.unwrap_or(ContentKind::Unknown)
	}

	pub fn list_directory(&self, path: &Path) -> Option<Vec<PathBuf>> {
		let id = self.path_index.get(path)?;
		let node = self.arena.get(*id)?;

		Some(
			node.children
				.iter()
				.filter_map(|&child_id| self.reconstruct_path(child_id))
				.collect(),
		)
	}

	/// The directory's slot and the slots directly under it, without
	/// building their paths. `None` when the directory is not in the arena.
	pub fn child_ids(&self, path: &Path) -> Option<(EntryId, Vec<EntryId>)> {
		let id = *self.path_index.get(path)?;
		let node = self.arena.get(id)?;
		Some((id, node.children.to_vec()))
	}

	/// How many entries sit directly under a directory. `None` when the
	/// directory is not in the arena.
	pub fn child_count(&self, path: &Path) -> Option<usize> {
		let id = *self.path_index.get(path)?;
		Some(self.arena.get(id)?.children.len())
	}

	/// What a listing sorts the entry in `id` by. `None` for a vacant slot.
	pub fn child_facts(&self, id: EntryId) -> Option<ChildFacts<'_>> {
		let node = self.arena.get(id)?;
		let is_directory = node.is_directory();
		Some(ChildFacts {
			name: node.name(),
			parent: node.parent(),
			kind: EntryKind::from(node.meta.file_type()),
			is_hidden: node.meta.is_hidden(),
			size: if is_directory {
				node.subtree_bytes
			} else {
				node.meta.size()
			},
			modified_secs: node.meta.modified_secs(),
			uuid: self.entry_uuids.get(&id).copied(),
		})
	}

	/// Give every live entry in `ids` the uuid `get_or_assign_uuid` would,
	/// leaving the ones that have one alone, and answer each one's uuid
	/// (`None` for a vacant slot). Not a mutation in the generation's
	/// sense: no order or slot changes.
	pub fn assign_uuids(&mut self, ids: &[EntryId]) -> Vec<Option<Uuid>> {
		ids.iter()
			.map(|&id| {
				self.arena.get(id)?;
				Some(*self.entry_uuids.entry(id).or_insert_with(Uuid::now_v7))
			})
			.collect()
	}

	/// The entry in `id`, for building a listing row. `None` for a vacant slot.
	pub fn entry_at(&self, id: EntryId) -> Option<HeldEntry> {
		let node = self.arena.get(id)?;
		let path = self.id_to_path.get(&id)?.clone();
		let metadata = self.get_entry_ref(&path)?;
		Some(HeldEntry {
			metadata,
			content_kind: self
				.content_kinds
				.get(&id)
				.copied()
				.unwrap_or(ContentKind::Unknown),
			uuid: self.entry_uuids.get(&id).copied(),
			subtree_bytes: node.subtree_bytes,
			path,
		})
	}

	/// What the arena holds directly under a directory, for comparing with a
	/// fresh read of it. `None` when the directory is not in the arena.
	pub fn known_children(&self, dir: &Path) -> Option<Vec<KnownChild>> {
		let id = *self.path_index.get(dir)?;
		let node = self.arena.get(id)?;
		Some(
			node.children
				.iter()
				.filter_map(|&child_id| {
					let child = self.arena.get(child_id)?;
					let kind = EntryKind::from(child.meta.file_type());
					Some(KnownChild {
						path: self.reconstruct_path(child_id)?,
						kind,
						size: child.meta.size(),
						modified: child.meta.mtime_as_system_time(),
						summarised: self.stubs.contains_key(&child_id),
						entries: if kind == EntryKind::Directory {
							u64::from(child.file_count) + 1
						} else {
							1
						},
					})
				})
				.collect(),
		)
	}

	/// The identity of an entry and of everything beneath it, `None` where an
	/// entry has none. Walks the subtree's own nodes, so it costs the subtree
	/// rather than the arena.
	pub fn subtree_identities(&self, path: &Path) -> Vec<Option<Uuid>> {
		let Some(&root) = self.path_index.get(path) else {
			return Vec::new();
		};
		let mut pending = vec![root];
		let mut identities = Vec::new();
		while let Some(id) = pending.pop() {
			let Some(node) = self.arena.get(id) else {
				continue;
			};
			identities.push(self.entry_uuids.get(&id).copied());
			pending.extend(node.children.iter().copied());
		}
		identities
	}

	/// Snapshot the known files in a scope without reading the filesystem.
	/// Summarised and unvisited directories contribute no invented descendants.
	pub fn files_in_scope(&self, root: &Path, recursive: bool) -> Option<Vec<PathBuf>> {
		let root_id = *self.path_index.get(root)?;
		let mut pending = vec![root_id];
		let mut files = Vec::new();
		while let Some(id) = pending.pop() {
			let Some(node) = self.arena.get(id) else {
				continue;
			};
			match node.meta.file_type() {
				FileType::File => {
					if let Some(path) = self.reconstruct_path(id) {
						files.push(path);
					}
				}
				FileType::Directory if id == root_id || recursive => {
					pending.extend(node.children.iter().copied());
				}
				_ => {}
			}
		}
		files.sort_unstable();
		Some(files)
	}

	/// Every known entry beneath a directory at any depth, files and
	/// directories alike, without reading the filesystem.
	pub fn entries_beneath(&self, root: &Path) -> Vec<PathBuf> {
		let Some(&root_id) = self.path_index.get(root) else {
			return Vec::new();
		};
		let mut pending = vec![root_id];
		let mut entries = Vec::new();
		while let Some(id) = pending.pop() {
			let Some(node) = self.arena.get(id) else {
				continue;
			};
			if id != root_id {
				if let Some(path) = self.reconstruct_path(id) {
					entries.push(path);
				}
			}
			pending.extend(node.children.iter().copied());
		}
		entries
	}

	/// Clears entries before re-indexing, preserving explicitly browsed subdirectories.
	///
	/// A browse walks one level, so subdirectories that were explicitly
	/// navigated to (in `indexed_paths`) are preserved as separate branches.
	/// Unbrowsed subdirectories are refreshed with the parent.
	///
	/// Returns (cleared_count, deleted_browsed_dirs) where deleted_browsed_dirs
	/// contains paths that were in indexed_paths but no longer exist on disk.
	pub fn clear_directory_children(
		&mut self,
		dir_path: &Path,
		indexed_paths: &std::collections::HashSet<PathBuf>,
	) -> (usize, Vec<PathBuf>) {
		let dir_id = match self.path_index.get(dir_path) {
			Some(&id) => id,
			None => return (0, Vec::new()),
		};

		let dir_node = match self.arena.get(dir_id) {
			Some(node) => node,
			None => return (0, Vec::new()),
		};

		let mut deleted_browsed_dirs = Vec::new();

		// Collect children to remove
		let mut children_to_remove: Vec<(PathBuf, EntryId)> = dir_node
			.children
			.iter()
			.filter_map(|&child_id| {
				let child_node = self.arena.get(child_id)?;
				let child_path = self.reconstruct_path(child_id)?;

				// Preserve subdirectories that were explicitly browsed AND still exist
				if child_node.is_directory() && indexed_paths.contains(&child_path) {
					// Verify the directory still exists on the filesystem
					if std::fs::metadata(&child_path).is_ok() {
						return None; // Preserve - still exists and was browsed
					}
					// Directory was deleted - track for removal from indexed_paths
					tracing::debug!(
						"Removing deleted browsed directory: {}",
						child_path.display()
					);
					deleted_browsed_dirs.push(child_path.clone());
				}

				// Remove everything else (files, unbrowsed directories, deleted directories)
				Some((child_path, child_id))
			})
			.collect();

		let cleared = children_to_remove.len();

		let mut removed = Rollup::default();
		for (_, id) in &children_to_remove {
			if let Some(node) = self.arena.get(*id) {
				removed += Rollup::of(node);
			}
		}
		self.bump_ancestors(Some(dir_id), removed.removed());

		// Detach each child with everything beneath it. Removing only the child
		// would leave its descendants resident in `path_index` with a severed
		// parent chain, where the next add for one of those paths finds a live
		// entry and takes the duplicate branch — inheriting stale metadata that
		// no longer describes anything.
		for (child_path, child_id) in &children_to_remove {
			for descendant in self.descendant_paths(child_path) {
				if descendant == *child_path {
					continue;
				}
				if let Some(&descendant_id) = self.path_index.get(&descendant) {
					self.detach(&descendant, descendant_id);
				}
			}
			self.detach(child_path, *child_id);
		}

		// Update parent's children list
		if let Some(dir_node) = self.arena.get_mut(dir_id) {
			let removed_ids: std::collections::HashSet<_> =
				children_to_remove.iter().map(|(_, id)| id).collect();

			dir_node
				.children
				.retain(|child_id| !removed_ids.contains(child_id));
		}

		if cleared > 0 {
			self.touch(Some(dir_id));
			self.mark_dirty();
			self.compact_if_inflated();
			tracing::debug!(
				"Cleared {} entries from {} (preserved browsed subdirs)",
				cleared,
				dir_path.display()
			);
		}

		(cleared, deleted_browsed_dirs)
	}

	fn reconstruct_path(&self, id: EntryId) -> Option<PathBuf> {
		self.id_to_path.get(&id).cloned()
	}

	pub fn find_by_name(&self, name: &str) -> Vec<PathBuf> {
		self.registry
			.get(name)
			.map(|ids| {
				ids.iter()
					.filter_map(|&id| self.reconstruct_path(id))
					.collect()
			})
			.unwrap_or_default()
	}

	pub fn find_by_prefix(&self, prefix: &str) -> Vec<PathBuf> {
		self.registry
			.find_prefix(prefix)
			.iter()
			.filter_map(|&id| self.reconstruct_path(id))
			.collect()
	}

	pub fn find_containing(&self, substring: &str) -> Vec<PathBuf> {
		self.registry
			.find_containing(substring)
			.iter()
			.filter_map(|&id| self.reconstruct_path(id))
			.collect()
	}

	pub fn age(&self) -> Duration {
		self.created_at.elapsed()
	}

	pub fn idle_time(&self) -> Duration {
		self.last_accessed.elapsed()
	}

	/// Slots allocated so far, vacant ones included. The live count is
	/// `path_index_count`; the two differ by what the free list holds.
	pub fn len(&self) -> usize {
		self.arena.len()
	}

	pub fn is_empty(&self) -> bool {
		self.arena.is_empty()
	}

	/// Slots on the free list, waiting for an insert or a compaction.
	pub fn vacant_slots(&self) -> usize {
		self.arena.vacant()
	}

	/// Dense renumbering of the live slots, in slot order: `map[old]` is the
	/// slot a live node lands on in a compact arena, `None` for a vacant one.
	fn live_projection(&self) -> Vec<Option<EntryId>> {
		let mut map = vec![None; self.arena.len()];
		for (next, (old, _)) in self.arena.iter().enumerate() {
			map[old.as_usize()] = Some(EntryId::from_usize(next));
		}
		map
	}

	/// Rebuild the arena densely from its live graph.
	///
	/// Every internal reference is renumbered together: parent links, child
	/// lists, the path maps, uuid bindings, content kinds, collection flags,
	/// summary stubs and the name registry. Nothing a caller holds changes,
	/// since nothing outside this module holds a slot number. The new arena is
	/// built in full before it replaces the old one, so a failure to map the
	/// backing file leaves the index as it was.
	pub fn compact(&mut self) -> std::io::Result<()> {
		self.compact_retiring().map(drop)
	}

	/// [`Arena::compact`], handing back the node storage it replaced instead
	/// of dropping it. Dropping a million-slot arena walks every slot and
	/// unmaps its file, which is most of what a compaction costs, and it
	/// needs nothing from this arena: the caller drops it once the lock is
	/// released. The swap itself is still one step under the caller's lock,
	/// so no reader sees the old and new layouts mixed.
	pub(crate) fn compact_retiring(&mut self) -> std::io::Result<NodeArena> {
		let map = self.live_projection();
		let renumber = |id: EntryId| map.get(id.as_usize()).copied().flatten();

		let mut fresh = NodeArena::with_capacity(self.arena.live())?;
		for (_, node) in self.arena.iter() {
			let parent = node
				.parent()
				.and_then(renumber)
				.map(MaybeEntryId::some)
				.unwrap_or(MaybeEntryId::NONE);
			let mut moved = FileNode::new(NameRef::new(node.name(), parent), node.meta);
			moved.children = node.children.iter().copied().filter_map(renumber).collect();
			moved.children_stamp = node.children_stamp;
			moved.subtree_bytes = node.subtree_bytes;
			moved.file_count = node.file_count;
			fresh.insert(moved)?;
		}
		let retired = std::mem::replace(&mut self.arena, fresh);

		self.path_index.retain(|_, id| match renumber(*id) {
			Some(new) => {
				*id = new;
				true
			}
			None => false,
		});
		self.id_to_path = self
			.path_index
			.iter()
			.map(|(path, &id)| (id, path.clone()))
			.collect();
		remap_keys(&mut self.entry_uuids, renumber);
		remap_keys(&mut self.content_kinds, renumber);
		remap_keys(&mut self.collection_flags, renumber);
		remap_keys(&mut self.stubs, renumber);
		if let Some(adoption) = &mut self.adoption {
			// The order may name slots the set has dropped, and a slot reused
			// since then is somebody else's.
			adoption.order.retain(|id| adoption.added.contains(id));
			adoption.order = adoption.order.drain(..).filter_map(renumber).collect();
			adoption.added = adoption.order.iter().copied().collect();
		}
		self.registry.remap(renumber);
		// Slots moved, so an order held as slot numbers names other entries.
		self.generation = next_generation();
		self.layout = next_generation();
		Ok(retired)
	}

	/// Compact when the free list has outgrown the live tree. Called after
	/// every removal; a failure keeps the inflated arena, which still answers.
	fn compact_if_inflated(&mut self) {
		drop(self.compact_if_inflated_retiring());
	}

	/// [`Arena::compact_if_inflated`], handing back the replaced storage for
	/// the caller to drop off the lock. `None` when nothing was compacted.
	fn compact_if_inflated_retiring(&mut self) -> Option<NodeArena> {
		let vacant = self.arena.vacant();
		if vacant < COMPACT_MIN_VACANT || vacant <= self.arena.live() {
			return None;
		}
		let live = self.arena.live();
		match self.compact_retiring() {
			Ok(old) => {
				tracing::debug!(live, vacant, "compacted arena");
				Some(old)
			}
			Err(err) => {
				tracing::warn!(%err, live, vacant, "arena compaction failed");
				None
			}
		}
	}

	pub fn memory_usage(&self) -> usize {
		self.detailed_memory_breakdown().total()
	}

	/// Get a detailed breakdown of memory usage by component
	pub fn detailed_memory_breakdown(&self) -> MemoryBreakdown {
		// Estimate average path length from a sample
		let avg_path_len = self.estimate_avg_path_length();

		MemoryBreakdown {
			arena: self.arena.memory_usage(),
			cache: self.cache.memory_usage(),
			registry: self.registry.memory_usage(),
			// path_index: HashMap<PathBuf, EntryId>
			path_index_overhead: self.path_index.capacity(),
			path_index_entries: self.path_index.len()
				* (std::mem::size_of::<PathBuf>() + std::mem::size_of::<EntryId>() + avg_path_len),
			// id_to_path: HashMap<EntryId, PathBuf> (reverse index)
			id_to_path_overhead: self.id_to_path.capacity(),
			id_to_path_entries: self.id_to_path.len()
				* (std::mem::size_of::<EntryId>() + std::mem::size_of::<PathBuf>() + avg_path_len),
			// entry_uuids: HashMap<EntryId, Uuid> - now using EntryId keys!
			entry_uuids_overhead: self.entry_uuids.capacity(),
			entry_uuids_entries: self.entry_uuids.len()
				* (std::mem::size_of::<EntryId>() + std::mem::size_of::<Uuid>()),
			// content_kinds: HashMap<EntryId, ContentKind> - now using EntryId keys!
			content_kinds_overhead: self.content_kinds.capacity(),
			content_kinds_entries: self.content_kinds.len()
				* (std::mem::size_of::<EntryId>() + std::mem::size_of::<ContentKind>()),
		}
	}

	/// Estimate average path length by sampling entries
	fn estimate_avg_path_length(&self) -> usize {
		if self.path_index.is_empty() {
			return 80; // default estimate
		}

		// Sample up to 1000 paths to estimate average length
		let sample_size = self.path_index.len().min(1000);
		let total_len: usize = self
			.path_index
			.keys()
			.take(sample_size)
			.map(|p| p.as_os_str().len())
			.sum();

		total_len / sample_size
	}

	/// Adjust every ancestor's subtree rollups by `delta`, starting at `start`
	/// and following parent links to the root.
	///
	/// A directory's rollup is what its parent's listing sorts it by, so
	/// when the bytes move, every directory above `start` has a direct
	/// child whose size changed and its stamp moves. `start` itself is the
	/// caller's to stamp: its rollup moved because one of its own children
	/// changed, and the caller knows how.
	fn bump_ancestors(&mut self, start: Option<EntryId>, delta: RollupDelta) {
		if delta.is_zero() {
			return;
		}
		let resorts = delta.bytes != 0;
		let mut cur = start;
		let mut child_resized = false;
		while let Some(id) = cur {
			let Some(node) = self.arena.get_mut(id) else {
				break;
			};
			if child_resized {
				node.children_stamp = next_stamp();
			}
			node.subtree_bytes = delta.apply_bytes(node.subtree_bytes);
			node.file_count = delta.apply_files(node.file_count);
			child_resized = resorts;
			cur = node.parent();
		}
	}

	/// Sum of file sizes under `path` (a file's own size for files).
	pub fn subtree_size(&self, path: &Path) -> Option<u64> {
		let id = *self.path_index.get(path)?;
		self.arena.get(id).map(|n| n.subtree_bytes)
	}

	/// Total file bytes across the index: the sum of root-level rollups,
	/// counted over live entries only (arena slots persist after removal).
	pub fn total_file_bytes(&self) -> u64 {
		self.path_index
			.values()
			.filter_map(|&id| {
				let node = self.arena.get(id)?;
				node.parent().is_none().then_some(node.subtree_bytes)
			})
			.sum()
	}

	/// Rebuild every subtree rollup from live entries. Used after bulk loads
	/// (snapshot restore), where incremental maintenance did not run.
	pub fn recompute_rollups(&mut self) {
		for i in 0..self.arena.len() {
			if let Some(node) = self.arena.get_mut(EntryId::from_usize(i)) {
				node.subtree_bytes = 0;
				node.file_count = 0;
			}
		}
		let live: Vec<EntryId> = self.path_index.values().copied().collect();
		for id in live {
			let Some(node) = self.arena.get(id) else {
				continue;
			};
			// A summarised directory was never walked, so its figures cannot be
			// rebuilt from children it does not have. They come from the count
			// taken when the walk turned back.
			let rollup = if let Some(&stub) = self.stubs.get(&id) {
				stub
			} else if node.is_directory() {
				continue;
			} else {
				Rollup::file(node.meta.size())
			};
			let parent = node.parent();
			if let Some(node) = self.arena.get_mut(id) {
				node.subtree_bytes = rollup.bytes;
				node.file_count = rollup.files;
			}
			self.bump_ancestors(parent, rollup.added());
		}
	}

	/// Record a directory the walk counted but did not keep.
	///
	/// The entry stays, its children do not, and `totals` is what its subtree
	/// held when the walk turned back. Ancestors are adjusted by the difference,
	/// so a directory that was partly walked before being summarised does not
	/// count twice.
	pub fn summarise(&mut self, path: &Path, totals: Rollup) {
		let Some(&id) = self.path_index.get(path) else {
			return;
		};
		let Some(node) = self.arena.get(id) else {
			return;
		};
		if !node.is_directory() {
			return;
		}

		let (previous, parent) = (Rollup::of(node), node.parent());
		if let Some(node) = self.arena.get_mut(id) {
			node.subtree_bytes = totals.bytes;
			node.file_count = totals.files;
		}
		if previous.bytes != totals.bytes {
			self.touch(parent);
		}
		self.bump_ancestors(parent, RollupDelta::between(previous, totals));

		self.stubs.insert(id, totals);
		*self.collection_flags.entry(id).or_default() |= super::collections::SUMMARISED;
		self.mark_dirty();
	}

	/// Drop a directory's summary because it is being enumerated for real.
	///
	/// Its totals go with it: what it holds is about to come from its children,
	/// and leaving the count in place would add the subtree to every ancestor
	/// twice.
	fn unsummarise(&mut self, id: EntryId) {
		let Some(totals) = self.stubs.remove(&id) else {
			return;
		};
		if let Some(flags) = self.collection_flags.get_mut(&id) {
			*flags &= !super::collections::SUMMARISED;
			if *flags == 0 {
				self.collection_flags.remove(&id);
			}
		}
		let parent = self.arena.get(id).and_then(|node| node.parent());
		if let Some(node) = self.arena.get_mut(id) {
			node.subtree_bytes = 0;
			node.file_count = 0;
		}
		if totals.bytes != 0 {
			self.touch(parent);
		}
		self.bump_ancestors(parent, totals.removed());
	}

	/// Whether this directory stands for a subtree that was never kept.
	pub fn is_summarised(&self, path: &Path) -> bool {
		self.path_index
			.get(path)
			.is_some_and(|id| self.stubs.contains_key(id))
	}

	/// Number of files under `path` (1 for a file).
	pub fn subtree_file_count(&self, path: &Path) -> Option<u32> {
		let id = *self.path_index.get(path)?;
		self.arena.get(id).map(|node| node.file_count)
	}

	/// Every directory standing in for a subtree nobody kept.
	pub fn summarised_paths(&self) -> Vec<PathBuf> {
		self.stubs
			.keys()
			.filter_map(|id| self.id_to_path.get(id).cloned())
			.collect()
	}

	/// Rebuild collection flags from names and kinds already in the index.
	/// Runs on snapshot restore (flags are derived data and never persist),
	/// and is safe to re-run when classification heuristics change.
	pub fn recompute_collections(&mut self) {
		// Snapshots written before the arena kept the hidden bit have it
		// clear. Where the name alone decides, it is recomputed here; on
		// Windows the bit is what the walk read from the attribute, and no
		// snapshot there predates it.
		#[cfg(not(windows))]
		for (path, &id) in &self.path_index {
			if let Some(node) = self.arena.get_mut(id) {
				node.meta = node.meta.with_hidden(super::metadata::is_hidden_path(path));
			}
		}

		self.collection_flags.clear();
		// Flags are derived from name and kind, neither of which says anything
		// about a summarised directory, so its marker is restored from the
		// stub table instead.
		for &id in self.stubs.keys() {
			self.collection_flags
				.insert(id, super::collections::SUMMARISED);
		}
		for (path, &id) in &self.path_index {
			let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
				continue;
			};
			let kind = self
				.content_kinds
				.get(&id)
				.copied()
				.unwrap_or(ContentKind::Unknown);
			let flags = super::collections::classify(file_name, kind);
			if flags != 0 {
				self.collection_flags.insert(id, flags);
			}
		}
	}

	/// Most recently modified files, newest first, capped at `limit`.
	/// Directories and entries without a time to show (no stored mtime, or
	/// one before 1970) are skipped.
	pub fn recent_files(&self, limit: usize) -> Vec<(PathBuf, EntryMetadata)> {
		let mut candidates: Vec<(std::time::SystemTime, &PathBuf)> = self
			.path_index
			.iter()
			.filter_map(|(path, &id)| {
				let node = self.arena.get(id)?;
				if node.is_directory() {
					return None;
				}
				let mtime = node.meta.mtime_as_system_time()?;
				Some((mtime, path))
			})
			.collect();
		candidates.sort_by(|a, b| b.0.cmp(&a.0));
		candidates.truncate(limit);
		candidates
			.into_iter()
			.filter_map(|(_, path)| Some((path.clone(), self.get_entry_ref(path)?)))
			.collect()
	}

	/// Paths of every entry whose flags intersect the mask.
	pub fn collection_paths(&self, mask: u32) -> Vec<PathBuf> {
		self.collection_flags
			.iter()
			.filter(|(_, flags)| *flags & mask != 0)
			.filter_map(|(id, _)| self.id_to_path.get(id).cloned())
			.collect()
	}

	pub fn collection_count(&self, mask: u32) -> usize {
		self.collection_flags
			.values()
			.filter(|flags| **flags & mask != 0)
			.count()
	}

	pub fn get_stats(&self) -> ArenaStats {
		ArenaStats {
			total_entries: self.arena.live(),
			allocated_slots: self.arena.len(),
			vacant_slots: self.arena.vacant(),
			capacity: self.arena.capacity(),
			unique_names: self.registry.unique_names(),
			interned_strings: self.cache.len(),
			memory_bytes: self.memory_usage(),
			total_file_bytes: self.total_file_bytes(),
			uuid_count: self.entry_uuids.len(),
		}
	}

	pub fn content_kinds_count(&self) -> usize {
		self.content_kinds.len()
	}

	pub fn path_index_count(&self) -> usize {
		self.path_index.len()
	}

	/// Count entries under a specific path prefix (including the prefix itself if it exists)
	pub fn count_entries_under_path(&self, prefix: &Path) -> usize {
		let prefix_str = prefix.to_string_lossy();
		self.path_index
			.keys()
			.filter(|path| {
				let path_str = path.to_string_lossy();
				// Match paths that are under the prefix (including the prefix itself)
				path_str.starts_with(prefix_str.as_ref())
					&& (path_str.len() == prefix_str.len()
						|| path_str.as_bytes().get(prefix_str.len()) == Some(&b'/')
						|| path_str.as_bytes().get(prefix_str.len()) == Some(&b'\\'))
			})
			.count()
	}

	/// Check if an entry exists at the given path.
	pub fn has_entry(&self, path: &Path) -> bool {
		self.path_index.contains_key(path)
	}

	/// Remove an entry at the given path.
	///
	/// Returns true if the entry was removed, false if it didn't exist.
	/// A directory goes with everything beneath it: a descendant left resident
	/// would keep a parent link to a slot that the next insert may reuse for
	/// an unrelated node, and from then on its bytes would roll up into the
	/// wrong directory. A rename is `rename`, which keeps the subtree.
	pub fn remove_entry(&mut self, path: &Path) -> bool {
		let Some(id) = self.path_index.get(path).copied() else {
			return false;
		};

		if self.arena.get(id).is_some_and(|node| node.is_directory()) {
			return self.remove_directory_tree(path) > 0;
		}

		let parent = self.arena.get(id).and_then(|node| node.parent());

		// Drop the parent's link before the node goes, so no child list keeps an
		// id whose slot has been vacated.
		if let Some(parent_id) = parent {
			if let Some(parent_node) = self.arena.get_mut(parent_id) {
				parent_node.remove_child(id);
				parent_node.children_stamp = next_stamp();
			}
		}

		let removed = self.detach(path, id);
		self.bump_ancestors(parent, removed.removed());

		self.mark_dirty();
		self.compact_if_inflated();
		true
	}

	/// Move an entry, with everything beneath it, to a new path.
	///
	/// A directory takes its subtree's addresses with it, as the store's
	/// `rename_tree` does, so a renamed folder keeps listing its files and
	/// every descendant keeps its uuid, kind and rollup. Identity, size and
	/// times for the moved entry itself come from `to`. Anything already at
	/// the destination is removed first, as a rename over it on disk would.
	/// Returns the entry's uuid, the one it had or `uuid` if it had none, or
	/// `None` when `from` is not indexed.
	pub fn rename(&mut self, from: &Path, to: EntryMetadata, uuid: Uuid) -> Option<Uuid> {
		if !self.path_index.contains_key(from) {
			return None;
		}
		if from == to.path {
			let id = self.path_index[from];
			return Some(*self.entry_uuids.entry(id).or_insert(uuid));
		}
		// Clearing the destination may compact, so look the slot up after it.
		if self.path_index.contains_key(&to.path) {
			self.remove_entry(&to.path);
		}
		let id = self.path_index.get(from).copied()?;

		let (rollup, old_parent, is_directory) = {
			let node = self.arena.get(id)?;
			(Rollup::of(node), node.parent(), node.is_directory())
		};
		if let Some(parent_node) = old_parent.and_then(|parent| self.arena.get_mut(parent)) {
			parent_node.remove_child(id);
			parent_node.children_stamp = next_stamp();
		}
		self.bump_ancestors(old_parent, rollup.removed());
		if let Some(name) = from.file_name().and_then(|name| name.to_str()) {
			self.registry.remove(&name.to_lowercase(), id);
		}

		let new_parent = match to.path.parent() {
			Some(parent) if !parent.as_os_str().is_empty() => match self.ensure_directory(parent) {
				Ok(parent_id) => Some(parent_id),
				Err(err) => {
					tracing::warn!(%err, "could not build the destination's ancestry");
					None
				}
			},
			_ => None,
		};
		if let Some(parent_id) = new_parent {
			self.unsummarise(parent_id);
			if let Some(parent_node) = self.arena.get_mut(parent_id) {
				parent_node.add_child(id);
				parent_node.children_stamp = next_stamp();
			}
		}

		let name = self.cache.intern(
			to.path
				.file_name()
				.map(|s| s.to_string_lossy())
				.as_deref()
				.unwrap_or("unknown"),
		);
		let search_key = Self::search_key(&self.cache, name);
		self.registry.insert(search_key, id);
		let parent_ref = new_parent
			.map(MaybeEntryId::some)
			.unwrap_or(MaybeEntryId::NONE);
		let rollup = if is_directory {
			rollup
		} else {
			Rollup::file(to.size)
		};
		if let Some(node) = self.arena.get_mut(id) {
			node.name_ref = NameRef::new(name, parent_ref);
			node.meta =
				PackedMetadata::new(NodeState::Accessible, FileType::from(to.kind), to.size)
					.with_hidden(to.is_hidden)
					.with_times(to.modified, to.created);
			node.subtree_bytes = rollup.bytes;
			node.file_count = rollup.files;
			// Its children now sit under other paths; an order of the old
			// path is not this directory's any more.
			node.children_stamp = next_stamp();
		}
		self.bump_ancestors(new_parent, rollup.added());

		for old_path in self.descendant_paths(from) {
			let Some(descendant) = self.path_index.remove(&old_path) else {
				continue;
			};
			self.note_adoption_loss(&old_path);
			self.disown_adopted(descendant);
			// `join("")` appends a separator, so the entry's own path is taken
			// as given rather than built from an empty remainder.
			let new_path = match old_path.strip_prefix(from) {
				Ok(rest) if rest.as_os_str().is_empty() => to.path.clone(),
				Ok(rest) => to.path.join(rest),
				Err(_) => old_path,
			};
			self.id_to_path.insert(descendant, new_path.clone());
			self.path_index.insert(new_path, descendant);
		}

		// The name decides kind and collection flags; the subtree keeps its own.
		if !is_directory {
			let kind = FileTypeRegistry::current().identify_by_extension(&to.path);
			self.content_kinds.insert(id, kind);
			let flags = to
				.path
				.file_name()
				.and_then(|n| n.to_str())
				.map(|file_name| super::collections::classify(file_name, kind))
				.unwrap_or(0);
			if flags == 0 {
				self.collection_flags.remove(&id);
			} else {
				self.collection_flags.insert(id, flags);
			}
		}

		self.mark_dirty();
		self.last_accessed = Instant::now();
		Some(*self.entry_uuids.entry(id).or_insert(uuid))
	}

	/// Remove a directory and all its descendants.
	///
	/// Returns the number of entries removed.
	pub fn remove_directory_tree(&mut self, path: &Path) -> usize {
		// First, get the entry ID for the root directory to remove from parent
		let root_id = self.path_index.get(path).copied();
		let root_parent = root_id
			.and_then(|id| self.arena.get(id))
			.and_then(|node| node.parent());

		if let Some(node) = root_id.and_then(|id| self.arena.get(id)) {
			let (removed, parent) = (Rollup::of(node), node.parent());
			self.bump_ancestors(parent, removed.removed());
		}

		let keys_to_remove = self.descendant_paths(path);

		let count = keys_to_remove.len();
		for key in keys_to_remove {
			if let Some(entry_id) = self.path_index.get(&key).copied() {
				self.detach(&key, entry_id);
			}
		}
		if count > 0 {
			self.touch(root_parent);
			self.mark_dirty();
		}

		// Remove root directory from parent's children list
		if let Some(id) = root_id {
			if let Some(parent_path) = path.parent() {
				if let Some(&parent_id) = self.path_index.get(parent_path) {
					if let Some(parent_node) = self.arena.get_mut(parent_id) {
						parent_node.remove_child(id);
					}
				}
			}
		}

		self.compact_if_inflated();
		count
	}

	/// Start watching over a copy of `root` into this arena: from here until
	/// [`Arena::end_adoption`], an entry at or under `root` that is removed,
	/// moved away or could not be written makes the copy short. What the copy
	/// adds is remembered, so [`Arena::take_back_step`] can undo it.
	pub(crate) fn begin_adoption(&mut self, root: &Path) {
		self.adoption = Some(Adoption {
			root: root.to_path_buf(),
			lost: false,
			added: HashSet::new(),
			order: Vec::new(),
		});
	}

	/// The folder being copied into this arena and what the copy added, a
	/// directory before what it holds, for [`Arena::resume_adoption`].
	pub(crate) fn adopted_paths(&self) -> Option<(PathBuf, Vec<PathBuf>)> {
		let adoption = self.adoption.as_ref()?;
		let paths = adoption
			.order
			.iter()
			.filter(|id| adoption.added.contains(id))
			.filter_map(|id| self.id_to_path.get(id).cloned())
			.collect();
		Some((adoption.root.clone(), paths))
	}

	/// Carry a copy's record into this arena, which replaced the one the copy
	/// was being made in. `paths` are the entries the copy added that this
	/// arena did not hold on its own. The copy counts as short, since it was
	/// not made here.
	pub(crate) fn resume_adoption(&mut self, root: PathBuf, paths: Vec<PathBuf>) {
		let order: Vec<EntryId> = paths
			.iter()
			.filter_map(|path| self.path_index.get(path).copied())
			.collect();
		self.adoption = Some(Adoption {
			root,
			lost: true,
			added: order.iter().copied().collect(),
			order,
		});
	}

	/// The entry is another writer's from here on, or is going away.
	fn disown_adopted(&mut self, id: EntryId) {
		if let Some(adoption) = &mut self.adoption {
			adoption.added.remove(&id);
		}
	}

	/// Take back up to `budget` more of the entries the copy of `root` added,
	/// and answer whether any are left. An entry this arena held before the
	/// copy, or that another writer has written since, stays, and so does a
	/// directory that still holds one. The second value is the storage a
	/// closing compaction replaced, for the caller to drop off the lock.
	pub(crate) fn take_back_step(
		&mut self,
		root: &Path,
		budget: usize,
	) -> (bool, Option<NodeArena>) {
		if !self
			.adoption
			.as_ref()
			.is_some_and(|adoption| adoption.root == root)
		{
			return (false, None);
		}
		let Some(mut adoption) = self.adoption.take() else {
			return (false, None);
		};
		// Children are dropped from a directory's list once per piece; taking
		// them out one at a time is quadratic in a large folder.
		let mut gone: HashMap<EntryId, HashSet<EntryId>> = HashMap::new();
		for _ in 0..budget {
			let Some(id) = adoption.order.pop() else {
				break;
			};
			if !adoption.added.remove(&id) {
				continue;
			}
			let (Some(node), Some(path)) = (self.arena.get(id), self.id_to_path.get(&id).cloned())
			else {
				continue;
			};
			// What it held went before it, so anything left is not the copy's.
			if node.children.len() > gone.get(&id).map_or(0, HashSet::len) {
				continue;
			}
			let (removed, parent) = (Rollup::of(node), node.parent());
			gone.remove(&id);
			self.bump_ancestors(parent, removed.removed());
			self.detach(&path, id);
			if let Some(parent) = parent {
				gone.entry(parent).or_default().insert(id);
			}
			self.mark_dirty();
		}
		for (parent, children) in gone {
			if let Some(node) = self.arena.get_mut(parent) {
				node.children.retain(|child| !children.contains(child));
			}
			self.touch(Some(parent));
		}
		let more = !adoption.order.is_empty();
		adoption.lost = true;
		self.adoption = Some(adoption);
		if more {
			return (true, None);
		}
		(false, self.compact_if_inflated_retiring())
	}

	/// Whether everything copied under `root` since
	/// [`Arena::begin_adoption`] is still here. False as well for an arena
	/// that replaced the one the copy began in.
	pub(crate) fn adoption_is_whole(&self, root: &Path) -> bool {
		self.adoption
			.as_ref()
			.is_some_and(|adoption| adoption.root == root && !adoption.lost)
	}

	pub(crate) fn end_adoption(&mut self) {
		self.adoption = None;
	}

	fn note_adoption_loss(&mut self, path: &Path) {
		if let Some(adoption) = &mut self.adoption {
			adoption.lost = adoption.lost || path.starts_with(&adoption.root);
		}
	}

	/// The stamp of the directory at `path`, as [`Arena::children_stamp`]
	/// reads it. `None` when the arena does not hold the path.
	pub(crate) fn stamp_of(&self, path: &Path) -> Option<u32> {
		let id = *self.path_index.get(path)?;
		self.children_stamp(id)
	}

	/// Read the next piece of a copy out of this arena: up to `budget`
	/// entries of `read`'s subtree, parents before what they hold, into
	/// `out`. Nothing in this arena changes.
	///
	/// A copy is made of pieces so the lock on this arena is held for one
	/// piece at a time; see [`Arena::adopt_entries`] for the other half. A
	/// directory named in the read's stops is taken without anything beneath
	/// it. Between pieces the arena may change: an entry removed and its slot
	/// reused is recognised by its path and passed over, and a compaction,
	/// which renumbers every slot, starts the read again from its root (what
	/// was already copied is offered again and taken as the same entries).
	/// `Lost` means the root is gone, or the arena kept being renumbered, and
	/// the copy cannot be finished.
	pub(crate) fn read_subtree(
		&self,
		read: &mut SubtreeRead,
		budget: usize,
		out: &mut Vec<AdoptedEntry>,
	) -> SubtreeStep {
		if read.layout != Some(self.layout) {
			if read.layout.is_some() {
				read.restarts += 1;
				if read.restarts > SUBTREE_RESTARTS {
					return SubtreeStep::Lost;
				}
			}
			read.layout = Some(self.layout);
			read.pending.clear();
			match self.path_index.get(&read.root) {
				Some(&id) => read.pending.push(id),
				None => return SubtreeStep::Lost,
			}
		}
		let mut taken = 0usize;
		while taken < budget {
			let Some(id) = read.pending.pop() else {
				break;
			};
			let (Some(node), Some(path)) = (self.arena.get(id), self.id_to_path.get(&id)) else {
				continue;
			};
			if !path.starts_with(&read.root)
				|| read
					.stops
					.iter()
					.any(|stop| path.starts_with(stop) && path != stop)
			{
				continue;
			}
			let Some(metadata) = self.get_entry_ref(path) else {
				continue;
			};
			let stopped = read.stops.iter().any(|stop| path == stop);
			if !stopped {
				read.pending.extend(node.children.iter().copied());
			}
			out.push(AdoptedEntry {
				uuid: self.entry_uuids.get(&id).copied(),
				metadata,
				meta: node.meta,
				content_kind: self.content_kinds.get(&id).copied(),
				flags: self.collection_flags.get(&id).copied(),
				stub: self.stubs.get(&id).copied(),
				stamp: (node.is_directory() && !stopped).then_some(node.children_stamp),
			});
			taken += 1;
		}
		if read.pending.is_empty() {
			SubtreeStep::Done
		} else {
			SubtreeStep::More
		}
	}

	/// A new arena of the entries at `paths` and nothing else, for a copy
	/// that leaves this device: no name, identity or total of any other
	/// entry is in it. A path `bare` picks is there only to lead to others,
	/// so it is a folder with a name and nothing more. `paths` must list a
	/// folder before what is in it.
	pub(crate) fn only(
		&self,
		paths: &[PathBuf],
		bare: impl Fn(&Path) -> bool,
	) -> std::io::Result<Arena> {
		let mut copy = Arena::new()?;
		for path in paths {
			if bare(path) {
				copy.ensure_directory(path)?;
				continue;
			}
			let Some(&id) = self.path_index.get(path) else {
				continue;
			};
			let (Some(node), Some(metadata)) = (self.arena.get(id), self.get_entry_ref(path))
			else {
				continue;
			};
			copy.adopt_entries(vec![AdoptedEntry {
				uuid: self.entry_uuids.get(&id).copied(),
				metadata,
				meta: node.meta,
				content_kind: self.content_kinds.get(&id).copied(),
				flags: self.collection_flags.get(&id).copied(),
				stub: self.stubs.get(&id).copied(),
				stamp: None,
			}]);
		}
		Ok(copy)
	}

	/// Add entries read out of another arena by [`Arena::read_subtree`], and
	/// answer how many were added.
	///
	/// This is how a partition created after a folder was browsed takes the
	/// folder over from the scratch arena. Each entry keeps its identity,
	/// stat, content kind and, for a directory the walk summarised, the
	/// totals it stood for, and counts in this arena's indexer stats as the
	/// walk that found it counted it. Everything else is built by this arena
	/// the way a walk would build it: a node takes a fresh directory stamp
	/// from the process-wide counter and this arena has its own layout, so an
	/// order a listing cached against the old arena can never match the copy.
	/// Ancestors are created as placeholders, as `add_entry` does. An entry
	/// offered twice is taken as the same entry, and one this arena already
	/// held stays its own: only what was added here is the copy's to take
	/// back.
	pub(crate) fn adopt_entries(&mut self, entries: Vec<AdoptedEntry>) -> usize {
		let registry = FileTypeRegistry::current();
		let mut copied = 0usize;
		for entry in entries {
			let path = entry.metadata.path.clone();
			let (kind, size) = (entry.metadata.kind, entry.metadata.size);
			let already_ours = self.path_index.get(&path).is_some_and(|id| {
				self.adoption
					.as_ref()
					.is_some_and(|adoption| adoption.added.contains(id))
			});
			let Ok((added, _)) =
				self.add_entry_with_registry(path.clone(), entry.uuid, entry.metadata, &registry)
			else {
				self.note_adoption_loss(&path);
				continue;
			};
			let Some(&adopted) = self.path_index.get(&path) else {
				continue;
			};
			if let Some(adoption) = &mut self.adoption {
				if added.is_some() {
					adoption.order.push(adopted);
				}
				if added.is_some() || already_ours {
					adoption.added.insert(adopted);
				}
			}
			// What the walk learned beyond the stat: the node's own packed
			// metadata, the content kind it was given, and its collections.
			if let Some(copy) = self.arena.get_mut(adopted) {
				copy.meta = entry.meta;
			}
			if let Some(kind) = entry.content_kind {
				self.content_kinds.insert(adopted, kind);
			}
			if let Some(flags) = entry.flags {
				self.collection_flags.insert(adopted, flags);
			}
			// A count never stands in for a directory this arena enumerates.
			let enumerated = self
				.arena
				.get(adopted)
				.is_some_and(|node| !node.children.is_empty());
			if let Some(totals) = entry.stub.filter(|_| !enumerated) {
				self.summarise(&path, totals);
			}
			if added.is_some() {
				match kind {
					EntryKind::File => {
						self.stats.files += 1;
						self.stats.bytes += size;
					}
					EntryKind::Directory => self.stats.dirs += 1,
					EntryKind::Symlink => self.stats.symlinks += 1,
				}
			}
			copied += 1;
		}
		copied
	}

	/// Start removing `root` and everything beneath it, except what lies at
	/// or under a path in `keep` and the directories leading down to it,
	/// which stay as they are. [`Arena::prune_step`] removes the rest a piece
	/// at a time.
	///
	/// What goes is cut out of the tree here, at once: from here on no
	/// listing reaches it and no rollup counts it. Only the bookkeeping of
	/// the entries themselves is left for the pieces, so a lock on this arena
	/// is never held for the whole of a large subtree.
	pub(crate) fn begin_prune(&mut self, root: &Path, keep: Vec<PathBuf>) -> Prune {
		self.start_prune(root, keep, false)
	}

	/// [`Arena::begin_prune`] for what lies beneath `root`, leaving the entry
	/// at `root` itself with its identity.
	pub(crate) fn begin_prune_beneath(&mut self, root: &Path, keep: Vec<PathBuf>) -> Prune {
		self.start_prune(root, keep, true)
	}

	fn start_prune(&mut self, root: &Path, keep: Vec<PathBuf>, spare_root: bool) -> Prune {
		let keep: Vec<PathBuf> = keep
			.into_iter()
			.filter(|kept| kept.starts_with(root))
			.collect();
		let mut prune = Prune {
			root: root.to_path_buf(),
			keep,
			spare_root,
			pending: Vec::new(),
			flat: false,
			layout: self.layout,
			retired: None,
		};
		let Some(&root_id) = self.path_index.get(root) else {
			return prune;
		};
		if prune.keep.iter().any(|kept| kept == root) {
			return prune;
		}
		let mut leading: HashSet<EntryId> = HashSet::new();
		if spare_root {
			leading.insert(root_id);
		}
		for kept in &prune.keep {
			for ancestor in kept.ancestors().skip(1) {
				if !ancestor.starts_with(root) {
					break;
				}
				if let Some(&id) = self.path_index.get(ancestor) {
					leading.insert(id);
				}
			}
		}

		if leading.is_empty() {
			let Some(node) = self.arena.get(root_id) else {
				return prune;
			};
			let (removed, parent) = (Rollup::of(node), node.parent());
			if let Some(parent_node) = parent.and_then(|parent| self.arena.get_mut(parent)) {
				parent_node.remove_child(root_id);
			}
			self.cut_from_parent(root_id);
			self.touch(parent);
			self.bump_ancestors(parent, removed.removed());
			prune.pending.push(root_id);
		} else {
			for &dir in &leading {
				let Some(node) = self.arena.get(dir) else {
					continue;
				};
				let doomed: Vec<EntryId> = node
					.children
					.iter()
					.copied()
					.filter(|child| {
						!leading.contains(child)
							&& !self
								.id_to_path
								.get(child)
								.is_some_and(|path| prune.keep.iter().any(|kept| kept == path))
					})
					.collect();
				if doomed.is_empty() {
					continue;
				}
				let mut removed = Rollup::default();
				for &child in &doomed {
					if let Some(child_node) = self.arena.get(child) {
						removed += Rollup::of(child_node);
					}
				}
				for &child in &doomed {
					self.cut_from_parent(child);
				}
				let gone: HashSet<EntryId> = doomed.iter().copied().collect();
				if let Some(node) = self.arena.get_mut(dir) {
					node.children.retain(|child| !gone.contains(child));
				}
				self.touch(Some(dir));
				self.bump_ancestors(Some(dir), removed.removed());
				prune.pending.extend(doomed);
			}
		}
		self.mark_dirty();
		prune
	}

	/// Unlink a node that is going from the directory above it, so an entry
	/// written under it before it is gone carries its bytes no higher.
	fn cut_from_parent(&mut self, id: EntryId) {
		let Some(node) = self.arena.get(id) else {
			return;
		};
		let name_ref = NameRef::new(node.name(), MaybeEntryId::NONE);
		if let Some(node) = self.arena.get_mut(id) {
			node.name_ref = name_ref;
		}
	}

	/// Remove up to `budget` more entries of a [`Prune`], and answer whether
	/// any are left. A compaction between pieces renumbers the slots still
	/// to go, so they are found again by path; an entry whose slot was
	/// reused for something else is recognised by its path and left alone.
	pub(crate) fn prune_step(&mut self, prune: &mut Prune, budget: usize) -> bool {
		if prune.layout != self.layout {
			prune.layout = self.layout;
			prune.flat = true;
			let (root, keep, spare_root) = (&prune.root, &prune.keep, prune.spare_root);
			prune.pending = self
				.path_index
				.iter()
				.filter(|(path, _)| {
					path.starts_with(root)
						&& !(spare_root && *path == root)
						&& !keep
							.iter()
							.any(|kept| path.starts_with(kept) || kept.starts_with(path))
				})
				.map(|(_, &id)| id)
				.collect();
		}
		let mut removed = 0usize;
		while removed < budget {
			let Some(id) = prune.pending.pop() else {
				break;
			};
			let Some(path) = self.id_to_path.get(&id).cloned() else {
				continue;
			};
			if !path.starts_with(&prune.root)
				|| prune
					.keep
					.iter()
					.any(|kept| path.starts_with(kept) || kept.starts_with(&path))
			{
				continue;
			}
			if !prune.flat {
				if let Some(node) = self.arena.get(id) {
					prune.pending.extend(node.children.iter().copied());
				}
			}
			self.detach(&path, id);
			removed += 1;
		}
		if removed > 0 {
			self.mark_dirty();
		}
		if prune.pending.is_empty() {
			prune.retired = self.compact_if_inflated_retiring();
			prune.layout = self.layout;
			return false;
		}
		true
	}

	/// Reconstructs paths for all entries and returns them as a HashMap.
	///
	/// For large indexes, this can be expensive since it walks the tree to rebuild
	/// every path. Prefer using `list_directory()` or `find_by_name()` for targeted
	/// queries when possible.
	pub fn entries(&self) -> HashMap<PathBuf, EntryMetadata> {
		let mut result = HashMap::with_capacity(self.path_index.len());

		for (path, &id) in &self.path_index {
			if let Some(node) = self.arena.get(id) {
				let metadata = EntryMetadata {
					path: path.clone(),
					kind: EntryKind::from(node.meta.file_type()),
					size: node.meta.size(),
					modified: node.meta.mtime_as_system_time(),
					accessed: None,
					created: node.meta.ctime_as_system_time(),
					inode: None,
					permissions: None,
					uid: None,
					gid: None,
					link_target: None,
					is_hidden: node.meta.is_hidden(),
				};
				result.insert(path.clone(), metadata);
			}
		}

		result
	}

	/// Save this index to a snapshot file for fast restoration.
	///
	/// Snapshots are compressed with zstd, written atomically, and carry the
	/// owning source id and root path so a restore can verify what it holds.
	pub fn save_snapshot(
		&self,
		snapshot_path: &Path,
		source_id: Uuid,
		root_path: &Path,
	) -> anyhow::Result<()> {
		super::snapshot::save_snapshot_impl(self, snapshot_path, source_id, root_path)
	}

	/// Load an index from a snapshot file.
	///
	/// Returns None if the snapshot doesn't exist or is incompatible; an
	/// incompatible file is removed so the source reindexes cleanly.
	pub fn load_snapshot(
		snapshot_path: &Path,
	) -> anyhow::Result<Option<(Self, super::snapshot::SnapshotMeta)>> {
		super::snapshot::load_snapshot_impl(snapshot_path)
	}

	/// The dense renumbering a snapshot is written through, so the artifact
	/// carries live nodes rather than every slot ever allocated.
	pub(super) fn snapshot_projection(&self) -> Vec<Option<EntryId>> {
		self.live_projection()
	}

	/// Internal accessor for snapshot serialization
	pub(super) fn snapshot_data(
		&self,
	) -> (
		&NodeArena,
		&Arc<NameCache>,
		&NameRegistry,
		&HashMap<PathBuf, EntryId>,
		&HashMap<EntryId, Uuid>,
		&HashMap<EntryId, ContentKind>,
		&IndexerStats,
		&HashMap<EntryId, Rollup>,
	) {
		(
			&self.arena,
			&self.cache,
			&self.registry,
			&self.path_index,
			&self.entry_uuids,
			&self.content_kinds,
			&self.stats,
			&self.stubs,
		)
	}

	/// Internal constructor for snapshot deserialization
	pub(super) fn from_snapshot_parts(
		arena: NodeArena,
		cache: Arc<NameCache>,
		registry: NameRegistry,
		path_index: HashMap<PathBuf, EntryId>,
		entry_uuids: HashMap<EntryId, Uuid>,
		content_kinds: HashMap<EntryId, ContentKind>,
		stats: IndexerStats,
		stubs: HashMap<EntryId, Rollup>,
	) -> Self {
		let now = Instant::now();
		// Rebuild reverse index from path_index
		let id_to_path: HashMap<EntryId, PathBuf> = path_index
			.iter()
			.map(|(path, &id)| (id, path.clone()))
			.collect();
		let mut index = Self {
			arena,
			cache,
			registry,
			path_index,
			id_to_path,
			entry_uuids,
			content_kinds,
			collection_flags: HashMap::new(),
			stubs,
			created_at: now,
			last_accessed: now,
			dirty: false,
			generation: next_generation(),
			layout: next_generation(),
			adoption: None,
			stats,
		};
		index.recompute_rollups();
		index.recompute_collections();
		index
	}
}

impl Default for Arena {
	fn default() -> Self {
		Self::new().expect("Failed to create default Arena")
	}
}

/// Renumber a map keyed by slot through `renumber`, dropping entries for
/// slots it no longer knows.
fn remap_keys<V>(map: &mut HashMap<EntryId, V>, renumber: impl Fn(EntryId) -> Option<EntryId>) {
	*map = std::mem::take(map)
		.into_iter()
		.filter_map(|(id, value)| renumber(id).map(|new| (new, value)))
		.collect();
}

/// Statistics about an arena
#[derive(Debug, Clone)]
pub struct ArenaStats {
	/// Live entries.
	pub total_entries: usize,
	/// Slots handed out, vacant ones included.
	pub allocated_slots: usize,
	/// Slots on the free list.
	pub vacant_slots: usize,
	/// Slots the backing mapping can hold before it grows.
	pub capacity: usize,
	pub unique_names: usize,
	pub interned_strings: usize,
	pub memory_bytes: usize,
	pub total_file_bytes: u64,
	pub uuid_count: usize,
}

#[cfg(test)]
mod rollup_tests {
	use super::*;

	fn meta(path: &Path, kind: EntryKind, size: u64) -> EntryMetadata {
		EntryMetadata {
			kind,
			path: path.to_path_buf(),
			size,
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

	#[test]
	fn rollups_track_adds_and_removes_up_the_chain() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let a = root.join("a");
		let f1 = a.join("one.bin");
		let f2 = a.join("two.bin");
		let f3 = root.join("top.bin");

		index
			.add_entry(f1.clone(), Uuid::now_v7(), meta(&f1, EntryKind::File, 100))
			.unwrap();
		index
			.add_entry(f2.clone(), Uuid::now_v7(), meta(&f2, EntryKind::File, 50))
			.unwrap();
		index
			.add_entry(f3.clone(), Uuid::now_v7(), meta(&f3, EntryKind::File, 7))
			.unwrap();

		assert_eq!(index.subtree_size(&a), Some(150));
		assert_eq!(index.subtree_size(&root), Some(157));
		assert_eq!(index.subtree_size(&f1), Some(100));
		assert_eq!(index.total_file_bytes(), 157);

		// Duplicate adds do not double-count.
		index
			.add_entry(f1.clone(), Uuid::now_v7(), meta(&f1, EntryKind::File, 100))
			.unwrap();
		assert_eq!(index.subtree_size(&root), Some(157));

		index.remove_entry(&f2);
		assert_eq!(index.subtree_size(&a), Some(100));
		assert_eq!(index.subtree_size(&root), Some(107));

		index.remove_directory_tree(&a);
		assert_eq!(index.subtree_size(&root), Some(7));
		assert_eq!(index.total_file_bytes(), 7);
	}

	#[test]
	fn file_counts_ride_alongside_bytes() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let a = root.join("a");
		let f1 = a.join("one.bin");
		let f2 = a.join("two.bin");
		let empty = a.join("empty.bin");

		for (path, size) in [(&f1, 100), (&f2, 50), (&empty, 0)] {
			index
				.add_entry(
					path.clone(),
					Uuid::now_v7(),
					meta(path, EntryKind::File, size),
				)
				.unwrap();
		}

		// A zero-byte file still counts as a file.
		assert_eq!(index.subtree_file_count(&a), Some(3));
		assert_eq!(index.subtree_file_count(&root), Some(3));
		assert_eq!(index.subtree_file_count(&f1), Some(1));

		index.remove_entry(&f2);
		assert_eq!(index.subtree_file_count(&a), Some(2));

		index.remove_directory_tree(&a);
		assert_eq!(index.subtree_file_count(&root), Some(0));
	}

	#[test]
	fn a_summarised_directory_reports_a_subtree_it_does_not_hold() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let library = root.join("Library");
		let kept = root.join("keep.bin");

		index
			.add_entry(
				kept.clone(),
				Uuid::now_v7(),
				meta(&kept, EntryKind::File, 10),
			)
			.unwrap();
		index
			.add_entry(
				library.clone(),
				Uuid::now_v7(),
				meta(&library, EntryKind::Directory, 0),
			)
			.unwrap();

		index.summarise(
			&library,
			Rollup {
				bytes: 1_000,
				files: 40,
			},
		);

		assert!(index.is_summarised(&library));
		assert_eq!(index.subtree_size(&library), Some(1_000));
		assert_eq!(index.subtree_file_count(&library), Some(40));
		assert_eq!(index.subtree_size(&root), Some(1_010));
		assert_eq!(index.subtree_file_count(&root), Some(41));
		assert!(index
			.list_directory(&library)
			.unwrap_or_default()
			.is_empty());
	}

	#[test]
	fn enumerating_a_summarised_directory_replaces_its_count() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let dir = root.join("Applications");
		let app = dir.join("Thing.app");

		index
			.add_entry(
				dir.clone(),
				Uuid::now_v7(),
				meta(&dir, EntryKind::Directory, 0),
			)
			.unwrap();
		index.summarise(
			&dir,
			Rollup {
				bytes: 500,
				files: 5,
			},
		);

		// Drilling in lists the directory for real, and what it holds is now
		// what its children say rather than what the count said.
		index
			.add_entry(
				app.clone(),
				Uuid::now_v7(),
				meta(&app, EntryKind::File, 300),
			)
			.unwrap();

		assert!(!index.is_summarised(&dir));
		assert_eq!(index.subtree_size(&dir), Some(300));
		assert_eq!(index.subtree_size(&root), Some(300));
		assert_eq!(index.subtree_file_count(&root), Some(1));
	}

	#[test]
	fn recounting_a_summary_settles_ancestors_once() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let dir = root.join("Library");

		index
			.add_entry(
				dir.clone(),
				Uuid::now_v7(),
				meta(&dir, EntryKind::Directory, 0),
			)
			.unwrap();
		index.summarise(
			&dir,
			Rollup {
				bytes: 900,
				files: 9,
			},
		);
		index.summarise(
			&dir,
			Rollup {
				bytes: 100,
				files: 1,
			},
		);

		assert_eq!(index.subtree_size(&root), Some(100));
		assert_eq!(index.subtree_file_count(&root), Some(1));
	}

	#[test]
	fn repeat_add_adopts_new_size_and_times() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let file = root.join("clip.mov");

		let uuid = Uuid::now_v7();
		index
			.add_entry(file.clone(), uuid, meta(&file, EntryKind::File, 100))
			.unwrap();

		let grown = EntryMetadata {
			modified: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)),
			..meta(&file, EntryKind::File, 400)
		};
		let (kind, same_uuid) = index
			.add_entry(file.clone(), Uuid::now_v7(), grown)
			.unwrap();

		// The second sighting is not a new entry, and identity is preserved.
		assert!(kind.is_none());
		assert_eq!(same_uuid, uuid);

		// The size the caches key on has to move with the file.
		let seen = index.get_entry(&file).expect("entry present");
		assert_eq!(seen.size, 400);
		assert!(seen.modified.is_some());

		// Ancestors carry the difference, not the original.
		assert_eq!(index.subtree_size(&file), Some(400));
		assert_eq!(index.subtree_size(&root), Some(400));
		assert_eq!(index.total_file_bytes(), 400);
	}

	/// A file dated before 1970 ranks oldest among dated files, but every
	/// path that shows a time reads it as no time, never as 1970-01-01.
	#[test]
	fn a_file_before_1970_ranks_oldest_and_shows_no_time() {
		use std::time::{Duration, UNIX_EPOCH};

		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let old = root.join("old.txt");
		let early = root.join("early.txt");
		let newer = root.join("newer.txt");
		let undated = root.join("undated.txt");

		// One year before the epoch: every platform's `SystemTime` holds it
		// (Windows' starts in 1601).
		let before = UNIX_EPOCH - Duration::from_secs(86_400 * 365);
		let at = |secs: u64| Some(UNIX_EPOCH + Duration::from_secs(secs));
		for (path, time) in [
			(&old, Some(before)),
			(&early, at(2)),
			(&newer, at(1_700_000_000)),
			(&undated, None),
		] {
			let metadata = EntryMetadata {
				modified: time,
				created: time,
				..meta(path, EntryKind::File, 10)
			};
			index
				.add_entry(path.clone(), Uuid::now_v7(), metadata)
				.unwrap();
		}

		// Shown: no time, as for an undated file.
		for metadata in [
			index.get_entry_ref(&old).unwrap(),
			index.get_entry(&old).unwrap(),
			index.entries().remove(&old).unwrap(),
		] {
			assert_eq!(metadata.modified, None);
			assert_eq!(metadata.created, None);
		}
		let early_shown = index.get_entry_ref(&early).unwrap();
		assert_eq!(early_shown.modified, at(2));
		assert_eq!(early_shown.created, at(2));
		let (_, ids) = index.child_ids(&root).unwrap();
		let entry = ids
			.iter()
			.filter_map(|&id| index.entry_at(id))
			.find(|held| held.path == old)
			.unwrap();
		assert_eq!(entry.metadata.modified, None);
		let known = index.known_children(&root).unwrap();
		let known_old = known.iter().find(|child| child.path == old).unwrap();
		assert_eq!(known_old.modified, None);

		// Ranked: oldest of the dated files, apart from the undated one.
		let rank = |path: &PathBuf| {
			ids.iter()
				.filter_map(|&id| index.child_facts(id))
				.find(|facts| root.join(facts.name) == *path)
				.unwrap()
				.modified_secs
		};
		assert_eq!(rank(&undated), None);
		assert!(rank(&old).is_some());
		assert!(rank(&old) < rank(&early));
		assert!(rank(&early) < rank(&newer));

		// Recents: dated files newest first; the pre-1970 file has no time
		// to show, so it is left out like the undated one.
		let recent = index.recent_files(10);
		let paths: Vec<&PathBuf> = recent.iter().map(|(path, _)| path).collect();
		assert_eq!(paths, [&newer, &early]);
		for (_, metadata) in &recent {
			let secs = metadata
				.modified
				.unwrap()
				.duration_since(UNIX_EPOCH)
				.unwrap()
				.as_secs();
			assert!(secs > 1, "a recent file shows a made-up 1970 time");
		}
	}

	#[test]
	fn clearing_a_directory_takes_its_whole_subtree() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let branch = root.join("branch");
		let deep = branch.join("inner").join("leaf.bin");
		let kept = root.join("kept.bin");

		index
			.add_entry(
				deep.clone(),
				Uuid::now_v7(),
				meta(&deep, EntryKind::File, 64),
			)
			.unwrap();
		index
			.add_entry(
				kept.clone(),
				Uuid::now_v7(),
				meta(&kept, EntryKind::File, 8),
			)
			.unwrap();

		let before = index.arena.len();
		index.clear_directory_children(&root, &std::collections::HashSet::new());

		// Nothing under the cleared branch may still resolve: a descendant left
		// behind would be found by the next add and treated as a live duplicate.
		assert!(index.get_entry(&deep).is_none());
		assert!(index.get_entry(&branch.join("inner")).is_none());
		assert!(index.find_by_name("leaf.bin").is_empty());
		assert_eq!(index.subtree_size(&root), Some(0));

		// Slots are released and reused, so re-adding a cleared path is a fresh
		// entry that costs no new allocation.
		let reused = index
			.add_entry(
				deep.clone(),
				Uuid::now_v7(),
				meta(&deep, EntryKind::File, 64),
			)
			.unwrap();
		assert!(
			reused.0.is_some(),
			"re-adding a cleared path is a fresh entry"
		);
		assert_eq!(index.subtree_size(&root), Some(64));
		assert_eq!(index.arena.len(), before);
	}

	/// R8 "Repeated subtree clear and refill".
	///
	/// A hundred clear-and-refill cycles over one branch leave the same live
	/// tree, so the allocation behind it must stay bounded by that tree and
	/// a snapshot must carry live nodes rather than historical slots. Entries
	/// outside the churn keep their identities throughout.
	#[test]
	fn repeated_clear_and_refill_keeps_allocation_bounded() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let branch = root.join("branch");
		let kept = root.join("kept.bin");
		let kept_uuid = Uuid::now_v7();
		index
			.add_entry(kept.clone(), kept_uuid, meta(&kept, EntryKind::File, 8))
			.unwrap();

		let fill = |index: &mut Arena| {
			for i in 0..50 {
				let path = branch.join(format!("file-{i}.bin"));
				index
					.add_entry(
						path.clone(),
						Uuid::now_v7(),
						meta(&path, EntryKind::File, 1),
					)
					.unwrap();
			}
		};
		fill(&mut index);
		let live = index.path_index_count();
		let allocated_after_one_fill = index.len();

		for _ in 0..100 {
			index.remove_directory_tree(&branch);
			fill(&mut index);
		}

		assert_eq!(index.path_index_count(), live, "the live tree is unchanged");
		assert_eq!(
			index.get_entry_uuid(&kept),
			Some(kept_uuid),
			"an entry outside the churn keeps its identity"
		);
		assert_eq!(index.find_by_name("file-7.bin").len(), 1);
		assert!(
			index.len() <= allocated_after_one_fill * 2,
			"allocation follows the live tree, not its history: {} slots for {} live paths",
			index.len(),
			live
		);

		let dir = tempfile::tempdir().unwrap();
		let snapshot = dir.path().join("arena.snapshot");
		index
			.save_snapshot(&snapshot, Uuid::now_v7(), &root)
			.unwrap();
		let (restored, _) = Arena::load_snapshot(&snapshot).unwrap().expect("snapshot");
		assert_eq!(restored.path_index_count(), live);
		assert!(
			restored.len() <= allocated_after_one_fill * 2,
			"the snapshot reconstructs live nodes, not every slot ever allocated: {}",
			restored.len()
		);
	}

	/// Every live node must be reachable the way the tree says: its parent
	/// lists it, its children are live and point back, and its path map entry
	/// agrees. Compaction renumbers all of these together, and this is the
	/// check that it did.
	fn assert_consistent(index: &Arena) {
		assert_eq!(index.path_index.len(), index.id_to_path.len());
		for (path, &id) in &index.path_index {
			let node = index.arena.get(id).expect("live path has a node");
			assert_eq!(index.id_to_path.get(&id), Some(path));
			if let Some(name) = path.file_name() {
				assert_eq!(name.to_string_lossy(), node.name(), "{}", path.display());
			}
			if let Some(parent) = node.parent() {
				let parent_node = index.arena.get(parent).expect("parent is live");
				assert!(parent_node.children.contains(&id));
				assert_eq!(
					index.id_to_path.get(&parent).map(PathBuf::as_path),
					path.parent()
				);
			}
			for &child in &node.children {
				let child_node = index.arena.get(child).expect("child is live");
				assert_eq!(child_node.parent(), Some(id));
			}
		}
		for id in index.entry_uuids.keys().chain(index.content_kinds.keys()) {
			assert!(index.id_to_path.contains_key(id));
		}
	}

	fn fill_files(index: &mut Arena, dir: &Path, count: usize) {
		let entries = (0..count)
			.map(|i| {
				let path = dir
					.join(format!("d{}", i % 7))
					.join(format!("file-{i}.bin"));
				let metadata = meta(&path, EntryKind::File, i as u64 + 1);
				(path, Some(Uuid::now_v7()), metadata)
			})
			.collect();
		index.add_entries_batch(entries).unwrap();
	}

	/// R4: a drive that shrinks for real leaves vacant slots behind that no
	/// refill will take. Once they outnumber the live tree the arena rebuilds
	/// itself, and nothing a caller can observe changes.
	#[test]
	fn a_shrunken_tree_compacts_once_vacancy_outgrows_it() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let total = COMPACT_MIN_VACANT * 2 + 500;
		fill_files(&mut index, &root, total);
		let keep = root.join("d3").join("file-3.bin");
		let keep_uuid = index.get_entry_uuid(&keep).unwrap();
		let before = index.len();

		for i in 0..total {
			let path = root
				.join(format!("d{}", i % 7))
				.join(format!("file-{i}.bin"));
			if path != keep {
				index.remove_entry(&path);
			}
		}

		let live = index.path_index_count();
		assert_eq!(live, 10, "/, /vol, seven buckets and the kept file");
		// Removals after the pass leave vacancies below the floor, so the
		// bound is the live tree plus that floor, not the slots ever used.
		assert!(
			index.vacant_slots() < COMPACT_MIN_VACANT && index.len() < live + COMPACT_MIN_VACANT,
			"the free list was folded away: {} slots ({} vacant) for {live} live paths (was {before})",
			index.len(),
			index.vacant_slots()
		);
		assert!(index.len() < before / 10);
		assert_eq!(index.get_entry_uuid(&keep), Some(keep_uuid));
		assert_eq!(index.subtree_size(&root), Some(4));
		assert_eq!(index.find_by_name("file-3.bin"), vec![keep.clone()]);
		assert_eq!(
			index.list_directory(&root.join("d3")),
			Some(vec![keep.clone()])
		);
		assert_consistent(&index);

		// The compacted arena keeps working as a tree: new entries land under
		// renumbered parents and roll up to them.
		let again = root.join("d0").join("late.bin");
		index
			.add_entry(
				again.clone(),
				Uuid::now_v7(),
				meta(&again, EntryKind::File, 10),
			)
			.unwrap();
		assert_eq!(index.subtree_size(&root.join("d0")), Some(10));
		assert_eq!(index.subtree_size(&root), Some(14));
		assert_consistent(&index);
	}

	/// R4: whatever the session's slot history, the restart snapshot carries
	/// the live tree and nothing else, and what it restores answers the same.
	#[test]
	fn a_snapshot_after_churn_carries_only_live_nodes() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let branch = root.join("branch");
		let summarised = root.join("Library");
		index
			.add_entry(
				summarised.clone(),
				Uuid::now_v7(),
				meta(&summarised, EntryKind::Directory, 0),
			)
			.unwrap();
		index.summarise(
			&summarised,
			Rollup {
				bytes: 900,
				files: 9,
			},
		);
		for cycle in 0..20 {
			index.remove_directory_tree(&branch);
			fill_files(&mut index, &branch, 60 + cycle);
		}
		// Leave vacant slots behind, below the compaction trigger, so the
		// writer has history to leave out.
		for i in 0..40 {
			index.remove_entry(
				&branch
					.join(format!("d{}", i % 7))
					.join(format!("file-{i}.bin")),
			);
		}
		assert!(index.vacant_slots() > 0, "the test needs an inflated arena");

		let live = index.path_index_count();
		let uuids: Vec<(PathBuf, Uuid)> = index
			.path_index
			.keys()
			.filter_map(|path| Some((path.clone(), index.get_entry_uuid(path)?)))
			.collect();
		assert!(uuids.len() > 30);
		let sizes: Vec<(PathBuf, u64, EntryKind)> = index
			.entries()
			.into_iter()
			.map(|(path, entry)| (path, entry.size, entry.kind))
			.collect();

		let dir = tempfile::tempdir().unwrap();
		let snapshot = dir.path().join("arena.snapshot");
		index
			.save_snapshot(&snapshot, Uuid::now_v7(), &root)
			.unwrap();
		let (restored, _) = Arena::load_snapshot(&snapshot).unwrap().expect("snapshot");

		assert_eq!(restored.len(), live, "one slot per live node");
		assert_eq!(restored.vacant_slots(), 0);
		for (path, size, kind) in sizes {
			let entry = restored.get_entry_ref(&path).expect("restored entry");
			assert_eq!((entry.size, entry.kind), (size, kind), "{}", path.display());
		}
		for (path, uuid) in uuids {
			assert_eq!(
				restored.get_entry_uuid(&path),
				Some(uuid),
				"{}",
				path.display()
			);
		}
		assert_eq!(restored.subtree_size(&root), index.subtree_size(&root));
		assert_eq!(
			restored.subtree_file_count(&branch),
			index.subtree_file_count(&branch)
		);
		assert!(restored.is_summarised(&summarised));
		assert_eq!(restored.subtree_size(&summarised), Some(900));
		assert_eq!(
			restored.find_by_name("file-50.bin"),
			index.find_by_name("file-50.bin")
		);
		assert_consistent(&restored);
	}

	/// Listings and search page by path (the explorer's cursor is a directory
	/// and a name, search pages by offset over sorted paths), so a cursor taken
	/// before a compaction names the same place afterwards. Slot numbers never
	/// reach a caller, which is the rule that lets compaction renumber freely.
	#[test]
	fn a_listing_cursor_taken_before_compaction_still_pages() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		fill_files(&mut index, &root, 200);
		for i in (0..200).step_by(3) {
			index.remove_entry(
				&root
					.join(format!("d{}", i % 7))
					.join(format!("file-{i}.bin")),
			);
		}

		let page_size = 25;
		let all_before = index.files_in_scope(&root, true).unwrap();
		let first_page: Vec<PathBuf> = all_before.iter().take(page_size).cloned().collect();
		let cursor = first_page.last().cloned().unwrap();
		let expected_rest: Vec<PathBuf> = all_before
			.iter()
			.filter(|path| **path > cursor)
			.cloned()
			.collect();
		let bucket = root.join("d1");
		let mut bucket_before = index.list_directory(&bucket).unwrap();
		bucket_before.sort();

		assert!(index.vacant_slots() > 0);
		index.compact().unwrap();
		assert_eq!(index.vacant_slots(), 0);
		assert_consistent(&index);

		let all_after = index.files_in_scope(&root, true).unwrap();
		assert_eq!(all_after, all_before);
		let rest_after: Vec<PathBuf> = all_after
			.iter()
			.filter(|path| **path > cursor)
			.cloned()
			.collect();
		assert_eq!(rest_after, expected_rest);
		assert_eq!(rest_after.len(), all_before.len() - page_size);

		let mut bucket_after = index.list_directory(&bucket).unwrap();
		bucket_after.sort();
		assert_eq!(bucket_after, bucket_before);
		assert_eq!(
			index.find_by_prefix("file-1").len(),
			index.find_by_prefix("file-1").len()
		);
		for path in &all_after {
			assert!(index.get_entry_ref(path).is_some(), "{}", path.display());
		}
	}

	/// A directory rename arrives as `remove_entry(from)` then `add_entry(to)`.
	/// The old children must leave with their parent: with slot reuse, a
	/// child still holding the vacated parent's slot would find an unrelated
	/// node there and roll its bytes up the wrong chain.
	#[test]
	fn removing_a_directory_takes_its_children_so_no_parent_link_dangles() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let from = root.join("old");
		let child = from.join("inner").join("leaf.bin");
		let to = root.join("new");
		let sibling = root.join("sibling");
		let sibling_file = sibling.join("other.bin");

		index
			.add_entry(
				child.clone(),
				Uuid::now_v7(),
				meta(&child, EntryKind::File, 100),
			)
			.unwrap();
		let dir_uuid = index.get_or_assign_uuid(&from);

		assert!(index.remove_entry(&from));
		index
			.add_entry(to.clone(), dir_uuid, meta(&to, EntryKind::Directory, 0))
			.unwrap();
		index
			.add_entry(
				sibling_file.clone(),
				Uuid::now_v7(),
				meta(&sibling_file, EntryKind::File, 7),
			)
			.unwrap();

		assert!(index.get_entry_ref(&child).is_none());
		assert!(index.get_entry_ref(&from.join("inner")).is_none());
		assert!(index.find_by_name("leaf.bin").is_empty());
		assert_eq!(index.get_entry_uuid(&to), Some(dir_uuid));
		assert_eq!(index.subtree_size(&to), Some(0));
		assert_eq!(index.subtree_size(&sibling), Some(7));
		assert_eq!(index.subtree_size(&root), Some(7));
		assert_consistent(&index);

		// Re-observing the old leaf path builds it fresh under its own chain.
		index
			.add_entry(
				child.clone(),
				Uuid::now_v7(),
				meta(&child, EntryKind::File, 100),
			)
			.unwrap();
		assert_eq!(index.subtree_size(&from), Some(100));
		assert_eq!(index.subtree_size(&to), Some(0));
		assert_eq!(index.subtree_size(&sibling), Some(7));
		assert_eq!(index.subtree_size(&root), Some(107));
		index.recompute_rollups();
		assert_eq!(index.subtree_size(&root), Some(107));
		assert_consistent(&index);
	}

	/// A renamed directory keeps its subtree, its identities and its rollups
	/// under the new name, as the store's `rename_tree` does.
	#[test]
	fn renaming_a_directory_carries_its_subtree() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let from = root.join("old");
		let deep = from.join("inner").join("leaf.bin");
		let shallow = from.join("top.bin");
		let to = root.join("archive").join("new");

		index
			.add_entry(
				deep.clone(),
				Uuid::now_v7(),
				meta(&deep, EntryKind::File, 100),
			)
			.unwrap();
		index
			.add_entry(
				shallow.clone(),
				Uuid::now_v7(),
				meta(&shallow, EntryKind::File, 5),
			)
			.unwrap();
		let dir_uuid = index.get_or_assign_uuid(&from);
		let leaf_uuid = index.get_entry_uuid(&deep).unwrap();
		let slots = index.len();

		let kept = index
			.rename(&from, meta(&to, EntryKind::Directory, 0), Uuid::now_v7())
			.unwrap();
		assert_eq!(kept, dir_uuid);

		assert!(index.get_entry_ref(&from).is_none());
		assert!(index.get_entry_ref(&deep).is_none());
		let moved_leaf = to.join("inner").join("leaf.bin");
		assert_eq!(index.get_entry_uuid(&moved_leaf), Some(leaf_uuid));
		assert_eq!(index.get_entry_uuid(&to), Some(dir_uuid));
		assert_eq!(index.get_entry_ref(&moved_leaf).unwrap().size, 100);
		let mut listed = index.list_directory(&to).unwrap();
		listed.sort();
		assert_eq!(listed, vec![to.join("inner"), to.join("top.bin")]);
		// Paths leave the arena as strings too, so compare spellings and not
		// just components: a trailing separator would fail every open.
		assert_eq!(
			index.find_by_name("new")[0].as_os_str(),
			to.as_os_str(),
			"the moved entry's own path is spelled exactly as given"
		);
		assert_eq!(
			index.find_by_name("leaf.bin")[0].as_os_str(),
			moved_leaf.as_os_str()
		);
		assert_eq!(index.find_by_name("leaf.bin"), vec![moved_leaf.clone()]);
		assert_eq!(index.find_by_name("new"), vec![to.clone()]);
		assert!(index.find_by_name("old").is_empty());
		assert_eq!(index.subtree_size(&to), Some(105));
		assert_eq!(index.subtree_file_count(&root.join("archive")), Some(2));
		assert_eq!(index.subtree_size(&root), Some(105));
		assert_eq!(index.len(), slots + 1, "only the new ancestor is allocated");
		assert_consistent(&index);

		index.recompute_rollups();
		assert_eq!(index.subtree_size(&root), Some(105));

		let dir = tempfile::tempdir().unwrap();
		let snapshot = dir.path().join("arena.snapshot");
		index
			.save_snapshot(&snapshot, Uuid::now_v7(), &root)
			.unwrap();
		let (restored, _) = Arena::load_snapshot(&snapshot).unwrap().expect("snapshot");
		assert_eq!(restored.get_entry_uuid(&moved_leaf), Some(leaf_uuid));
		assert_eq!(restored.subtree_size(&to), Some(105));
		assert_consistent(&restored);
	}

	/// A file rename keeps identity, adopts the new name's kind, and replaces
	/// whatever the destination held.
	#[test]
	fn renaming_a_file_rebinds_name_kind_and_destination() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let from = root.join("clip.txt");
		let to = root.join("clip.mp4");
		let uuid = Uuid::now_v7();
		index
			.add_entry(from.clone(), uuid, meta(&from, EntryKind::File, 10))
			.unwrap();
		index
			.add_entry(to.clone(), Uuid::now_v7(), meta(&to, EntryKind::File, 3))
			.unwrap();
		assert_eq!(index.subtree_size(&root), Some(13));

		let kept = index
			.rename(&from, meta(&to, EntryKind::File, 12), Uuid::now_v7())
			.unwrap();
		assert_eq!(kept, uuid);
		assert_eq!(index.get_entry_uuid(&to), Some(uuid));
		assert!(index.get_entry_ref(&from).is_none());
		assert_eq!(index.subtree_size(&root), Some(12));
		assert_eq!(index.get_content_kind(&to), ContentKind::Video);
		assert_eq!(index.find_by_name("clip.mp4"), vec![to.clone()]);
		assert_eq!(
			index.find_by_name("clip.mp4")[0].as_os_str(),
			to.as_os_str()
		);
		assert!(index.find_by_name("clip.txt").is_empty());
		assert_consistent(&index);
	}

	#[test]
	fn removal_clears_the_name_registry() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let file = root.join("only.bin");

		index
			.add_entry(
				file.clone(),
				Uuid::now_v7(),
				meta(&file, EntryKind::File, 1),
			)
			.unwrap();
		assert_eq!(index.find_by_name("only.bin").len(), 1);

		index.remove_entry(&file);
		assert!(
			index.find_by_name("only.bin").is_empty(),
			"a deleted name must not survive in the search registry, which is serialized into the snapshot"
		);
	}

	/// Search lowercases its query before hitting the registry, so a name with
	/// uppercase letters is only findable if registry keys are folded too. The
	/// arena node keeps the original casing for display.
	#[test]
	fn mixed_case_names_match_lowercase_queries() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let file = root.join("Dangerous Woman.mp3");

		index
			.add_entry(
				file.clone(),
				Uuid::now_v7(),
				meta(&file, EntryKind::File, 1),
			)
			.unwrap();

		assert_eq!(
			index.find_by_name("dangerous woman.mp3"),
			vec![file.clone()]
		);
		assert_eq!(index.find_by_prefix("danger"), vec![file.clone()]);
		assert_eq!(index.find_containing("woman"), vec![file.clone()]);

		// The reported path preserves the on-disk casing.
		assert!(index.get_entry(&file).is_some());

		index.remove_entry(&file);
		assert!(
			index.find_by_prefix("danger").is_empty(),
			"removal folds the name the same way insertion did"
		);
	}

	#[test]
	fn mutations_mark_the_index_dirty() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let before = root.join("before.bin");
		let after = root.join("after.bin");

		index
			.add_entry(
				before.clone(),
				Uuid::now_v7(),
				meta(&before, EntryKind::File, 10),
			)
			.unwrap();
		index.clear_dirty();
		assert!(!index.is_dirty());

		// A rename leaves the entry count identical, which is why count cannot
		// stand in for "something changed".
		let uuid = index.get_entry_uuid(&before).unwrap();
		index.remove_entry(&before);
		index
			.add_entry(after.clone(), uuid, meta(&after, EntryKind::File, 10))
			.unwrap();

		assert!(index.is_dirty(), "a rename has to reach the snapshot");
	}

	#[test]
	fn recompute_matches_incremental() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		for i in 0..20u64 {
			let p = root.join(format!("d{}", i % 4)).join(format!("f{i}.bin"));
			index
				.add_entry(p.clone(), Uuid::now_v7(), meta(&p, EntryKind::File, i + 1))
				.unwrap();
		}
		let incremental = index.subtree_size(&root);
		index.recompute_rollups();
		assert_eq!(index.subtree_size(&root), incremental);
		assert_eq!(index.total_file_bytes(), (1..=20).sum::<u64>());
	}

	fn stamp_of(index: &Arena, path: &Path) -> u32 {
		let id = index.path_index[path];
		index.children_stamp(id).expect("live")
	}

	fn add(index: &mut Arena, path: &Path, size: u64) {
		index
			.add_entry(
				path.to_path_buf(),
				Uuid::now_v7(),
				meta(path, EntryKind::File, size),
			)
			.unwrap();
	}

	/// A change in a sibling directory, or in another arena, leaves a
	/// directory's stamp alone, and so does a change below a direct child
	/// that does not move that child's size. The arena's generation still
	/// moves for all of them.
	#[test]
	fn changes_elsewhere_leave_a_directorys_stamp() {
		let mut index = Arena::new().unwrap();
		let mut other = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let dir = root.join("dir");
		let sibling = root.join("sibling");
		let sub = dir.join("sub");
		let deep = sub.join("deep.bin");
		add(&mut index, &dir.join("one.bin"), 10);
		add(&mut index, &deep, 5);
		add(&mut index, &sibling.join("s.bin"), 1);
		add(&mut other, &PathBuf::from("/elsewhere/x.bin"), 1);

		let stamp = stamp_of(&index, &dir);
		let generation = index.generation();

		// Every kind of change, in the sibling tree.
		add(&mut index, &sibling.join("new.bin"), 3);
		add(&mut index, &sibling.join("new.bin"), 30);
		index.rename(
			&sibling.join("new.bin"),
			meta(&sibling.join("renamed.bin"), EntryKind::File, 30),
			Uuid::now_v7(),
		);
		index.remove_entry(&sibling.join("s.bin"));
		add(&mut index, &sibling.join("nested/deeper/z.bin"), 9);
		index.remove_directory_tree(&sibling.join("nested"));
		// In another partition.
		add(&mut other, &PathBuf::from("/elsewhere/y.bin"), 4);
		other.remove_entry(Path::new("/elsewhere/x.bin"));
		// Below a direct child, without moving its size: a restat of the
		// same size, and an empty file.
		let mut touched = meta(&deep, EntryKind::File, 5);
		touched.modified = Some(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000));
		index
			.add_entry(deep.clone(), Uuid::now_v7(), touched)
			.unwrap();
		add(&mut index, &sub.join("empty.bin"), 0);

		assert_ne!(index.generation(), generation, "the generation still moves");
		assert_eq!(stamp_of(&index, &dir), stamp);
	}

	/// Each change to a direct child moves its directory's stamp: an add,
	/// a remove, a rename within, into and out of it, a restat, and a size
	/// change below a direct child directory, which is that child's size.
	#[test]
	fn a_direct_childs_change_moves_the_stamp() {
		let mut index = Arena::new().unwrap();
		let root = PathBuf::from("/vol");
		let dir = root.join("dir");
		let elsewhere = root.join("elsewhere");
		let one = dir.join("one.bin");
		add(&mut index, &one, 10);
		add(&mut index, &dir.join("sub/deep.bin"), 5);
		add(&mut index, &elsewhere.join("away.bin"), 2);

		let moved = |index: &mut Arena, what: &str, change: &dyn Fn(&mut Arena)| {
			let before = stamp_of(index, &dir);
			change(index);
			assert_ne!(stamp_of(index, &dir), before, "{what}");
		};

		moved(&mut index, "add", &|index| {
			add(index, &dir.join("two.bin"), 1)
		});
		moved(&mut index, "restat", &|index| {
			let mut later = meta(&one, EntryKind::File, 10);
			later.modified = Some(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(5));
			index.add_entry(one.clone(), Uuid::now_v7(), later).unwrap();
		});
		moved(&mut index, "resize", &|index| add(index, &one, 11));
		moved(&mut index, "rename within", &|index| {
			index.rename(
				&dir.join("two.bin"),
				meta(&dir.join("three.bin"), EntryKind::File, 1),
				Uuid::now_v7(),
			);
		});
		moved(&mut index, "rename out", &|index| {
			index.rename(
				&dir.join("three.bin"),
				meta(&elsewhere.join("three.bin"), EntryKind::File, 1),
				Uuid::now_v7(),
			);
		});
		moved(&mut index, "rename in", &|index| {
			index.rename(
				&elsewhere.join("away.bin"),
				meta(&dir.join("away.bin"), EntryKind::File, 2),
				Uuid::now_v7(),
			);
		});
		moved(&mut index, "child directory's rollup", &|index| {
			add(index, &dir.join("sub/more.bin"), 7)
		});
		moved(&mut index, "remove", &|index| {
			assert!(index.remove_entry(&dir.join("away.bin")));
		});
		moved(&mut index, "remove a child directory", &|index| {
			assert!(index.remove_directory_tree(&dir.join("sub")) > 0);
		});
	}
}

/// B4: the end-of-discard compaction of scratch holds its lock only for the
/// swap; the replaced storage is dropped by the caller, off the lock.
#[cfg(test)]
mod scratch_compaction {
	use super::*;
	use tokio::sync::RwLock as TokioRwLock;

	fn meta(path: &Path) -> EntryMetadata {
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

	fn put(index: &mut Arena, path: &Path) {
		index
			.add_entry(path.to_path_buf(), Uuid::now_v7(), meta(path))
			.unwrap();
	}

	/// An arena with one kept file and enough pruned ones that vacancy
	/// outgrows the live tree.
	fn inflated() -> (Arena, PathBuf, PathBuf) {
		let mut index = Arena::new().unwrap();
		let keep = PathBuf::from("/keep");
		let gone = PathBuf::from("/gone");
		put(&mut index, &keep.join("a.bin"));
		for i in 0..COMPACT_MIN_VACANT + 100 {
			put(&mut index, &gone.join(format!("f{i}.bin")));
		}
		(index, keep, gone)
	}

	fn prune_all(index: &mut Arena, root: &Path) -> Prune {
		let mut prune = index.begin_prune(root, Vec::new());
		while index.prune_step(&mut prune, 512) {}
		prune
	}

	/// Compaction completes and frees the space when nothing interferes,
	/// and hands the replaced storage back instead of dropping it.
	#[test]
	fn compaction_frees_space_and_retires_the_old_storage() {
		let (mut index, keep, gone) = inflated();
		let slots = index.arena.len();
		let layout = index.layout;
		let uuid = index.get_entry_uuid(&keep.join("a.bin")).unwrap();

		let mut prune = prune_all(&mut index, &gone);
		let retired = prune.take_retired().expect("the closing step compacted");

		assert_eq!(retired.len(), slots, "the old storage comes back whole");
		assert_eq!(index.arena.vacant(), 0);
		assert!(index.arena.len() < slots);
		assert_ne!(index.layout, layout, "slot-numbered orders are invalidated");
		assert_eq!(index.get_entry_uuid(&keep.join("a.bin")), Some(uuid));
		assert_eq!(index.child_count(&keep), Some(1));
		assert!(prune.take_retired().is_none());
	}

	/// A reader taking the lock around a compaction sees the arena before
	/// it or after it, never between: the swap is one step under the lock.
	#[tokio::test]
	async fn a_reader_sees_the_old_arena_or_the_new_one() {
		let (index, keep, gone) = inflated();
		let slots = index.arena.len();
		let index = Arc::new(TokioRwLock::new(index));

		let mut guard = index.write().await;
		let reader = {
			let (index, keep) = (index.clone(), keep.clone());
			tokio::spawn(async move {
				let index = index.read().await;
				(
					index.arena.len(),
					index.arena.vacant(),
					index.child_count(&keep),
					index.get_entry_uuid(&keep.join("a.bin")).is_some(),
				)
			})
		};
		tokio::task::yield_now().await;
		assert!(!reader.is_finished(), "the reader waits on the compaction");
		let mut prune = prune_all(&mut guard, &gone);
		let retired = prune.take_retired();
		drop(guard);

		let (len, vacant, children, uuid) = reader.await.unwrap();
		assert!(retired.is_some());
		assert_ne!(len, slots, "the reader sees the compacted arena");
		assert_eq!((vacant, children, uuid), (0, Some(1), true));
	}

	/// A write queued behind the compaction lands in the new arena and is
	/// kept, never applied to the retired one.
	#[tokio::test]
	async fn a_write_during_compaction_is_kept() {
		let (index, keep, gone) = inflated();
		let index = Arc::new(TokioRwLock::new(index));

		let mut guard = index.write().await;
		let writer = {
			let (index, keep) = (index.clone(), keep.clone());
			tokio::spawn(async move {
				let mut index = index.write().await;
				put(&mut index, &keep.join("late.bin"));
			})
		};
		tokio::task::yield_now().await;
		let mut prune = prune_all(&mut guard, &gone);
		let retired = prune.take_retired();
		drop(guard);
		writer.await.unwrap();

		let index = index.read().await;
		assert!(retired.is_some());
		assert_eq!(index.child_count(&keep), Some(2));
		assert_eq!(index.arena.vacant(), 0);
		let late = index
			.path_index
			.get(&keep.join("late.bin"))
			.copied()
			.unwrap();
		assert!(index.arena.get(late).is_some());
	}

	/// The replaced storage leaves the lock with the caller: the lock is
	/// free while it is still alive, which is the point of the change.
	#[tokio::test]
	async fn the_lock_is_free_while_the_old_storage_is_alive() {
		let (index, _keep, gone) = inflated();
		let index = Arc::new(TokioRwLock::new(index));
		let mut prune = index.write().await.begin_prune(&gone, Vec::new());
		loop {
			let more = index.write().await.prune_step(&mut prune, 512);
			if !more {
				break;
			}
		}
		let retired = prune.take_retired().expect("compacted");
		assert!(index.try_write().is_ok(), "the lock is not held with it");
		drop(retired);
	}

	/// Emptying a folder keeps its own entry and id, also when the arena is
	/// renumbered between pieces.
	#[test]
	fn a_prune_beneath_a_folder_keeps_the_folder() {
		for renumbered in [false, true] {
			let mut index = Arena::new().unwrap();
			let root = PathBuf::from("/drive/root");
			put(&mut index, &root.join("gone"));
			put(&mut index, &root.join("inner").join("kept"));
			let uuid = index.get_or_assign_uuid(&root);
			let mut prune = index.begin_prune_beneath(&root, vec![root.join("inner")]);
			if renumbered {
				index.compact().unwrap();
			}
			while index.prune_step(&mut prune, 1) {}
			assert_eq!(index.get_entry_uuid(&root), Some(uuid));
			assert!(!index.has_entry(&root.join("gone")));
			assert!(index.has_entry(&root.join("inner").join("kept")));
			assert_eq!(index.child_count(&root), Some(1));
		}
	}

	/// Nothing to retire when the arena is not inflated.
	#[test]
	fn a_small_prune_retires_nothing() {
		let mut index = Arena::new().unwrap();
		put(&mut index, Path::new("/a/one.bin"));
		put(&mut index, Path::new("/b/two.bin"));
		let mut prune = prune_all(&mut index, Path::new("/b"));
		assert!(prune.take_retired().is_none());
	}
}
