//! # Key requests and approval
//!
//! A device that wants a drive's keys picks a format id for the drive and
//! files a key request. An attached device shows the requester's name,
//! platform and fingerprint; the user compares the fingerprint with the one
//! on the new device's own screen and types it in. Only then does the
//! approver wrap every epoch to the requester.
//!
//! On a hosted drive the approve call is one-shot and is what turns the
//! request into an attach, so the order differs from a bucket's: check the
//! fingerprint, run the device-list self-check, send the wraps through the
//! approve call, then commit the device-list version that lists the new
//! device. A rerun after a crash finds the request already approved and
//! only commits the listing. The self-check runs before any wrap leaves
//! this device, so keys never go to a device this device would refuse to
//! list.
//!
//! The new device then fetches its wraps, confirms the approver's
//! fingerprint, and keeps the keyring only once the device list it opens
//! with those keys lists it and the approver.

use std::sync::Arc;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use tracing::info;

use sd_backup::devices::{chain::Verdict, Devices, Fingerprint};
use sd_backup_format::{
	b64,
	entropy::OsEntropy,
	ids::{DeviceId, DriveId, Incarnation, Version},
	model::DeviceEntry,
	wrap::{wrap_drive_key, WrapBinding},
};

use crate::account::Account;
use crate::drives::new_format_id;
use crate::fingerprint::CloudFingerprint;
use crate::http::Request;
use crate::secrets::{names, DriveEntry};
use crate::store::{store_for, CloudKeys};
use crate::wire;
use crate::{CloudError, Result};

/// A key request with what the approver shows the user.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingRequest {
	pub request: wire::KeyRequest,
	pub device_name: Option<String>,
	pub platform: Option<String>,
	/// The requester's fingerprint, or `None` if its record has no
	/// wrapping key yet and so cannot be approved.
	pub fingerprint: Option<String>,
}

fn keys_of(device: &wire::DeviceResource) -> Option<([u8; 32], [u8; 32])> {
	let sign = b64::decode_array::<32>(&device.signing_public_key).ok()?;
	let wrap = b64::decode_array::<32>(device.wrapping_public_key.as_deref()?).ok()?;
	Some((sign, wrap))
}

impl Account {
	/// Asks for a drive's keys. `drive` is the format drive id, `resource`
	/// the server's id for it, and `name` the label this machine shows.
	///
	/// This account holds at most one format id per drive under its signing
	/// key, so a pending id is reused and a detached drive is refused.
	pub async fn request_keys(
		self: &Arc<Self>,
		org: &str,
		resource: &str,
		drive: &str,
		name: &str,
	) -> Result<wire::KeyRequest> {
		let idx = self.index().await?;
		if idx.drives.contains_key(drive) {
			return Err(CloudError::Refused(
				"this device already holds this drive".into(),
			));
		}
		if idx
			.retired
			.values()
			.any(|r| r.current_keys && r.drives.contains_key(drive))
		{
			return Err(CloudError::Refused(
				"this device's key was removed from this drive; it comes back only as a new device"
					.into(),
			));
		}
		if idx.detached.contains(drive) {
			return Err(CloudError::Refused(
				"this device was detached from this drive; it comes back only as a new device"
					.into(),
			));
		}
		let remote = self.get_drive(org, resource).await?;
		if remote.drive_id.as_deref() != Some(drive) {
			return Err(CloudError::Refused(
				"the drive id does not match the server's".into(),
			));
		}
		let incarnation = remote
			.incarnation
			.ok_or_else(|| CloudError::Refused("not a format drive".into()))?;
		let fid_name = names::format_id(self.id(), drive);
		let mut own = match self.secrets().get(&fid_name).await? {
			Some(fid) if idx.pending.contains_key(drive) => {
				DeviceId::new(String::from_utf8_lossy(&fid).to_string())?
			}
			_ => new_format_id(),
		};
		let entry = DriveEntry {
			org: org.to_string(),
			resource_id: resource.to_string(),
			incarnation,
			name: name.to_string(),
		};
		let me = self.device_in(org).await?;
		for _ in 0..3 {
			// Recorded before the request goes out, so a lost answer leaves a
			// pending request this device can still find and finish.
			self.secrets()
				.set(&fid_name, own.as_str().as_bytes())
				.await?;
			let e = entry.clone();
			self.update_index(|a| {
				a.pending.insert(drive.to_string(), e);
			})
			.await?;
			let body = wire::KeyRequestCreate {
				format_device_id: own.as_str().to_string(),
			};
			let path = format!("/v1/orgs/{org}/drives/{resource}/key-requests");
			match self
				.call(org, Request::new(Method::POST, path).json(&body))
				.await
				.and_then(|r| r.parse::<wire::KeyRequest>())
			{
				Ok(request) => return Ok(request),
				Err(e) if e.code() == Some("device_id_taken") => own = new_format_id(),
				Err(e) if e.code() == Some("conflict") => {
					return self
						.key_requests(&entry, Some("pending"))
						.await?
						.into_iter()
						.find(|r| r.device_id == me && r.format_device_id == own.as_str())
						.ok_or(e);
				}
				Err(e) => return Err(e),
			}
		}
		Err(CloudError::Refused(
			"could not claim a free format id".into(),
		))
	}

	/// Pending requests for a drive this device is attached to.
	pub async fn pending_key_requests(&self, drive: &str) -> Result<Vec<PendingRequest>> {
		let entry = self
			.index()
			.await?
			.drives
			.get(drive)
			.cloned()
			.ok_or_else(|| CloudError::Refused(format!("unknown drive {drive}")))?;
		let requests = self.key_requests(&entry, Some("pending")).await?;
		let registry = self.registry(&entry.org, false).await?;
		Ok(requests
			.into_iter()
			.map(|request| {
				let device = registry.iter().find(|d| d.id == request.device_id);
				PendingRequest {
					device_name: device.map(|d| d.name.clone()),
					platform: device.map(|d| d.platform.clone()),
					fingerprint: device
						.and_then(keys_of)
						.map(|(s, w)| CloudFingerprint::of(&s, &w).to_string()),
					request,
				}
			})
			.collect())
	}

	async fn key_requests(
		&self,
		entry: &DriveEntry,
		status: Option<&str>,
	) -> Result<Vec<wire::KeyRequest>> {
		let mut path = format!(
			"/v1/orgs/{}/drives/{}/key-requests",
			entry.org, entry.resource_id
		);
		if let Some(s) = status {
			path.push_str(&format!("?status={s}"));
		}
		Ok(self
			.call(&entry.org, Request::new(Method::GET, path))
			.await?
			.parse::<wire::KeyRequests>()?
			.requests)
	}

	/// Approves a key request after the user typed the fingerprint the new
	/// device shows. Returns the device-list version that lists it.
	pub async fn approve_key_request(
		self: &Arc<Self>,
		drive: &str,
		request_id: &str,
		typed_fingerprint: &str,
	) -> Result<Version> {
		let (devices, entry, held) = self.devices_for(drive).await?;
		let request = self
			.key_requests(&entry, None)
			.await?
			.into_iter()
			.find(|r| r.id == request_id)
			.ok_or_else(|| CloudError::Refused(format!("no key request {request_id}")))?;
		if request.status != "pending" && request.status != "approved" {
			return Err(CloudError::Refused(format!(
				"the key request is {}",
				request.status
			)));
		}
		let requester = self
			.registry(&entry.org, false)
			.await?
			.into_iter()
			.find(|d| d.id == request.device_id && d.revoked_at.is_none())
			.ok_or_else(|| CloudError::Refused("the requesting device is not registered".into()))?;
		let (sign, wrap) = keys_of(&requester).ok_or_else(|| {
			CloudError::Refused("the requesting device has no wrapping key yet".into())
		})?;
		let expected = CloudFingerprint::of(&sign, &wrap);
		let typed: CloudFingerprint = typed_fingerprint.parse()?;
		if !expected.matches(&typed) {
			return Err(CloudError::FingerprintMismatch);
		}
		let recipient = DeviceId::new(request.format_device_id.clone())?;
		let new_entry = DeviceEntry {
			device_id: recipient.clone(),
			signing_public_key: sign,
			wrapping_public_key: wrap,
			role: None,
			expires_at: None,
		};
		if request.status == "pending" {
			self_check(&devices, &new_entry).await?;
			let drive_id = DriveId::parse(drive)?;
			let mut wrapped_keys = Vec::new();
			for (epoch, key) in held.ring.epochs() {
				wrapped_keys.push(wrap_drive_key(
					WrapBinding {
						drive: &drive_id,
						incarnation: held.incarnation,
						epoch,
						recipient: &recipient,
					},
					key,
					&wrap,
					&held.own,
					&self.signing_key(),
					&mut OsEntropy,
				)?);
			}
			let path = format!(
				"/v1/orgs/{}/drives/{}/key-requests/{request_id}/approve",
				entry.org, entry.resource_id
			);
			match self
				.call(
					&entry.org,
					Request::new(Method::POST, path).json(&wire::Approve { wrapped_keys }),
				)
				.await
			{
				Ok(_) => {}
				Err(e) if e.code() == Some("conflict") => {
					let now = self.key_requests(&entry, None).await?;
					if !now
						.iter()
						.any(|r| r.id == request_id && r.status == "approved")
					{
						return Err(e);
					}
				}
				Err(e) => return Err(e),
			}
		}
		let version = devices.list_device(&new_entry).await?;
		info!(drive, version = version.0, "approved a device");
		Ok(version)
	}

	pub async fn deny_key_request(&self, drive: &str, request_id: &str) -> Result<()> {
		let entry = self
			.index()
			.await?
			.drives
			.get(drive)
			.cloned()
			.ok_or_else(|| CloudError::Refused(format!("unknown drive {drive}")))?;
		let path = format!(
			"/v1/orgs/{}/drives/{}/key-requests/{request_id}/deny",
			entry.org, entry.resource_id
		);
		self.call(&entry.org, Request::new(Method::POST, path))
			.await?;
		Ok(())
	}

	/// On the new device: collects the keys an approver wrapped to it.
	/// `approver_fingerprint` is what the approving device shows as its
	/// own fingerprint; the keys are kept only if the wraps come from that
	/// device and it is listed in the drive's device list next to this one.
	pub async fn finish_attach(
		self: &Arc<Self>,
		drive: &str,
		approver_fingerprint: &str,
	) -> Result<usize> {
		let idx = self.index().await?;
		let entry = idx
			.pending
			.get(drive)
			.cloned()
			.ok_or_else(|| CloudError::Refused(format!("no key request for drive {drive}")))?;
		let fid = self
			.secrets()
			.get(&names::format_id(self.id(), drive))
			.await?
			.ok_or_else(|| CloudError::Refused("no format id for this drive".into()))?;
		let own = DeviceId::new(String::from_utf8_lossy(&fid).to_string())?;
		let mine: wire::KeysMine = self
			.call(
				&entry.org,
				Request::new(
					Method::GET,
					format!(
						"/v1/orgs/{}/drives/{}/keys/mine",
						entry.org, entry.resource_id
					),
				),
			)
			.await?
			.parse()?;
		let wrapper = mine
			.keys
			.first()
			.map(|w| w.wrapped_by_device_id.clone())
			.ok_or(CloudError::Device(
				sd_backup::devices::DeviceError::NoKeysYet,
			))?;
		let typed: CloudFingerprint = approver_fingerprint.parse()?;
		let (sign, wrap) = self
			.registry(&entry.org, false)
			.await?
			.iter()
			.filter_map(keys_of)
			.find(|(s, w)| CloudFingerprint::of(s, w).matches(&typed))
			.ok_or(CloudError::FingerprintMismatch)?;
		let drive_id = DriveId::parse(drive)?;
		let incarnation = Incarnation(mine.incarnation);
		let anchor = Fingerprint::of(
			&DeviceEntry {
				device_id: wrapper,
				signing_public_key: sign,
				wrapping_public_key: wrap,
				role: None,
				expires_at: None,
			},
			&drive_id,
			incarnation,
		);
		let store = store_for(self, &entry.org, &entry.resource_id, Some(own.clone()));
		let keys = Arc::new(CloudKeys::new(self.clone(), drive_id, own.clone()));
		let devices = Devices::new(store, keys, drive_id, incarnation, own);
		let n = devices.finish_attach(&anchor).await?;
		let entry = DriveEntry {
			incarnation: mine.incarnation,
			..entry
		};
		self.update_index(|a| {
			a.pending.remove(drive);
			a.drives.insert(drive.to_string(), entry);
		})
		.await?;
		Ok(n)
	}
}

/// Refuses an entry the approver would not be allowed to list, before any
/// wrap leaves this device: an id or key removed on this line, an id listed
/// with other keys, or a signing key already listed under another id.
async fn self_check(devices: &Devices, entry: &DeviceEntry) -> Result<()> {
	let view = devices.refresh().await?;
	if view.forked() {
		return Err(CloudError::Device(sd_backup::devices::DeviceError::Forked));
	}
	if !matches!(view.head_verdict, Verdict::Valid) {
		return Err(CloudError::Device(
			sd_backup::devices::DeviceError::HeadPending,
		));
	}
	let cur = view.current().ok_or(CloudError::Device(
		sd_backup::devices::DeviceError::NoVerifiedVersion,
	))?;
	let list = view.held.list(&cur).expect("current is held");
	for e in &list.devices {
		if e.device_id == entry.device_id && e != entry {
			return Err(CloudError::Device(
				sd_backup::devices::DeviceError::KeysDiffer(entry.device_id.clone()),
			));
		}
		if e.device_id != entry.device_id && e.signing_public_key == entry.signing_public_key {
			return Err(CloudError::Device(
				sd_backup::devices::DeviceError::Removed(entry.device_id.clone()),
			));
		}
	}
	let removed = devices.chain(&view.held).line_removed(&cur);
	if removed.ids.contains_key(&entry.device_id)
		|| removed.keys.contains(&entry.signing_public_key)
	{
		return Err(CloudError::Device(
			sd_backup::devices::DeviceError::Removed(entry.device_id.clone()),
		));
	}
	Ok(())
}
