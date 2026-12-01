//! # Revocation
//!
//! A device is revoked by a new device list version without it, signed by a
//! listed device and carrying the root position the revoker verified as
//! `root_basis`. Readers then reject the removed device's roots above that
//! position.
//!
//! On a plain bucket the removed device's key can still sign a sibling of
//! any version that listed it until it loses write access, so revocation is
//! complete only after the bucket write credentials are rotated, and new
//! writes are out of its reach only after a drive key rotation. The outcome
//! says both. On a hosted backend the device's registration and tokens must
//! be revoked before the removal commits; that is the hosted provider's job,
//! so a hosted removal is refused here.

use sd_backup_format::ids::{DeviceId, ObjectName, Version};
use sd_backup_format::model::RootBasis;

use super::registry::Devices;
use super::{DeviceError, Result};
use crate::store::StoreKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokeOutcome {
	pub name: ObjectName,
	pub version: Version,
	/// The store is a plain bucket: rotate its write credentials, or the
	/// removed device can still publish a sibling version.
	pub rotate_bucket_credentials: bool,
	/// Rotate the drive key so new objects are unreadable to the removed
	/// device. Its old wrapped keys stay in the store, since a copy may
	/// already exist.
	pub rotate_drive_key: bool,
}

impl Devices {
	pub(super) fn refuse_hosted_removal(&self) -> Result<()> {
		match self.store.info().kind {
			StoreKind::Bucket => Ok(()),
			StoreKind::Cloud => Err(DeviceError::HostedRevocation),
		}
	}

	/// Approve and rotate write wraps one at a time. A hosted store takes
	/// them only as one create-only batch, so a partial write there would
	/// list a device it cannot open, or leave a rotation half done.
	pub(super) fn refuse_hosted_wraps(&self) -> Result<()> {
		match self.store.info().kind {
			StoreKind::Bucket => Ok(()),
			StoreKind::Cloud => Err(DeviceError::HostedWraps),
		}
	}

	/// Removes `target` from the device list.
	///
	/// `basis` is the root position this device verified as highest. When
	/// it is `None` the root head is read and accepted first.
	pub async fn revoke_device(
		&self,
		target: &DeviceId,
		basis: Option<RootBasis>,
	) -> Result<RevokeOutcome> {
		if target == &self.device {
			return Err(DeviceError::SelfRemoval);
		}
		self.refuse_hosted_removal()?;
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		let basis = match basis {
			Some(b) => b,
			None => self.root_basis(&keyring).await?,
		};
		for _ in 0..super::registry::COMMIT_ATTEMPTS {
			let view = self.ordinary_base(&keyring, &keys).await?;
			let cur = view.current().expect("ordinary base has a current version");
			let parent = view.held.list(&cur).expect("held").clone();
			if parent.device(target).is_none() {
				return Err(DeviceError::UnknownDevice(target.clone()));
			}
			let number = Self::next(parent.version)?;
			let devices = parent
				.devices
				.iter()
				.filter(|e| &e.device_id != target)
				.cloned()
				.collect();
			let mut list = self.draft((&cur, &parent), number, devices);
			list.root_basis = Some(basis.clone());
			if let Some(name) = self
				.commit(&keyring, &keys.signing, list, number, &view)
				.await?
			{
				tracing::info!(device = %target.as_str(), version = number.0, "revoked device");
				return Ok(RevokeOutcome {
					name,
					version: number,
					rotate_bucket_credentials: self.store.info().kind == StoreKind::Bucket,
					rotate_drive_key: true,
				});
			}
		}
		Err(DeviceError::RetriesExhausted(
			super::registry::COMMIT_ATTEMPTS,
		))
	}
}
