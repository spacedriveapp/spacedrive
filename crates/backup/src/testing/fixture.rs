//! Drive fixtures: a minimal writer that commits real, signed, encrypted
//! drives into a store so read and restore tests have something to read.
//!
//! This is not the upload engine. It writes every file whole, keeps its
//! tree in memory, signs with public test keys and implements no conflict
//! handling. It does give tests the hostile shapes a real writer never
//! makes: a manifest that lies about its hash, a root signed by a device
//! the list does not hold, a head rolled back to an older root.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use bytes::Bytes;
use ed25519_dalek::SigningKey;
use x25519_dalek::StaticSecret;

use sd_backup_format::{
	canonical::canonicalize,
	chunk::{self, plan_chunking, Chunking},
	entropy::SeededEntropy,
	ids::{
		ContentHash, DeviceId, DriveId, Epoch, FileVersionId, Incarnation, ObjectName, Timestamp,
		Version,
	},
	keys::{derive, derive_file, test_key, DriveKey, Keyring},
	model::{
		paginate, ChunkListSegment, ChunkRef, ChunkState, DeviceEntry, DeviceList, DeviceListKind,
		DirEntry, DirectoryNode, FileKind, FileManifest, RootBasis, RootKind, RootRecord,
		SegmentRef, PAGE_ENTRIES,
	},
	object::{self, IndexAad},
	sign,
	wrap::{self, WrapBinding},
	SPEC_VERSION,
};

use crate::restore::{system_time, timestamp_of, StoreHandle};
use crate::store::{CommitContext, CommitOutcome, Head, HeadTag, SlotWrite};

/// A device with public test keys derived from its label.
#[derive(Clone)]
pub struct TestDevice {
	pub id: DeviceId,
	pub signing: SigningKey,
	pub wrapping: StaticSecret,
}

impl TestDevice {
	pub fn new(label: &str) -> Self {
		Self {
			id: DeviceId::new(label).expect("a test device label is a valid id"),
			signing: SigningKey::from_bytes(test_key(&format!("{label} signing")).expose()),
			wrapping: StaticSecret::from(*test_key(&format!("{label} wrapping")).expose()),
		}
	}

	pub fn entry(&self) -> DeviceEntry {
		DeviceEntry {
			device_id: self.id.clone(),
			signing_public_key: self.signing.verifying_key().to_bytes(),
			wrapping_public_key: wrap::wrapping_public_key(&self.wrapping),
			role: None,
			expires_at: None,
		}
	}

	pub fn public_key(&self) -> [u8; 32] {
		self.signing.verifying_key().to_bytes()
	}
}

/// Where a file's bytes come from.
#[derive(Clone)]
pub enum Content {
	Bytes(Bytes),
	/// One block repeated `count` times, for large files that cost one
	/// sealed chunk when the block is the chunk size.
	Repeat {
		block: Bytes,
		count: u64,
	},
}

impl Content {
	fn size(&self) -> u64 {
		match self {
			Self::Bytes(b) => b.len() as u64,
			Self::Repeat { block, count } => block.len() as u64 * count,
		}
	}

	fn hash(&self) -> ContentHash {
		let mut hasher = blake3::Hasher::new();
		match self {
			Self::Bytes(b) => {
				hasher.update(b);
			}
			Self::Repeat { block, count } => {
				for _ in 0..*count {
					hasher.update(block);
				}
			}
		}
		ContentHash(*hasher.finalize().as_bytes())
	}
}

/// One file to write.
#[derive(Clone)]
pub struct FileSpec {
	pub content: Content,
	pub mode: u32,
	pub modified_at: Option<Timestamp>,
	pub chunking: Option<Chunking>,
	/// Records this hash instead of the real one.
	pub lie_hash: Option<ContentHash>,
}

impl FileSpec {
	pub fn bytes(data: impl Into<Bytes>) -> Self {
		Self {
			content: Content::Bytes(data.into()),
			mode: 0o644,
			modified_at: None,
			chunking: None,
			lie_hash: None,
		}
	}
}

/// A file as the tree holds it once written.
#[derive(Clone, Debug)]
pub struct WrittenFile {
	pub manifest: ObjectName,
	pub file_version_id: FileVersionId,
	pub size: u64,
	pub modified_at: Timestamp,
	pub mode: u32,
	pub content_hash: ContentHash,
	pub chunks: Vec<ObjectName>,
	pub segments: Vec<ObjectName>,
}

#[derive(Clone, Debug)]
enum Node {
	File(WrittenFile),
	Symlink(String),
	Dir,
	Tombstone {
		deleted_at: Timestamp,
		last: WrittenFile,
	},
}

/// A committed root, as the fixture remembers it.
#[derive(Clone, Debug)]
pub struct CommittedRoot {
	pub version: Version,
	pub name: ObjectName,
	pub bytes: Bytes,
	pub record: RootRecord,
	/// Names of the directory nodes this root reached.
	pub directories: Vec<ObjectName>,
}

/// A committed device list version.
#[derive(Clone, Debug)]
pub struct CommittedList {
	pub list: DeviceList,
	pub name: ObjectName,
}

pub struct DriveFixture {
	pub store: StoreHandle,
	pub drive: DriveId,
	pub incarnation: Incarnation,
	keys: BTreeMap<Epoch, DriveKey>,
	entropy: SeededEntropy,
	tree: BTreeMap<String, Node>,
	pub roots: Vec<CommittedRoot>,
	pub lists: Vec<CommittedList>,
	root_tag: Option<HeadTag>,
	list_tag: Option<HeadTag>,
	tick: u64,
	/// Chunks per chunk-list segment. Lower it to write a manifest whose
	/// non-final segments are short, which readers must refuse.
	pub segment_len: usize,
}

const EPOCH_ZERO: &str = "2026-11-24T08:00:00.000Z";

impl DriveFixture {
	/// A new drive whose device list version 1 holds `devices`, signed by
	/// the first, with drive key epoch 1 wrapped to each.
	pub async fn create(store: StoreHandle, label: &str, devices: &[&TestDevice]) -> Self {
		let mut entropy = SeededEntropy::new(label);
		let mut id: [u8; 16] = sd_backup_format::entropy::random(&mut entropy);
		id[6] = (id[6] & 0x0f) | 0x70;
		id[8] = (id[8] & 0x3f) | 0x80;
		let mut fixture = Self {
			store,
			drive: DriveId::from_bytes(id).expect("a v7-shaped id"),
			incarnation: Incarnation(1),
			keys: BTreeMap::new(),
			entropy,
			tree: BTreeMap::new(),
			roots: Vec::new(),
			lists: Vec::new(),
			root_tag: None,
			list_tag: None,
			tick: 0,
			segment_len: PAGE_ENTRIES,
		};
		fixture
			.keys
			.insert(Epoch(1), test_key(&format!("{label} drive key 1")));
		fixture.commit_device_list(devices, devices[0], None).await;
		for device in devices {
			fixture.wrap_to(Epoch(1), device, devices[0]).await;
		}
		fixture
	}

	pub fn keyring(&self) -> Keyring {
		let mut ring = Keyring::new();
		for (epoch, key) in &self.keys {
			ring.insert(*epoch, key.clone());
		}
		ring
	}

	pub fn keyring_of(&self, epochs: &[u32]) -> Keyring {
		let mut ring = Keyring::new();
		for epoch in epochs {
			ring.insert(Epoch(*epoch), self.keys[&Epoch(*epoch)].clone());
		}
		ring
	}

	pub fn epoch(&self) -> Epoch {
		*self.keys.keys().next_back().expect("at least epoch 1")
	}

	fn drive_key(&self) -> &DriveKey {
		self.keys.values().next_back().expect("at least epoch 1")
	}

	/// The next fixture time, a minute after the last.
	pub fn now(&mut self) -> Timestamp {
		self.tick += 1;
		let start = system_time(&Timestamp::parse(EPOCH_ZERO).expect("valid"));
		timestamp_of(start + std::time::Duration::from_secs(60 * self.tick))
	}

	pub async fn wrap_to(&mut self, epoch: Epoch, to: &TestDevice, by: &TestDevice) {
		let binding = WrapBinding {
			drive: &self.drive,
			incarnation: self.incarnation,
			epoch,
			recipient: &to.id,
		};
		let key = self.keys[&epoch].clone();
		let wrapped = wrap::wrap_drive_key(
			binding,
			&key,
			&wrap::wrapping_public_key(&to.wrapping),
			&by.id,
			&by.signing,
			&mut self.entropy,
		)
		.expect("wrap");
		let json = canonicalize(&wrapped).expect("canonical").into_bytes();
		let wrote = self
			.store
			.create_wrapped_key(self.incarnation, &to.id, epoch, Bytes::from(json))
			.await
			.expect("create wrapped key");
		assert_eq!(wrote, SlotWrite::Created, "wrapped key slot already taken");
	}

	/// Adds drive key epoch n+1 and wraps it to `keep` only.
	pub async fn rotate(&mut self, keep: &[&TestDevice], by: &TestDevice) -> Epoch {
		let next = Epoch(self.epoch().0 + 1);
		self.keys.insert(
			next,
			test_key(&format!("{} drive key {}", self.drive, next.0)),
		);
		for device in keep {
			self.wrap_to(next, device, by).await;
		}
		next
	}

	/// Commits the next device list version holding `devices`.
	pub async fn commit_device_list(
		&mut self,
		devices: &[&TestDevice],
		author: &TestDevice,
		root_basis: Option<Version>,
	) -> CommittedList {
		let mut entries: Vec<DeviceEntry> = devices.iter().map(|d| d.entry()).collect();
		entries.sort_by(|a, b| a.device_id.cmp(&b.device_id));
		let parent = self.lists.last();
		let version = Version(parent.map_or(1, |p| p.list.version.0 + 1));
		let root_basis = root_basis.map(|v| RootBasis {
			version: v,
			hash: self
				.roots
				.iter()
				.find(|r| r.version == v)
				.map(|r| r.name)
				.unwrap_or(ObjectName::from_bytes([0; 32])),
		});
		let mut list = DeviceList {
			format: SPEC_VERSION,
			kind: DeviceListKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version,
			parent_hash: parent.map(|p| p.name),
			created_at: self.now(),
			author_device_id: author.id.clone(),
			devices: entries,
			recovers: None,
			repairs: None,
			root_basis,
			signature: None,
		};
		sign::sign_device_list(&author.signing, &mut list).expect("sign");
		let sealed = object::seal_index(
			&derive(self.drive_key()),
			self.epoch(),
			IndexAad::DeviceList {
				drive: self.drive,
				incarnation: self.incarnation,
				version,
			},
			&canonicalize(&list).expect("canonical"),
			&mut self.entropy,
		);
		let bytes = Bytes::from(sealed.bytes);
		self.store
			.put_object(&sealed.name, bytes.clone())
			.await
			.expect("put device list");
		let tag = self
			.commit(Head::DeviceList, bytes, self.list_tag.clone())
			.await;
		self.list_tag = Some(tag);
		let committed = CommittedList {
			list,
			name: sealed.name,
		};
		self.lists.push(committed.clone());
		committed
	}

	async fn commit(&self, head: Head, bytes: Bytes, expected: Option<HeadTag>) -> HeadTag {
		match self
			.store
			.commit_head(head, bytes, expected, CommitContext::default())
			.await
			.expect("commit head")
		{
			CommitOutcome::Committed { tag } => tag,
			CommitOutcome::Stale { .. } => panic!("fixture head moved under it"),
		}
	}

	/// Replaces the root head with `bytes`, as a hostile store would.
	pub async fn serve_root_head(&mut self, bytes: Bytes) {
		let tag = self.commit(Head::Root, bytes, self.root_tag.clone()).await;
		self.root_tag = Some(tag);
	}

	pub async fn write(&mut self, path: &str, data: impl Into<Bytes>) -> WrittenFile {
		self.write_spec(path, FileSpec::bytes(data)).await
	}

	pub async fn write_spec(&mut self, path: &str, spec: FileSpec) -> WrittenFile {
		let file = self.seal_file(&spec).await;
		self.tree.insert(path.to_string(), Node::File(file.clone()));
		file
	}

	/// Puts the file at `from` at `path` too, both entries naming one
	/// manifest.
	pub fn alias(&mut self, path: &str, from: &str) {
		let node = self.tree.get(from).cloned().expect("a file to alias");
		self.tree.insert(path.to_string(), node);
	}

	pub fn symlink(&mut self, path: &str, target: &str) {
		self.tree
			.insert(path.to_string(), Node::Symlink(target.to_string()));
	}

	pub fn mkdir(&mut self, path: &str) {
		self.tree.insert(path.to_string(), Node::Dir);
	}

	/// Deletes a file, leaving a tombstone.
	pub fn remove(&mut self, path: &str) {
		if let Some(Node::File(last)) = self.tree.get(path).cloned() {
			let deleted_at = self.now();
			self.tree
				.insert(path.to_string(), Node::Tombstone { deleted_at, last });
		}
	}

	/// The file at `path` in the working tree.
	pub fn file(&self, path: &str) -> Option<&WrittenFile> {
		match self.tree.get(path) {
			Some(Node::File(f)) => Some(f),
			_ => None,
		}
	}

	async fn seal_file(&mut self, spec: &FileSpec) -> WrittenFile {
		let size = spec.content.size();
		let chunking = spec.chunking.unwrap_or_else(|| plan_chunking(size));
		let file_key = sd_backup_format::keys::SecretKey::from_bytes(
			sd_backup_format::entropy::random(&mut self.entropy),
		);
		let fsub = derive_file(&file_key);
		let mut refs: Vec<ChunkRef> = Vec::new();
		let mut sealed_once: HashMap<[u8; 32], ObjectName> = HashMap::new();
		let mut seal =
			|plain: &[u8], refs: &mut Vec<ChunkRef>, store_queue: &mut Vec<(ObjectName, Bytes)>| {
				let digest = *blake3::hash(plain).as_bytes();
				let name = match sealed_once.get(&digest) {
					Some(name) => *name,
					None => {
						let sealed = chunk::seal_chunk(&fsub, plain);
						store_queue.push((sealed.name, Bytes::from(sealed.bytes)));
						sealed_once.insert(digest, sealed.name);
						sealed.name
					}
				};
				refs.push(ChunkRef {
					name,
					size: plain.len() as u64,
					state: ChunkState::Durable,
				});
			};
		let mut queue = Vec::new();
		match &spec.content {
			Content::Bytes(data) => {
				for piece in chunk::cut(std::io::Cursor::new(data.to_vec()), &chunking) {
					seal(&piece.expect("cut"), &mut refs, &mut queue);
				}
			}
			Content::Repeat { block, count } => {
				for _ in 0..*count {
					seal(block, &mut refs, &mut queue);
				}
			}
		}
		for (name, bytes) in queue {
			self.store
				.put_object(&name, bytes)
				.await
				.expect("put chunk");
		}
		let chunk_names: Vec<ObjectName> = refs.iter().map(|c| c.name).collect();
		let per_segment = self.segment_len;
		let (chunks, segments, segment_names) = if refs.len() > per_segment {
			let mut segments = Vec::new();
			let mut names = Vec::new();
			for (i, run) in refs.chunks(per_segment).enumerate() {
				let first = (i * per_segment) as u64;
				let list = ChunkListSegment {
					format: SPEC_VERSION,
					kind: sd_backup_format::model::ChunkListKind,
					first_chunk: first,
					chunks: run.to_vec(),
				};
				let sealed = object::seal_chunk_list(
					&fsub,
					&canonicalize(&list).expect("canonical"),
					&mut self.entropy,
				);
				self.store
					.put_object(&sealed.name, Bytes::from(sealed.bytes))
					.await
					.expect("put segment");
				names.push(sealed.name);
				segments.push(SegmentRef {
					name: sealed.name,
					first_chunk: first,
					count: run.len() as u32,
				});
			}
			(None, Some(segments), names)
		} else {
			(Some(refs), None, Vec::new())
		};
		let content_hash = spec.lie_hash.unwrap_or_else(|| spec.content.hash());
		let file_version_id = FileVersionId(sd_backup_format::entropy::random(&mut self.entropy));
		let modified_at = spec.modified_at.clone().unwrap_or_else(|| self.now());
		let manifest = FileManifest {
			format: SPEC_VERSION,
			kind: FileKind,
			file_version_id,
			previous_file_version_id: None,
			created_at: self.now(),
			author_device_id: DeviceId::new("fixture").expect("valid"),
			size,
			content_hash,
			candidate_hash: None,
			chunking,
			chunks,
			segments,
			pending_expires_at: None,
			related: Vec::new(),
			metadata: Default::default(),
		};
		let sealed = object::seal_file_manifest(
			&derive(self.drive_key()),
			self.epoch(),
			&self.drive,
			&file_key,
			&canonicalize(&manifest).expect("canonical"),
			&mut self.entropy,
		);
		self.store
			.put_object(&sealed.name, Bytes::from(sealed.bytes))
			.await
			.expect("put manifest");
		WrittenFile {
			manifest: sealed.name,
			file_version_id,
			size,
			modified_at,
			mode: spec.mode,
			content_hash,
			chunks: chunk_names,
			segments: segment_names,
		}
	}

	/// Commits the working tree as the next root, signed by `author`.
	pub async fn commit_root(&mut self, author: &TestDevice) -> CommittedRoot {
		self.commit_root_with(author, |_| {}).await
	}

	/// Commits the next root after `edit` changes its record, before it is
	/// signed.
	pub async fn commit_root_with(
		&mut self,
		author: &TestDevice,
		edit: impl FnOnce(&mut RootRecord),
	) -> CommittedRoot {
		let mut directories = Vec::new();
		let top = self.build_dir("", &mut directories).await;
		let parent = self.roots.last();
		let list = self.lists.last().expect("a device list");
		let version = Version(parent.map_or(1, |p| p.version.0 + 1));
		let mut record = RootRecord {
			format: SPEC_VERSION,
			kind: RootKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version,
			parent_version: parent.map(|p| p.version),
			prior_root_hash: parent.map(|p| p.name),
			created_at: Timestamp::parse(EPOCH_ZERO).expect("valid"),
			author_device_id: author.id.clone(),
			key_epoch: self.epoch(),
			authority_epoch: 0,
			authority_holder: None,
			device_list_version: list.list.version,
			device_list_hash: list.name,
			min_client_version: "2.0.0".into(),
			root: top,
			supersedes: None,
			signature: None,
		};
		record.created_at = self.now();
		edit(&mut record);
		sign::sign_root(&author.signing, &mut record).expect("sign");
		let sealed = self.seal_root(&record);
		let bytes = Bytes::from(sealed.bytes);
		self.store
			.put_object(&sealed.name, bytes.clone())
			.await
			.expect("put root copy");
		let tag = self
			.commit(Head::Root, bytes.clone(), self.root_tag.clone())
			.await;
		self.root_tag = Some(tag);
		let committed = CommittedRoot {
			version: record.version,
			name: sealed.name,
			bytes,
			record,
			directories,
		};
		self.roots.push(committed.clone());
		committed
	}

	fn seal_root(&mut self, record: &RootRecord) -> object::SealedObject {
		object::seal_index(
			&derive(self.drive_key()),
			self.epoch(),
			IndexAad::Root {
				drive: self.drive,
				incarnation: self.incarnation,
				version: record.version,
			},
			&canonicalize(record).expect("canonical"),
			&mut self.entropy,
		)
	}

	async fn seal_dir(&mut self, node: &DirectoryNode, out: &mut Vec<ObjectName>) -> ObjectName {
		let sealed = object::seal_index(
			&derive(self.drive_key()),
			self.epoch(),
			IndexAad::Directory { drive: self.drive },
			&canonicalize(node).expect("canonical"),
			&mut self.entropy,
		);
		self.store
			.put_object(&sealed.name, Bytes::from(sealed.bytes))
			.await
			.expect("put directory");
		out.push(sealed.name);
		sealed.name
	}

	async fn build_dir(&mut self, dir: &str, out: &mut Vec<ObjectName>) -> ObjectName {
		let prefix = if dir.is_empty() {
			String::new()
		} else {
			format!("{dir}/")
		};
		let mut children: BTreeSet<String> = BTreeSet::new();
		let mut entries = Vec::new();
		let nodes: Vec<(String, Node)> = self
			.tree
			.iter()
			.filter(|(path, _)| path.starts_with(&prefix) && path.len() > prefix.len())
			.map(|(p, n)| (p.clone(), n.clone()))
			.collect();
		for (path, node) in nodes {
			let rest = &path[prefix.len()..];
			if let Some((child, _)) = rest.split_once('/') {
				children.insert(child.to_string());
				continue;
			}
			let name = rest.to_string();
			match node {
				Node::Dir => {
					children.insert(name);
				}
				Node::File(f) => entries.push(DirEntry::File {
					name,
					file_manifest: f.manifest,
					file_version_id: f.file_version_id,
					size: f.size,
					modified_at: f.modified_at,
					mode: f.mode,
					pending: false,
				}),
				Node::Symlink(target) => entries.push(DirEntry::Symlink { name, target }),
				Node::Tombstone { deleted_at, last } => entries.push(DirEntry::Tombstone {
					name,
					deleted_at,
					last_file_version_id: last.file_version_id,
					last_file_manifest: last.manifest,
				}),
			}
		}
		for child in children {
			let path = format!("{prefix}{child}");
			let name = Box::pin(self.build_dir(&path, out)).await;
			entries.push(DirEntry::Directory {
				name: child,
				directory: name,
			});
		}
		let pages = paginate(entries);
		if pages.len() <= 1 {
			let node = DirectoryNode::with_entries(pages.into_iter().next().unwrap_or_default());
			return self.seal_dir(&node, out).await;
		}
		let mut names = Vec::new();
		for page in pages {
			names.push(self.seal_dir(&DirectoryNode::with_entries(page), out).await);
		}
		self.seal_dir(&DirectoryNode::with_pages(names), out).await
	}

	/// Mirrors a real directory into the working tree: files, folders and
	/// symlinks, with their modes and modification times.
	pub async fn import_dir(&mut self, root: &std::path::Path) {
		let root = root.to_path_buf();
		let found = tokio::task::spawn_blocking(move || scan(&root))
			.await
			.expect("scan the directory");
		for (relative, item) in found {
			match item {
				Scanned::Dir => self.mkdir(&relative),
				Scanned::Link(target) => self.symlink(&relative, &target),
				Scanned::File(spec) => {
					self.write_spec(&relative, spec).await;
				}
			}
		}
	}
}

enum Scanned {
	Dir,
	Link(String),
	File(FileSpec),
}

/// Every folder, link and file under `root`, read on a blocking thread.
fn scan(root: &std::path::Path) -> Vec<(String, Scanned)> {
	let mut out = Vec::new();
	let mut stack = vec![(root.to_path_buf(), String::new())];
	while let Some((dir, rel)) = stack.pop() {
		let mut names: Vec<_> = std::fs::read_dir(&dir)
			.expect("read dir")
			.map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
			.collect();
		names.sort();
		if !rel.is_empty() {
			out.push((rel.clone(), Scanned::Dir));
		}
		for name in names {
			let path = dir.join(&name);
			let relative = if rel.is_empty() {
				name.clone()
			} else {
				format!("{rel}/{name}")
			};
			let meta = std::fs::symlink_metadata(&path).expect("stat");
			if meta.file_type().is_symlink() {
				let target = std::fs::read_link(&path).expect("read link");
				out.push((
					relative,
					Scanned::Link(target.to_string_lossy().into_owned()),
				));
			} else if meta.is_dir() {
				stack.push((path, relative));
			} else {
				#[cfg(unix)]
				let mode = {
					use std::os::unix::fs::PermissionsExt;
					meta.permissions().mode() & 0o7777
				};
				#[cfg(not(unix))]
				let mode = 0o644;
				let spec = FileSpec {
					content: Content::Bytes(Bytes::from(std::fs::read(&path).expect("read"))),
					mode,
					modified_at: Some(timestamp_of(meta.modified().expect("mtime"))),
					chunking: None,
					lie_hash: None,
				};
				out.push((relative, Scanned::File(spec)));
			}
		}
	}
	out
}

/// Shares a fixture's store with readers.
pub fn shared(store: impl crate::store::BackupStore + 'static) -> StoreHandle {
	Arc::new(store)
}
