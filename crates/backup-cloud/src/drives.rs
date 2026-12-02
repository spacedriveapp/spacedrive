//! # Cloud drives
//!
//! Creating, listing, deleting and detaching drives. A format drive is
//! created in one request together with this device's first wrapped key,
//! so no drive exists on the server without a key; the device then commits
//! device-list version 1 listing itself. The drive's display name is sealed
//! under the drive key before it leaves the device.
//!
//! The keyring is stored before the create request goes out, so an answer
//! lost on the way back never leaves a drive whose only key was dropped. A
//! retry reuses the stored keyring and format id.

use std::sync::Arc;

use reqwest::Method;
use tracing::info;

use sd_backup::commit::commit_record;
use sd_backup::devices::Devices;
use sd_backup::drive::now;
use sd_backup::store::{BackupStore, CommitContext, CommitOutcome, Head};
use sd_backup_format::{
	canonical::canonicalize,
	entropy::{random, OsEntropy},
	ids::{DeviceId, DriveId, Epoch, Incarnation, Version},
	keys::{derive, DriveKey, Keyring},
	model::{DeviceEntry, DeviceList, DeviceListKind},
	object::{seal_drive_name, seal_index, IndexAad},
	recovery::RecoveryKey,
	sign::sign_device_list,
	wrap::{wrap_drive_key, WrapBinding},
	SPEC_VERSION,
};

use crate::account::{Account, Confirmation, HeldDrive};
use crate::http::Request;
use crate::keyring::encode_ring;
use crate::recovery::RecoveryUpload;
use crate::risk::AtRiskDrive;
use crate::secrets::{names, DriveEntry};
use crate::store::{store_for, CloudKeys};
use crate::wire;
use crate::{CloudError, Result};

const BASE32_LOWER: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// A fresh format device id: 26 characters of `[a-z2-7]` from 128 random
/// bits, inside the server's `[a-z0-9_-]{1,64}` grammar.
pub fn new_format_id() -> DeviceId {
	let bytes: [u8; 16] = random(&mut OsEntropy);
	let mut acc: u128 = u128::from_be_bytes(bytes);
	let mut out = String::with_capacity(26);
	for _ in 0..26 {
		out.push(BASE32_LOWER[(acc & 31) as usize] as char);
		acc >>= 5;
	}
	DeviceId::new(out).expect("base32 ids fit the grammar")
}

impl Account {
	pub async fn list_drives(&self, org: &str) -> Result<Vec<wire::DriveResource>> {
		Ok(self
			.call(
				org,
				Request::new(Method::GET, format!("/v1/orgs/{org}/drives")),
			)
			.await?
			.parse::<wire::Drives>()?
			.drives)
	}

	pub async fn get_drive(&self, org: &str, resource: &str) -> Result<wire::DriveResource> {
		self.call(
			org,
			Request::new(Method::GET, format!("/v1/orgs/{org}/drives/{resource}")),
		)
		.await?
		.parse()
	}

	/// The live drive with format id `drive` in `org`, if any.
	pub async fn find_drive(&self, org: &str, drive: &str) -> Result<Option<wire::DriveResource>> {
		Ok(self
			.list_drives(org)
			.await?
			.into_iter()
			.find(|d| d.drive_id.as_deref() == Some(drive)))
	}

	/// The device list of a drive this account is attached to.
	pub async fn devices_for(
		self: &Arc<Self>,
		drive: &str,
	) -> Result<(Devices, DriveEntry, HeldDrive)> {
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
		let id = DriveId::parse(drive)?;
		let store = store_for(self, &entry.org, &entry.resource_id, Some(held.own.clone()));
		let keys = Arc::new(CloudKeys::new(self.clone(), id, held.own.clone()));
		let devices = Devices::new(store, keys, id, held.incarnation, held.own.clone());
		Ok((devices, entry, held))
	}

	/// Creates a private drive with this device as its only member, then
	/// lists this device in device-list version 1.
	///
	/// `drive` is the space id. The incarnation starts one above the highest
	/// this account knows for the id and follows the server's answer on a
	/// mismatch. A live drive under the id is refused.
	pub async fn create_drive(
		self: &Arc<Self>,
		org: &str,
		drive: DriveId,
		name: &str,
	) -> Result<wire::DriveResource> {
		self.create_drive_with_recovery(org, drive, name, None)
			.await
	}

	/// [`Account::create_drive`] with a recovery blob for the first keyring,
	/// sealed under `recovery` and sent with its proof key.
	pub async fn create_drive_with_recovery(
		self: &Arc<Self>,
		org: &str,
		drive: DriveId,
		name: &str,
		recovery: Option<&RecoveryKey>,
	) -> Result<wire::DriveResource> {
		let drive_text = drive.to_string();
		let idx = self.index().await?;
		if let Some(entry) = idx.drives.get(&drive_text) {
			// A create whose first device list did not commit finishes here.
			let held = self.held(&drive_text).await?.ok_or_else(|| {
				CloudError::Refused("this device already holds this drive".into())
			})?;
			self.first_device_list(entry, drive, &held.own, &held.ring)
				.await?;
			return self.get_drive(&entry.org, &entry.resource_id).await;
		}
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
		let mut incarnation = idx
			.retired
			.values()
			.filter_map(|r| r.drives.get(&drive_text))
			.map(|e| e.incarnation)
			.max()
			.map(|m| m.saturating_add(1))
			.unwrap_or(1);
		let (own, mut ring) = match self.held(&drive_text).await? {
			Some(held) => {
				incarnation = incarnation.max(held.incarnation.0);
				(held.own, held.ring)
			}
			None => {
				let mut ring = Keyring::new();
				ring.insert(Epoch(1), DriveKey::from_bytes(random(&mut OsEntropy)));
				(new_format_id(), ring)
			}
		};
		let fid_name = names::format_id(self.id(), &drive_text);
		let ring_name = names::keyring(self.id(), &drive_text);
		let resource = loop {
			self.secrets()
				.set(&fid_name, own.as_str().as_bytes())
				.await?;
			self.secrets()
				.set(&ring_name, &encode_ring(Incarnation(incarnation), &ring))
				.await?;
			let key = ring.get(Epoch(1))?;
			let wrapped = wrap_drive_key(
				WrapBinding {
					drive: &drive,
					incarnation: Incarnation(incarnation),
					epoch: Epoch(1),
					recipient: &own,
				},
				key,
				&self.wrapping_public_key(),
				&own,
				&self.signing_key(),
				&mut OsEntropy,
			)?;
			let upload = recovery
				.map(|rk| RecoveryUpload::seal(rk, &drive, Incarnation(incarnation), &ring))
				.transpose()?;
			let (recovery_blob, recovery_proof_key) = match upload {
				Some(u) => (Some(u.recovery), Some(u.recovery_proof_key)),
				None => (None, None),
			};
			let body = wire::FormatDriveCreate {
				drive_id: drive_text.clone(),
				name: seal_drive_name(&derive(key), Epoch(1), &drive, name, &mut OsEntropy),
				format_device_id: own.as_str().to_string(),
				incarnation,
				key_epoch: 1,
				wrapped_keys: vec![wrapped],
				recovery: recovery_blob,
				recovery_proof_key,
			};
			let resp = self
				.call(
					org,
					Request::new(Method::POST, format!("/v1/orgs/{org}/drives")).json(&body),
				)
				.await
				.and_then(|r| r.parse::<wire::DriveResource>());
			match resp {
				Ok(r) => break r,
				Err(CloudError::Api { code, extra, .. }) if code == "drive_exists" => {
					let live = extra.get("live").and_then(|v| v.as_bool()) == Some(true);
					let max = extra
						.get("max_incarnation")
						.and_then(|v| v.as_u64())
						.and_then(|v| u32::try_from(v).ok());
					if live {
						// A lost answer to our own create looks like this too.
						match self.find_drive(org, &drive_text).await? {
							Some(r)
								if r.incarnation == Some(incarnation)
									&& r.attached == Some(true) =>
							{
								break r
							}
							_ => {
								return Err(CloudError::Refused(
									"a live drive with this id already exists".into(),
								))
							}
						}
					}
					match max {
						Some(u32::MAX) | None => {
							return Err(CloudError::Refused(
								"this drive id cannot be created again".into(),
							))
						}
						Some(m) => {
							incarnation = m + 1;
							let mut fresh = Keyring::new();
							fresh.insert(Epoch(1), DriveKey::from_bytes(random(&mut OsEntropy)));
							ring = fresh;
						}
					}
				}
				Err(e) if e.is_unreachable() => return Err(e),
				Err(e) => {
					self.secrets().delete(&fid_name).await?;
					self.secrets().delete(&ring_name).await?;
					return Err(e);
				}
			}
		};
		let entry = DriveEntry {
			org: org.to_string(),
			resource_id: resource.id.clone(),
			incarnation,
			name: name.to_string(),
		};
		self.update_index(|a| {
			a.drives.insert(drive_text.clone(), entry.clone());
		})
		.await?;
		self.first_device_list(&entry, drive, &own, &ring).await?;
		info!(drive = %drive_text, incarnation, "created cloud drive");
		Ok(resource)
	}

	async fn first_device_list(
		self: &Arc<Self>,
		entry: &DriveEntry,
		drive: DriveId,
		own: &DeviceId,
		ring: &Keyring,
	) -> Result<()> {
		let store = store_for(self, &entry.org, &entry.resource_id, Some(own.clone()));
		if store.read_head(Head::DeviceList).await?.is_some() {
			return Ok(());
		}
		let incarnation = Incarnation(entry.incarnation);
		let mut list = DeviceList {
			format: SPEC_VERSION,
			kind: DeviceListKind,
			drive_id: drive,
			incarnation,
			version: Version(1),
			parent_hash: None,
			created_at: now(),
			author_device_id: own.clone(),
			devices: vec![DeviceEntry {
				device_id: own.clone(),
				signing_public_key: self.signing_public_key(),
				wrapping_public_key: self.wrapping_public_key(),
				role: None,
				expires_at: None,
			}],
			recovers: None,
			repairs: None,
			root_basis: None,
			signature: None,
		};
		list.validate()?;
		sign_device_list(&self.signing_key(), &mut list)?;
		let (epoch, key) = ring
			.current()
			.ok_or(CloudError::Refused("empty keyring".into()))?;
		let sealed = seal_index(
			&derive(key),
			epoch,
			IndexAad::DeviceList {
				drive,
				incarnation,
				version: Version(1),
			},
			&canonicalize(&list)?,
			&mut OsEntropy,
		);
		match commit_record(
			store.as_ref(),
			Head::DeviceList,
			&sealed,
			None,
			CommitContext::default(),
		)
		.await
		.map_err(|e| CloudError::Refused(e.to_string()))?
		{
			CommitOutcome::Committed { .. } => Ok(()),
			CommitOutcome::Stale { .. } => Err(CloudError::Refused(
				"another device committed the first device list".into(),
			)),
		}
	}

	/// Deletes a drive on the server for everyone, after the user typed its
	/// name, then drops this machine's keys for it.
	pub async fn delete_drive(self: &Arc<Self>, drive: &str, typed_name: &str) -> Result<()> {
		let entry = self
			.index()
			.await?
			.drives
			.get(drive)
			.cloned()
			.ok_or_else(|| CloudError::Refused(format!("unknown drive {drive}")))?;
		if typed_name != entry.name {
			return Err(CloudError::ConfirmationRequired(vec![AtRiskDrive {
				org: entry.org.clone(),
				drive_id: drive.to_string(),
				name: entry.name.clone(),
				reason: crate::risk::RiskReason::DriveDeleted,
			}]));
		}
		let path = format!("/v1/orgs/{}/drives/{}", entry.org, entry.resource_id);
		match self
			.call(&entry.org, Request::new(Method::DELETE, path))
			.await
		{
			Ok(_) => {}
			Err(e) if e.status() == Some(404) => {}
			Err(e) => return Err(e),
		}
		self.forget_drive(drive).await
	}

	async fn forget_drive(&self, drive: &str) -> Result<()> {
		self.secrets()
			.delete(&names::format_id(self.id(), drive))
			.await?;
		self.secrets()
			.delete(&names::keyring(self.id(), drive))
			.await?;
		let idx = self.index().await?;
		for (old, r) in &idx.retired {
			if r.drives.contains_key(drive) {
				self.secrets()
					.delete(&names::retired_format_id(self.id(), old, drive))
					.await?;
				self.secrets()
					.delete(&names::retired_keyring(self.id(), old, drive))
					.await?;
			}
		}
		self.update_index(|a| {
			a.drives.remove(drive);
			for r in a.retired.values_mut() {
				r.drives.remove(drive);
			}
		})
		.await
	}

	/// Removes this device's wrapped keys from a drive without deleting the
	/// drive. If this device may be the drive's last key holder the user
	/// must type its name. The format id stays recorded, so this account
	/// never asks to hold the drive again under the same signing key.
	pub async fn detach(self: &Arc<Self>, drive: &str, confirm: &Confirmation) -> Result<()> {
		let idx = self.index().await?;
		let entry = idx
			.drives
			.get(drive)
			.cloned()
			.ok_or_else(|| CloudError::Refused(format!("unknown drive {drive}")))?;
		let held = self
			.held(drive)
			.await?
			.ok_or_else(|| CloudError::Refused(format!("no keys for drive {drive}")))?;
		if let Some(reason) = self.assess_drive(drive, &entry, &held, None).await {
			let at_risk = AtRiskDrive {
				org: entry.org.clone(),
				drive_id: drive.to_string(),
				name: entry.name.clone(),
				reason,
			};
			if !confirm.covers(&at_risk) {
				return Err(CloudError::ConfirmationRequired(vec![at_risk]));
			}
		}
		let device = self.device_in(&entry.org).await?;
		let path = format!(
			"/v1/orgs/{}/drives/{}/keys/devices/{device}",
			entry.org, entry.resource_id
		);
		self.call(&entry.org, Request::new(Method::DELETE, path))
			.await?;
		self.secrets()
			.delete(&names::keyring(self.id(), drive))
			.await?;
		self.update_index(|a| {
			a.drives.remove(drive);
			a.detached.insert(drive.to_string());
		})
		.await
	}
}
