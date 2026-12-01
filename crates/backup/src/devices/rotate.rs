//! # Drive key rotation
//!
//! Rotation adds epoch n + 1 to the keyring and wraps every epoch to each
//! device that stays. A revoked device gets no wrap of the new epoch, so
//! objects written after rotation are unreadable to it. Files are re-keyed
//! when they are next written; nothing is re-encrypted in place.
//!
//! Rotation is never gated, because revocation depends on it. It writes the
//! wraps before it stores the new keyring locally, so no root can name the
//! new epoch before the devices that stay can read it. Rewriting a recovery
//! blob needs the recovery key, which this device does not hold under the
//! current custody model, so a drive with a recovery blob keeps the old one
//! until the owner re-seals it.

use bytes::Bytes;

use sd_backup_format::canonical::canonicalize;
use sd_backup_format::entropy::{random, OsEntropy};
use sd_backup_format::ids::{DeviceId, Epoch};
use sd_backup_format::keys::{DriveKey, Keyring};
use sd_backup_format::model::DeviceEntry;
use sd_backup_format::wrap::{wrap_drive_key, WrapBinding};

use super::registry::Devices;
use super::{DeviceError, Result};
use crate::keys::DeviceKeys;

impl Devices {
	/// Rotates the drive key to a new epoch and wraps the whole keyring to
	/// this device and every device in `keep`, each of which must be listed
	/// in the current version.
	pub async fn rotate(&self, keep: &[DeviceId]) -> Result<Epoch> {
		let mut keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		let view = self.refresh_with(&keyring).await?;
		if view.forked() {
			return Err(DeviceError::Forked);
		}
		let current = view.current_list().ok_or(DeviceError::NoVerifiedVersion)?;
		if current.device(&self.device) != Some(&Self::own_entry(&keys, &self.device)) {
			return Err(DeviceError::NotListed);
		}
		let mut recipients: Vec<DeviceEntry> = vec![Self::own_entry(&keys, &self.device)];
		for id in keep {
			let e = current
				.device(id)
				.ok_or_else(|| DeviceError::UnknownDevice(id.clone()))?;
			if !recipients.iter().any(|r| r.device_id == e.device_id) {
				recipients.push(e.clone());
			}
		}
		let (top, _) = keyring
			.current()
			.ok_or(DeviceError::Backup(crate::BackupError::NoKeyring))?;
		let epoch = Epoch(
			top.0
				.checked_add(1)
				.ok_or(DeviceError::Overflow(sd_backup_format::ids::Version(top.0)))?,
		);
		keyring.insert(epoch, DriveKey::from_bytes(random(&mut OsEntropy)));
		for r in &recipients {
			self.wrap_all(&keyring, &keys, r).await?;
		}
		self.keys
			.store_keyring(&self.drive, self.incarnation, &keyring)
			.await?;
		tracing::info!(
			epoch = epoch.0,
			devices = recipients.len(),
			"rotated drive key"
		);
		Ok(epoch)
	}

	/// Wraps every epoch of `keyring` to `recipient` and stores the wraps.
	pub(super) async fn wrap_all(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		recipient: &DeviceEntry,
	) -> Result<()> {
		for (epoch, key) in keyring.epochs() {
			let wrapped = wrap_drive_key(
				WrapBinding {
					drive: &self.drive,
					incarnation: self.incarnation,
					epoch,
					recipient: &recipient.device_id,
				},
				key,
				&recipient.wrapping_public_key,
				&self.device,
				&keys.signing,
				&mut OsEntropy,
			)?;
			self.store
				.put_wrapped_key(
					self.incarnation,
					&recipient.device_id,
					epoch,
					Bytes::from(canonicalize(&wrapped)?.into_bytes()),
				)
				.await?;
		}
		Ok(())
	}
}
