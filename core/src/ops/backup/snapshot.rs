//! # Worktree snapshots in a backup drive
//!
//! [`DriveSnapshotStore`] is the production [`SnapshotStore`]: worktree
//! snapshots kept inside a space's encrypted drive, so they get the drive's
//! encryption, signed roots and retention instead of a second format.
//!
//! Each binding entry lives under a reserved top-level directory of the
//! drive, `.sd-worktrees/<entry id>/`. An object is a file named by its
//! object id under `objects/`, and the entry's head is a small file `head`
//! holding the head fields. Object ids are hashes of plaintext, so they only
//! ever appear as names inside encrypted directory nodes, never as store
//! keys or request fields. The space upload never walks into the reserved
//! directory and a reconcile never deletes it.
//!
//! An object `put` uploads its chunks and manifest at once, so it is durable
//! when `put` returns, but it joins the drive's tree only when a head that
//! names it commits. A head commit is one root commit that adds the objects
//! it references and replaces the entry's head file; it follows the shared
//! head rules in [`check_commit`] against the entry's current head, and a
//! root race with another writer re-checks against the new head.
//!
//! Objects put and not yet named by a committed head are held in memory.
//! After a restart the scheduler captures again, which uploads them again.
//!
//! A head commit holds a write lease from before it reads the drive until
//! its root commits, because its root reuses the head's tree and objects
//! uploaded before the lease. Held uploads are checked against the store
//! after the fence; one a collector already removed is dropped and
//! reported missing, so the scheduler puts it again.

use std::{
	collections::HashMap,
	io::Cursor,
	sync::{
		atomic::{AtomicU32, Ordering},
		Arc, Mutex,
	},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncRead;

use sd_backup::{
	commit::commit_root_leased,
	drive::{now, Drive, ListCheckpoint, VerifiedHead},
	error::BackupError,
	lease::{Lease, LeaseTiming},
	store::{memory::SystemClock, CommitContext, CommitOutcome},
	upload::{
		next_root,
		pipeline::{read_file, upload_bytes, Counters},
		source::WORKTREE_DIR,
		tree::{Nodes, Tree},
		MAX_COMMIT_ATTEMPTS,
	},
};
use sd_backup_format::{
	entropy::OsEntropy,
	ids::{ObjectName, Version},
	keys::Keyring,
	model::DirEntry,
};

use crate::ops::worktree_snapshot::store::{
	check_commit, read_verified, EntryKey, HeadExpect, HeadRef, NewHead, ObjectId, ObjectKind,
	ObjectSource, PutReceipt, SnapshotStore, StoreCapabilities, StoreError,
};

/// The head file's contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredHead {
	record: String,
	seq: u64,
	epoch: u64,
	holder: String,
}

fn entry_dir(entry: EntryKey) -> String {
	format!("{WORKTREE_DIR}/{}", entry.0)
}

fn object_path(entry: EntryKey, id: &ObjectId) -> String {
	format!("{}/objects/{}", entry_dir(entry), id.to_hex())
}

fn head_path(entry: EntryKey) -> String {
	format!("{}/head", entry_dir(entry))
}

fn store_error(e: BackupError) -> StoreError {
	match e {
		BackupError::NoKeyring | BackupError::NoDeviceKeys | BackupError::Key(_) => {
			StoreError::KeyUnavailable(e.to_string())
		}
		BackupError::Store(e) => StoreError::Unreachable(e.to_string()),
		BackupError::CollectorRunning => StoreError::Unreachable(e.to_string()),
		other => StoreError::Io(other.to_string()),
	}
}

fn hex(bytes: &[u8]) -> String {
	bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Worktree snapshots kept in a space's backup drive.
pub struct DriveSnapshotStore {
	drive: Drive,
	/// Objects uploaded and not yet in a committed tree, by entry and id.
	pending: Mutex<HashMap<(EntryKey, ObjectId), DirEntry>>,
	/// The last root version seen, where the next head search starts.
	seen: AtomicU32,
	/// The latest device list version verified in this process; a later
	/// head must descend from it.
	checkpoint: Mutex<Option<ListCheckpoint>>,
	commits: tokio::sync::Mutex<()>,
	lease_timing: LeaseTiming,
}

impl DriveSnapshotStore {
	pub fn new(drive: Drive) -> Self {
		Self {
			drive,
			pending: Mutex::new(HashMap::new()),
			seen: AtomicU32::new(1),
			checkpoint: Mutex::new(None),
			commits: tokio::sync::Mutex::new(()),
			lease_timing: LeaseTiming::default(),
		}
	}

	/// Sets how a head commit's write lease waits for a collector.
	pub fn with_lease_timing(mut self, timing: LeaseTiming) -> Self {
		self.lease_timing = timing;
		self
	}

	async fn keyring(&self) -> Result<Keyring, StoreError> {
		self.drive.keyring().await.map_err(store_error)
	}

	async fn verified_head(&self, keyring: &Keyring) -> Result<VerifiedHead, StoreError> {
		let checkpoint = *self.checkpoint.lock().expect("list checkpoint");
		let head = self
			.drive
			.read_head(
				keyring,
				Version(self.seen.load(Ordering::Relaxed)),
				checkpoint.as_ref(),
			)
			.await
			.map_err(store_error)?
			.ok_or_else(|| StoreError::Unreachable("the drive has no root yet".into()))?;
		self.seen
			.fetch_max(head.record.version.0, Ordering::Relaxed);
		let mut checkpoint = self.checkpoint.lock().expect("list checkpoint");
		if checkpoint.is_none_or(|c| c.version <= head.list_version) {
			*checkpoint = Some(head.checkpoint());
		}
		Ok(head)
	}

	fn pending(&self, entry: EntryKey, id: &ObjectId) -> Option<DirEntry> {
		self.pending
			.lock()
			.expect("pending objects")
			.get(&(entry, *id))
			.cloned()
	}

	async fn head_in(
		&self,
		tree: &mut Tree,
		nodes: &Nodes<'_>,
		entry: EntryKey,
	) -> Result<Option<(HeadRef, DirEntry)>, StoreError> {
		let Some(
			file @ DirEntry::File {
				file_manifest,
				file_version_id,
				..
			},
		) = tree
			.get(nodes, &head_path(entry))
			.await
			.map_err(store_error)?
		else {
			return Ok(None);
		};
		let bytes = read_file(nodes.store, nodes.keyring, nodes.drive, &file_manifest)
			.await
			.map_err(store_error)?;
		let stored: StoredHead = serde_json::from_slice(&bytes)
			.map_err(|e| StoreError::Io(format!("head file: {e}")))?;
		let record = ObjectId::from_hex(&stored.record)
			.ok_or_else(|| StoreError::Io("head file names a bad record id".into()))?;
		Ok(Some((
			HeadRef {
				version: hex(&file_version_id.0),
				record,
				seq: stored.seq,
				epoch: stored.epoch,
				holder: stored.holder,
			},
			file,
		)))
	}
}

#[async_trait]
impl SnapshotStore for DriveSnapshotStore {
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
		let keyring = self.keyring().await?;
		let head = self.verified_head(&keyring).await?;
		let nodes = Nodes {
			store: self.drive.store.as_ref(),
			keyring: &keyring,
			drive: self.drive.drive,
		};
		let mut tree = Tree::new(head.record.root);
		let mut out = Vec::new();
		for id in ids {
			if self.pending(entry, id).is_some() {
				continue;
			}
			let found = tree
				.get(&nodes, &object_path(entry, id))
				.await
				.map_err(store_error)?;
			if !matches!(found, Some(DirEntry::File { .. })) {
				out.push(*id);
			}
		}
		Ok(out)
	}

	async fn put(
		&self,
		entry: EntryKey,
		id: ObjectId,
		_kind: ObjectKind,
		source: &dyn ObjectSource,
	) -> Result<PutReceipt, StoreError> {
		let bytes = read_verified(id, source, None).await?;
		if self.missing(entry, &[id]).await?.is_empty() {
			return Ok(PutReceipt {
				stored: false,
				durable: true,
			});
		}
		let keyring = self.keyring().await?;
		let (epoch, _) = keyring
			.current()
			.ok_or_else(|| StoreError::KeyUnavailable("empty keyring".into()))?;
		let (file, _) = upload_bytes(
			self.drive.store.as_ref(),
			&keyring,
			epoch,
			self.drive.drive,
			&self.drive.device,
			&id.to_hex(),
			&bytes,
			&mut Counters::default(),
		)
		.await
		.map_err(store_error)?;
		self.pending
			.lock()
			.expect("pending objects")
			.insert((entry, id), file);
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
		let keyring = self.keyring().await?;
		let manifest = match self.pending(entry, &id) {
			Some(DirEntry::File { file_manifest, .. }) => file_manifest,
			_ => {
				let head = self.verified_head(&keyring).await?;
				let nodes = Nodes {
					store: self.drive.store.as_ref(),
					keyring: &keyring,
					drive: self.drive.drive,
				};
				let mut tree = Tree::new(head.record.root);
				match tree
					.get(&nodes, &object_path(entry, &id))
					.await
					.map_err(store_error)?
				{
					Some(DirEntry::File { file_manifest, .. }) => file_manifest,
					_ => return Err(StoreError::Io("no such object".into())),
				}
			}
		};
		let bytes = read_file(
			self.drive.store.as_ref(),
			&keyring,
			self.drive.drive,
			&manifest,
		)
		.await
		.map_err(store_error)?;
		if ObjectId::of(&bytes) != id {
			return Err(StoreError::HashMismatch);
		}
		Ok(Box::new(Cursor::new(bytes)))
	}

	async fn read_head(&self, entry: EntryKey) -> Result<Option<HeadRef>, StoreError> {
		let keyring = self.keyring().await?;
		let head = self.verified_head(&keyring).await?;
		let nodes = Nodes {
			store: self.drive.store.as_ref(),
			keyring: &keyring,
			drive: self.drive.drive,
		};
		let mut tree = Tree::new(head.record.root);
		Ok(self
			.head_in(&mut tree, &nodes, entry)
			.await?
			.map(|(head, _)| head))
	}

	async fn commit_head(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
	) -> Result<HeadRef, StoreError> {
		let _turn = self.commits.lock().await;
		let lease = Lease::write_fenced(
			self.drive.store.clone(),
			self.lease_timing,
			Arc::new(SystemClock),
		)
		.await
		.map_err(store_error)?;
		let result = self
			.commit_head_under(entry, expect, new, lease.as_ref())
			.await;
		if let Some(lease) = lease {
			lease.release().await;
		}
		result
	}

	async fn barrier(&self) -> Result<(), StoreError> {
		Ok(())
	}
}

impl DriveSnapshotStore {
	async fn commit_head_under(
		&self,
		entry: EntryKey,
		expect: HeadExpect,
		new: NewHead,
		lease: Option<&Lease>,
	) -> Result<HeadRef, StoreError> {
		let keyring = self.keyring().await?;
		let device_keys = self.drive.device_keys().await.map_err(store_error)?;
		let (epoch, _) = keyring
			.current()
			.ok_or_else(|| StoreError::KeyUnavailable("empty keyring".into()))?;
		let nodes = Nodes {
			store: self.drive.store.as_ref(),
			keyring: &keyring,
			drive: self.drive.drive,
		};
		let body = serde_json::to_vec(&StoredHead {
			record: new.record.to_hex(),
			seq: new.seq,
			epoch: new.epoch,
			holder: new.holder.clone(),
		})
		.map_err(|e| StoreError::Io(e.to_string()))?;
		let (head_file, _) = upload_bytes(
			self.drive.store.as_ref(),
			&keyring,
			epoch,
			self.drive.drive,
			&self.drive.device,
			"head",
			&body,
			&mut Counters::default(),
		)
		.await
		.map_err(store_error)?;
		let DirEntry::File {
			file_version_id, ..
		} = &head_file
		else {
			unreachable!("upload_bytes returns a file entry");
		};
		let version = hex(&file_version_id.0);

		for _ in 0..MAX_COMMIT_ATTEMPTS {
			let head = self.verified_head(&keyring).await?;
			let mut tree = Tree::new(head.record.root);
			let current = self.head_in(&mut tree, &nodes, entry).await?;
			check_commit(current.as_ref().map(|(h, _)| h), &expect, &new)?;

			let mut adds = Vec::new();
			let mut absent = Vec::new();
			for id in new.references.iter().chain(std::iter::once(&new.record)) {
				let path = object_path(entry, id);
				if let Some(file) = self.pending(entry, id) {
					adds.push((*id, path, file));
				} else if !matches!(
					tree.get(&nodes, &path).await.map_err(store_error)?,
					Some(DirEntry::File { .. })
				) {
					absent.push(*id);
				}
			}
			// A held upload may predate the lease, so only a check after the
			// fence shows a collector has not removed it.
			let held: Vec<ObjectName> = adds
				.iter()
				.filter_map(|(_, _, file)| match file {
					DirEntry::File { file_manifest, .. } => Some(*file_manifest),
					_ => None,
				})
				.collect();
			let present = self
				.drive
				.store
				.have_objects(&held)
				.await
				.map_err(|e| StoreError::Unreachable(e.to_string()))?;
			let gone: Vec<ObjectName> = held
				.iter()
				.zip(present)
				.filter(|(_, present)| !present)
				.map(|(name, _)| *name)
				.collect();
			if !gone.is_empty() {
				let mut pending = self.pending.lock().expect("pending objects");
				for (id, _, file) in &adds {
					if matches!(file, DirEntry::File { file_manifest, .. } if gone.contains(file_manifest))
					{
						pending.remove(&(entry, *id));
						absent.push(*id);
					}
				}
			}
			if !absent.is_empty() {
				return Err(StoreError::Missing(absent));
			}
			for (_, path, file) in &adds {
				tree.set(&nodes, path, file.clone())
					.await
					.map_err(store_error)?;
			}
			tree.set(&nodes, &head_path(entry), head_file.clone())
				.await
				.map_err(store_error)?;
			let (root_dir, _) = tree.write(&nodes, epoch).await.map_err(store_error)?;
			let record = next_root(&head, &self.drive, epoch, root_dir, now());
			let (outcome, record, _): (CommitOutcome, _, ObjectName) = {
				let committed = commit_root_leased(
					self.drive.store.as_ref(),
					&keyring,
					&device_keys.signing,
					record,
					Some(head.tag.clone()),
					CommitContext {
						expected_epoch: head.record.authority_epoch,
						..CommitContext::default()
					},
					&mut OsEntropy,
					lease,
				)
				.await;
				let (outcome, record, sealed) = match committed {
					Err(BackupError::LeaseLapsed) => {
						if let Some(lease) = lease {
							lease.refence_if_lapsed().await.map_err(store_error)?;
						}
						continue;
					}
					other => other.map_err(store_error)?,
				};
				(outcome, record, sealed.name)
			};
			if let CommitOutcome::Committed { .. } = outcome {
				self.seen.fetch_max(record.version.0, Ordering::Relaxed);
				let mut pending = self.pending.lock().expect("pending objects");
				for id in new.references.iter().chain(std::iter::once(&new.record)) {
					pending.remove(&(entry, *id));
				}
				return Ok(HeadRef {
					version,
					record: new.record,
					seq: new.seq,
					epoch: new.epoch,
					holder: new.holder,
				});
			}
		}
		Err(StoreError::Unreachable(format!(
			"lost {MAX_COMMIT_ATTEMPTS} root races in a row"
		)))
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use std::time::Duration;

	use sd_backup::{
		drive::CreateOptions,
		keys::MemKeyProvider,
		store::{bucket::BucketStore, memory::MemBucket, BackupStore},
		testing::{Op, RecordingBucket},
	};
	use sd_backup_format::ids::{DeviceId, Incarnation};
	use uuid::Uuid;

	use super::*;
	use crate::ops::worktree_snapshot::store::BytesSource;
	use crate::ops::worktree_snapshot::store_conformance;

	const SPACE: [u8; 16] = [
		0x01, 0x93, 0x8a, 0x5e, 0x7c, 0x3b, 0x7d, 0x4e, 0x8f, 0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc,
		0xde,
	];

	async fn drive_on(bucket: Arc<dyn sd_backup::store::bucket::ObjectBucket>) -> Drive {
		let store: Arc<dyn BackupStore> = Arc::new(BucketStore::new(bucket, "drive"));
		let keys = Arc::new(MemKeyProvider::new());
		let device = DeviceId::new("studio").unwrap();
		keys.insert_device(device.clone(), MemKeyProvider::test_device_keys("studio"));
		let drive = Drive::new(store, keys, SPACE, Incarnation(1), device).unwrap();
		drive.create(CreateOptions::default()).await.unwrap();
		drive
	}

	#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
	async fn drive_store_conforms() {
		store_conformance::run(|| {
			tokio::task::block_in_place(|| {
				tokio::runtime::Handle::current().block_on(async {
					DriveSnapshotStore::new(drive_on(Arc::new(MemBucket::new())).await)
				})
			})
		})
		.await;
	}

	#[tokio::test]
	async fn drive_store_backend_never_sees_plaintext() {
		let bucket = Arc::new(RecordingBucket::new(MemBucket::new()));
		let store = DriveSnapshotStore::new(drive_on(bucket.clone()).await);
		store_conformance::no_plaintext_reaches_backend(&store, || {
			bucket
				.requests()
				.into_iter()
				.map(|r| r.body.to_vec())
				.collect()
		})
		.await;
	}

	fn fast_leases() -> LeaseTiming {
		LeaseTiming::default().with_wait(Duration::from_millis(300), Duration::from_millis(50))
	}

	async fn put_bytes(store: &DriveSnapshotStore, entry: EntryKey, bytes: &[u8]) -> ObjectId {
		let id = ObjectId::of(bytes);
		store
			.put(
				entry,
				id,
				ObjectKind::FileContent,
				&BytesSource(bytes.to_vec()),
			)
			.await
			.unwrap();
		id
	}

	fn first_head(record: ObjectId) -> NewHead {
		NewHead {
			record,
			seq: 1,
			epoch: 0,
			holder: "studio".into(),
			references: Vec::new(),
		}
	}

	#[tokio::test]
	async fn a_head_commit_holds_a_write_lease_around_its_root_commit() {
		let bucket = Arc::new(RecordingBucket::new(MemBucket::new()));
		let store = DriveSnapshotStore::new(drive_on(bucket.clone()).await);
		let entry = EntryKey(Uuid::new_v4());
		let record = put_bytes(&store, entry, b"record").await;
		bucket.clear();
		store
			.commit_head(entry, HeadExpect::Absent, first_head(record))
			.await
			.unwrap();

		let requests = bucket.requests();
		let take = requests
			.iter()
			.position(|r| r.op == Op::Put && r.key.contains("/leases/write-"))
			.expect("a write lease is taken");
		let lease = requests[take].key.clone();
		let read = requests
			.iter()
			.position(|r| r.op == Op::Get && r.key.ends_with("head/root"))
			.expect("the root head is read");
		let commit = requests
			.iter()
			.rposition(|r| r.op == Op::Put && r.key.ends_with("head/root"))
			.expect("the root head is committed");
		let release = requests
			.iter()
			.rposition(|r| r.op == Op::Delete && r.key == lease)
			.expect("the lease is released");
		assert!(
			take < read,
			"the lease comes before the first read of the head"
		);
		assert!(commit < release, "the lease is held until the root commits");
	}

	#[tokio::test]
	async fn a_head_commit_waits_for_a_running_collector() {
		let drive = drive_on(Arc::new(MemBucket::new())).await;
		let backend = drive.store.clone();
		let store = DriveSnapshotStore::new(drive).with_lease_timing(fast_leases());
		let entry = EntryKey(Uuid::new_v4());
		let record = put_bytes(&store, entry, b"record").await;

		backend.put_lease("gc-running").await.unwrap();
		assert!(matches!(
			store
				.commit_head(entry, HeadExpect::Absent, first_head(record))
				.await,
			Err(StoreError::Unreachable(_))
		));
		assert_eq!(store.read_head(entry).await.unwrap(), None);

		backend.delete_lease("gc-running").await.unwrap();
		store
			.commit_head(entry, HeadExpect::Absent, first_head(record))
			.await
			.unwrap();
		assert_eq!(
			store.read_head(entry).await.unwrap().unwrap().record,
			record
		);
	}

	#[tokio::test]
	async fn a_held_upload_a_collector_removed_is_put_again() {
		let drive = drive_on(Arc::new(MemBucket::new())).await;
		let backend = drive.store.clone();
		let store = DriveSnapshotStore::new(drive);
		let entry = EntryKey(Uuid::new_v4());
		let record = put_bytes(&store, entry, b"record held across a collection").await;
		let Some(DirEntry::File { file_manifest, .. }) = store.pending(entry, &record) else {
			panic!("the put is held until a head names it");
		};
		backend.delete_object(&file_manifest).await.unwrap();

		assert_eq!(
			store
				.commit_head(entry, HeadExpect::Absent, first_head(record))
				.await,
			Err(StoreError::Missing(vec![record]))
		);
		assert_eq!(store.read_head(entry).await.unwrap(), None);
		assert!(store.pending(entry, &record).is_none());

		let receipt = store
			.put(
				entry,
				record,
				ObjectKind::FileContent,
				&BytesSource(b"record held across a collection".to_vec()),
			)
			.await
			.unwrap();
		assert!(receipt.stored, "the object is uploaded again");
		store
			.commit_head(entry, HeadExpect::Absent, first_head(record))
			.await
			.unwrap();
		let mut read = Vec::new();
		tokio::io::AsyncReadExt::read_to_end(
			&mut store.get(entry, record).await.unwrap(),
			&mut read,
		)
		.await
		.unwrap();
		assert_eq!(read, b"record held across a collection");
	}
}
