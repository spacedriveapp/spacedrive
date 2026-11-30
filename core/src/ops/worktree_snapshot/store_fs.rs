//! A directory-backed [`SnapshotStore`] for tests, with test-only encryption.
//!
//! It exists so the conformance suite can look at the raw bytes a backend
//! would hold and check that no plaintext reaches them. Objects and heads are
//! sealed with XChaCha20-Poly1305 under a key held in memory, and object file
//! names are keyed hashes so plaintext ids never appear either. The key is
//! made up per instance and never persisted, so this store cannot hold
//! anything across restarts and must never back a real entry.

use std::{
	io,
	path::{Path, PathBuf},
};

use async_trait::async_trait;
use chacha20poly1305::{
	aead::{rand_core::RngCore, Aead, KeyInit, OsRng},
	XChaCha20Poly1305, XNonce,
};
use serde::{Deserialize, Serialize};
use tokio::{io::AsyncRead, sync::Mutex};

use super::store::{
	check_commit, read_verified, EntryKey, HeadExpect, HeadRef, NewHead, ObjectId, ObjectKind,
	ObjectSource, PutReceipt, SnapshotStore, StoreCapabilities, StoreError,
};

pub struct FsStore {
	root: PathBuf,
	key: [u8; 32],
	commit: Mutex<u64>,
}

#[derive(Serialize, Deserialize)]
struct StoredHead {
	version: String,
	record: ObjectId,
	seq: u64,
	epoch: u64,
	holder: String,
}

impl FsStore {
	/// A store under `root` with a fresh random key.
	pub fn new(root: impl Into<PathBuf>) -> Self {
		let mut key = [0u8; 32];
		OsRng.fill_bytes(&mut key);
		Self {
			root: root.into(),
			key,
			commit: Mutex::new(0),
		}
	}

	pub fn root(&self) -> &Path {
		&self.root
	}

	fn entry_dir(&self, entry: EntryKey) -> PathBuf {
		let name = blake3::keyed_hash(&self.key, entry.0.as_bytes());
		self.root.join(name.to_hex().as_str())
	}

	fn object_path(&self, entry: EntryKey, id: ObjectId) -> PathBuf {
		let mut hasher = blake3::Hasher::new_keyed(&self.key);
		hasher.update(entry.0.as_bytes());
		hasher.update(&id.0);
		self.entry_dir(entry)
			.join("objects")
			.join(hasher.finalize().to_hex().as_str())
	}

	fn head_path(&self, entry: EntryKey) -> PathBuf {
		self.entry_dir(entry).join("head")
	}

	fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, StoreError> {
		let mut nonce = [0u8; 24];
		OsRng.fill_bytes(&mut nonce);
		let cipher = XChaCha20Poly1305::new((&self.key).into());
		let sealed = cipher
			.encrypt(XNonce::from_slice(&nonce), plaintext)
			.map_err(|_| StoreError::Io("seal failed".into()))?;
		let mut out = nonce.to_vec();
		out.extend_from_slice(&sealed);
		Ok(out)
	}

	fn open(&self, sealed: &[u8]) -> Result<Vec<u8>, StoreError> {
		if sealed.len() < 24 {
			return Err(StoreError::Io("sealed object is truncated".into()));
		}
		let (nonce, body) = sealed.split_at(24);
		XChaCha20Poly1305::new((&self.key).into())
			.decrypt(XNonce::from_slice(nonce), body)
			.map_err(|_| StoreError::Io("sealed object failed authentication".into()))
	}

	async fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
		if let Some(parent) = path.parent() {
			tokio::fs::create_dir_all(parent).await?;
		}
		let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
		tokio::fs::write(&tmp, bytes).await?;
		tokio::fs::rename(&tmp, path).await?;
		Ok(())
	}

	async fn load_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		let sealed = match tokio::fs::read(self.head_path(entry)).await {
			Ok(bytes) => bytes,
			Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
			Err(e) => return Err(e.into()),
		};
		let head: StoredHead = serde_json::from_slice(&self.open(&sealed)?)
			.map_err(|e| StoreError::Io(e.to_string()))?;
		Ok(Some(HeadRef {
			version: head.version,
			record: head.record,
			seq: head.seq,
			epoch: head.epoch,
			holder: head.holder,
		}))
	}
}

#[async_trait]
impl SnapshotStore for FsStore {
	fn capabilities(&self) -> StoreCapabilities {
		StoreCapabilities {
			encrypts_before_upload: true,
			conditional_head: true,
			write_behind: false,
			max_object_bytes: None,
		}
	}

	async fn missing(
		&self,
		entry: EntryKey,
		ids: &[ObjectId],
	) -> Result<Vec<ObjectId>, StoreError> {
		let mut missing = Vec::new();
		for id in ids {
			if !tokio::fs::try_exists(self.object_path(entry, *id)).await? {
				missing.push(*id);
			}
		}
		Ok(missing)
	}

	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		_kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		let path = self.object_path(entry, id);
		if tokio::fs::try_exists(&path).await? {
			return Ok(PutReceipt {
				stored: false,
				durable: true,
			});
		}
		let plaintext = read_verified(id, source, None).await?;
		Self::write_atomic(&path, &self.seal(&plaintext)?).await?;
		Ok(PutReceipt {
			stored: true,
			durable: true,
		})
	}

	async fn get(
		&self,
		entry: EntryKey,
		id: ObjectId,
	) -> Result<Box<dyn AsyncRead + Send + Unpin>, StoreError> {
		let sealed = tokio::fs::read(self.object_path(entry, id)).await?;
		let plaintext = self.open(&sealed)?;
		if ObjectId::of(&plaintext) != id {
			return Err(StoreError::HashMismatch);
		}
		Ok(Box::new(io::Cursor::new(plaintext)))
	}

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		self.load_head(entry).await
	}

	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		let mut counter = self.commit.lock().await;
		let current = self.load_head(entry).await?;
		check_commit(current.as_ref(), &expect, &new)?;
		let named: Vec<ObjectId> = std::iter::once(new.record)
			.chain(new.references.iter().copied())
			.collect();
		let missing = self.missing(entry, &named).await?;
		if !missing.is_empty() {
			return Err(StoreError::Missing(missing));
		}
		*counter += 1;
		let head = HeadRef {
			version: format!("{}-{}", *counter, uuid::Uuid::new_v4().simple()),
			record: new.record,
			seq: new.seq,
			epoch: new.epoch,
			holder: new.holder,
		};
		let stored = StoredHead {
			version: head.version.clone(),
			record: head.record,
			seq: head.seq,
			epoch: head.epoch,
			holder: head.holder.clone(),
		};
		let json = serde_json::to_vec(&stored).map_err(|e| StoreError::Io(e.to_string()))?;
		Self::write_atomic(&self.head_path(entry), &self.seal(&json)?).await?;
		Ok(head)
	}

	async fn barrier(&self) -> Result<(), StoreError> {
		Ok(())
	}
}
