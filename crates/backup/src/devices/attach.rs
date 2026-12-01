//! # Attaching a device
//!
//! A new device posts an [`AttachRequest`] with its id and public keys. A
//! listed device shows the request's [`Fingerprint`], the user compares it
//! with the one the new device shows on its own screen, and the approver
//! passes what the user confirmed to [`Devices::approve`]. Trust comes from
//! that comparison, not from the request object, so anyone who can write to
//! the inbox can post a request but none gets keys without an approver.
//!
//! Approval commits the device list version that adds the device first, then
//! wraps every epoch of the keyring to the new device's wrapping key. A crash
//! between the two leaves a listed device with no keys: the new device's
//! [`Devices::finish_attach`] reports [`DeviceError::NoKeysYet`] and running
//! the approval again completes it without a second version.
//!
//! The request transport is backend specific. On a plain bucket requests sit
//! under `attach/<incarnation>/<device_id>`, written create-only; that path
//! is provisional, because the format's bucket layout has no attach inbox
//! yet. The fingerprint's encoding is provisional for the same reason.

use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use futures::TryStreamExt;
use serde::{Deserialize, Serialize};
use x25519_dalek::StaticSecret;
use zeroize::Zeroizing;

use sd_backup_format::canonical::{canonicalize, parse};
use sd_backup_format::ids::{DeviceId, DriveId, Epoch, Incarnation, Version};
use sd_backup_format::keys::{DriveKey, Keyring};
use sd_backup_format::model::{DeviceEntry, WrappedKey};
use sd_backup_format::sign::verifying_key;
use sd_backup_format::wrap::{unwrap_drive_key, WrapBinding, WRAPPED_KEY_LEN};

use super::registry::Devices;
use super::{DeviceError, Result};
use crate::store::bucket::{BucketError, ObjectBucket, PutCondition};
use crate::store::StoreError;

/// The highest epoch `finish_attach` looks for.
const MAX_EPOCHS: u32 = 1 << 16;

/// What a new device posts to ask for keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachRequest {
	pub device_id: DeviceId,
	pub name: String,
	pub platform: String,
	#[serde(with = "key32")]
	pub signing_public_key: [u8; 32],
	#[serde(with = "key32")]
	pub wrapping_public_key: [u8; 32],
}

impl AttachRequest {
	/// The fingerprint both screens show. It binds the drive, the id and
	/// both public keys, so a backend that swaps in its own keys changes it.
	pub fn fingerprint(&self, drive: &DriveId, incarnation: Incarnation) -> Fingerprint {
		Fingerprint::of(&self.entry(), drive, incarnation)
	}

	/// The device list entry this request asks for.
	pub fn entry(&self) -> DeviceEntry {
		DeviceEntry {
			device_id: self.device_id.clone(),
			signing_public_key: self.signing_public_key,
			wrapping_public_key: self.wrapping_public_key,
			role: None,
			expires_at: None,
		}
	}
}

mod key32 {
	use serde::{de::Error, Deserialize, Deserializer, Serializer};

	pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
		s.serialize_str(&sd_backup_format::b64::encode(v))
	}

	pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
		sd_backup_format::b64::decode_array(&String::deserialize(d)?).map_err(D::Error::custom)
	}
}

/// A short digest a person compares across two screens.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint(pub [u8; 16]);

impl Fingerprint {
	/// The fingerprint of one device entry on one drive incarnation.
	pub fn of(entry: &DeviceEntry, drive: &DriveId, incarnation: Incarnation) -> Fingerprint {
		let mut h =
			blake3::Hasher::new_derive_key("spacedrive device fingerprint 2026-12 provisional");
		h.update(drive.as_bytes());
		h.update(&incarnation.0.to_be_bytes());
		h.update(&(entry.device_id.as_str().len() as u32).to_be_bytes());
		h.update(entry.device_id.as_str().as_bytes());
		h.update(&entry.signing_public_key);
		h.update(&entry.wrapping_public_key);
		let mut out = [0u8; 16];
		out.copy_from_slice(&h.finalize().as_bytes()[..16]);
		Fingerprint(out)
	}

	/// Compares in constant time, so a timing side channel does not leak
	/// how much of a guessed fingerprint matched.
	pub fn matches(&self, other: &Fingerprint) -> bool {
		self.0
			.iter()
			.zip(other.0.iter())
			.fold(0u8, |acc, (a, b)| acc | (a ^ b))
			== 0
	}
}

impl std::fmt::Display for Fingerprint {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		for (i, pair) in self.0.chunks(2).enumerate() {
			if i > 0 {
				f.write_str("-")?;
			}
			write!(f, "{:02x}{:02x}", pair[0], pair[1])?;
		}
		Ok(())
	}
}

impl std::str::FromStr for Fingerprint {
	type Err = DeviceError;

	/// Reads the form [`Display`](std::fmt::Display) writes, ignoring
	/// dashes, spaces and case, so a person can type it from another screen.
	fn from_str(text: &str) -> Result<Self> {
		let hex: Vec<u8> = text
			.bytes()
			.filter(|b| !matches!(b, b'-' | b' '))
			.map(|b| b.to_ascii_lowercase())
			.collect();
		if hex.len() != 32 {
			return Err(DeviceError::FingerprintMismatch);
		}
		let mut out = [0u8; 16];
		for (i, pair) in hex.chunks(2).enumerate() {
			let digit = |c: u8| {
				(c as char)
					.to_digit(16)
					.ok_or(DeviceError::FingerprintMismatch)
			};
			out[i] = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
		}
		Ok(Fingerprint(out))
	}
}

impl std::fmt::Debug for Fingerprint {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "Fingerprint({self})")
	}
}

/// Where attach requests wait for an approver.
#[async_trait]
pub trait AttachInbox: Send + Sync {
	/// Posts a request. Posting the same request again succeeds.
	async fn post(&self, request: &AttachRequest) -> Result<()>;
	/// Every request still posted. Unreadable entries are skipped.
	async fn pending(&self) -> Result<Vec<AttachRequest>>;
	async fn remove(&self, device: &DeviceId) -> Result<()>;
}

/// An inbox in process memory, for tests.
#[derive(Default)]
pub struct MemAttachInbox(Mutex<Vec<AttachRequest>>);

#[async_trait]
impl AttachInbox for MemAttachInbox {
	async fn post(&self, request: &AttachRequest) -> Result<()> {
		let mut all = self.0.lock().expect("inbox");
		if let Some(existing) = all.iter().find(|r| r.device_id == request.device_id) {
			return if existing == request {
				Ok(())
			} else {
				Err(DeviceError::KeysDiffer(request.device_id.clone()))
			};
		}
		all.push(request.clone());
		Ok(())
	}

	async fn pending(&self) -> Result<Vec<AttachRequest>> {
		Ok(self.0.lock().expect("inbox").clone())
	}

	async fn remove(&self, device: &DeviceId) -> Result<()> {
		self.0
			.lock()
			.expect("inbox")
			.retain(|r| &r.device_id != device);
		Ok(())
	}
}

/// An inbox in a plain bucket beside the drive's objects.
pub struct BucketAttachInbox<B: ObjectBucket> {
	bucket: B,
	dir: String,
}

impl<B: ObjectBucket> BucketAttachInbox<B> {
	/// The inbox of one incarnation under the drive's `prefix`.
	pub fn new(bucket: B, prefix: &str, incarnation: Incarnation) -> Self {
		let trimmed = prefix.trim_matches('/');
		let base = if trimmed.is_empty() {
			String::new()
		} else {
			format!("{trimmed}/")
		};
		BucketAttachInbox {
			bucket,
			dir: format!("{base}attach/{}/", incarnation.0),
		}
	}
}

fn bucket_error(e: BucketError) -> DeviceError {
	match e {
		BucketError::NotFound => DeviceError::Store(StoreError::NotFound),
		other => DeviceError::Store(StoreError::Backend(other.to_string())),
	}
}

#[async_trait]
impl<B: ObjectBucket> AttachInbox for BucketAttachInbox<B> {
	async fn post(&self, request: &AttachRequest) -> Result<()> {
		let key = format!("{}{}", self.dir, request.device_id.as_str());
		let bytes = Bytes::from(canonicalize(request)?.into_bytes());
		match self.bucket.put(&key, bytes, PutCondition::Absent).await {
			Ok(_) => Ok(()),
			Err(BucketError::PreconditionFailed) => {
				let existing = self.bucket.get(&key, None).await.map_err(bucket_error)?;
				match parse::<AttachRequest>(&existing) {
					Ok(r) if &r == request => Ok(()),
					_ => Err(DeviceError::KeysDiffer(request.device_id.clone())),
				}
			}
			Err(e) => Err(bucket_error(e)),
		}
	}

	async fn pending(&self) -> Result<Vec<AttachRequest>> {
		let entries: Vec<_> = self
			.bucket
			.list(&self.dir)
			.try_collect()
			.await
			.map_err(bucket_error)?;
		let mut out = Vec::new();
		for entry in entries {
			let bytes = match self.bucket.get(&entry.key, None).await {
				Ok(b) => b,
				Err(BucketError::NotFound) => continue,
				Err(e) => return Err(bucket_error(e)),
			};
			match parse::<AttachRequest>(&bytes) {
				Ok(r) if entry.key.ends_with(r.device_id.as_str()) => out.push(r),
				_ => tracing::warn!(key = %entry.key, "skipping an unreadable attach request"),
			}
		}
		Ok(out)
	}

	async fn remove(&self, device: &DeviceId) -> Result<()> {
		self.bucket
			.delete(&format!("{}{}", self.dir, device.as_str()))
			.await
			.map_err(bucket_error)
	}
}

/// Opens a wrap without checking the wrapper's signature. A new device needs
/// the drive key before it can read the device list that names the wrapper,
/// so it opens first and checks the signature against that list right after.
fn open_unverified(
	wrapped: &WrappedKey,
	binding: WrapBinding<'_>,
	secret: &StaticSecret,
) -> Option<DriveKey> {
	use hpke::{aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256};
	use hpke::{Deserializable, Kem, OpModeR};
	if wrapped.wrapped_key.len() != WRAPPED_KEY_LEN {
		return None;
	}
	let secret_bytes = Zeroizing::new(secret.to_bytes());
	let sk = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(secret_bytes.as_slice()).ok()?;
	let enc =
		<X25519HkdfSha256 as Kem>::EncappedKey::from_bytes(&wrapped.wrapped_key[..32]).ok()?;
	let plain = Zeroizing::new(
		hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
			&OpModeR::Base,
			&sk,
			&enc,
			&binding.info(),
			&wrapped.wrapped_key[32..],
			&[],
		)
		.ok()?,
	);
	let key: [u8; 32] = plain.as_slice().try_into().ok()?;
	Some(DriveKey::from_bytes(key))
}

impl Devices {
	/// This device's request, from its own keys.
	pub async fn attach_request(&self, name: &str, platform: &str) -> Result<AttachRequest> {
		let keys = self.device_keys().await?;
		let e = Self::own_entry(&keys, &self.device);
		Ok(AttachRequest {
			device_id: e.device_id,
			name: name.to_string(),
			platform: platform.to_string(),
			signing_public_key: e.signing_public_key,
			wrapping_public_key: e.wrapping_public_key,
		})
	}

	/// Posts this device's request and returns it, so the caller can show
	/// its fingerprint.
	pub async fn publish_attach_request(
		&self,
		inbox: &dyn AttachInbox,
		name: &str,
		platform: &str,
	) -> Result<AttachRequest> {
		let request = self.attach_request(name, platform).await?;
		inbox.post(&request).await?;
		Ok(request)
	}

	pub async fn pending_attach_requests(
		&self,
		inbox: &dyn AttachInbox,
	) -> Result<Vec<AttachRequest>> {
		inbox.pending().await
	}

	pub fn fingerprint(&self, request: &AttachRequest) -> Fingerprint {
		request.fingerprint(&self.drive, self.incarnation)
	}

	/// Adds the requesting device after the user confirmed its fingerprint,
	/// then wraps every epoch of the keyring to it. Running it again after a
	/// crash finishes the wraps without another version.
	///
	/// A hosted store takes a new device's wraps only as one create-only
	/// batch, so the hosted provider approves through its own call and then
	/// lists the device with [`Devices::list_device`].
	pub async fn approve(
		&self,
		request: &AttachRequest,
		confirmed: &Fingerprint,
	) -> Result<Version> {
		if !self.fingerprint(request).matches(confirmed) {
			return Err(DeviceError::FingerprintMismatch);
		}
		self.refuse_hosted_wraps()?;
		let entry = request.entry();
		let version = self.list_device(&entry).await?;
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		self.wrap_all(&keyring, &keys, &entry).await?;
		Ok(version)
	}

	/// Commits a device-list version that adds `entry`, or returns the
	/// current version when it already lists exactly that entry. It writes
	/// no wraps and checks no fingerprint, so the caller must have confirmed
	/// the entry's keys with the user first. A removed id or key is refused,
	/// and every version passes the writer self-check before it commits.
	pub async fn list_device(&self, entry: &DeviceEntry) -> Result<Version> {
		let keyring = self.keyring().await?;
		let keys = self.device_keys().await?;
		for _ in 0..super::registry::COMMIT_ATTEMPTS {
			let view = self.ordinary_base(&keyring, &keys).await?;
			let cur = view.current().expect("ordinary base has a current version");
			let parent = view.held.list(&cur).expect("held").clone();
			match parent.device(&entry.device_id) {
				Some(listed) if listed == entry => return Ok(parent.version),
				Some(_) => return Err(DeviceError::KeysDiffer(entry.device_id.clone())),
				None => {}
			}
			let removed = self.chain(&view.held).line_removed(&cur);
			if removed.ids.contains_key(&entry.device_id)
				|| removed.keys.contains(&entry.signing_public_key)
			{
				return Err(DeviceError::Removed(entry.device_id.clone()));
			}
			let number = Self::next(parent.version)?;
			let mut devices = parent.devices.clone();
			devices.push(entry.clone());
			let list = self.draft((&cur, &parent), number, devices);
			if self
				.commit(&keyring, &keys.signing, list, number, &view)
				.await?
				.is_some()
			{
				tracing::info!(device = %entry.device_id.as_str(), version = number.0, "listed device");
				return Ok(number);
			}
		}
		Err(DeviceError::RetriesExhausted(
			super::registry::COMMIT_ATTEMPTS,
		))
	}

	/// This device's own fingerprint. An approver shows it so the new
	/// device can confirm who is handing it keys.
	pub async fn own_fingerprint(&self) -> Result<Fingerprint> {
		let keys = self.device_keys().await?;
		Ok(Fingerprint::of(
			&Self::own_entry(&keys, &self.device),
			&self.drive,
			self.incarnation,
		))
	}

	/// On the new device: fetches its wrapped keys, opens the device list
	/// with them, and stores the keyring once every check passes.
	///
	/// `approver` is the fingerprint the approving device showed, confirmed
	/// on this device. The backend controls everything this device reads, so
	/// without that anchor a hostile store could wrap a key of its own,
	/// signed by a key it lists in a chain it made up. Requiring the wrapper's
	/// entry to match the confirmed fingerprint means only the real approver's
	/// signing key can hand over the keyring.
	pub async fn finish_attach(&self, approver: &Fingerprint) -> Result<usize> {
		let keys = self.device_keys().await?;
		let held = Keyring::new();
		let ring = self.import(&keys, &held, Some(approver)).await?;
		let n = ring.epochs().count();
		self.keys
			.store_keyring(&self.drive, self.incarnation, &ring)
			.await?;
		Ok(n)
	}

	/// On a device that already holds the keyring: adds epochs a rotation
	/// wrapped to it. Held epochs are never dropped, and a wrap that gives a
	/// different key for a held epoch is refused.
	pub async fn import_keys(&self) -> Result<usize> {
		let keys = self.device_keys().await?;
		let held = self.keyring().await?;
		let ring = self.import(&keys, &held, None).await?;
		let added = ring.epochs().count() - held.epochs().count();
		if added > 0 {
			self.keys
				.store_keyring(&self.drive, self.incarnation, &ring)
				.await?;
		}
		Ok(added)
	}

	/// Merges this device's wraps into `held`. Each new wrap is opened first,
	/// because the device list may be sealed under the epoch it carries, and
	/// its signature is checked against the list right after.
	async fn import(
		&self,
		keys: &crate::keys::DeviceKeys,
		held: &Keyring,
		approver: Option<&Fingerprint>,
	) -> Result<Keyring> {
		let binding = |epoch| WrapBinding {
			drive: &self.drive,
			incarnation: self.incarnation,
			epoch,
			recipient: &self.device,
		};
		let top = held.current().map(|(e, _)| e.0).unwrap_or(0);
		let mut wraps = Vec::new();
		for e in 1..=MAX_EPOCHS {
			match self
				.store
				.get_wrapped_key(self.incarnation, &self.device, Epoch(e))
				.await?
			{
				Some(bytes) => wraps.push(parse::<WrappedKey>(&bytes)?),
				// A missing slot ends the search only above what is held, so
				// a store that lost a wrap never shrinks the keyring.
				None if e > top => break,
				None => {}
			}
		}
		let mut ring = held.clone();
		let mut fresh = Vec::new();
		for w in &wraps {
			if w.epoch.0 > top || held.get(w.epoch).is_err() {
				let key = open_unverified(w, binding(w.epoch), &keys.wrapping)
					.ok_or(DeviceError::BadWrap("does not open"))?;
				ring.insert(w.epoch, key);
				fresh.push(w);
			}
		}
		if ring.is_empty() {
			return Err(DeviceError::NoKeysYet);
		}
		// A device that already holds keys reads the list only under them,
		// so the chain it checks new wraps against is one the store cannot
		// have made up with a key it chose. A new device has nothing held,
		// and the approver's fingerprint is its anchor instead.
		let read_ring = if approver.is_some() { &ring } else { held };
		let view = self.refresh_with(read_ring).await?;
		if view.forked() {
			return Err(DeviceError::Forked);
		}
		// Under held keys only, the head may be sealed under the very epoch
		// being imported and so not open. The highest valid version that did
		// open is then the trusted base: only key holders could have made it.
		let cur = match (view.current(), approver) {
			(Some(cur), _) => cur,
			(None, Some(_)) => return Err(DeviceError::NoKeysYet),
			(None, None) => {
				let chain = self.chain(&view.held);
				view.held
					.lists()
					.filter(|(n, _)| chain.is_valid(n))
					.max_by_key(|(n, l)| (l.list.version, **n))
					.map(|(n, _)| *n)
					.ok_or(DeviceError::NoVerifiedVersion)?
			}
		};
		let current = view.held.list(&cur).expect("held");
		if current.device(&self.device) != Some(&Self::own_entry(keys, &self.device)) {
			return Err(DeviceError::NotListed);
		}
		let line: Vec<&sd_backup_format::model::DeviceList> = view
			.held
			.line(&cur)
			.iter()
			.filter_map(|n| view.held.list(n))
			.collect();
		// Every wrap is checked, held epochs included, so a conflicting key
		// for an epoch this device already has is caught.
		for w in &wraps {
			let is_fresh = fresh.iter().any(|f| f.epoch == w.epoch);
			// A new epoch on an attached device must come from a device
			// listed now, not one removed earlier on the line.
			let wrapper = if is_fresh && approver.is_none() {
				current.device(&w.wrapped_by_device_id)
			} else {
				line.iter().find_map(|l| l.device(&w.wrapped_by_device_id))
			};
			let Some(wrapper) = wrapper else {
				if is_fresh {
					return Err(DeviceError::BadWrap("wrapper is not on the device list"));
				}
				continue;
			};
			if let Some(fp) = approver {
				if !Fingerprint::of(wrapper, &self.drive, self.incarnation).matches(fp) {
					return Err(DeviceError::BadWrap(
						"not wrapped by the confirmed approver",
					));
				}
			}
			let key = match unwrap_drive_key(
				w,
				binding(w.epoch),
				&keys.wrapping,
				&verifying_key(&wrapper.signing_public_key)?,
			) {
				Ok(key) => key,
				Err(_) if !is_fresh => continue,
				Err(_) => return Err(DeviceError::BadWrap("wrapper signature")),
			};
			if key.expose() != ring.get(w.epoch)?.expose() {
				return Err(DeviceError::ConflictingEpoch(w.epoch));
			}
		}
		Ok(ring)
	}
}
