//! The device list verifier backup readers use.
//!
//! [`ChainMembership`] answers the reader's question about a cited device
//! list version with the same chain rules the writer judges by: it fetches
//! the head line and the cited version, judges everything held, and derives
//! the signers and removal windows from [`chain::cited_membership`]. It only
//! reads, so it holds no device keys and never commits.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use sd_backup_format::ids::{DeviceId, DriveId, Incarnation, ObjectName, Version};
use sd_backup_format::keys::Keyring;
use sd_backup_format::model::RootRecord;

use super::chain::{self, ForkState};
use super::checkpoint::ChainStore;
use super::registry::Devices;
use crate::keys::{DeviceKeys, KeyError, KeyProvider};
use crate::restore::{KeyringSource, Membership, MembershipSource, ObjectKind, ReadError};
use crate::store::BackupStore;

/// The id a read-only [`Devices`] carries. It signs nothing, so the id is
/// never written anywhere.
const READER: &str = "reader";

/// Keys for a reader: the keyring only, and no device keys, so any commit
/// attempt fails before it signs.
struct ReadKeys(Arc<dyn KeyringSource>);

#[async_trait]
impl KeyProvider for ReadKeys {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, KeyError> {
		self.0
			.keyring(drive, incarnation)
			.await
			.map_err(|e| KeyError::Storage(e.to_string()))
	}

	async fn store_keyring(
		&self,
		_: &DriveId,
		_: Incarnation,
		_: &Keyring,
	) -> Result<(), KeyError> {
		Err(KeyError::Unavailable)
	}

	async fn device_keys(&self, _: &DeviceId) -> Result<Option<DeviceKeys>, KeyError> {
		Ok(None)
	}
}

/// Everything a reader has fetched and judged per drive incarnation. Share
/// one across readers so a version seen once, such as a removal, stays
/// known when the store later serves an older head. Calls run one at a
/// time, since each refresh replaces the held state it read.
#[derive(Default)]
pub struct Sightings(Mutex<HashMap<(DriveId, Incarnation), Devices>>);

/// A [`MembershipSource`] over one store, judged by the device list chain
/// rules.
pub struct ChainMembership {
	store: Arc<dyn BackupStore>,
	keys: Arc<ReadKeys>,
	sightings: Arc<Sightings>,
	checkpoint: Option<Arc<dyn ChainStore>>,
}

impl ChainMembership {
	/// A verifier that keeps what it sees only for its own lifetime.
	pub fn new(store: Arc<dyn BackupStore>, keys: Arc<dyn KeyringSource>) -> Self {
		Self::with_sightings(store, keys, Arc::default())
	}

	/// A verifier that reads and adds to `sightings`, fetching through its
	/// own store.
	pub fn with_sightings(
		store: Arc<dyn BackupStore>,
		keys: Arc<dyn KeyringSource>,
		sightings: Arc<Sightings>,
	) -> Self {
		Self {
			store,
			keys: Arc::new(ReadKeys(keys)),
			sightings,
			checkpoint: None,
		}
	}

	/// Keeps what this verifier sees in `store` as well, and starts each
	/// drive from what an earlier run kept there. It applies when the
	/// sightings first take up a drive.
	pub fn with_checkpoint(mut self, store: Arc<dyn ChainStore>) -> Self {
		self.checkpoint = Some(store);
		self
	}
}

impl ChainMembership {
	/// The held state for one drive incarnation, pointed at this verifier's
	/// store and keys.
	fn devices<'a>(
		&self,
		drives: &'a mut HashMap<(DriveId, Incarnation), Devices>,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> &'a mut Devices {
		let devices = drives.entry((*drive, incarnation)).or_insert_with(|| {
			let devices = Devices::new(
				self.store.clone(),
				self.keys.clone(),
				*drive,
				incarnation,
				DeviceId::new(READER).expect("reader id is valid"),
			);
			match &self.checkpoint {
				Some(store) => devices.with_checkpoint(store.clone()),
				None => devices,
			}
		});
		// Sightings outlive any one backend: a reader whose credentials were
		// replaced fetches through its own store, never the first reader's.
		devices.store = self.store.clone();
		devices.keys = self.keys.clone();
		devices
	}
}

fn invalid(reason: impl Into<String>) -> ReadError {
	ReadError::Invalid {
		kind: ObjectKind::DeviceList,
		reason: reason.into(),
	}
}

#[async_trait]
impl MembershipSource for ChainMembership {
	async fn membership(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		version: Version,
		hash: &ObjectName,
	) -> Result<Membership, ReadError> {
		let mut drives = self.sightings.0.lock().await;
		let devices = self.devices(&mut drives, drive, incarnation);
		devices
			.fetch_named(*hash)
			.await
			.map_err(|e| invalid(e.to_string()))?;
		let view = devices
			.refresh()
			.await
			.map_err(|e| invalid(e.to_string()))?;
		let chain = devices.chain(&view.held);
		let fork = ForkState::compute(&chain);
		let cited = chain::cited_membership(&chain, &fork, hash, version).ok_or_else(|| {
			invalid(format!(
				"cited version {} is not a valid version on the line this device reads",
				version.0
			))
		})?;
		Ok(Membership {
			version,
			signers: cited.signers,
			removals: cited
				.removals
				.into_iter()
				.map(|(id, b)| (id, Version(b)))
				.collect(),
			forked: cited.forked,
		})
	}

	async fn check_head_chain(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		head: &ObjectName,
		record: &RootRecord,
	) -> Result<(), ReadError> {
		let keyring = self
			.keys
			.0
			.keyring(drive, incarnation)
			.await?
			.ok_or_else(|| ReadError::Keys("this device holds no key for the drive".into()))?;
		let mut drives = self.sightings.0.lock().await;
		let devices = self.devices(&mut drives, drive, incarnation);
		devices.cite_root(*head, record.clone());
		devices
			.hold_head_chain(&keyring, *head, record)
			.await
			.map_err(|e| invalid(e.to_string()))?;
		let view = devices
			.refresh()
			.await
			.map_err(|e| invalid(e.to_string()))?;
		let chain = devices.chain(&view.held);
		// A forked list has no verdict on roots; the author check refuses a
		// newer head while it lasts.
		if chain::root_accepted(&chain, &view.fork, head) == Some(false)
			|| chain::replaces_removal_basis(&chain, head, record)
		{
			return Err(ReadError::invalid(
				ObjectKind::Root,
				"the head root, or a root below it, is refused under the device list",
			));
		}
		Ok(())
	}

	async fn pinned_root(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		version: Version,
	) -> Result<Option<ObjectName>, ReadError> {
		let mut drives = self.sightings.0.lock().await;
		let devices = self.devices(&mut drives, drive, incarnation);
		let view = devices
			.refresh()
			.await
			.map_err(|e| invalid(e.to_string()))?;
		let chain = devices.chain(&view.held);
		match chain::pinned_root(&chain, version) {
			chain::Pin::Absent => Ok(None),
			chain::Pin::Root(name) => Ok(Some(name)),
			chain::Pin::Conflict => Err(ReadError::invalid(
				ObjectKind::Root,
				format!(
					"device removals pin different roots at version {}",
					version.0
				),
			)),
		}
	}
}
