//! An in-memory [`SnapshotStore`] for tests.
//!
//! Nothing it holds leaves the process, so it reports that it encrypts unless
//! a test asks it not to. With write-behind on, `put` leaves objects pending
//! until `barrier` or a head commit that names them, which lets tests observe
//! that durability really waits.

use std::{
	collections::HashMap,
	io,
	sync::{
		atomic::{AtomicU64, Ordering},
		Mutex,
	},
};

use async_trait::async_trait;
use tokio::io::AsyncRead;

use super::store::{
	check_commit, read_verified, EntryKey, HeadExpect, HeadRef, NewHead, ObjectId, ObjectKind,
	ObjectSource, PutReceipt, SnapshotStore, StoreCapabilities, StoreError,
};

struct Stored {
	bytes: Vec<u8>,
	kind: ObjectKind,
	durable: bool,
}

#[derive(Default)]
struct State {
	objects: HashMap<(EntryKey, ObjectId), Stored>,
	heads: HashMap<EntryKey, HeadRef>,
}

pub struct MemStore {
	capabilities: StoreCapabilities,
	state: Mutex<State>,
	versions: AtomicU64,
	put_bytes: AtomicU64,
}

impl Default for MemStore {
	fn default() -> Self {
		Self::new()
	}
}

impl MemStore {
	pub fn new() -> Self {
		Self::with_capabilities(StoreCapabilities {
			encrypts_before_upload: true,
			conditional_head: true,
			write_behind: false,
			max_object_bytes: None,
		})
	}

	pub fn with_capabilities(capabilities: StoreCapabilities) -> Self {
		Self {
			capabilities,
			state: Mutex::default(),
			versions: AtomicU64::new(0),
			put_bytes: AtomicU64::new(0),
		}
	}

	pub fn write_behind() -> Self {
		let mut store = Self::new();
		store.capabilities.write_behind = true;
		store
	}

	pub fn unencrypted() -> Self {
		let mut store = Self::new();
		store.capabilities.encrypts_before_upload = false;
		store
	}

	/// Bytes accepted by `put` that the store did not already have.
	pub fn put_bytes(&self) -> u64 {
		self.put_bytes.load(Ordering::SeqCst)
	}

	/// Objects accepted but not yet durable.
	pub fn pending(&self) -> usize {
		let state = self.state.lock().unwrap();
		state.objects.values().filter(|o| !o.durable).count()
	}

	pub fn object_count(&self, entry: EntryKey) -> usize {
		let state = self.state.lock().unwrap();
		state.objects.keys().filter(|(e, _)| *e == entry).count()
	}

	/// The plaintext of every object of one kind.
	pub fn objects_of(&self, entry: EntryKey, kind: ObjectKind) -> Vec<(ObjectId, Vec<u8>)> {
		let state = self.state.lock().unwrap();
		state
			.objects
			.iter()
			.filter(|((e, _), o)| *e == entry && o.kind == kind)
			.map(|((_, id), o)| (*id, o.bytes.clone()))
			.collect()
	}

	pub fn bytes(&self, entry: EntryKey, id: ObjectId) -> Option<Vec<u8>> {
		let state = self.state.lock().unwrap();
		state.objects.get(&(entry, id)).map(|o| o.bytes.clone())
	}
}

#[async_trait]
impl SnapshotStore for MemStore {
	fn capabilities(&self) -> StoreCapabilities {
		self.capabilities
	}

	async fn missing(
		&self,
		entry: EntryKey,
		ids: &[ObjectId],
	) -> Result<Vec<ObjectId>, StoreError> {
		let state = self.state.lock().unwrap();
		Ok(ids
			.iter()
			.filter(|id| !state.objects.contains_key(&(entry, **id)))
			.copied()
			.collect())
	}

	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		if let Some(existing) = self.state.lock().unwrap().objects.get(&(entry, id)) {
			return Ok(PutReceipt {
				stored: false,
				durable: existing.durable,
			});
		}
		let bytes = read_verified(id, source, self.capabilities.max_object_bytes).await?;
		let durable = !self.capabilities.write_behind;
		let mut state = self.state.lock().unwrap();
		if let Some(existing) = state.objects.get(&(entry, id)) {
			return Ok(PutReceipt {
				stored: false,
				durable: existing.durable,
			});
		}
		self.put_bytes
			.fetch_add(bytes.len() as u64, Ordering::SeqCst);
		state.objects.insert(
			(entry, id),
			Stored {
				bytes,
				kind,
				durable,
			},
		);
		Ok(PutReceipt {
			stored: true,
			durable,
		})
	}

	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError> {
		let bytes = self
			.bytes(entry, id)
			.ok_or_else(|| StoreError::Io(format!("object {id} not found")))?;
		Ok(Box::new(io::Cursor::new(bytes)))
	}

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		Ok(self.state.lock().unwrap().heads.get(&entry).cloned())
	}

	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		let mut state = self.state.lock().unwrap();
		check_commit(state.heads.get(&entry), &expect, &new)?;
		let missing: Vec<ObjectId> = std::iter::once(new.record)
			.chain(new.references.iter().copied())
			.filter(|id| !state.objects.contains_key(&(entry, *id)))
			.collect();
		if !missing.is_empty() {
			return Err(StoreError::Missing(missing));
		}
		// Make what the head names durable before the head is visible.
		for id in std::iter::once(new.record).chain(new.references.iter().copied()) {
			if let Some(object) = state.objects.get_mut(&(entry, id)) {
				object.durable = true;
			}
		}
		let head = HeadRef {
			version: (self.versions.fetch_add(1, Ordering::SeqCst) + 1).to_string(),
			record: new.record,
			seq: new.seq,
			epoch: new.epoch,
			holder: new.holder,
		};
		state.heads.insert(entry, head.clone());
		Ok(head)
	}

	async fn barrier(&self) -> Result<(), StoreError> {
		let mut state = self.state.lock().unwrap();
		for object in state.objects.values_mut() {
			object.durable = true;
		}
		Ok(())
	}
}
