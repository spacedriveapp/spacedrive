//! The pinned reader: path lookups, manifests and chunk reads under one
//! verified root.
//!
//! Decrypted directory nodes and manifests are cached in memory only, and
//! chunk plaintext is never cached here at all. A file reference is honored
//! only if this reader reached its manifest from its own root, which keeps
//! `read_file_range` from becoming a way to read objects outside the tree.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures::{StreamExt, TryStreamExt};
use tokio::sync::{Mutex, OnceCell};

use sd_backup_format::{
	canonical,
	chunk::{self, Chunking},
	ids::{ContentHash, FileVersionId, ObjectName, Timestamp},
	keys::{derive_file, FileSubkeys, Keyring},
	model::{
		ChunkListSegment, ChunkRef, ChunkState, DirEntry, DirectoryNode, FileManifest, PAGE_ENTRIES,
	},
	object::{self, IndexAad, DEFAULT_DECOMPRESSION_CAP},
};

use super::verify::{select_root, ChainCheckpoint, KeyringSource, MembershipSource, VerifyDeps};
use super::{
	components, join, DirEntryView, DriveContext, DriveReader, EntryKind, FileRef, FileView,
	HydratedFile, ObjectKind, ReadError, RootSelector, StoreHandle, VerifiedRoot,
};
use crate::hash_index::{HashIndex, IndexedFile, MemHashIndex};
use crate::store::StoreError;

/// The run a sequential reader asks for at once.
pub const READ_RUN: u64 = 4 * 1024 * 1024;

/// Chunk fetches one read keeps in flight.
const PARALLEL_CHUNKS: usize = 4;

/// Decrypted directory nodes and manifests held per reader.
const CACHE_ENTRIES: usize = 4096;

/// Everything a reader needs from its host.
#[derive(Clone)]
pub struct ReaderDeps {
	pub store: StoreHandle,
	pub keys: Arc<dyn KeyringSource>,
	pub membership: Arc<dyn MembershipSource>,
	pub checkpoint: Arc<dyn ChainCheckpoint>,
	/// A persisted index from the upload side. Without one the reader
	/// builds an index from its root's manifests on the first lookup.
	pub hash_index: Option<Arc<dyn HashIndex>>,
}

impl ReaderDeps {
	pub(crate) fn verify(&self) -> VerifyDeps {
		VerifyDeps {
			store: self.store.clone(),
			membership: self.membership.clone(),
			checkpoint: self.checkpoint.clone(),
		}
	}

	pub(crate) async fn keyring(&self, cx: &DriveContext) -> Result<Keyring, ReadError> {
		self.keys
			.keyring(&cx.drive, cx.incarnation)
			.await?
			.filter(|ring| !ring.is_empty())
			.ok_or_else(|| ReadError::Keys("this device holds no key for the drive".into()))
	}
}

/// Verifies the root `selector` names and pins a reader to it.
pub async fn open_reader(
	deps: &ReaderDeps,
	cx: &DriveContext,
	selector: RootSelector,
) -> Result<Arc<PinnedReader>, ReadError> {
	let keyring = deps.keyring(cx).await?;
	let root = select_root(&deps.verify(), &keyring, cx, &selector).await?;
	Ok(PinnedReader::new(deps, cx.clone(), Arc::new(keyring), root))
}

/// A manifest this reader reached, with the entry that named it.
#[derive(Clone)]
struct Reached {
	path: String,
	entry: EntrySummary,
}

/// The fields a directory entry repeats from its manifest.
#[derive(Clone)]
struct EntrySummary {
	file_version_id: FileVersionId,
	size: Option<u64>,
	modified_at: Timestamp,
	mode: u32,
	pending: Option<bool>,
}

/// A decrypted manifest and what a chunk read needs from it.
struct OpenFile {
	manifest: FileManifest,
	sub: FileSubkeys,
	segments: Mutex<HashMap<usize, Arc<Vec<ChunkRef>>>>,
}

pub struct PinnedReader {
	this: Weak<PinnedReader>,
	store: StoreHandle,
	keyring: Arc<Keyring>,
	cx: DriveContext,
	root: VerifiedRoot,
	external_index: Option<Arc<dyn HashIndex>>,
	built_index: OnceCell<MemHashIndex>,
	dirs: Mutex<HashMap<ObjectName, Arc<Vec<DirEntry>>>>,
	files: Mutex<HashMap<ObjectName, Arc<OpenFile>>>,
	reached: Mutex<HashMap<ObjectName, Reached>>,
}

impl std::fmt::Debug for PinnedReader {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("PinnedReader")
			.field("drive", &self.cx.drive)
			.field("version", &self.root.version)
			.finish()
	}
}

impl PinnedReader {
	pub fn new(
		deps: &ReaderDeps,
		cx: DriveContext,
		keyring: Arc<Keyring>,
		root: VerifiedRoot,
	) -> Arc<Self> {
		Arc::new_cyclic(|this| Self {
			this: this.clone(),
			store: deps.store.clone(),
			keyring,
			cx,
			root,
			external_index: deps.hash_index.clone(),
			built_index: OnceCell::new(),
			dirs: Mutex::new(HashMap::new()),
			files: Mutex::new(HashMap::new()),
			reached: Mutex::new(HashMap::new()),
		})
	}

	pub fn context(&self) -> &DriveContext {
		&self.cx
	}

	async fn fetch(&self, name: &ObjectName, kind: ObjectKind) -> Result<Bytes, ReadError> {
		match self.store.get_object(name, None).await {
			Ok(bytes) => Ok(bytes),
			Err(StoreError::NotFound) => Err(ReadError::Missing { kind }),
			Err(e) => Err(e.into()),
		}
	}

	async fn open_node(&self, name: &ObjectName) -> Result<DirectoryNode, ReadError> {
		let bytes = self.fetch(name, ObjectKind::Directory).await?;
		let json = object::open_index(
			&self.keyring,
			name,
			&bytes,
			IndexAad::Directory {
				drive: self.cx.drive,
			},
			DEFAULT_DECOMPRESSION_CAP,
		)
		.map_err(|e| ReadError::corrupt(ObjectKind::Directory, e))?;
		let node: DirectoryNode =
			canonical::parse(&json).map_err(|e| ReadError::corrupt(ObjectKind::Directory, e))?;
		node.validate()
			.map_err(|e| ReadError::corrupt(ObjectKind::Directory, e))?;
		Ok(node)
	}

	/// The entries of one directory node, its pages joined in order.
	async fn directory(&self, name: &ObjectName) -> Result<Arc<Vec<DirEntry>>, ReadError> {
		if let Some(hit) = self.dirs.lock().await.get(name) {
			return Ok(hit.clone());
		}
		let node = self.open_node(name).await?;
		let entries = match (node.entries, node.pages) {
			(Some(entries), None) => entries,
			(None, Some(pages)) => {
				let mut all: Vec<DirEntry> = Vec::with_capacity(pages.len() * PAGE_ENTRIES);
				for page in &pages {
					let page = self.open_node(page).await?;
					let Some(entries) = page.entries else {
						return Err(ReadError::invalid(
							ObjectKind::Directory,
							"a page holds pages",
						));
					};
					if let (Some(last), Some(first)) = (all.last(), entries.first()) {
						if last.name().as_bytes() >= first.name().as_bytes() {
							return Err(ReadError::invalid(
								ObjectKind::Directory,
								"pages are out of order",
							));
						}
					}
					all.extend(entries);
				}
				all
			}
			_ => {
				return Err(ReadError::invalid(
					ObjectKind::Directory,
					"entries and pages",
				))
			}
		};
		let entries = Arc::new(entries);
		let mut dirs = self.dirs.lock().await;
		if dirs.len() >= CACHE_ENTRIES {
			dirs.clear();
		}
		dirs.insert(*name, entries.clone());
		Ok(entries)
	}

	/// The raw entries of the directory at `path`, `""` for the drive root.
	pub async fn entries(&self, path: &str) -> Result<Arc<Vec<DirEntry>>, ReadError> {
		self.directory_at(path).await
	}

	/// The entries of the directory at `path`.
	async fn directory_at(&self, path: &str) -> Result<Arc<Vec<DirEntry>>, ReadError> {
		let mut current = self.directory(&self.root.record.root).await?;
		for part in components(path)? {
			let next = match find(&current, part) {
				Some(DirEntry::Directory { directory, .. }) => *directory,
				Some(_) => return Err(ReadError::NotADirectory(path.to_string())),
				None => return Err(ReadError::NotFound(path.to_string())),
			};
			current = self.directory(&next).await?;
		}
		Ok(current)
	}

	/// The entry at `path`. The drive root itself has none.
	pub async fn entry(&self, path: &str) -> Result<DirEntry, ReadError> {
		let parts = components(path)?;
		let Some((last, parents)) = parts.split_last() else {
			return Err(ReadError::NotAFile(String::new()));
		};
		let dir = self.directory_at(&parents.join("/")).await?;
		find(&dir, last)
			.cloned()
			.ok_or_else(|| ReadError::NotFound(path.to_string()))
	}

	/// A decrypted, validated manifest. Cached by name, since nothing in it
	/// depends on which entry pointed at it.
	async fn open_manifest(&self, name: &ObjectName) -> Result<Arc<OpenFile>, ReadError> {
		if let Some(hit) = self.files.lock().await.get(name) {
			return Ok(hit.clone());
		}
		let bytes = self.fetch(name, ObjectKind::FileManifest).await?;
		let (file_key, body) = object::open_file_manifest(
			&self.keyring,
			&self.cx.drive,
			name,
			&bytes,
			DEFAULT_DECOMPRESSION_CAP,
		)
		.map_err(|e| ReadError::corrupt(ObjectKind::FileManifest, e))?;
		let manifest: FileManifest =
			canonical::parse(&body).map_err(|e| ReadError::corrupt(ObjectKind::FileManifest, e))?;
		manifest
			.validate()
			.map_err(|e| ReadError::corrupt(ObjectKind::FileManifest, e))?;
		check_segments(&manifest)?;
		let open = Arc::new(OpenFile {
			sub: derive_file(&file_key),
			manifest,
			segments: Mutex::new(HashMap::new()),
		});
		let mut files = self.files.lock().await;
		if files.len() >= CACHE_ENTRIES {
			files.clear();
		}
		files.insert(*name, open.clone());
		Ok(open)
	}

	/// The view of `name` through the entry that reached it, after checking
	/// that entry against the manifest.
	fn view_of(
		name: &ObjectName,
		open: &OpenFile,
		reached: &Reached,
	) -> Result<FileView, ReadError> {
		let manifest = &open.manifest;
		check_entry(manifest, &reached.entry)?;
		Ok(FileView {
			file: FileRef {
				manifest: *name,
				version: manifest.file_version_id,
				content_hash: manifest.content_hash,
			},
			path: reached.path.clone(),
			size: manifest.size,
			modified_at: reached.entry.modified_at.clone(),
			mode: reached.entry.mode,
			content_hash: manifest.content_hash,
			file_version_id: manifest.file_version_id,
		})
	}

	async fn reach(
		&self,
		manifest: ObjectName,
		reached: Reached,
	) -> Result<(Arc<OpenFile>, FileView), ReadError> {
		let open = self.open_manifest(&manifest).await?;
		let view = Self::view_of(&manifest, &open, &reached)?;
		self.reached.lock().await.insert(manifest, reached);
		Ok((open, view))
	}

	async fn open_ref(&self, file: &FileRef) -> Result<(Arc<OpenFile>, String), ReadError> {
		let reached = self
			.reached
			.lock()
			.await
			.get(&file.manifest)
			.cloned()
			.ok_or(ReadError::NotInRoot)?;
		let open = self.open_manifest(&file.manifest).await?;
		if open.manifest.file_version_id != file.version
			|| open.manifest.content_hash != file.content_hash
		{
			return Err(ReadError::NotInRoot);
		}
		Ok((open, reached.path))
	}

	/// The file version `id` at `path` in the pinned root: the live file
	/// when it carries that id, or the last version a tombstone there
	/// records. `None` when this root holds neither.
	pub async fn file_version(
		&self,
		path: &str,
		id: &FileVersionId,
	) -> Result<Option<FileView>, ReadError> {
		let entry = match self.entry(path).await {
			Ok(entry) => entry,
			Err(ReadError::NotFound(_)) | Err(ReadError::NotADirectory(_)) => return Ok(None),
			Err(e) => return Err(e),
		};
		match entry {
			DirEntry::File {
				file_version_id, ..
			} if file_version_id == *id => self.stat(path).await.map(Some),
			DirEntry::Tombstone {
				deleted_at,
				last_file_version_id,
				last_file_manifest,
				..
			} if last_file_version_id == *id => {
				let reached = Reached {
					path: path.trim_matches('/').to_string(),
					entry: EntrySummary {
						file_version_id: last_file_version_id,
						size: None,
						modified_at: deleted_at,
						mode: 0o644,
						pending: None,
					},
				};
				let (open, mut view) = self.reach(last_file_manifest, reached).await?;
				view.modified_at = open.manifest.created_at.clone();
				Ok(Some(view))
			}
			_ => Ok(None),
		}
	}

	async fn segment(
		&self,
		open: &OpenFile,
		index: usize,
	) -> Result<Arc<Vec<ChunkRef>>, ReadError> {
		if let Some(hit) = open.segments.lock().await.get(&index) {
			return Ok(hit.clone());
		}
		let refs = open.manifest.segments.as_deref().unwrap_or_default();
		let seg = refs.get(index).ok_or_else(|| {
			ReadError::invalid(ObjectKind::FileManifest, "chunk past the last segment")
		})?;
		let bytes = self.fetch(&seg.name, ObjectKind::ChunkList).await?;
		let json = object::open_chunk_list(&open.sub, &seg.name, &bytes, DEFAULT_DECOMPRESSION_CAP)
			.map_err(|e| ReadError::corrupt(ObjectKind::ChunkList, e))?;
		let list: ChunkListSegment =
			canonical::parse(&json).map_err(|e| ReadError::corrupt(ObjectKind::ChunkList, e))?;
		if list.format != sd_backup_format::SPEC_VERSION
			|| list.first_chunk != seg.first_chunk
			|| list.chunks.len() != seg.count as usize
			|| list.chunks.iter().any(|c| c.size == 0)
		{
			return Err(ReadError::invalid(
				ObjectKind::ChunkList,
				"segment does not match its reference",
			));
		}
		let total: u64 = refs.iter().map(|s| u64::from(s.count)).sum();
		if let Chunking::Fixed { size } = open.manifest.chunking {
			let size = u64::from(size);
			if total != open.manifest.size.div_ceil(size) {
				return Err(ReadError::invalid(
					ObjectKind::FileManifest,
					"segment counts do not cover the file",
				));
			}
			for (i, c) in list.chunks.iter().enumerate() {
				let n = list.first_chunk + i as u64;
				let expected = if n + 1 == total {
					open.manifest.size - n * size
				} else {
					size
				};
				if c.size != expected {
					return Err(ReadError::invalid(
						ObjectKind::ChunkList,
						"fixed chunk sizes",
					));
				}
			}
		}
		let list = Arc::new(list.chunks);
		open.segments.lock().await.insert(index, list.clone());
		Ok(list)
	}

	/// The chunks covering `range`, each with its offset in the file.
	async fn chunks_for(
		&self,
		open: &OpenFile,
		range: &Range<u64>,
	) -> Result<Vec<(u64, ChunkRef)>, ReadError> {
		let mut out = Vec::new();
		if let Some(chunks) = &open.manifest.chunks {
			let mut offset = 0u64;
			for c in chunks {
				let end = offset + c.size;
				if end > range.start && offset < range.end {
					out.push((offset, c.clone()));
				}
				if end >= range.end {
					break;
				}
				offset = end;
			}
			return Ok(out);
		}
		match open.manifest.chunking {
			Chunking::Fixed { size } => {
				let size = u64::from(size);
				let (first, last) = (range.start / size, (range.end - 1) / size);
				for n in first..=last {
					let seg = (n / PAGE_ENTRIES as u64) as usize;
					let list = self.segment(open, seg).await?;
					let c = list
						.get((n % PAGE_ENTRIES as u64) as usize)
						.ok_or_else(|| {
							ReadError::invalid(ObjectKind::ChunkList, "short segment")
						})?;
					out.push((n * size, c.clone()));
				}
			}
			Chunking::Cdc { .. } => {
				let count = open.manifest.segments.as_ref().map_or(0, Vec::len);
				let mut offset = 0u64;
				'segments: for seg in 0..count {
					for c in self.segment(open, seg).await?.iter() {
						let end = offset + c.size;
						if end > range.start && offset < range.end {
							out.push((offset, c.clone()));
						}
						if end >= range.end {
							break 'segments;
						}
						offset = end;
					}
				}
			}
		}
		Ok(out)
	}

	async fn read_open(
		&self,
		open: &OpenFile,
		path: &str,
		range: Range<u64>,
	) -> Result<Bytes, ReadError> {
		let size = open.manifest.size;
		let (start, end) = (range.start.min(size), range.end.min(size));
		if start >= end {
			return Ok(Bytes::new());
		}
		let chunks = self.chunks_for(open, &(start..end)).await?;
		if chunks.iter().any(|(_, c)| c.state == ChunkState::Pending) {
			return Err(ReadError::Pending(path.to_string()));
		}
		let pieces: Vec<Bytes> = futures::stream::iter(chunks)
			.map(|(offset, c)| async move {
				let bytes = self.fetch(&c.name, ObjectKind::Chunk).await?;
				let plain = chunk::open_chunk(&open.sub, &c.name, &bytes)
					.map_err(|e| ReadError::corrupt(ObjectKind::Chunk, e))?;
				if plain.len() as u64 != c.size {
					return Err(ReadError::invalid(
						ObjectKind::Chunk,
						"chunk size differs from its manifest",
					));
				}
				let from = start.saturating_sub(offset) as usize;
				let to = (end - offset).min(c.size) as usize;
				Ok::<_, ReadError>(Bytes::from(plain).slice(from..to))
			})
			.buffered(PARALLEL_CHUNKS)
			.try_collect()
			.await?;
		let mut out = BytesMut::with_capacity((end - start) as usize);
		for piece in pieces {
			out.extend_from_slice(&piece);
		}
		Ok(out.freeze())
	}

	/// Every file in the pinned root, depth first, with its path.
	pub async fn walk_files(&self, under: &str) -> Result<Vec<(String, DirEntry)>, ReadError> {
		let mut out = Vec::new();
		let mut stack = vec![under.trim_matches('/').to_string()];
		while let Some(dir) = stack.pop() {
			for entry in self.directory_at(&dir).await?.iter() {
				let path = join(&dir, entry.name());
				match entry {
					DirEntry::Directory { .. } => stack.push(path),
					DirEntry::File { .. } => out.push((path, entry.clone())),
					_ => {}
				}
			}
		}
		Ok(out)
	}

	async fn built_index(&self) -> Result<&MemHashIndex, ReadError> {
		self.built_index
			.get_or_try_init(|| async {
				let mut index = MemHashIndex::default();
				for (path, _) in self.walk_files("").await? {
					let view = self.stat(&path).await?;
					index.insert(
						view.content_hash,
						IndexedFile {
							path,
							file_version_id: view.file_version_id,
							manifest: view.file.manifest,
						},
					);
				}
				Ok(index)
			})
			.await
	}

	fn arc(&self) -> Arc<dyn DriveReader> {
		self.this
			.upgrade()
			.expect("a reader is only used through its Arc")
	}
}

fn find<'a>(entries: &'a [DirEntry], name: &str) -> Option<&'a DirEntry> {
	entries
		.binary_search_by(|e| e.name().as_bytes().cmp(name.as_bytes()))
		.ok()
		.map(|i| &entries[i])
}

/// Every segment but the last holds exactly [`PAGE_ENTRIES`] chunks, so
/// chunk `n` lives in segment `n / PAGE_ENTRIES`. A manifest laid out any
/// other way is refused rather than searched.
fn check_segments(manifest: &FileManifest) -> Result<(), ReadError> {
	let Some(segments) = &manifest.segments else {
		return Ok(());
	};
	let last = segments.len().saturating_sub(1);
	let aligned = segments.iter().enumerate().all(|(i, s)| {
		s.first_chunk == (i * PAGE_ENTRIES) as u64
			&& (i == last || s.count as usize == PAGE_ENTRIES)
	});
	if aligned {
		Ok(())
	} else {
		Err(ReadError::invalid(
			ObjectKind::FileManifest,
			"chunk-list segments are not full pages",
		))
	}
}

/// A file entry repeats fields from its manifest; a mismatch is corruption.
fn check_entry(manifest: &FileManifest, entry: &EntrySummary) -> Result<(), ReadError> {
	let pending = manifest.pending_expires_at.is_some()
		|| manifest
			.chunks
			.iter()
			.flatten()
			.any(|c| c.state == ChunkState::Pending);
	let modified = manifest
		.metadata
		.get("modified_at")
		.and_then(|v| v.as_str());
	let mismatch = manifest.file_version_id != entry.file_version_id
		|| entry.size.is_some_and(|size| size != manifest.size)
		|| entry.pending.is_some_and(|p| p != pending)
		|| (entry.size.is_some() && modified.is_some_and(|m| m != entry.modified_at.as_str()));
	if mismatch {
		return Err(ReadError::invalid(
			ObjectKind::FileManifest,
			"directory entry does not match its manifest",
		));
	}
	Ok(())
}

fn view_entry(entry: &DirEntry) -> DirEntryView {
	let kind = match entry {
		DirEntry::File {
			file_version_id,
			size,
			modified_at,
			mode,
			pending,
			..
		} => EntryKind::File {
			size: *size,
			modified_at: modified_at.clone(),
			mode: *mode,
			file_version_id: *file_version_id,
			pending: *pending,
		},
		DirEntry::Directory { .. } => EntryKind::Directory,
		DirEntry::Symlink { target, .. } => EntryKind::Symlink {
			target: target.clone(),
		},
		DirEntry::Tombstone {
			deleted_at,
			last_file_version_id,
			..
		} => EntryKind::Tombstone {
			deleted_at: deleted_at.clone(),
			last_file_version_id: *last_file_version_id,
		},
	};
	DirEntryView {
		name: entry.name().to_string(),
		kind,
	}
}

#[async_trait]
impl DriveReader for PinnedReader {
	fn root(&self) -> &VerifiedRoot {
		&self.root
	}

	async fn list(&self, path: &str) -> Result<Vec<DirEntryView>, ReadError> {
		Ok(self
			.directory_at(path)
			.await?
			.iter()
			.map(view_entry)
			.collect())
	}

	async fn stat(&self, path: &str) -> Result<FileView, ReadError> {
		match self.entry(path).await? {
			DirEntry::File {
				file_manifest,
				file_version_id,
				size,
				modified_at,
				mode,
				pending,
				..
			} => {
				let reached = Reached {
					path: path.trim_matches('/').to_string(),
					entry: EntrySummary {
						file_version_id,
						size: Some(size),
						modified_at,
						mode,
						pending: Some(pending),
					},
				};
				Ok(self.reach(file_manifest, reached).await?.1)
			}
			_ => Err(ReadError::NotAFile(path.to_string())),
		}
	}

	async fn read_range(&self, path: &str, range: Range<u64>) -> Result<Bytes, ReadError> {
		let view = self.stat(path).await?;
		self.read_file_range(&view.file, range).await
	}

	async fn read_file_range(&self, file: &FileRef, range: Range<u64>) -> Result<Bytes, ReadError> {
		let (open, path) = self.open_ref(file).await?;
		self.read_open(&open, &path, range).await
	}

	async fn open_by_hash(&self, hash: &ContentHash) -> Result<Option<HydratedFile>, ReadError> {
		let candidates = match &self.external_index {
			Some(index) => index.lookup(&self.root, hash).await?,
			None => self.built_index().await?.get(hash).to_vec(),
		};
		let mut seen = HashSet::new();
		for candidate in candidates {
			if !seen.insert(candidate.manifest) {
				continue;
			}
			let view = match self.stat(&candidate.path).await {
				Ok(view) => view,
				Err(
					ReadError::NotFound(_) | ReadError::NotAFile(_) | ReadError::NotADirectory(_),
				) => continue,
				Err(e) => return Err(e),
			};
			if view.file.manifest == candidate.manifest && view.content_hash == *hash {
				return Ok(Some(HydratedFile::new(self.arc(), view)));
			}
		}
		Ok(None)
	}
}
