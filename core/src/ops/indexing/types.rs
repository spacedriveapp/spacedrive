//! Core types for efficient arena storage
//!
//! This module provides compact data structures for storing file system entries
//! with minimal memory overhead. Key optimizations:
//! - 32-bit node IDs (4 bytes vs 8 bytes for u64)
//! - Bit-packed metadata (16 bytes for state, type, size, mtime, ctime)
//! - String interning via NameRef pointers
//!
//! Memory per node: ~48 bytes vs ~200 bytes with HashMap<PathBuf, EntryMetadata>

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// Identifies a node in the arena. Uses u32 to halve memory vs u64
/// while supporting up to 4.3 billion nodes.
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EntryId(u32);

impl EntryId {
	/// Create an EntryId from a usize index
	///
	/// # Panics
	/// Panics if index >= u32::MAX - 1 (reserved for NONE sentinel)
	pub fn from_usize(index: usize) -> Self {
		assert!(
			index < u32::MAX as usize - 1,
			"EntryId overflow: index {} exceeds maximum",
			index
		);
		Self(index as u32)
	}

	/// Get the underlying index as usize
	pub fn as_usize(self) -> usize {
		self.0 as usize
	}

	/// Get the raw u32 value
	pub fn as_u32(self) -> u32 {
		self.0
	}
}

/// Optional EntryId using u32::MAX as None sentinel
/// This saves 8 bytes per optional reference vs Option<EntryId>
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaybeEntryId(u32);

impl MaybeEntryId {
	/// The sentinel value representing None
	pub const NONE: Self = Self(u32::MAX);

	/// Create a Some variant
	pub fn some(id: EntryId) -> Self {
		debug_assert!(id.0 != u32::MAX, "EntryId cannot use reserved NONE value");
		Self(id.0)
	}

	/// Convert to Option<EntryId>
	pub fn as_option(self) -> Option<EntryId> {
		if self.0 == u32::MAX {
			None
		} else {
			Some(EntryId(self.0))
		}
	}

	/// Check if this is None
	pub fn is_none(self) -> bool {
		self.0 == u32::MAX
	}

	/// Check if this is Some
	pub fn is_some(self) -> bool {
		self.0 != u32::MAX
	}
}

impl Default for MaybeEntryId {
	fn default() -> Self {
		Self::NONE
	}
}

impl From<Option<EntryId>> for MaybeEntryId {
	fn from(opt: Option<EntryId>) -> Self {
		match opt {
			Some(id) => Self::some(id),
			None => Self::NONE,
		}
	}
}

/// Node state indicating accessibility
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NodeState {
	#[default]
	Unknown = 0,
	Accessible = 1,
	Inaccessible = 2,
}

impl NodeState {
	pub fn from_u8(value: u8) -> Self {
		match value {
			0 => Self::Unknown,
			1 => Self::Accessible,
			2 => Self::Inaccessible,
			_ => Self::Unknown,
		}
	}
}

/// File type classification
#[repr(u8)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FileType {
	#[default]
	Unknown = 0,
	File = 1,
	Directory = 2,
	Symlink = 3,
}

impl FileType {
	pub fn from_u8(value: u8) -> Self {
		match value {
			0 => Self::Unknown,
			1 => Self::File,
			2 => Self::Directory,
			3 => Self::Symlink,
			_ => Self::Unknown,
		}
	}
}

/// Convert from state::EntryKind to FileType
impl From<super::state::EntryKind> for FileType {
	fn from(kind: super::state::EntryKind) -> Self {
		match kind {
			super::state::EntryKind::File => FileType::File,
			super::state::EntryKind::Directory => FileType::Directory,
			super::state::EntryKind::Symlink => FileType::Symlink,
		}
	}
}

/// Convert from FileType to state::EntryKind
impl From<FileType> for super::state::EntryKind {
	fn from(ft: FileType) -> Self {
		match ft {
			FileType::File => super::state::EntryKind::File,
			FileType::Directory => super::state::EntryKind::Directory,
			FileType::Symlink => super::state::EntryKind::Symlink,
			FileType::Unknown => super::state::EntryKind::File, // Default to file
		}
	}
}

/// Compact metadata packed into 16 bytes
///
/// Layout:
/// - Bits 62-63: state (2 bits)
/// - Bits 60-61: type (2 bits)
/// - Bit 59: hidden
/// - Bits 0-58: size (59 bits, max ~576 petabytes)
/// - mtime: seconds since epoch (32 bits)
/// - ctime: seconds since epoch (32 bits)
///
/// Hidden lives here because it is read from the entry's own stat on Windows
/// (the hidden attribute) and only from its name elsewhere, so the arena has
/// to keep what the walk saw rather than ask the filesystem again on every
/// read. Snapshots written before the bit existed carry sizes under 2^59, so
/// the bit reads as clear and the restore recomputes it where a name decides.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackedMetadata {
	/// Bits 62-63: state, 60-61: type, 59: hidden, 0-58: size
	state_type_size: u64,
	/// Modified time, as [`pack_secs`] holds it (0 = None)
	mtime: u32,
	/// Created time, as [`pack_secs`] holds it (0 = None)
	ctime: u32,
}

/// The packed value of a time before the epoch, which the unsigned field
/// cannot hold. It ranks oldest among dated entries, but it is a marker and
/// not a time, so [`unpack_secs`] reads it as no time rather than showing
/// 1970-01-01T00:00:01. No real time packs to it: see [`FIRST_DATED_SECS`].
pub const PRE_EPOCH_SECS: u32 = 1;

/// The lowest packed value a real time on or after the epoch takes. The
/// first two seconds after the epoch would pack to 0 (no time) and 1
/// ([`PRE_EPOCH_SECS`]), so every time before 1970-01-01T00:00:02 packs
/// here instead: it ranks and shows as that second, at most two seconds
/// late, and never as undated or as before the epoch.
pub const FIRST_DATED_SECS: u32 = 2;

/// A time as the packed fields hold it: whole seconds since the epoch, 0
/// for no time. A time before the epoch is [`PRE_EPOCH_SECS`], so it still
/// ranks oldest rather than reading as no time; a time in the epoch's first
/// two seconds is [`FIRST_DATED_SECS`], so it never reads as either marker;
/// one past what 32 bits hold is the last second they do.
pub fn pack_secs(time: Option<SystemTime>) -> u32 {
	match time.map(|time| time.duration_since(UNIX_EPOCH)) {
		None => 0,
		Some(Err(_)) => PRE_EPOCH_SECS,
		Some(Ok(since)) => u32::try_from(since.as_secs())
			.unwrap_or(u32::MAX)
			.max(FIRST_DATED_SECS),
	}
}

/// A time as the store's millisecond columns hold it: signed milliseconds
/// since the epoch, negative before it. 0 is the `mtime` column's "no time",
/// so a real time that would round to 0 is stored a millisecond off the
/// epoch on its own side, and [`pack_stored_millis`] reads back exactly what
/// [`pack_secs`] packs the time itself to.
pub fn stored_millis(time: SystemTime) -> i64 {
	match time.duration_since(UNIX_EPOCH) {
		Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX).max(1),
		Err(before) => -i64::try_from(before.duration().as_millis())
			.unwrap_or(i64::MAX)
			.max(1),
	}
}

/// A stored millisecond time packed as [`pack_secs`] packs the time it
/// stands for, worked on the integer so no stored value can overflow a
/// platform's `SystemTime` (Windows' ends in 30828). `None` and 0 are no
/// time; 0 is also what stores written before negatives were kept hold for
/// a time before 1970, which cannot be told apart from no time and stays
/// undated until a walk stats the file again. A negative value is
/// [`PRE_EPOCH_SECS`].
pub fn pack_stored_millis(ms: Option<i64>) -> u32 {
	match ms {
		None | Some(0) => 0,
		Some(ms) if ms < 0 => PRE_EPOCH_SECS,
		Some(ms) => u32::try_from(ms / 1_000)
			.unwrap_or(u32::MAX)
			.max(FIRST_DATED_SECS),
	}
}

/// A packed time as a time to show: `None` for no time and for the
/// pre-epoch marker, which has no real time to show.
pub fn unpack_secs(secs: u32) -> Option<SystemTime> {
	match secs {
		0 | PRE_EPOCH_SECS => None,
		secs => Some(UNIX_EPOCH + std::time::Duration::from_secs(u64::from(secs))),
	}
}

impl PackedMetadata {
	const SIZE_MASK: u64 = (1u64 << 59) - 1;
	const HIDDEN_BIT: u64 = 1u64 << 59;
	const TYPE_SHIFT: u32 = 60;
	const STATE_SHIFT: u32 = 62;

	/// Create new packed metadata
	pub fn new(state: NodeState, file_type: FileType, size: u64) -> Self {
		let size = size.min(Self::SIZE_MASK);
		let packed =
			size | ((file_type as u64) << Self::TYPE_SHIFT) | ((state as u64) << Self::STATE_SHIFT);

		Self {
			state_type_size: packed,
			mtime: 0,
			ctime: 0,
		}
	}

	/// Get the file size
	pub fn size(&self) -> u64 {
		self.state_type_size & Self::SIZE_MASK
	}

	/// Get the file type
	pub fn file_type(&self) -> FileType {
		FileType::from_u8(((self.state_type_size >> Self::TYPE_SHIFT) & 0b11) as u8)
	}

	/// Get the node state
	pub fn state(&self) -> NodeState {
		NodeState::from_u8(((self.state_type_size >> Self::STATE_SHIFT) & 0b11) as u8)
	}

	/// Record whether the walk saw the entry as hidden.
	pub fn with_hidden(mut self, hidden: bool) -> Self {
		if hidden {
			self.state_type_size |= Self::HIDDEN_BIT;
		} else {
			self.state_type_size &= !Self::HIDDEN_BIT;
		}
		self
	}

	/// Whether the walk saw the entry as hidden.
	pub fn is_hidden(&self) -> bool {
		self.state_type_size & Self::HIDDEN_BIT != 0
	}

	/// Set timestamps
	pub fn with_times(mut self, mtime: Option<SystemTime>, ctime: Option<SystemTime>) -> Self {
		self.mtime = pack_secs(mtime);
		self.ctime = pack_secs(ctime);
		self
	}

	/// Modified time in whole seconds since the epoch, for ranking; `None`
	/// when the entry has none. A time before the epoch is
	/// [`PRE_EPOCH_SECS`], so it ranks oldest. Not for display: use
	/// [`Self::mtime_as_system_time`].
	pub fn modified_secs(&self) -> Option<u32> {
		(self.mtime != 0).then_some(self.mtime)
	}

	/// Modified time to show; `None` for no time and for a time before the
	/// epoch.
	pub fn mtime_as_system_time(&self) -> Option<SystemTime> {
		unpack_secs(self.mtime)
	}

	/// Created time to show; `None` for no time and for a time before the
	/// epoch.
	pub fn ctime_as_system_time(&self) -> Option<SystemTime> {
		unpack_secs(self.ctime)
	}

	/// Get raw mtime value
	pub fn mtime_secs(&self) -> u32 {
		self.mtime
	}

	/// Get raw ctime value
	pub fn ctime_secs(&self) -> u32 {
		self.ctime
	}
}

impl Default for PackedMetadata {
	fn default() -> Self {
		Self::new(NodeState::Unknown, FileType::Unknown, 0)
	}
}

/// Reference to an interned string with parent link
///
/// Memory layout: 16 bytes total
/// - ptr: 8 bytes (pointer to string in NameCache)
/// - len: 4 bytes (string length)
/// - parent: 4 bytes (parent EntryId or NONE)
#[repr(C)]
#[derive(Serialize, Deserialize)]
pub struct NameRef {
	/// Pointer to string in NameCache (stable reference)
	/// Serialized as 0, reconstructed during snapshot load
	#[serde(skip)]
	#[serde(default)]
	ptr: *const u8,
	/// String length
	len: u32,
	/// Parent node ID (u32::MAX if root)
	parent: MaybeEntryId,
}

// SAFETY: NameRef contains a raw pointer to an interned string that lives
// as long as the NameCache. The NameCache is owned by Arena and
// never deallocates strings. This makes NameRef safe to send between threads.
unsafe impl Send for NameRef {}
unsafe impl Sync for NameRef {}

impl NameRef {
	/// Create a new NameRef from an interned string
	///
	/// # Safety
	/// The interned string must live as long as any NameRef referencing it.
	/// This is guaranteed when used with NameCache.
	pub fn new(interned: &str, parent: MaybeEntryId) -> Self {
		Self {
			ptr: interned.as_ptr(),
			len: interned.len() as u32,
			parent,
		}
	}

	/// Get the filename
	///
	/// # Safety
	/// Assumes the interned string is still valid. This is guaranteed
	/// when NameCache is not dropped before NameRef.
	pub fn name(&self) -> &str {
		unsafe {
			std::str::from_utf8_unchecked(std::slice::from_raw_parts(self.ptr, self.len as usize))
		}
	}

	/// Get the parent entry ID
	pub fn parent(&self) -> Option<EntryId> {
		self.parent.as_option()
	}
}

impl std::fmt::Debug for NameRef {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("NameRef")
			.field("name", &self.name())
			.field("parent", &self.parent.as_option())
			.finish()
	}
}

/// What a node contributes to the rollups of everything above it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rollup {
	pub bytes: u64,
	pub files: u32,
}

impl Rollup {
	/// A file's own contribution: its size, and itself.
	pub fn file(size: u64) -> Self {
		Self {
			bytes: size,
			files: 1,
		}
	}

	pub fn of(node: &FileNode) -> Self {
		Self {
			bytes: node.subtree_bytes,
			files: node.file_count,
		}
	}

	pub fn added(self) -> RollupDelta {
		RollupDelta {
			bytes: self.bytes as i64,
			files: i64::from(self.files),
		}
	}

	pub fn removed(self) -> RollupDelta {
		RollupDelta {
			bytes: -(self.bytes as i64),
			files: -i64::from(self.files),
		}
	}
}

impl std::ops::AddAssign for Rollup {
	fn add_assign(&mut self, other: Self) {
		self.bytes = self.bytes.saturating_add(other.bytes);
		self.files = self.files.saturating_add(other.files);
	}
}

/// A change to apply along an ancestor chain.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RollupDelta {
	pub bytes: i64,
	pub files: i64,
}

impl RollupDelta {
	/// What it takes to turn `before` into `after`.
	pub fn between(before: Rollup, after: Rollup) -> Self {
		Self {
			bytes: after.bytes as i64 - before.bytes as i64,
			files: i64::from(after.files) - i64::from(before.files),
		}
	}

	pub fn is_zero(&self) -> bool {
		self.bytes == 0 && self.files == 0
	}

	pub fn apply_bytes(&self, current: u64) -> u64 {
		if self.bytes >= 0 {
			current.saturating_add(self.bytes as u64)
		} else {
			current.saturating_sub(self.bytes.unsigned_abs())
		}
	}

	pub fn apply_files(&self, current: u32) -> u32 {
		let applied = i64::from(current).saturating_add(self.files);
		applied.clamp(0, i64::from(u32::MAX)) as u32
	}
}

/// Child lists at or below this length are checked for duplicates by a linear
/// scan. A scan of a few `u32`s is faster than hashing and needs no allocation,
/// and most directories are this small. Longer lists build a lookup set.
const CHILD_SET_THRESHOLD: usize = 32;

/// The child IDs of a directory: an ordered, duplicate-free list.
///
/// Order is insertion order. Uniqueness is enforced by [`ChildList::push_unique`]
/// in O(1): once the list outgrows `CHILD_SET_THRESHOLD` a `HashSet` of the same
/// IDs is kept beside it. The set is a private detail and exists only while the
/// list is long, so a node with few children pays one null pointer for it.
///
/// The list is read through `Deref<Target = [EntryId]>`. There is no `DerefMut`
/// and no way to reach the inner `SmallVec` mutably, so every mutation goes
/// through a method here that updates the list and the set together. Invariant:
/// when `seen` is `Some`, it holds exactly the IDs in `ids`.
///
/// Serializes as a plain sequence of IDs, identical to the `SmallVec` it
/// replaced, so existing snapshots load unchanged.
#[derive(Clone, Default)]
pub struct ChildList {
	ids: SmallVec<[EntryId; 0]>,
	seen: Option<Box<HashSet<EntryId>>>,
}

impl ChildList {
	pub fn new() -> Self {
		Self::default()
	}

	/// Append `id` unless it is already present. Returns whether it was added.
	pub fn push_unique(&mut self, id: EntryId) -> bool {
		match &mut self.seen {
			Some(seen) => {
				if !seen.insert(id) {
					return false;
				}
				self.ids.push(id);
			}
			None => {
				if self.ids.contains(&id) {
					return false;
				}
				self.ids.push(id);
				if self.ids.len() > CHILD_SET_THRESHOLD {
					self.seen = Some(Box::new(self.ids.iter().copied().collect()));
				}
			}
		}
		true
	}

	/// Remove `id`, keeping the order of the rest. Returns whether it was present.
	pub fn remove(&mut self, id: EntryId) -> bool {
		let Some(position) = self.ids.iter().position(|&existing| existing == id) else {
			return false;
		};
		self.ids.remove(position);
		// A list built by `From` keeps whatever duplicates it was given, so the
		// set entry goes only when no other copy remains.
		if let Some(seen) = &mut self.seen {
			if !self.ids.contains(&id) {
				seen.remove(&id);
			}
		}
		true
	}

	/// Keep only the IDs for which `keep` returns true, preserving order.
	pub fn retain(&mut self, mut keep: impl FnMut(&EntryId) -> bool) {
		self.ids.retain(|id| keep(id));
		if self.seen.is_some() {
			self.seen = (self.ids.len() > CHILD_SET_THRESHOLD)
				.then(|| Box::new(self.ids.iter().copied().collect()));
		}
	}

	/// Heap bytes held by the list and its set, from their capacities.
	pub fn heap_bytes(&self) -> usize {
		// hashbrown keeps one control byte per bucket beside the 4-byte key.
		let set_bytes = self.seen.as_ref().map_or(0, |seen| {
			std::mem::size_of::<HashSet<EntryId>>()
				+ seen.capacity() * (std::mem::size_of::<EntryId>() + 1)
		});
		self.ids.capacity() * std::mem::size_of::<EntryId>() + set_bytes
	}
}

impl std::ops::Deref for ChildList {
	type Target = [EntryId];

	fn deref(&self) -> &[EntryId] {
		&self.ids
	}
}

impl<'a> IntoIterator for &'a ChildList {
	type Item = &'a EntryId;
	type IntoIter = std::slice::Iter<'a, EntryId>;

	fn into_iter(self) -> Self::IntoIter {
		self.ids.iter()
	}
}

impl From<SmallVec<[EntryId; 0]>> for ChildList {
	/// Takes the IDs as given, in order. Nothing is deduplicated here, so a
	/// list loaded from a snapshot is exactly what was saved.
	fn from(ids: SmallVec<[EntryId; 0]>) -> Self {
		let seen =
			(ids.len() > CHILD_SET_THRESHOLD).then(|| Box::new(ids.iter().copied().collect()));
		Self { ids, seen }
	}
}

impl FromIterator<EntryId> for ChildList {
	fn from_iter<I: IntoIterator<Item = EntryId>>(iter: I) -> Self {
		Self::from(iter.into_iter().collect::<SmallVec<[EntryId; 0]>>())
	}
}

impl Serialize for ChildList {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		self.ids.serialize(serializer)
	}
}

impl<'de> Deserialize<'de> for ChildList {
	fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		SmallVec::<[EntryId; 0]>::deserialize(deserializer).map(Self::from)
	}
}

/// Single node in the file tree
///
/// Memory: 80 bytes total (72 before the duplicate-check set pointer was added)
/// - name_ref: 16 bytes
/// - children: 32 bytes (SmallVec 24 + optional duplicate-check set pointer 8)
/// - meta: 16 bytes
/// - subtree_bytes + file_count + children_stamp: 16 bytes (the stamp sits in
///   what was padding)
#[derive(Serialize, Deserialize)]
pub struct FileNode {
	/// Interned filename + parent reference
	pub name_ref: NameRef,
	/// Child node IDs (directories only), unique, in insertion order.
	/// Grows on the heap when needed; see [`ChildList`].
	pub children: ChildList,
	/// Moves whenever something a listing of this directory sorts on
	/// changes: a direct child added, removed or renamed, or a direct
	/// child's stat or byte rollup changed. A change deeper down moves it
	/// only through the byte rollup of the direct child above it. The arena
	/// sets it; it is never persisted, and a node built from a snapshot or
	/// by compaction lives under a new arena layout anyway.
	#[serde(skip, default)]
	pub children_stamp: u32,
	/// Packed metadata
	pub meta: PackedMetadata,
	/// Sum of file sizes in this subtree (a file's own size for file nodes).
	/// Maintained incrementally along the ancestor chain on add/remove, so
	/// directory sizes are answerable without a walk.
	pub subtree_bytes: u64,
	/// Number of files in this subtree (1 for a file node). Maintained the same
	/// way as `subtree_bytes`, and the second half of what a directory has to
	/// report without being walked.
	pub file_count: u32,
}

impl FileNode {
	/// Create a new file node
	pub fn new(name_ref: NameRef, meta: PackedMetadata) -> Self {
		Self {
			name_ref,
			children: ChildList::new(),
			children_stamp: 0,
			meta,
			subtree_bytes: 0,
			file_count: 0,
		}
	}

	/// An empty node for a slot whose entry has been removed.
	///
	/// Marked `Inaccessible` so anything still holding the id reads it as a node
	/// with nothing behind it rather than as an empty file. The name is a
	/// `'static` empty string, which satisfies `NameRef`'s lifetime requirement
	/// without touching the interner.
	pub fn vacant() -> Self {
		Self {
			name_ref: NameRef::new("", MaybeEntryId::NONE),
			children: ChildList::new(),
			children_stamp: 0,
			meta: PackedMetadata::new(NodeState::Inaccessible, FileType::File, 0),
			subtree_bytes: 0,
			file_count: 0,
		}
	}

	/// Get the filename
	pub fn name(&self) -> &str {
		self.name_ref.name()
	}

	/// Get the parent entry ID
	pub fn parent(&self) -> Option<EntryId> {
		self.name_ref.parent()
	}

	/// Check if this is a directory
	pub fn is_directory(&self) -> bool {
		self.meta.file_type() == FileType::Directory
	}

	/// Add a child (for directories). A child already listed is not added again.
	/// O(1) however many children there are.
	pub fn add_child(&mut self, child_id: EntryId) {
		self.children.push_unique(child_id);
	}

	/// Remove a child, keeping the order of the others. Returns whether it was listed.
	pub fn remove_child(&mut self, child_id: EntryId) -> bool {
		self.children.remove(child_id)
	}
}

impl std::fmt::Debug for FileNode {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("FileNode")
			.field("name", &self.name())
			.field("type", &self.meta.file_type())
			.field("size", &self.meta.size())
			.field("children", &self.children.len())
			.finish()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_entry_id_roundtrip() {
		let id = EntryId::from_usize(42);
		assert_eq!(id.as_usize(), 42);
		assert_eq!(id.as_u32(), 42);
	}

	#[test]
	fn test_maybe_entry_id() {
		let none = MaybeEntryId::NONE;
		assert!(none.is_none());
		assert!(!none.is_some());
		assert_eq!(none.as_option(), None);

		let some = MaybeEntryId::some(EntryId::from_usize(42));
		assert!(!some.is_none());
		assert!(some.is_some());
		assert_eq!(some.as_option(), Some(EntryId::from_usize(42)));
	}

	#[test]
	fn test_packed_metadata_size() {
		// Verify struct size is 16 bytes
		assert_eq!(std::mem::size_of::<PackedMetadata>(), 16);
	}

	#[test]
	fn test_packed_metadata_roundtrip() {
		let meta = PackedMetadata::new(NodeState::Accessible, FileType::File, 12345);

		assert_eq!(meta.state(), NodeState::Accessible);
		assert_eq!(meta.file_type(), FileType::File);
		assert_eq!(meta.size(), 12345);
	}

	#[test]
	fn test_packed_metadata_max_size() {
		// Test that large sizes are clamped
		let meta = PackedMetadata::new(NodeState::Accessible, FileType::File, u64::MAX);

		// Size should be clamped to 59-bit max
		assert_eq!(meta.size(), (1u64 << 59) - 1);
		assert_eq!(meta.file_type(), FileType::File);
		assert!(!meta.is_hidden());
	}

	#[test]
	fn test_packed_metadata_hidden_bit_leaves_the_rest_alone() {
		let meta = PackedMetadata::new(NodeState::Accessible, FileType::Directory, 12_345)
			.with_hidden(true);
		assert!(meta.is_hidden());
		assert_eq!(meta.size(), 12_345);
		assert_eq!(meta.file_type(), FileType::Directory);
		assert_eq!(meta.state(), NodeState::Accessible);
		assert!(!meta.with_hidden(false).is_hidden());
	}

	#[test]
	fn test_packed_metadata_times() {
		use std::time::Duration;

		let mtime = UNIX_EPOCH + Duration::from_secs(1700000000);
		let ctime = UNIX_EPOCH + Duration::from_secs(1600000000);

		let meta = PackedMetadata::new(NodeState::Accessible, FileType::File, 1000)
			.with_times(Some(mtime), Some(ctime));

		assert_eq!(meta.mtime_secs(), 1700000000);
		assert_eq!(meta.ctime_secs(), 1600000000);
		assert!(meta.mtime_as_system_time().is_some());
		assert!(meta.ctime_as_system_time().is_some());
	}

	/// A time before the epoch packs as the oldest real time, not as no
	/// time, yet shows as no time; no time stays no time.
	#[test]
	fn a_time_before_the_epoch_packs_as_the_oldest() {
		use std::time::Duration;

		let before = UNIX_EPOCH - Duration::from_secs(86_400 * 365);
		let meta = PackedMetadata::new(NodeState::Accessible, FileType::File, 1)
			.with_times(Some(before), Some(before));
		assert_eq!(meta.modified_secs(), Some(PRE_EPOCH_SECS));
		assert_eq!(meta.ctime_secs(), PRE_EPOCH_SECS);
		// It ranks below the oldest dated second, but no made-up 1970 time
		// is shown for it.
		assert!(meta.modified_secs() < Some(2));
		assert!(meta.mtime_as_system_time().is_none());
		assert!(meta.ctime_as_system_time().is_none());
		assert_eq!(unpack_secs(PRE_EPOCH_SECS), None);
		assert_eq!(unpack_secs(0), None);
		assert_eq!(
			unpack_secs(2),
			Some(UNIX_EPOCH + Duration::from_secs(2)),
			"the first second after the marker is a real time"
		);

		let none =
			PackedMetadata::new(NodeState::Accessible, FileType::File, 1).with_times(None, None);
		assert_eq!(none.modified_secs(), None);
		assert!(none.mtime_as_system_time().is_none());

		// Past 2106, which every platform's `SystemTime` holds; Windows'
		// ends in 30828, so a larger probe overflows building it.
		let past = UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX) + 1);
		assert_eq!(pack_secs(Some(past)), u32::MAX);
	}

	#[test]
	fn test_name_ref_size() {
		// Verify NameRef is 16 bytes
		assert_eq!(std::mem::size_of::<NameRef>(), 16);
	}

	#[test]
	fn test_file_type_conversion() {
		use crate::ops::indexing::state::EntryKind;

		assert_eq!(FileType::from(EntryKind::File), FileType::File);
		assert_eq!(FileType::from(EntryKind::Directory), FileType::Directory);
		assert_eq!(FileType::from(EntryKind::Symlink), FileType::Symlink);

		assert_eq!(EntryKind::from(FileType::File), EntryKind::File);
		assert_eq!(EntryKind::from(FileType::Directory), EntryKind::Directory);
		assert_eq!(EntryKind::from(FileType::Symlink), EntryKind::Symlink);
	}

	fn directory_node() -> FileNode {
		FileNode::new(
			NameRef::new("dir", MaybeEntryId::NONE),
			PackedMetadata::new(NodeState::Accessible, FileType::Directory, 0),
		)
	}

	fn ids(range: std::ops::Range<usize>) -> Vec<EntryId> {
		range.map(EntryId::from_usize).collect()
	}

	/// Panics unless the set, when present, holds exactly the list's IDs.
	fn assert_set_matches_list(children: &ChildList) {
		match &children.seen {
			Some(seen) => {
				assert!(children.len() > CHILD_SET_THRESHOLD);
				assert_eq!(seen.len(), children.len());
				assert!(children.iter().all(|id| seen.contains(id)));
			}
			None => assert!(children.len() <= CHILD_SET_THRESHOLD),
		}
	}

	#[test]
	fn add_child_dedupes_and_keeps_order_below_the_set_threshold() {
		let mut node = directory_node();
		for n in [5, 3, 9, 3, 5, 1, 9] {
			node.add_child(EntryId::from_usize(n));
		}
		let expected: Vec<_> = [5, 3, 9, 1].into_iter().map(EntryId::from_usize).collect();
		assert_eq!(&node.children[..], &expected[..]);
		assert!(node.children.seen.is_none());
	}

	#[test]
	fn add_child_dedupes_and_keeps_order_above_the_set_threshold() {
		let mut node = directory_node();
		// Insert descending so insertion order differs from id order.
		let mut expected = ids(0..500);
		expected.reverse();
		for &id in &expected {
			node.add_child(id);
		}
		assert!(node.children.seen.is_some());

		// Every id again, across the threshold boundary, in a different order.
		for &id in expected.iter().rev() {
			node.add_child(id);
		}
		assert_eq!(&node.children[..], &expected[..]);
		assert_set_matches_list(&node.children);

		// A new id still goes in, at the end.
		node.add_child(EntryId::from_usize(10_000));
		assert_eq!(node.children.len(), 501);
		assert_eq!(node.children.last(), Some(&EntryId::from_usize(10_000)));
	}

	#[test]
	fn add_child_dedupes_exactly_at_the_threshold_boundary() {
		let mut node = directory_node();
		for n in 0..=CHILD_SET_THRESHOLD + 1 {
			node.add_child(EntryId::from_usize(n));
			node.add_child(EntryId::from_usize(n));
			assert_eq!(node.children.len(), n + 1);
			assert_set_matches_list(&node.children);
		}
	}

	#[test]
	fn many_children_with_repeats_stay_unique() {
		// With a linear scan this is minutes of work; with the set it is instant.
		let mut node = directory_node();
		for n in 0..200_000 {
			node.add_child(EntryId::from_usize(n));
			node.add_child(EntryId::from_usize(n / 2));
		}
		assert_eq!(node.children.len(), 200_000);
		assert_eq!(&node.children[..], &ids(0..200_000)[..]);
	}

	#[test]
	fn remove_child_keeps_order_and_lets_the_child_be_added_again() {
		let mut node = directory_node();
		for id in ids(0..100) {
			node.add_child(id);
		}
		assert!(node.remove_child(EntryId::from_usize(40)));
		assert!(!node.remove_child(EntryId::from_usize(40)));
		assert!(!node.remove_child(EntryId::from_usize(1_000)));
		assert_eq!(node.children.len(), 99);
		assert!(!node.children.contains(&EntryId::from_usize(40)));
		assert_set_matches_list(&node.children);

		node.add_child(EntryId::from_usize(40));
		node.add_child(EntryId::from_usize(40));
		assert_eq!(node.children.len(), 100);
		assert_eq!(node.children.last(), Some(&EntryId::from_usize(40)));
		assert_set_matches_list(&node.children);
	}

	#[test]
	fn retain_keeps_set_and_list_in_agreement() {
		let mut node = directory_node();
		for id in ids(0..200) {
			node.add_child(id);
		}
		node.children.retain(|id| id.as_usize() % 2 == 0);
		assert_eq!(
			&node.children[..],
			&(0..200)
				.step_by(2)
				.map(EntryId::from_usize)
				.collect::<Vec<_>>()[..]
		);
		assert_set_matches_list(&node.children);
		// A retained-away id can come back; a retained one cannot double up.
		node.add_child(EntryId::from_usize(1));
		node.add_child(EntryId::from_usize(2));
		assert_eq!(node.children.len(), 101);
		assert_set_matches_list(&node.children);

		// Shrinking below the threshold drops the set.
		node.children.retain(|id| id.as_usize() < 10);
		assert!(node.children.seen.is_none());
		node.add_child(EntryId::from_usize(1));
		assert_eq!(
			node.children.iter().filter(|id| id.as_usize() == 1).count(),
			1
		);
	}

	#[test]
	fn children_serialize_as_a_plain_sequence_and_round_trip_with_the_set() {
		let mut node = directory_node();
		for id in ids(0..100) {
			node.add_child(id);
		}
		let json = serde_json::to_string(&node.children).unwrap();
		let plain: Vec<EntryId> = serde_json::from_str(&json).unwrap();
		assert_eq!(&plain[..], &node.children[..]);

		let restored: ChildList = serde_json::from_str(&json).unwrap();
		assert_eq!(&restored[..], &node.children[..]);
		assert_set_matches_list(&restored);

		// The restored list still dedupes.
		let mut restored = restored;
		restored.push_unique(EntryId::from_usize(7));
		assert_eq!(restored.len(), 100);
	}

	#[test]
	fn clone_keeps_set_and_list_in_agreement() {
		let mut original = directory_node();
		for id in ids(0..100) {
			original.add_child(id);
		}
		let mut copy = original.children.clone();
		copy.push_unique(EntryId::from_usize(3));
		copy.push_unique(EntryId::from_usize(100));
		assert_eq!(copy.len(), 101);
		assert_eq!(original.children.len(), 100);
		assert_set_matches_list(&copy);
		assert_set_matches_list(&original.children);
	}

	#[test]
	fn a_node_without_many_children_pays_only_the_set_pointer() {
		// One pointer more than the bare `SmallVec` it wraps, and that pointer is
		// all a node pays for the set until its directory grows large.
		let list = std::mem::size_of::<SmallVec<[EntryId; 0]>>();
		assert_eq!(std::mem::size_of::<ChildList>(), list + 8);
		assert_eq!(std::mem::size_of::<FileNode>(), 80);
		assert_eq!(directory_node().children.heap_bytes(), 0);
	}
}
