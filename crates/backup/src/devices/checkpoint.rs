//! # Verified-chain checkpoint
//!
//! A [`Devices`](super::Devices) judges the device list from the objects it
//! holds and the heads it saw. That state lives in memory, so without a
//! checkpoint a restarted daemon starts again from whatever head the store
//! serves and forgets a removal the store has since rolled back. A
//! [`ChainStore`] keeps it across restarts.
//!
//! A [`ChainRecord`] holds the device list objects exactly as the store
//! served them, the root records cited as roots, the heads seen, and on a
//! hosted backend the committed copy numbers. Every part of it only grows,
//! so a save merges into what is stored and never drops anything, and any
//! number of `Devices` for one drive can share one store. A loaded object
//! is checked against its name and opened again with the keyring, so the
//! record can never vouch for a version this device could not open itself.
//!
//! ## Example
//! ```rust
//! use sd_backup::devices::checkpoint::{ChainRecord, ChainStore, MemChainStore};
//! use sd_backup_format::ids::{DriveId, Incarnation};
//!
//! # async fn run() -> Result<(), sd_backup::devices::DeviceError> {
//! let store = MemChainStore::default();
//! let drive = DriveId::parse("01890a5d-ac96-7b4e-8000-0000000000aa").unwrap();
//! store.save(&drive, Incarnation(1), &ChainRecord::default()).await?;
//! assert!(store.load(&drive, Incarnation(1)).await?.is_some());
//! # Ok(())
//! # }
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use sd_backup_format::ids::{DriveId, Incarnation, ObjectName};
use sd_backup_format::model::RootRecord;

use super::{DeviceError, Result};

/// What one device has fetched and judged for one drive incarnation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainRecord {
	/// Device list objects as the store served them, by name.
	#[serde(with = "object_bytes")]
	pub objects: BTreeMap<ObjectName, Bytes>,
	/// Root records cited as roots, by name.
	pub roots: BTreeMap<ObjectName, RootRecord>,
	/// Versions read as the head once their walk finished.
	pub sighted: BTreeSet<ObjectName>,
	/// On a hosted backend, the committed head number of each copy.
	pub committed: Option<BTreeMap<ObjectName, u32>>,
	/// The highest root version seen, where the next head search starts.
	pub root_hint: u32,
}

impl ChainRecord {
	/// Adds everything `other` holds. Nothing already held is replaced, so
	/// merging in either order gives the same record.
	pub fn merge(&mut self, other: ChainRecord) {
		for (name, bytes) in other.objects {
			self.objects.entry(name).or_insert(bytes);
		}
		for (name, root) in other.roots {
			self.roots.entry(name).or_insert(root);
		}
		self.sighted.extend(other.sighted);
		if let Some(theirs) = other.committed {
			let ours = self.committed.get_or_insert_with(BTreeMap::new);
			for (name, n) in theirs {
				ours.entry(name).or_insert(n);
			}
		}
		self.root_hint = self.root_hint.max(other.root_hint);
	}

	/// Whether `other` holds anything this record does not.
	pub fn adds(&self, other: &ChainRecord) -> bool {
		other.objects.keys().any(|n| !self.objects.contains_key(n))
			|| other.roots.keys().any(|n| !self.roots.contains_key(n))
			|| !other.sighted.is_subset(&self.sighted)
			|| other.committed.as_ref().is_some_and(|theirs| {
				let ours = self.committed.as_ref();
				theirs
					.keys()
					.any(|n| !ours.is_some_and(|o| o.contains_key(n)))
			}) || other.root_hint > self.root_hint
	}
}

/// Durable storage for [`ChainRecord`]s, one per drive incarnation.
#[async_trait]
pub trait ChainStore: Send + Sync {
	async fn load(&self, drive: &DriveId, incarnation: Incarnation) -> Result<Option<ChainRecord>>;

	/// Merges `record` into the stored one, which only ever grows.
	async fn save(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		record: &ChainRecord,
	) -> Result<()>;
}

/// Records held in memory, for tests. Dropping it is a lost disk.
#[derive(Default)]
pub struct MemChainStore(Mutex<HashMap<(DriveId, Incarnation), ChainRecord>>);

#[async_trait]
impl ChainStore for MemChainStore {
	async fn load(&self, drive: &DriveId, incarnation: Incarnation) -> Result<Option<ChainRecord>> {
		Ok(self.0.lock().await.get(&(*drive, incarnation)).cloned())
	}

	async fn save(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		record: &ChainRecord,
	) -> Result<()> {
		self.0
			.lock()
			.await
			.entry((*drive, incarnation))
			.or_default()
			.merge(record.clone());
		Ok(())
	}
}

/// One JSON file per drive incarnation in a directory, replaced atomically
/// and synced before a save returns. Share one value per directory in a
/// process, since its lock is what keeps two saves from losing each other's
/// additions.
pub struct FileChainStore {
	dir: PathBuf,
	lock: Mutex<()>,
}

impl FileChainStore {
	pub fn new(dir: impl Into<PathBuf>) -> Self {
		Self {
			dir: dir.into(),
			lock: Mutex::new(()),
		}
	}

	fn path(&self, drive: &DriveId, incarnation: Incarnation) -> PathBuf {
		self.dir.join(format!("{drive}-{}.json", incarnation.0))
	}

	async fn read(&self, drive: &DriveId, incarnation: Incarnation) -> Result<Option<ChainRecord>> {
		match tokio::fs::read(self.path(drive, incarnation)).await {
			Ok(bytes) => serde_json::from_slice(&bytes)
				.map(Some)
				.map_err(|e| checkpoint(format!("the device list checkpoint is unreadable: {e}"))),
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
			Err(e) => Err(checkpoint(e.to_string())),
		}
	}
}

#[async_trait]
impl ChainStore for FileChainStore {
	async fn load(&self, drive: &DriveId, incarnation: Incarnation) -> Result<Option<ChainRecord>> {
		let _held = self.lock.lock().await;
		self.read(drive, incarnation).await
	}

	async fn save(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		record: &ChainRecord,
	) -> Result<()> {
		let _held = self.lock.lock().await;
		let mut stored = self.read(drive, incarnation).await?.unwrap_or_default();
		if !stored.adds(record) {
			return Ok(());
		}
		stored.merge(record.clone());
		let bytes = serde_json::to_vec(&stored).map_err(|e| checkpoint(e.to_string()))?;
		let (dir, path) = (self.dir.clone(), self.path(drive, incarnation));
		tokio::task::spawn_blocking(move || -> std::io::Result<()> {
			use std::io::Write;
			std::fs::create_dir_all(&dir)?;
			let tmp = path.with_extension("json.part");
			let mut file = std::fs::File::create(&tmp)?;
			file.write_all(&bytes)?;
			file.sync_all()?;
			std::fs::rename(&tmp, &path)?;
			// The rename is durable only once the directory is.
			#[cfg(unix)]
			std::fs::File::open(&dir)?.sync_all()?;
			Ok(())
		})
		.await
		.map_err(|e| checkpoint(e.to_string()))?
		.map_err(|e| checkpoint(e.to_string()))
	}
}

fn checkpoint(detail: String) -> DeviceError {
	DeviceError::Checkpoint(detail)
}

mod object_bytes {
	use std::collections::BTreeMap;

	use bytes::Bytes;
	use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

	use sd_backup_format::b64;
	use sd_backup_format::ids::ObjectName;

	pub fn serialize<S: Serializer>(
		objects: &BTreeMap<ObjectName, Bytes>,
		s: S,
	) -> Result<S::Ok, S::Error> {
		objects
			.iter()
			.map(|(n, b)| (*n, b64::encode(b)))
			.collect::<BTreeMap<_, _>>()
			.serialize(s)
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(
		d: D,
	) -> Result<BTreeMap<ObjectName, Bytes>, D::Error> {
		BTreeMap::<ObjectName, String>::deserialize(d)?
			.into_iter()
			.map(|(n, text)| {
				b64::decode(&text)
					.map(|b| (n, Bytes::from(b)))
					.map_err(D::Error::custom)
			})
			.collect()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn drive() -> DriveId {
		DriveId::parse("01890a5d-ac96-7b4e-8000-0000000000aa").unwrap()
	}

	fn record(objects: &[&'static [u8]], sighted: &[&'static [u8]], hint: u32) -> ChainRecord {
		let name = |b: &[u8]| sd_backup_format::object::name_of(b);
		ChainRecord {
			objects: objects
				.iter()
				.map(|b| (name(b), Bytes::from_static(b)))
				.collect(),
			sighted: sighted.iter().map(|b| name(b)).collect(),
			root_hint: hint,
			..ChainRecord::default()
		}
	}

	#[test]
	fn merging_only_adds() {
		let mut one = record(&[b"v1", b"v2"], &[b"v2"], 4);
		let two = record(&[b"v2", b"v3"], &[b"v3"], 2);
		assert!(one.adds(&two));
		one.merge(two.clone());
		assert_eq!(one.objects.len(), 3);
		assert_eq!(one.sighted.len(), 2);
		assert_eq!(one.root_hint, 4);
		assert!(!one.adds(&two));
		assert!(!one.adds(&ChainRecord::default()));
	}

	#[tokio::test]
	async fn a_file_store_keeps_every_save_across_values() {
		let dir = tempfile::tempdir().unwrap();
		FileChainStore::new(dir.path())
			.save(&drive(), Incarnation(1), &record(&[b"v1"], &[b"v1"], 1))
			.await
			.unwrap();
		// A second value over the same directory, as after a restart, merges
		// rather than replaces.
		let reopened = FileChainStore::new(dir.path());
		reopened
			.save(&drive(), Incarnation(1), &record(&[b"v2"], &[], 3))
			.await
			.unwrap();
		let held = reopened
			.load(&drive(), Incarnation(1))
			.await
			.unwrap()
			.unwrap();
		assert_eq!(held, {
			let mut both = record(&[b"v1"], &[b"v1"], 1);
			both.merge(record(&[b"v2"], &[], 3));
			both
		});
		assert!(reopened
			.load(&drive(), Incarnation(2))
			.await
			.unwrap()
			.is_none());
	}
}
