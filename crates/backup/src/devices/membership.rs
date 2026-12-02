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

use super::chain::{self, ForkState};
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

/// A [`MembershipSource`] over one store, judged by the device list chain
/// rules. Calls run one at a time, since each refresh replaces the held
/// state it read.
pub struct ChainMembership {
	store: Arc<dyn BackupStore>,
	keys: Arc<ReadKeys>,
	drives: Mutex<HashMap<(DriveId, Incarnation), Devices>>,
}

impl ChainMembership {
	pub fn new(store: Arc<dyn BackupStore>, keys: Arc<dyn KeyringSource>) -> Self {
		Self {
			store,
			keys: Arc::new(ReadKeys(keys)),
			drives: Mutex::new(HashMap::new()),
		}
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
		let mut drives = self.drives.lock().await;
		let devices = drives.entry((*drive, incarnation)).or_insert_with(|| {
			Devices::new(
				self.store.clone(),
				self.keys.clone(),
				*drive,
				incarnation,
				DeviceId::new(READER).expect("reader id is valid"),
			)
		});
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
}
