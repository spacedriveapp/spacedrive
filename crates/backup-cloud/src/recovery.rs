//! # Recovery uploads and recovery attach
//!
//! A recovery blob is never sent alone. Next to it goes a proof key derived
//! from the recovery key, which the server keeps as a verifier. A device
//! that later attaches with the recovery key proves it knows the key by a
//! MAC under that proof key, and the server checks the MAC without ever
//! learning the recovery key itself.
//!
//! The proof key opens nothing on its own, but anyone holding it can pass
//! the server's check, so it is handled like a secret: derived when a
//! request needs it, dropped with the request, and never logged, stored or
//! exported. [`RecoveryProofKey`] has no `Display`, prints as
//! `RecoveryProofKey(..)` and zeroes its bytes on drop. Serializing it is
//! allowed only into a request body.

use std::sync::Arc;

use reqwest::Method;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tracing::info;
use zeroize::Zeroizing;

use sd_backup_format::{
	b64,
	entropy::OsEntropy,
	ids::{DeviceId, DriveId, Incarnation},
	keys::Keyring,
	model::RecoveryBlob,
	recovery::{open_recovery, seal_recovery, RecoveryKey},
	wrap::{wrap_drive_key, WrapBinding},
};

use crate::account::Account;
use crate::drives::new_format_id;
use crate::http::Request;
use crate::keyring::encode_ring;
use crate::secrets::{names, DriveEntry};
use crate::wire;
use crate::{CloudError, Result};

/// Domain of the proof key derivation and of the attach MAC.
pub const RECOVERY_PROOF_CONTEXT: &str = "spacedrive recovery-proof v1";

/// The server-side verifier for a recovery key.
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryProofKey(Zeroizing<[u8; 32]>);

impl RecoveryProofKey {
	pub fn derive(rk: &RecoveryKey) -> Self {
		RecoveryProofKey(Zeroizing::new(blake3::derive_key(
			RECOVERY_PROOF_CONTEXT,
			rk.expose(),
		)))
	}

	pub fn from_bytes(bytes: [u8; 32]) -> Self {
		RecoveryProofKey(Zeroizing::new(bytes))
	}

	/// The attach proof: a keyed BLAKE3 MAC over the drive id, the
	/// incarnation and the attaching format device id.
	pub fn attach_proof(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		fid: &DeviceId,
	) -> [u8; 32] {
		let mut h = blake3::Hasher::new_keyed(&self.0);
		h.update(drive.as_bytes());
		h.update(&incarnation.0.to_be_bytes());
		h.update(fid.as_str().as_bytes());
		*h.finalize().as_bytes()
	}
}

impl std::fmt::Debug for RecoveryProofKey {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("RecoveryProofKey(..)")
	}
}

impl Serialize for RecoveryProofKey {
	fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
		s.serialize_str(&Zeroizing::new(b64::encode(self.0.as_slice())))
	}
}

impl<'de> Deserialize<'de> for RecoveryProofKey {
	fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
		let text = Zeroizing::new(String::deserialize(d)?);
		b64::decode_array::<32>(&text)
			.map(Self::from_bytes)
			.map_err(serde::de::Error::custom)
	}
}

/// A recovery blob and its proof key, the pair every upload sends.
#[derive(Debug, Serialize)]
pub struct RecoveryUpload {
	pub recovery: RecoveryBlob,
	pub recovery_proof_key: RecoveryProofKey,
}

impl RecoveryUpload {
	/// Seals `ring` for one drive incarnation under the recovery key.
	pub fn seal(
		rk: &RecoveryKey,
		drive: &DriveId,
		incarnation: Incarnation,
		ring: &Keyring,
	) -> Result<Self> {
		Ok(RecoveryUpload {
			recovery: seal_recovery(rk, drive, incarnation, ring, &mut OsEntropy)?,
			recovery_proof_key: RecoveryProofKey::derive(rk),
		})
	}
}

/// True for the answer a drive with no stored recovery verifier gives.
pub fn is_recovery_missing(e: &CloudError) -> bool {
	match e {
		CloudError::Api { code, extra, .. } => {
			code == "recovery_missing"
				|| (code == "conflict"
					&& extra.get("cause").and_then(|c| c.as_str()) == Some("recovery_missing"))
		}
		_ => false,
	}
}

fn recovery_err(e: CloudError) -> CloudError {
	if is_recovery_missing(&e) {
		CloudError::RecoveryMissing
	} else {
		e
	}
}

impl Account {
	/// Stores a recovery blob for a drive this device holds, sealed from its
	/// whole keyring, with the proof key next to it. Replacing an existing
	/// blob is for owners, admins and the drive's creator.
	pub async fn put_recovery(self: &Arc<Self>, drive: &str, rk: &RecoveryKey) -> Result<()> {
		let (entry, ring) = self.held_entry(drive).await?;
		let id = DriveId::parse(drive)?;
		let upload = RecoveryUpload::seal(rk, &id, Incarnation(entry.incarnation), &ring)?;
		self.call(
			&entry.org,
			Request::new(
				Method::PUT,
				format!(
					"/v1/orgs/{}/drives/{}/recovery",
					entry.org, entry.resource_id
				),
			)
			.json(&upload),
		)
		.await
		.map_err(recovery_err)?;
		Ok(())
	}

	/// Removes a drive's recovery blob and its verifier. After this the
	/// recovery key can no longer attach a device to the drive, so callers
	/// warn the user and ask first.
	pub async fn delete_recovery(self: &Arc<Self>, drive: &str) -> Result<()> {
		let (entry, _) = self.held_entry(drive).await?;
		self.call(
			&entry.org,
			Request::new(
				Method::DELETE,
				format!(
					"/v1/orgs/{}/drives/{}/recovery",
					entry.org, entry.resource_id
				),
			),
		)
		.await?;
		Ok(())
	}

	/// Attaches this device to a drive with its recovery key: opens the
	/// recovery blob, wraps every epoch to a new format id of this device and
	/// proves knowledge of the key. A device attached this way can read the
	/// drive and never commit to it.
	///
	/// Returns [`CloudError::RecoveryMissing`] when the drive has no
	/// recovery blob or the server holds no verifier for it.
	pub async fn attach_with_recovery(
		self: &Arc<Self>,
		org: &str,
		drive: DriveId,
		rk: &RecoveryKey,
	) -> Result<wire::DriveResource> {
		let drive_text = drive.to_string();
		let idx = self.index().await?;
		if idx.drives.contains_key(&drive_text) {
			return Err(CloudError::Refused(
				"this device already holds this drive".into(),
			));
		}
		// Keys without an index entry are an attach whose answer never came
		// back; it resumes under the same format id.
		let resumed = self.held(&drive_text).await?.map(|h| h.own);
		if idx.detached.contains(&drive_text)
			|| idx
				.retired
				.values()
				.any(|r| r.current_keys && r.drives.contains_key(&drive_text))
		{
			return Err(CloudError::Refused(
				"this device was detached from this drive and cannot hold it again".into(),
			));
		}
		let resource = self
			.find_drive(org, &drive_text)
			.await?
			.ok_or_else(|| CloudError::Refused(format!("no drive {drive_text} in this org")))?;
		let base = format!("/v1/orgs/{org}/drives/{}", resource.id);
		let blob: RecoveryBlob = match self
			.call(org, Request::new(Method::GET, format!("{base}/recovery")))
			.await
			.and_then(|r| r.parse())
		{
			Ok(b) => b,
			Err(e) if e.code() == Some("not_found") => return Err(CloudError::RecoveryMissing),
			Err(e) => return Err(e),
		};
		if Some(blob.incarnation.0) != resource.incarnation {
			return Err(CloudError::Refused(
				"the recovery blob is for another incarnation of this drive".into(),
			));
		}
		let ring = open_recovery(rk, &drive, &blob)?;
		let incarnation = blob.incarnation;
		let own = resumed.clone().unwrap_or_else(new_format_id);
		let mut wrapped_keys = Vec::new();
		for (epoch, key) in ring.epochs() {
			wrapped_keys.push(wrap_drive_key(
				WrapBinding {
					drive: &drive,
					incarnation,
					epoch,
					recipient: &own,
				},
				key,
				&self.wrapping_public_key(),
				&own,
				&self.signing_key(),
				&mut OsEntropy,
			)?);
		}
		let proof = RecoveryProofKey::derive(rk).attach_proof(&drive, incarnation, &own);
		let body = wire::SelfAttach {
			format_device_id: own.as_str().to_string(),
			wrapped_keys,
			recovery_proof: b64::encode(&proof),
		};
		let fid_name = names::format_id(self.id(), &drive_text);
		let ring_name = names::keyring(self.id(), &drive_text);
		self.secrets()
			.set(&fid_name, own.as_str().as_bytes())
			.await?;
		self.secrets()
			.set(&ring_name, &encode_ring(incarnation, &ring))
			.await?;
		let accepted = match resumed {
			Some(_) => self.holds_wraps(org, &base, &own).await?,
			None => false,
		};
		let sent = if accepted {
			Ok(())
		} else {
			self.call(
				org,
				Request::new(Method::POST, format!("{base}/keys/self-attach")).json(&body),
			)
			.await
			.map(|_| ())
		};
		if let Err(e) = sent {
			if !e.is_unreachable() {
				self.secrets().delete(&fid_name).await?;
				self.secrets().delete(&ring_name).await?;
			}
			return Err(recovery_err(e));
		}
		let name = sd_backup_format::object::open_drive_name(&ring, &drive, &resource.name)
			.unwrap_or_default();
		let entry = DriveEntry {
			org: org.to_string(),
			resource_id: resource.id.clone(),
			incarnation: incarnation.0,
			name,
		};
		self.update_index(|a| {
			a.drives.insert(drive_text.clone(), entry.clone());
		})
		.await?;
		info!(drive = %drive_text, "attached to cloud drive with its recovery key");
		self.get_drive(org, &resource.id).await
	}

	/// Whether the server already holds wraps for `own`, the sign that an
	/// earlier attach went through.
	async fn holds_wraps(&self, org: &str, base: &str, own: &DeviceId) -> Result<bool> {
		match self
			.call(org, Request::new(Method::GET, format!("{base}/keys/mine")))
			.await
			.and_then(|r| r.parse::<wire::KeysMine>())
		{
			Ok(mine) => Ok(mine.keys.iter().any(|w| &w.device_id == own)),
			Err(e) if e.code() == Some("not_found") => Ok(false),
			Err(e) => Err(e),
		}
	}

	async fn held_entry(self: &Arc<Self>, drive: &str) -> Result<(DriveEntry, Keyring)> {
		let entry = self
			.index()
			.await?
			.drives
			.get(drive)
			.cloned()
			.ok_or_else(|| {
				CloudError::Refused(format!("this device holds no keys for drive {drive}"))
			})?;
		let held = self.held(drive).await?.ok_or_else(|| {
			CloudError::Refused(format!("this device holds no keys for drive {drive}"))
		})?;
		Ok((entry, held.ring))
	}
}
