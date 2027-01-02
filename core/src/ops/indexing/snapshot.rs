//! Snapshot persistence for arenas
//!
//! Saves each drive's arena to disk for fast restoration between sessions.
//! Instead of re-indexing millions of files every time (10+ minutes), indexes
//! load from snapshots in 1-2 seconds.
//!
//! ## Format
//!
//! Snapshots use zero-copy binary serialization (postcard) with zstd compression:
//! - **Serialization**: postcard (no schema needed, just derives)
//! - **Compression**: zstd level 6 with multithreading
//! - **Typical size**: ~50-100MB for 1M+ files (70-80% compression)
//!
//! ## Atomic Writes
//!
//! Files are written to `.tmp` first, then atomically renamed to prevent corruption.

use super::{Arena, EntryId, NameCache, NameRegistry};
use crate::domain::ContentKind;
use crate::ops::indexing::state::IndexerStats;
use crate::volume::spelling::index_spelling;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
	collections::HashMap,
	fs::{self, File},
	io::{BufReader, BufWriter},
	path::{Path, PathBuf},
	sync::Arc,
	thread::available_parallelism,
	time::Instant,
};
use uuid::Uuid;

/// Current snapshot format version. Version 4 writes only live nodes, densely
/// renumbered, so the artifact follows the live tree rather than every slot
/// the session allocated. Version 3 carries summarised directories, whose
/// rollups cannot be rebuilt from a tree they have no children in. Version 2
/// keys snapshots by source id, carries a real root path, and holds one
/// source's partition rather than a dump of a shared global index.
const SNAPSHOT_VERSION: u32 = 4;

/// Metadata read back alongside a restored index, used for staleness checks
/// and for reattaching the snapshot to its source.
#[derive(Debug, Clone)]
pub struct SnapshotMeta {
	pub source_id: Uuid,
	pub root_path: PathBuf,
	pub created_at_secs: u64,
}

/// Serializable snapshot of an arena
#[derive(Serialize, Deserialize)]
pub struct IndexSnapshot {
	/// Format version for compatibility checking
	pub version: u32,
	/// The source this partition belongs to
	pub source_id: Uuid,
	/// Root path that was indexed
	pub root_path: PathBuf,
	/// When the snapshot was created
	pub created_at_secs: u64,
	/// Path to node ID mappings
	pub path_index: HashMap<PathBuf, EntryId>,
	/// File UUIDs (keyed by EntryId for memory efficiency)
	pub entry_uuids: HashMap<EntryId, Uuid>,
	/// Content kind cache (keyed by EntryId for memory efficiency)
	pub content_kinds: HashMap<EntryId, ContentKind>,
	/// Indexer statistics
	pub stats: IndexerStats,
	/// Written empty. Earlier builds wrote every name the session had
	/// interned, those of entries since removed among them; the loader takes
	/// each name from its node.
	pub name_cache_strings: Vec<String>,
	/// Name registry (name → entry ID mappings)
	pub name_registry_map: Vec<(String, Vec<EntryId>)>,
	/// Live arena nodes in slot order; a node's position is its slot, and
	/// every id in this file names a position here.
	pub arena_entries: Vec<SerializableFileNode>,
	/// Directories counted but not kept, and the totals standing in for them.
	/// Every other rollup is recomputed from the tree on load; these have no
	/// tree beneath them to recompute from.
	pub stubs: Vec<(EntryId, u64, u32)>,
}

/// Serializable version of FileNode without raw pointers
#[derive(Serialize, Deserialize)]
struct SerializableFileNode {
	/// Name string (instead of pointer)
	name: String,
	/// Parent ID
	parent: super::types::MaybeEntryId,
	/// Children
	children: smallvec::SmallVec<[EntryId; 0]>,
	/// Metadata
	meta: super::types::PackedMetadata,
}

/// Writes an [`IndexSnapshot`] straight from the live arena.
///
/// Building the owned snapshot first copied every path, name and node, about
/// 700 MB at 2M files, on every save. The allocator kept that high water, so
/// the daemon's RSS stepped up with each periodic save. The bytes are the
/// same as serializing an `IndexSnapshot`: the fields go out in its order,
/// and postcard writes no field names.
struct SnapshotWriter<'a, P, U, K, R, N, S> {
	source_id: Uuid,
	root_path: &'a Path,
	path_index: Counted<P>,
	entry_uuids: Counted<U>,
	content_kinds: Counted<K>,
	stats: &'a IndexerStats,
	registry: Counted<R>,
	arena: Counted<N>,
	stubs: Counted<S>,
}

impl<P, U, K, R, N, S> Serialize for SnapshotWriter<'_, P, U, K, R, N, S>
where
	for<'b> AsMap<'b, P>: Serialize,
	for<'b> AsMap<'b, U>: Serialize,
	for<'b> AsMap<'b, K>: Serialize,
	Counted<R>: Serialize,
	Counted<N>: Serialize,
	Counted<S>: Serialize,
{
	fn serialize<Ser: serde::Serializer>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error> {
		use serde::ser::SerializeStruct;
		let created_at_secs = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|elapsed| elapsed.as_secs())
			.unwrap_or_default();
		let mut out = serializer.serialize_struct("IndexSnapshot", 12)?;
		out.serialize_field("version", &SNAPSHOT_VERSION)?;
		out.serialize_field("source_id", &self.source_id)?;
		out.serialize_field("root_path", self.root_path)?;
		out.serialize_field("created_at_secs", &created_at_secs)?;
		out.serialize_field("path_index", &AsMap(&self.path_index))?;
		out.serialize_field("entry_uuids", &AsMap(&self.entry_uuids))?;
		out.serialize_field("content_kinds", &AsMap(&self.content_kinds))?;
		out.serialize_field("stats", self.stats)?;
		out.serialize_field("name_cache_strings", &[(); 0][..])?;
		out.serialize_field("name_registry_map", &self.registry)?;
		out.serialize_field("arena_entries", &self.arena)?;
		out.serialize_field("stubs", &self.stubs)?;
		out.end()
	}
}

/// A [`SerializableFileNode`] borrowed from the arena.
struct NodeWriter<'a, C> {
	name: &'a str,
	parent: super::types::MaybeEntryId,
	children: Counted<C>,
	meta: &'a super::types::PackedMetadata,
}

impl<C, CI> Serialize for NodeWriter<'_, C>
where
	C: Fn() -> CI,
	CI: Iterator<Item = EntryId>,
{
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeStruct;
		let mut out = serializer.serialize_struct("SerializableFileNode", 4)?;
		out.serialize_field("name", self.name)?;
		out.serialize_field("parent", &self.parent)?;
		out.serialize_field("children", &self.children)?;
		out.serialize_field("meta", self.meta)?;
		out.end()
	}
}

/// A sequence written from an iterator it can replay. postcard writes a
/// length before the items, and a filtered iterator cannot say its length
/// until it has been walked once.
struct Counted<F> {
	len: usize,
	items: F,
}

impl<F: Fn() -> I, I: Iterator> Counted<F> {
	fn new(items: F) -> Self {
		Self {
			len: items().count(),
			items,
		}
	}
}

impl<F: Fn() -> I, I: Iterator<Item: Serialize>> Serialize for Counted<F> {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeSeq;
		let mut out = serializer.serialize_seq(Some(self.len))?;
		for item in (self.items)() {
			out.serialize_element(&item)?;
		}
		out.end()
	}
}

/// Pairs from a [`Counted`] written as the map an `IndexSnapshot` holds.
struct AsMap<'a, F>(&'a Counted<F>);

impl<F, I, K, V> Serialize for AsMap<'_, F>
where
	F: Fn() -> I,
	I: Iterator<Item = (K, V)>,
	K: Serialize,
	V: Serialize,
{
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeMap;
		let mut out = serializer.serialize_map(Some(self.0.len))?;
		for (key, value) in (self.0.items)() {
			out.serialize_entry(&key, &value)?;
		}
		out.end()
	}
}

/// A writer that keeps the first error it hit, for callers above it that
/// replace the error with their own.
struct Recording<W> {
	inner: W,
	error: Option<std::io::Error>,
}

impl<W: std::io::Write> std::io::Write for Recording<W> {
	fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
		self.inner.write(buf).inspect_err(|error| self.keep(error))
	}

	fn flush(&mut self) -> std::io::Result<()> {
		self.inner.flush().inspect_err(|error| self.keep(error))
	}
}

impl<W> Recording<W> {
	fn keep(&mut self, error: &std::io::Error) {
		if self.error.is_none() {
			self.error = Some(std::io::Error::new(error.kind(), error.to_string()));
		}
	}
}

pub(super) fn save_snapshot_impl(
	index: &super::Arena,
	snapshot_path: &Path,
	source_id: Uuid,
	root_path: &Path,
) -> Result<()> {
	let start = Instant::now();

	// Create snapshot directory if needed
	if let Some(parent) = snapshot_path.parent() {
		fs::create_dir_all(parent).context("Failed to create snapshot directory")?;
	}

	let (arena, _, registry, path_index, entry_uuids, content_kinds, stats, stubs) =
		index.snapshot_data();

	// Every id is written through the live projection, so the file is the
	// compact arena whether or not the session's arena was.
	let projection = index.snapshot_projection();
	let renumber = |id: EntryId| projection.get(id.as_usize()).copied().flatten();
	let snapshot = SnapshotWriter {
		source_id,
		root_path,
		path_index: Counted::new(|| {
			path_index
				.iter()
				.filter_map(|(path, &id)| renumber(id).map(|new| (path, new)))
		}),
		entry_uuids: Counted::new(|| {
			entry_uuids
				.iter()
				.filter_map(|(&id, uuid)| renumber(id).map(|new| (new, uuid)))
		}),
		content_kinds: Counted::new(|| {
			content_kinds
				.iter()
				.filter_map(|(&id, kind)| renumber(id).map(|new| (new, kind)))
		}),
		stats,
		registry: Counted::new(|| {
			registry.iter().filter_map(|(name, ids)| {
				let ids = Counted::new(move || ids.iter().copied().filter_map(renumber));
				(ids.len > 0).then_some((name, ids))
			})
		}),
		arena: Counted::new(|| {
			arena.iter().map(|(_, node)| NodeWriter {
				name: node.name(),
				parent: node.parent().and_then(renumber).into(),
				children: Counted::new(move || node.children.iter().copied().filter_map(renumber)),
				meta: &node.meta,
			})
		}),
		stubs: Counted::new(|| {
			stubs.iter().filter_map(|(&id, rollup)| {
				renumber(id).map(|new| (new, rollup.bytes, rollup.files))
			})
		}),
	};

	// Write to a uniquely named temporary file first. The name must be unique
	// per writer: concurrent saves sharing one tmp path interleave their
	// writes, and the atomic rename then publishes a corrupt snapshot.
	let tmp_path = snapshot_path.with_extension(format!("tmp.{}", Uuid::now_v7().simple()));
	let written = (|| -> Result<()> {
		let file = File::create(&tmp_path).context("Failed to create temporary snapshot file")?;

		// Create zstd encoder with multithreading
		let mut encoder = zstd::Encoder::new(file, 6).context("Failed to create zstd encoder")?;
		encoder
			.multithread(available_parallelism().map(|x| x.get() as u32).unwrap_or(4))
			.context("Failed to enable zstd multithreading")?;

		{
			let mut writer = BufWriter::new(Recording {
				inner: &mut encoder,
				error: None,
			});
			// postcard reports any write failure as a full buffer, so the
			// write error itself, a full disk among them, comes from the
			// writer underneath.
			if let Err(error) = postcard::to_io(&snapshot, &mut writer) {
				return Err(match writer.get_mut().error.take() {
					Some(io) => anyhow::Error::new(io).context("Failed to write snapshot"),
					None => anyhow::Error::new(error).context("Failed to serialize snapshot"),
				});
			}
			use std::io::Write;
			writer.flush().context("Failed to flush snapshot")?;
		}

		// The rename below only orders metadata; without syncing the data a
		// reboot can persist the rename while the file's blocks are still in
		// the page cache, leaving a truncated snapshot at the final name.
		let file = encoder.finish().context("Failed to finish zstd stream")?;
		file.sync_all().context("Failed to sync snapshot data")?;
		Ok(())
	})();
	// A half-written temporary file is worth nothing, and on a full disk it
	// holds the space the next write needs.
	if let Err(error) = written {
		let _ = fs::remove_file(&tmp_path);
		return Err(error);
	}

	// Atomically rename temporary file
	fs::rename(&tmp_path, snapshot_path).context("Failed to rename snapshot file")?;

	// Sync the directory so the rename itself survives a crash.
	if let Some(parent) = snapshot_path.parent() {
		if let Ok(dir) = File::open(parent) {
			let _ = dir.sync_all();
		}
	}

	let file_size = fs::metadata(snapshot_path)
		.context("Failed to read snapshot file size")?
		.len();

	tracing::info!(
		"Saved snapshot: {} entries, {} MB, took {:?}",
		arena.live(),
		file_size / 1024 / 1024,
		start.elapsed()
	);

	Ok(())
}

/// Write an empty artifact in the current layout stamped with `version`, so
/// a test can stand in for the file a previous build left behind.
#[cfg(test)]
pub(super) fn write_artifact_with_version(
	snapshot_path: &Path,
	version: u32,
	source_id: Uuid,
	root_path: &Path,
) {
	let stale = IndexSnapshot {
		version,
		source_id,
		root_path: root_path.to_path_buf(),
		created_at_secs: 0,
		path_index: HashMap::new(),
		entry_uuids: HashMap::new(),
		content_kinds: HashMap::new(),
		stats: IndexerStats::default(),
		name_cache_strings: Vec::new(),
		name_registry_map: Vec::new(),
		arena_entries: Vec::new(),
		stubs: Vec::new(),
	};
	let bytes = postcard::to_allocvec(&stale).expect("encode");
	let compressed = zstd::encode_all(bytes.as_slice(), 6).expect("compress");
	fs::write(snapshot_path, compressed).expect("write artifact");
}

/// Move an artifact that will not load to `<name>.corrupt-<unix seconds>`
/// beside it.
///
/// The file is evidence of what went wrong and the only copy of it, so it is
/// kept rather than deleted; moving it clears the slot so the next save lands
/// clean and no launch parses it again. One copy is enough evidence: when a
/// quarantined sibling already exists the slot is deleted instead, since a
/// recurring failure (two builds alternating snapshot versions, saves that
/// keep landing torn) would otherwise retain a full artifact per launch. The
/// oldest copy stays, as the mismatched-root path does. A rename that fails
/// leaves the file where it is, which costs a parse per launch and loses
/// nothing.
fn quarantine(snapshot_path: &Path, reason: &str) {
	let name = snapshot_path
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default();
	let prefix = format!("{name}.corrupt-");
	let already_retained = snapshot_path
		.parent()
		.and_then(|dir| fs::read_dir(dir).ok())
		.into_iter()
		.flatten()
		.flatten()
		.any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
	if already_retained {
		tracing::warn!(
			snapshot = %snapshot_path.display(),
			"snapshot {reason}; an earlier copy is already retained, removing this one"
		);
		let _ = fs::remove_file(snapshot_path);
		return;
	}

	let stamp = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_secs())
		.unwrap_or(0);
	let aside = snapshot_path.with_file_name(format!("{prefix}{stamp}"));
	match fs::rename(snapshot_path, &aside) {
		Ok(()) => tracing::warn!(
			snapshot = %snapshot_path.display(),
			retained = %aside.display(),
			"snapshot {reason}; moved aside for diagnosis"
		),
		Err(err) => tracing::warn!(
			snapshot = %snapshot_path.display(),
			%err,
			"snapshot {reason}; could not move it aside"
		),
	}
}

/// Internal implementation for loading snapshots (called from index.rs)
pub(super) fn load_snapshot_impl(
	snapshot_path: &Path,
) -> Result<Option<(super::Arena, SnapshotMeta)>> {
	if !snapshot_path.exists() {
		return Ok(None);
	}

	let start = Instant::now();

	// Open and decompress into memory.
	//
	// `postcard::from_io` needs its scratch buffer to hold whatever element it
	// is currently decoding, and this read used a fixed 4 KiB. That is enough
	// for a handful of entries and not for a real index, so every snapshot past
	// a few hundred entries failed to deserialize, was deleted as unreadable,
	// and left the source with nothing to restore. The next browse then wrote
	// its own handful of entries in its place.
	//
	// Reading the whole stream first removes the size limit entirely. The cost
	// is the decompressed snapshot held once, which is the same order as the
	// arena it is about to become.
	let file = File::open(snapshot_path).context("Failed to open snapshot file")?;
	let compressed_len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
	let decoder = zstd::Decoder::new(file).context("Failed to create zstd decoder")?;

	// Bound the decode. A snapshot's postcard payload sits within a couple
	// orders of magnitude of its compressed file (measured ratios run 3-5x);
	// a stream promising more is corrupt or hostile, and reading it to the
	// end would grow this buffer until the allocator gives out. Peer-fetched
	// artifacts pass through this same load before publication.
	let bound = compressed_len
		.saturating_mul(128)
		.max(64 * 1024 * 1024)
		.saturating_add(1);
	let mut reader = BufReader::new(decoder).take(bound);
	let mut bytes = Vec::new();
	use std::io::Read;
	if let Err(err) = reader.read_to_end(&mut bytes) {
		quarantine(snapshot_path, &format!("unreadable: {err}"));
		return Ok(None);
	}
	if bytes.len() as u64 >= bound {
		quarantine(
			snapshot_path,
			&format!(
				"decodes past {} bytes from a {compressed_len} byte file",
				bound - 1
			),
		);
		return Ok(None);
	}

	// A snapshot from an older format version fails either here (layout
	// changed) or at the version check below; both cases move the file aside
	// so the source reindexes cleanly instead of retrying a dead artifact on
	// every launch.
	let snapshot: IndexSnapshot = match postcard::from_bytes(&bytes) {
		Ok(snapshot) => snapshot,
		Err(err) => {
			quarantine(snapshot_path, &format!("undecodable: {err}"));
			return Ok(None);
		}
	};

	if snapshot.version != SNAPSHOT_VERSION {
		quarantine(
			snapshot_path,
			&format!(
				"version mismatch: expected {SNAPSHOT_VERSION}, got {}",
				snapshot.version
			),
		);
		return Ok(None);
	}

	let (index, meta) = rebuild(snapshot)?;
	tracing::info!(
		"Loaded snapshot: {} entries, took {:?}",
		index.snapshot_data().0.live(),
		start.elapsed()
	);

	Ok(Some((index, meta)))
}

/// The arena a decoded snapshot holds.
fn rebuild(snapshot: IndexSnapshot) -> Result<(super::Arena, SnapshotMeta)> {
	let meta = SnapshotMeta {
		source_id: snapshot.source_id,
		root_path: snapshot.root_path.clone(),
		created_at_secs: snapshot.created_at_secs,
	};

	// Reconstruct index
	let cache = Arc::new(NameCache::new());

	// Rebuild name cache
	for name in &snapshot.name_cache_strings {
		cache.intern(name);
	}

	// Rebuild name registry. Keys are folded on insert so snapshots written
	// before registry keys were lowercased come back searchable.
	let mut registry = NameRegistry::new();
	for (name, ids) in &snapshot.name_registry_map {
		let interned = cache.intern(&name.to_lowercase());
		for &id in ids {
			registry.insert(interned, id);
		}
	}

	// Rebuild arena (convert SerializableFileNode back to FileNode). Nodes
	// were written densely in slot order, so each lands on its own position.
	let mut arena = super::NodeArena::with_capacity(snapshot.arena_entries.len())?;
	for (expected_idx, serializable_node) in snapshot.arena_entries.into_iter().enumerate() {
		// Intern the name and create NameRef
		let interned_name = cache.intern(&serializable_node.name);
		let name_ref = super::types::NameRef::new(interned_name, serializable_node.parent);

		// Reconstruct FileNode
		let mut file_node = super::types::FileNode::new(name_ref, serializable_node.meta);
		file_node.children = serializable_node.children.into();

		let actual_idx = arena.insert(file_node)?;
		if actual_idx.as_usize() != expected_idx {
			anyhow::bail!(
				"Arena index mismatch: expected {}, got {}",
				expected_idx,
				actual_idx.as_usize()
			);
		}
	}

	// Reconstruct index using constructor
	let index = super::Arena::from_snapshot_parts(
		arena,
		cache,
		registry,
		snapshot.path_index,
		snapshot.entry_uuids,
		snapshot.content_kinds,
		snapshot.stats,
		snapshot
			.stubs
			.into_iter()
			.map(|(id, bytes, files)| (id, super::types::Rollup { bytes, files }))
			.collect(),
	);

	Ok((index, meta))
}

/// Reads the front of a snapshot an element at a time, for a question about
/// its paths that should not cost an arena.
struct Elements<R> {
	reader: R,
	buffer: Vec<u8>,
	at: usize,
	ended: bool,
}

/// Longest single element read, far past any path.
const MAX_ELEMENT: usize = 16 * 1024 * 1024;

impl<R: std::io::Read> Elements<R> {
	fn next<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
		loop {
			match postcard::take_from_bytes(&self.buffer[self.at..]) {
				Ok((value, rest)) => {
					self.at = self.buffer.len() - rest.len();
					return Ok(value);
				}
				Err(postcard::Error::DeserializeUnexpectedEnd) if !self.ended => self.fill()?,
				Err(error) => return Err(error).context("Failed to read snapshot"),
			}
		}
	}

	fn fill(&mut self) -> Result<()> {
		use std::io::Read;
		self.buffer.drain(..self.at);
		self.at = 0;
		anyhow::ensure!(
			self.buffer.len() <= MAX_ELEMENT,
			"a snapshot element is too long"
		);
		let read = (&mut self.reader)
			.take(256 * 1024)
			.read_to_end(&mut self.buffer)?;
		self.ended = read == 0;
		Ok(())
	}
}

/// The part of a drive a filtered copy is for: everything at and under one
/// folder, and the folders that lead to it.
struct Scope(PathBuf);

impl Scope {
	fn new(source: &Path) -> Self {
		Self(index_spelling(source).into_owned())
	}

	/// Whether `path` is neither in the folder nor on the way to it.
	fn outside(&self, path: &Path) -> bool {
		let path = index_spelling(path);
		!path.starts_with(&self.0) && !self.0.starts_with(&path)
	}

	/// Whether `path` is only on the way to the folder.
	fn leads_to(&self, path: &Path) -> bool {
		let path = index_spelling(path);
		path != self.0 && self.0.starts_with(&path)
	}
}

/// Whether the copy of `snapshot` that covers `source` differs from the file:
/// the drive it maps is more than the source, or it holds a path `closed`
/// picks or names that no entry has. `closed` is made from the drive's root.
pub(crate) fn needs_filter<C: Fn(&Path) -> bool>(
	snapshot: &File,
	source: &Path,
	closed: impl FnOnce(&Path) -> C,
) -> Result<bool> {
	let mut elements = Elements {
		reader: zstd::Decoder::new(snapshot).context("Failed to create zstd decoder")?,
		buffer: Vec::new(),
		at: 0,
		ended: false,
	};
	// The fields of an `IndexSnapshot`, in order. postcard writes a map as
	// its length and then each key beside its value.
	let version: u32 = elements.next()?;
	anyhow::ensure!(
		version == SNAPSHOT_VERSION,
		"snapshot version {version} is not {SNAPSHOT_VERSION}"
	);
	elements.next::<Uuid>()?;
	let root = elements.next::<PathBuf>()?;
	let closed = closed(&root);
	let scope = Scope::new(source);
	// The totals, and what is kept of the folders above the source, are the
	// drive's, whatever paths the file holds.
	if scope.leads_to(&root) {
		return Ok(true);
	}
	elements.next::<u64>()?;
	for _ in 0..elements.next::<usize>()? {
		let (path, _) = elements.next::<(PathBuf, EntryId)>()?;
		if scope.outside(&path) || closed(&path) {
			return Ok(true);
		}
	}
	for _ in 0..elements.next::<usize>()? {
		elements.next::<(EntryId, Uuid)>()?;
	}
	for _ in 0..elements.next::<usize>()? {
		elements.next::<(EntryId, ContentKind)>()?;
	}
	elements.next::<IndexerStats>()?;
	Ok(elements.next::<usize>()? > 0)
}

/// Write to `target` the part of `snapshot` that covers `source`, without the
/// entries `closed` picks. Nothing else is in the file: no other name, and no
/// total that counts anything else. A folder above `source` is a name alone.
/// A folder `closed` picks is kept, alone, when it leads to an entry that
/// stays.
pub(crate) fn write_filtered<C: Fn(&Path) -> bool>(
	snapshot: &File,
	target: &Path,
	source: &Path,
	closed: impl FnOnce(&Path) -> C,
) -> Result<()> {
	let bytes = zstd::decode_all(snapshot).context("Failed to read snapshot")?;
	let snapshot = postcard::from_bytes(&bytes).context("Failed to decode snapshot")?;
	drop(bytes);
	let (index, meta) = rebuild(snapshot)?;
	let scope = Scope::new(source);
	let closed = closed(&meta.root_path);

	let (mut left_out, mut stay) = (std::collections::HashSet::new(), Vec::new());
	for path in index.snapshot_data().3.keys() {
		match scope.outside(path) || closed(path) {
			true => {
				left_out.insert(path.clone());
			}
			false => stay.push(path.clone()),
		}
	}
	for path in stay {
		for above in path.ancestors().skip(1) {
			left_out.remove(above);
		}
	}
	let mut kept: Vec<&PathBuf> = index
		.snapshot_data()
		.3
		.keys()
		.filter(|path| !left_out.contains(*path))
		.collect();
	kept.sort();
	let kept: Vec<PathBuf> = kept.into_iter().cloned().collect();
	let copy = index.only(&kept, |path| scope.leads_to(path))?;
	save_snapshot_impl(&copy, target, meta.source_id, &meta.root_path)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ops::indexing::{metadata::EntryMetadata, state::EntryKind, Arena};

	fn arena(root: &Path, files: &[&str]) -> Arena {
		let mut index = Arena::new().unwrap();
		for file in files {
			let path = root.join(file);
			let metadata = EntryMetadata {
				path: path.clone(),
				kind: EntryKind::File,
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
			index.add_entry(path, Uuid::now_v7(), metadata).unwrap();
		}
		index
	}

	fn decoded(path: &Path) -> Vec<u8> {
		zstd::decode_all(File::open(path).unwrap()).unwrap()
	}

	fn holds(bytes: &[u8], text: &str) -> bool {
		bytes.windows(text.len()).any(|at| at == text.as_bytes())
	}

	#[test]
	fn a_filtered_snapshot_keeps_the_rest() {
		let temp = tempfile::tempdir().unwrap();
		let (whole, filtered) = (temp.path().join("whole"), temp.path().join("filtered"));
		let root = Path::new("/drive");
		let files = [
			"a.txt",
			"data/key",
			"data/logs/old.log",
			"data/spaces/one/note.md",
		];
		let index = arena(root, &files);
		let id = Uuid::now_v7();
		index.save_snapshot(&whole, id, root).unwrap();
		let closed = |root: &Path| {
			let data = root.join("data");
			move |path: &Path| path.starts_with(&data) && !path.starts_with(data.join("spaces/one"))
		};

		let file = || File::open(&whole).unwrap();
		assert!(needs_filter(&file(), root, closed).unwrap());
		assert!(!needs_filter(&file(), root, |_| |_: &Path| false).unwrap());

		write_filtered(&file(), &filtered, root, closed).unwrap();
		let bytes = decoded(&filtered);
		for (name, there) in [
			("a.txt", true),
			("note.md", true),
			("key", false),
			("logs", false),
			("old.log", false),
		] {
			assert!(holds(&decoded(&whole), name), "{name}");
			assert_eq!(holds(&bytes, name), there, "{name}");
		}
		let (left, meta) = Arena::load_snapshot(&filtered).unwrap().unwrap();
		assert_eq!((meta.source_id, meta.root_path.as_path()), (id, root));
		for file in ["a.txt", "data/spaces/one/note.md"] {
			let path = root.join(file);
			assert_eq!(left.get_entry_uuid(&path), index.get_entry_uuid(&path));
			assert!(left.get_entry_uuid(&path).is_some(), "{file}");
		}
		assert_eq!(left.subtree_file_count(&root.join("data")), Some(1));

		// Everything can be left out.
		write_filtered(&file(), &filtered, root, |_| |_: &Path| true).unwrap();
		let (left, _) = Arena::load_snapshot(&filtered).unwrap().unwrap();
		assert!(left.is_empty());
	}

	/// A copy for a folder names the folders above it and says nothing more of
	/// them: no identity, no times and no totals, and nothing beside them.
	#[test]
	fn a_copy_for_a_folder_says_nothing_of_the_folders_above() {
		let temp = tempfile::tempdir().unwrap();
		let (whole, filtered) = (temp.path().join("whole"), temp.path().join("filtered"));
		let root = Path::new("/drive");
		let mut index = arena(root, &["above/source/in.txt", "above/beside.txt"]);
		let above = root.join("above");
		index.set_uuid(&above, Uuid::now_v7());
		index.stats.files = 100;
		index.save_snapshot(&whole, Uuid::now_v7(), root).unwrap();

		let source = above.join("source");
		let open = |_: &Path| |_: &Path| false;
		let file = || File::open(&whole).unwrap();
		assert!(needs_filter(&file(), &source, open).unwrap());
		write_filtered(&file(), &filtered, &source, open).unwrap();
		assert!(!holds(&decoded(&filtered), "beside"));
		let (left, _) = Arena::load_snapshot(&filtered).unwrap().unwrap();
		assert_eq!(left.get_entry_uuid(&above), None);
		// The source folder and its file.
		assert_eq!((left.stats.files, left.stats.dirs), (1, 1));
		assert_eq!(left.subtree_file_count(root), Some(1));
	}

	/// Names of removed entries are not written, and a file an earlier build
	/// wrote them to is filtered.
	#[test]
	fn a_snapshot_has_no_names_of_removed_entries() {
		let temp = tempfile::tempdir().unwrap();
		let (path, filtered) = (temp.path().join("one"), temp.path().join("two"));
		let root = Path::new("/drive");
		let mut index = arena(root, &["a.txt", "folder/removed.txt"]);
		assert!(index.remove_entry(&root.join("folder")));
		index.save_snapshot(&path, Uuid::now_v7(), root).unwrap();
		assert!(holds(&decoded(&path), "a.txt"));
		assert!(!holds(&decoded(&path), "removed.txt"));
		let open = |_: &Path| |_: &Path| false;
		assert!(!needs_filter(&File::open(&path).unwrap(), root, open).unwrap());

		let mut earlier: IndexSnapshot = postcard::from_bytes(&decoded(&path)).unwrap();
		earlier.name_cache_strings = vec!["a.txt".into(), "removed.txt".into()];
		let bytes = postcard::to_allocvec(&earlier).unwrap();
		fs::write(&path, zstd::encode_all(bytes.as_slice(), 6).unwrap()).unwrap();
		assert!(needs_filter(&File::open(&path).unwrap(), root, open).unwrap());
		write_filtered(&File::open(&path).unwrap(), &filtered, root, open).unwrap();
		assert!(!holds(&decoded(&filtered), "removed.txt"));
		let (left, _) = Arena::load_snapshot(&filtered).unwrap().unwrap();
		assert!(left.has_entry(&root.join("a.txt")));
	}

	/// Elements that straddle two reads come out whole.
	#[test]
	fn a_large_snapshot_is_read_in_parts() {
		let temp = tempfile::tempdir().unwrap();
		let path = temp.path().join("large");
		let root = Path::new("/drive");
		let names: Vec<String> = (0..8000).map(|n| format!("{n:0>64}.txt")).collect();
		let names: Vec<&str> = names.iter().map(String::as_str).collect();
		arena(root, &names)
			.save_snapshot(&path, Uuid::now_v7(), root)
			.unwrap();
		assert!(decoded(&path).len() > 2 * 256 * 1024);
		let seen = std::cell::Cell::new(0);
		let count = |_: &Path| {
			|path: &Path| {
				seen.set(seen.get() + usize::from(path.extension().is_some()));
				false
			}
		};
		assert!(!needs_filter(&File::open(&path).unwrap(), root, count).unwrap());
		assert_eq!(seen.get(), names.len());
	}
}
