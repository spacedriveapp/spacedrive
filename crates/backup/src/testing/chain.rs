//! Test providers for the reader's seams: a device list verifier for
//! straight chains and two key providers.
//!
//! [`LinearChain`] is not the device list rule set. It follows one chain
//! with no forks, repairs or recoveries, which is enough to exercise how
//! the reader uses a verdict. The real verifier implements
//! [`MembershipSource`] in its own module.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;

use sd_backup_format::{
	canonical,
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Version},
	keys::Keyring,
	model::{DeviceList, RootRecord, WrappedKey},
	object::{self, IndexAad, DEFAULT_DECOMPRESSION_CAP},
	sign,
	wrap::{self, WrapBinding},
	FormatError,
};

use crate::restore::{
	KeyringSource, Membership, MembershipSource, ObjectKind, ReadError, StoreHandle,
};
use crate::store::{Head, StoreError};

use super::fixture::TestDevice;

/// A fixed keyring.
pub struct StaticKeys(pub Keyring);

#[async_trait]
impl KeyringSource for StaticKeys {
	async fn keyring(
		&self,
		_drive: &DriveId,
		_incarnation: Incarnation,
	) -> Result<Option<Keyring>, ReadError> {
		Ok(Some(self.0.clone()))
	}
}

/// Unwraps whatever drive keys the store holds for one device, trusting
/// wrapper keys it was given out of band.
pub struct StoreKeys {
	pub store: StoreHandle,
	pub device: TestDevice,
	pub wrappers: BTreeMap<DeviceId, [u8; 32]>,
	/// Epochs to look for, 1 through this.
	pub max_epoch: u32,
}

#[async_trait]
impl KeyringSource for StoreKeys {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, ReadError> {
		let mut ring = Keyring::new();
		for epoch in 1..=self.max_epoch {
			let epoch = Epoch(epoch);
			let Some(bytes) = self
				.store
				.get_wrapped_key(incarnation, &self.device.id, epoch)
				.await?
			else {
				continue;
			};
			let wrapped: WrappedKey =
				canonical::parse(&bytes).map_err(|e| ReadError::Keys(e.to_string()))?;
			let wrapper = self
				.wrappers
				.get(&wrapped.wrapped_by_device_id)
				.ok_or_else(|| ReadError::Keys("wrapped by an unknown device".into()))?;
			let wrapper =
				sign::verifying_key(wrapper).map_err(|e| ReadError::Keys(e.to_string()))?;
			let binding = WrapBinding {
				drive,
				incarnation,
				epoch,
				recipient: &self.device.id,
			};
			let key = wrap::unwrap_drive_key(&wrapped, binding, &self.device.wrapping, &wrapper)
				.map_err(|e| ReadError::Keys(e.to_string()))?;
			ring.insert(epoch, key);
		}
		Ok((!ring.is_empty()).then_some(ring))
	}
}

/// Verifies a device list chain that never forks.
pub struct LinearChain {
	pub store: StoreHandle,
	pub keys: Arc<dyn KeyringSource>,
}

impl LinearChain {
	async fn open(
		&self,
		ring: &Keyring,
		drive: &DriveId,
		incarnation: Incarnation,
		name: &ObjectName,
		version: Version,
	) -> Result<Option<DeviceList>, ReadError> {
		let bytes = match self.store.get_object(name, None).await {
			Ok(bytes) => bytes,
			Err(StoreError::NotFound) => return Ok(None),
			Err(e) => return Err(e.into()),
		};
		open_list(ring, drive, incarnation, name, &bytes, version).map(Some)
	}
}

fn open_list(
	ring: &Keyring,
	drive: &DriveId,
	incarnation: Incarnation,
	name: &ObjectName,
	bytes: &[u8],
	version: Version,
) -> Result<DeviceList, ReadError> {
	let aad = IndexAad::DeviceList {
		drive: *drive,
		incarnation,
		version,
	};
	let json = object::open_index(ring, name, bytes, aad, DEFAULT_DECOMPRESSION_CAP)
		.map_err(|e| ReadError::corrupt(ObjectKind::DeviceList, e))?;
	let list: DeviceList =
		canonical::parse(&json).map_err(|e| ReadError::corrupt(ObjectKind::DeviceList, e))?;
	list.validate()
		.map_err(|e| ReadError::corrupt(ObjectKind::DeviceList, e))?;
	if list.version != version || list.drive_id != *drive || list.incarnation != incarnation {
		return Err(ReadError::Membership("device list position".into()));
	}
	Ok(list)
}

fn signer(list: &DeviceList, of: &DeviceList) -> Result<(), ReadError> {
	let key = list
		.devices
		.iter()
		.find(|d| d.device_id == of.author_device_id)
		.ok_or_else(|| ReadError::Membership("device list author is not listed".into()))?;
	let key = sign::verifying_key(&key.signing_public_key)
		.map_err(|e| ReadError::Membership(e.to_string()))?;
	sign::verify_device_list(of, &key).map_err(|e| ReadError::Membership(e.to_string()))
}

#[async_trait]
impl MembershipSource for LinearChain {
	/// This verifier only answers per-version questions. Tests that need a
	/// verdict on a root's chain read through `ChainMembership`.
	async fn check_head_chain(
		&self,
		_: &DriveId,
		_: Incarnation,
		_: &ObjectName,
		_: &RootRecord,
	) -> Result<(), ReadError> {
		Ok(())
	}

	async fn pinned_root(
		&self,
		_: &DriveId,
		_: Incarnation,
		_: Version,
	) -> Result<Option<ObjectName>, ReadError> {
		Ok(None)
	}

	async fn membership(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		version: Version,
		hash: &ObjectName,
	) -> Result<Membership, ReadError> {
		let ring = self
			.keys
			.keyring(drive, incarnation)
			.await?
			.ok_or_else(|| ReadError::Keys("no keys".into()))?;
		let cited = self
			.open(&ring, drive, incarnation, hash, version)
			.await?
			.ok_or_else(|| ReadError::Membership("cited device list version is missing".into()))?;

		// Down from the cited version to version 1.
		let mut chain = vec![cited.clone()];
		while let Some(parent) = chain.last().and_then(|l| l.parent_hash) {
			let below = Version(chain.last().expect("non-empty").version.0 - 1);
			let list = self
				.open(&ring, drive, incarnation, &parent, below)
				.await?
				.ok_or_else(|| ReadError::Membership("device list parent is missing".into()))?;
			chain.push(list);
		}
		chain.reverse();
		signer(&chain[0], &chain[0])?;
		for pair in chain.windows(2) {
			signer(&pair[0], &pair[1])?;
		}

		// Up from the cited version to the head, collecting removals.
		let head = self
			.store
			.read_head(Head::DeviceList)
			.await?
			.ok_or_else(|| ReadError::Membership("no device list head".into()))?;
		let head_name = object::name_of(&head.bytes);
		let mut head_list = None;
		for v in version.0..version.0 + 4096 {
			match open_list(
				&ring,
				drive,
				incarnation,
				&head_name,
				&head.bytes,
				Version(v),
			) {
				Ok(list) => {
					head_list = Some(list);
					break;
				}
				Err(ReadError::Corrupt {
					error: FormatError::Decrypt,
					..
				}) => continue,
				Err(e) => return Err(e),
			}
		}
		let head_list = head_list
			.ok_or_else(|| ReadError::Membership("device list head does not open".into()))?;
		let mut above = vec![(head_name, head_list)];
		while above.last().expect("non-empty").1.version > version {
			let (_, child) = above.last().expect("non-empty");
			let parent_name = child
				.parent_hash
				.ok_or_else(|| ReadError::Membership("broken device list chain".into()))?;
			let below = Version(child.version.0 - 1);
			let list = self
				.open(&ring, drive, incarnation, &parent_name, below)
				.await?
				.ok_or_else(|| ReadError::Membership("device list parent is missing".into()))?;
			above.push((parent_name, list));
		}
		if above.last().expect("non-empty").0 != *hash {
			return Err(ReadError::Membership(
				"cited version is not on the head's chain".into(),
			));
		}
		above.reverse();
		let mut removals = BTreeMap::new();
		for pair in above.windows(2) {
			let (parent, child) = (&pair[0].1, &pair[1].1);
			signer(parent, child)?;
			for gone in parent
				.devices
				.iter()
				.filter(|d| !child.devices.iter().any(|c| c.device_id == d.device_id))
			{
				let basis = child
					.root_basis
					.as_ref()
					.map_or(Version(u32::MAX), |b| b.version);
				removals
					.entry(gone.device_id.clone())
					.and_modify(|v: &mut Version| *v = (*v).min(basis))
					.or_insert(basis);
			}
		}
		Ok(Membership {
			version,
			signers: cited
				.devices
				.iter()
				.map(|d| (d.device_id.clone(), d.signing_public_key))
				.collect(),
			removals,
			forked: false,
		})
	}
}
