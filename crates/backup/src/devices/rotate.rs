//! # Drive key rotation
//!
//! Rotation adds epoch n + 1 to the keyring and wraps it to every device the
//! current version lists. A revoked device is no longer listed, so it gets
//! no wrap of the new epoch and objects written after rotation are
//! unreadable to it. Files are re-keyed when they are next written; nothing
//! is re-encrypted in place.
//!
//! Two devices can start a rotation to the same epoch at once. Wrapped key
//! slots are create-only, and every rotation writes the new epoch's slots in
//! device id order over the same set, the whole listed set, so two
//! rotations built on one version contend for the same first slot. The
//! device that creates it goes on; the other finds the slot taken before it
//! has written anything and stores nothing. Rotating a listed device out is
//! refused because it would break that shared order; revoking it first does
//! the same job. Two rotations built on different versions, with a device
//! list change landing between them, can still contend on different first
//! slots. Then both may lose after writing some slots, and each keeps its
//! keyring as it was.
//!
//! The new key is derived from this device's signing secret, the drive and
//! the epoch, so it is the same on every attempt and needs no local state
//! before it is published. A rotation cut off after some slots were written
//! resumes with that key: every slot holding this device's own wrap of the
//! epoch already holds it. No other device can derive it, a removed one
//! included.
//!
//! Rotation is never gated, because revocation depends on it. It writes the
//! wraps before it stores the new keyring locally, so no root can name the
//! new epoch before the devices that stay can read it. Rewriting a recovery
//! blob needs the recovery key, which this device does not hold under the
//! current custody model, so a drive with a recovery blob keeps the old one
//! until the owner re-seals it.

use bytes::Bytes;

use sd_backup_format::canonical::{canonicalize, parse};
use sd_backup_format::entropy::OsEntropy;
use sd_backup_format::ids::{DeviceId, Epoch};
use sd_backup_format::keys::{DriveKey, Keyring};
use sd_backup_format::model::{DeviceEntry, WrappedKey};
use sd_backup_format::wrap::{wrap_drive_key, WrapBinding};
use zeroize::Zeroizing;

use super::registry::Devices;
use super::{DeviceError, Result};
use crate::keys::DeviceKeys;
use crate::store::SlotWrite;

const ROTATION_KEY_CONTEXT: &str = "spacedrive backup 2026-12 drive key rotation";

impl Devices {
	/// Rotates the drive key to a new epoch and wraps it to every device the
	/// current version lists. `keep` names the devices besides this one that
	/// keep access, and must name every one of them: a listed device left
	/// out is refused with [`DeviceError::NotKept`].
	///
	/// Losing a race to another rotation is [`DeviceError::RotationConflict`]
	/// and leaves this device's keyring as it was; import the winner's epoch
	/// with `import_keys`.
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
		for id in keep {
			if current.device(id).is_none() {
				return Err(DeviceError::UnknownDevice(id.clone()));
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
		// A rotation another device already published is imported rather
		// than replaced. This device's own wrap means an earlier attempt was
		// cut off, and the same key picks it up again.
		if let Some(held) = self
			.store
			.get_wrapped_key(self.incarnation, &self.device, epoch)
			.await?
		{
			let own = Self::own_entry(&keys, &self.device);
			if !self.own_wrap(&held, &keys, &own, epoch) {
				return Err(DeviceError::RotationPending(epoch));
			}
			tracing::info!(epoch = epoch.0, "resuming an interrupted rotation");
		}
		let mut recipients: Vec<DeviceEntry> = current.devices.clone();
		recipients.sort_by(|a, b| a.device_id.cmp(&b.device_id));
		if let Some(left) = recipients
			.iter()
			.find(|r| r.device_id != self.device && !keep.contains(&r.device_id))
		{
			return Err(DeviceError::NotKept(left.device_id.clone()));
		}

		let key = self.rotation_key(&keys, epoch);
		for (i, r) in recipients.iter().enumerate() {
			let bytes = self.seal_wrap(&keys, r, epoch, &key)?;
			let wrote = self
				.store
				.create_wrapped_key(self.incarnation, &r.device_id, epoch, bytes.clone())
				.await?;
			let ours = match &wrote {
				SlotWrite::Created => true,
				SlotWrite::Taken(held) => self.own_wrap(held, &keys, r, epoch),
			};
			if !ours {
				if i > 0 {
					tracing::warn!(
						epoch = epoch.0,
						written = i,
						"a rotation lost a wrapped key slot after it had written others"
					);
				}
				return Err(DeviceError::RotationConflict(epoch));
			}
		}
		keyring.insert(epoch, key);
		// Older epochs normally have slots already; this fills any a store
		// lost. A taken slot holds a wrap someone made earlier and is left.
		for r in &recipients {
			for (e, k) in keyring.epochs().filter(|(e, _)| *e != epoch) {
				let bytes = self.seal_wrap(&keys, r, e, k)?;
				self.store
					.create_wrapped_key(self.incarnation, &r.device_id, e, bytes)
					.await?;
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
	/// A slot already holding this device's own wrap, from an earlier
	/// attempt of the same change, counts as written. One holding another
	/// device's wrap is [`DeviceError::WrapTaken`].
	pub(super) async fn wrap_all(
		&self,
		keyring: &Keyring,
		keys: &DeviceKeys,
		recipient: &DeviceEntry,
	) -> Result<()> {
		for (epoch, key) in keyring.epochs() {
			let bytes = self.seal_wrap(keys, recipient, epoch, key)?;
			match self
				.store
				.create_wrapped_key(self.incarnation, &recipient.device_id, epoch, bytes)
				.await?
			{
				SlotWrite::Created => {}
				SlotWrite::Taken(held) => {
					if !self.own_wrap(&held, keys, recipient, epoch) {
						return Err(DeviceError::WrapTaken(recipient.device_id.clone(), epoch));
					}
				}
			}
		}
		Ok(())
	}

	/// Whether a stored wrap is one this device made for `recipient` at
	/// `epoch`, checked by its signature. The stored bytes come from the
	/// store, so the wrapper id they name proves nothing on its own.
	fn own_wrap(
		&self,
		bytes: &[u8],
		keys: &DeviceKeys,
		recipient: &DeviceEntry,
		epoch: Epoch,
	) -> bool {
		signed_wrap(
			bytes,
			WrapBinding {
				drive: &self.drive,
				incarnation: self.incarnation,
				epoch,
				recipient: &recipient.device_id,
			},
			&recipient.wrapping_public_key,
			&self.device,
			&keys.signing.verifying_key(),
		)
	}

	/// The drive key this device mints for `epoch`.
	fn rotation_key(&self, keys: &DeviceKeys, epoch: Epoch) -> DriveKey {
		let mut material = Zeroizing::new(Vec::with_capacity(32 + 16 + 8));
		material.extend_from_slice(&keys.signing.to_bytes());
		material.extend_from_slice(self.drive.as_bytes());
		material.extend_from_slice(&self.incarnation.0.to_be_bytes());
		material.extend_from_slice(&epoch.0.to_be_bytes());
		DriveKey::from_bytes(blake3::derive_key(ROTATION_KEY_CONTEXT, &material))
	}

	fn seal_wrap(
		&self,
		keys: &DeviceKeys,
		recipient: &DeviceEntry,
		epoch: Epoch,
		key: &DriveKey,
	) -> Result<Bytes> {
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
		Ok(Bytes::from(canonicalize(&wrapped)?.into_bytes()))
	}
}

/// Whether `bytes` is a wrap for exactly `binding`, sealed to
/// `recipient_wrapping_key` and signed by `wrapper` with `wrapper_key`. Only
/// the signature makes this true, never the ids the record names.
pub(crate) fn signed_wrap(
	bytes: &[u8],
	binding: WrapBinding<'_>,
	recipient_wrapping_key: &[u8; 32],
	wrapper: &DeviceId,
	wrapper_key: &ed25519_dalek::VerifyingKey,
) -> bool {
	let Ok(wrap) = parse::<WrappedKey>(bytes) else {
		return false;
	};
	let Ok(signature) = <[u8; 64]>::try_from(wrap.signature.as_slice()) else {
		return false;
	};
	&wrap.device_id == binding.recipient
		&& wrap.incarnation == binding.incarnation
		&& wrap.epoch == binding.epoch
		&& &wrap.wrapped_by_device_id == wrapper
		&& wrapper_key
			.verify_strict(
				&binding.signed_message(recipient_wrapping_key, &wrap.wrapped_key),
				&ed25519_dalek::Signature::from_bytes(&signature),
			)
			.is_ok()
}
