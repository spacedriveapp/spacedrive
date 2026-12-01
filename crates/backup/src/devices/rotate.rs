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
		self.refuse_hosted_wraps()?;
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
		// A rotation another device already published, or one this device
		// started and lost, is imported rather than replaced.
		if self
			.store
			.get_wrapped_key(self.incarnation, &self.device, epoch)
			.await?
			.is_some()
		{
			return Err(DeviceError::RotationPending(epoch));
		}
		keyring.insert(epoch, DriveKey::from_bytes(random(&mut OsEntropy)));
		let mut written = Vec::new();
		for r in &recipients {
			written.extend(self.wrap_all(&keyring, &keys, r).await?);
		}
		// Wrap slots are overwritten in place, so two rotations that raced
		// show up as slots holding the other writer's bytes. The loser keeps
		// nothing locally and never writes under the new epoch.
		for (id, e, bytes) in &written {
			let now = self.store.get_wrapped_key(self.incarnation, id, *e).await?;
			if now.as_ref() != Some(bytes) {
				return Err(DeviceError::RotationConflict(epoch));
			}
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
	) -> Result<Vec<(DeviceId, Epoch, Bytes)>> {
		let mut written = Vec::new();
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
			let bytes = Bytes::from(canonicalize(&wrapped)?.into_bytes());
			self.store
				.put_wrapped_key(self.incarnation, &recipient.device_id, epoch, bytes.clone())
				.await?;
			written.push((recipient.device_id.clone(), epoch, bytes));
		}
		Ok(written)
	}
}
