//! # Cloud store
//!
//! [`CloudStore`] is the [`BackupStore`] over one Cloud drive's heads. It
//! carries what the device list needs: reading both heads inline, reading a
//! committed root or device-list version by name, conditional head commits
//! with a device proof, and this device's own wrapped keys.
//!
//! On the server a head version is stored by name only through its head
//! commit, never through an object upload. So `put_object` only stages the
//! record a following `commit_head` carries, and a commit refuses to go
//! ahead if anything else was staged, rather than drop an object silently.
//! A root commit adds the epoch fields: `expected_epoch` is the epoch the
//! writer built on and `authority_epoch` the one it stores, from the
//! [`CommitContext`]. A device-list commit never carries them. Chunk and
//! object uploads and rotation have no route here yet and answer
//! `Unsupported`.
//!
//! [`CloudKeys`] is the matching [`KeyProvider`]: the account's one device
//! key pair under the single format id this account holds in the drive, and
//! the drive's keyring from the secret store.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, BoxStream};
use reqwest::Method;

use sd_backup::keys::{DeviceKeys, KeyError, KeyProvider};
use sd_backup::store::{
	BackupStore, CommitContext, CommitOutcome, Head, HeadRead, HeadTag, ObjectMeta, SlotWrite,
	StoreError, StoreInfo, StoreKind, SPEC_VERSION,
};
use sd_backup_format::{
	b64,
	canonical::canonicalize,
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName},
	keys::Keyring,
	object::name_of,
};

use crate::account::Account;
use crate::http::Request;
use crate::keyring::{decode_ring, encode_ring};
use crate::proof::Purpose;
use crate::secrets::names;
use crate::wire;
use crate::CloudError;

/// The largest chunk object the server takes.
pub const MAX_OBJECT: u64 = 16 * 1024 * 1024;

pub struct CloudStore {
	account: Arc<Account>,
	org: String,
	resource: String,
	own: Option<DeviceId>,
	staged: Mutex<BTreeMap<ObjectName, Bytes>>,
}

impl CloudStore {
	/// A store for drive `resource` (the server's `drv_` id) in `org`.
	/// `own` is this device's format id in the drive, for its wrapped keys.
	pub fn new(account: Arc<Account>, org: &str, resource: &str, own: Option<DeviceId>) -> Self {
		CloudStore {
			account,
			org: org.to_string(),
			resource: resource.to_string(),
			own,
			staged: Mutex::new(BTreeMap::new()),
		}
	}

	fn path(&self, tail: &str) -> String {
		format!("/v1/orgs/{}/drives/{}{}", self.org, self.resource, tail)
	}

	fn head_path(head: Head) -> &'static str {
		match head {
			Head::Root => "/heads/root",
			Head::DeviceList => "/heads/device-list",
		}
	}
}

fn store_err(e: CloudError) -> StoreError {
	match e.code() {
		Some("not_found") | Some("head_not_found") => StoreError::NotFound,
		_ => StoreError::Backend(e.to_string()),
	}
}

fn tag(version: u32, name: &ObjectName) -> HeadTag {
	HeadTag(format!("{version}:{name}"))
}

fn parse_tag(tag: &HeadTag) -> Result<(u32, ObjectName), StoreError> {
	let (v, n) = tag
		.0
		.split_once(':')
		.ok_or_else(|| StoreError::Backend("malformed head tag".into()))?;
	let v = v
		.parse()
		.map_err(|_| StoreError::Backend("malformed head tag".into()))?;
	let n = ObjectName::parse(n).map_err(|_| StoreError::Backend("malformed head tag".into()))?;
	Ok((v, n))
}

fn epoch_field(epoch: u64) -> Result<u32, StoreError> {
	u32::try_from(epoch).map_err(|_| StoreError::Backend("authority epoch out of range".into()))
}

fn unsupported<T>(what: &str) -> Result<T, StoreError> {
	Err(StoreError::Unsupported(format!(
		"{what} on Spacedrive Cloud (not built yet)"
	)))
}

#[async_trait]
impl BackupStore for CloudStore {
	fn info(&self) -> StoreInfo {
		StoreInfo {
			kind: StoreKind::Cloud,
			spec_version: SPEC_VERSION,
			max_object: MAX_OBJECT,
			supports_listing: false,
			runs_gc_server_side: false,
			ranged_reads: false,
		}
	}

	async fn probe(&self) -> Result<StoreInfo, StoreError> {
		self.account
			.call(&self.org, Request::new(Method::GET, self.path("")))
			.await
			.map_err(store_err)?;
		Ok(self.info())
	}

	async fn put_object(&self, name: &ObjectName, bytes: Bytes) -> Result<(), StoreError> {
		if name_of(&bytes) != *name {
			return Err(StoreError::NameMismatch);
		}
		self.staged.lock().expect("staged").insert(*name, bytes);
		Ok(())
	}

	async fn has_object(&self, _name: &ObjectName) -> Result<bool, StoreError> {
		unsupported("object existence checks")
	}

	async fn have_objects(&self, _names: &[ObjectName]) -> Result<Vec<bool>, StoreError> {
		unsupported("object existence checks")
	}

	async fn get_object(
		&self,
		name: &ObjectName,
		range: Option<Range<u64>>,
	) -> Result<Bytes, StoreError> {
		if range.is_some() {
			return unsupported("ranged reads of named copies");
		}
		let copy: wire::NamedCopy = self
			.account
			.call(
				&self.org,
				Request::new(Method::GET, self.path(&format!("/objects/{name}"))),
			)
			.await
			.and_then(|r| r.parse())
			.map_err(store_err)?;
		let bytes = Bytes::from(b64::decode(&copy.record).map_err(|_| StoreError::NotFound)?);
		Ok(bytes)
	}

	async fn read_head(&self, head: Head) -> Result<Option<HeadRead>, StoreError> {
		let resp = self
			.account
			.call(
				&self.org,
				Request::new(Method::GET, self.path(Self::head_path(head))),
			)
			.await;
		let read: wire::HeadRead = match resp.and_then(|r| r.parse()) {
			Ok(read) => read,
			Err(e) if e.code() == Some("head_not_found") => return Ok(None),
			Err(e) => return Err(store_err(e)),
		};
		let bytes = Bytes::from(
			b64::decode(&read.record).map_err(|_| StoreError::Backend("malformed head".into()))?,
		);
		let name = name_of(&bytes);
		Ok(Some(HeadRead {
			bytes,
			tag: tag(read.version, &name),
		}))
	}

	async fn commit_head(
		&self,
		head: Head,
		bytes: Bytes,
		expected: Option<HeadTag>,
		ctx: CommitContext,
	) -> Result<CommitOutcome, StoreError> {
		let name = name_of(&bytes);
		let staged = std::mem::take(&mut *self.staged.lock().expect("staged"));
		if staged.keys().any(|n| *n != name) {
			return unsupported("object uploads");
		}
		let (base_version, prior_hash) = match &expected {
			Some(t) => {
				let (v, n) = parse_tag(t)?;
				(Some(v), Some(n.to_string()))
			}
			None => (None, None),
		};
		let version = match base_version {
			None => 1,
			Some(u32::MAX) => {
				return Err(StoreError::Backend("version_overflow".into()));
			}
			Some(v) => v + 1,
		};
		let (expected_epoch, authority_epoch) = match head {
			Head::Root => (
				Some(epoch_field(ctx.expected_epoch)?),
				Some(epoch_field(ctx.stored_epoch())?),
			),
			Head::DeviceList => (None, None),
		};
		let body = wire::HeadCommit {
			base_version,
			prior_hash,
			version,
			record: b64::encode(&bytes),
			refs: ctx.refs.iter().map(ToString::to_string).collect(),
			expected_epoch,
			authority_epoch,
		};
		let key = self.account.signing_key();
		let resp = self
			.account
			.call(
				&self.org,
				Request::new(Method::POST, self.path(Self::head_path(head)))
					.json(&body)
					.proof(&key, Purpose::HeadCommit),
			)
			.await;
		match resp {
			Ok(_) => Ok(CommitOutcome::Committed {
				tag: tag(version, &name),
			}),
			Err(e) if e.code() == Some("head_version_conflict") => {
				Ok(CommitOutcome::Stale { current: None })
			}
			Err(e) => Err(store_err(e)),
		}
	}

	async fn create_wrapped_key(
		&self,
		_incarnation: Incarnation,
		_device: &DeviceId,
		_epoch: Epoch,
		_bytes: Bytes,
	) -> Result<SlotWrite, StoreError> {
		unsupported("single wrapped-key writes")
	}

	async fn get_wrapped_key(
		&self,
		incarnation: Incarnation,
		device: &DeviceId,
		epoch: Epoch,
	) -> Result<Option<Bytes>, StoreError> {
		if self.own.as_ref() != Some(device) {
			return unsupported("reading another device's wrapped keys");
		}
		let resp = self
			.account
			.call(
				&self.org,
				Request::new(Method::GET, self.path("/keys/mine")),
			)
			.await;
		let mine: wire::KeysMine = match resp.and_then(|r| r.parse()) {
			Ok(m) => m,
			Err(e) if e.code() == Some("not_found") => return Ok(None),
			Err(e) => return Err(store_err(e)),
		};
		if mine.incarnation != incarnation.0 {
			return Ok(None);
		}
		let found = mine
			.keys
			.into_iter()
			.find(|w| &w.device_id == device && w.epoch == epoch && w.incarnation == incarnation);
		match found {
			Some(w) => Ok(Some(Bytes::from(
				canonicalize(&w)
					.map_err(|e| StoreError::Backend(e.to_string()))?
					.into_bytes(),
			))),
			None => Ok(None),
		}
	}

	async fn put_recovery(
		&self,
		_incarnation: Incarnation,
		_id: &str,
		_bytes: Bytes,
	) -> Result<(), StoreError> {
		unsupported("recovery blob writes")
	}

	fn list_objects(&self) -> BoxStream<'_, Result<ObjectMeta, StoreError>> {
		Box::pin(stream::once(async { unsupported::<ObjectMeta>("listing") }))
	}

	async fn delete_object(&self, _name: &ObjectName) -> Result<(), StoreError> {
		unsupported("object deletes")
	}
}

/// Keys for one drive: the account's device keys under this account's one
/// format id in the drive, and the keyring from the secret store.
pub struct CloudKeys {
	account: Arc<Account>,
	drive: DriveId,
	own: DeviceId,
}

impl CloudKeys {
	pub fn new(account: Arc<Account>, drive: DriveId, own: DeviceId) -> Self {
		CloudKeys {
			account,
			drive,
			own,
		}
	}
}

fn key_err(e: impl std::fmt::Display) -> KeyError {
	KeyError::Storage(e.to_string())
}

#[async_trait]
impl KeyProvider for CloudKeys {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, KeyError> {
		if drive != &self.drive {
			return Ok(None);
		}
		let name = names::keyring(self.account.id(), &drive.to_string());
		match self.account.secrets().get(&name).await.map_err(key_err)? {
			Some(bytes) => {
				let (inc, ring) = decode_ring(&bytes).map_err(key_err)?;
				Ok((inc == incarnation).then_some(ring))
			}
			None => Ok(None),
		}
	}

	async fn store_keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		ring: &Keyring,
	) -> Result<(), KeyError> {
		if drive != &self.drive {
			return Err(KeyError::Storage("keyring for another drive".into()));
		}
		let name = names::keyring(self.account.id(), &drive.to_string());
		self.account
			.secrets()
			.set(&name, &encode_ring(incarnation, ring))
			.await
			.map_err(key_err)
	}

	async fn device_keys(&self, device: &DeviceId) -> Result<Option<DeviceKeys>, KeyError> {
		Ok((device == &self.own).then(|| self.account.device_keys()))
	}
}

/// A keyring held in memory for one test, such as the at-risk test of a
/// retired record. It has no device keys, so nothing can be signed with it.
pub struct ReadOnlyKeys {
	pub drive: DriveId,
	pub incarnation: Incarnation,
	pub ring: Keyring,
}

#[async_trait]
impl KeyProvider for ReadOnlyKeys {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, KeyError> {
		Ok((drive == &self.drive && incarnation == self.incarnation).then(|| self.ring.clone()))
	}

	async fn store_keyring(
		&self,
		_drive: &DriveId,
		_incarnation: Incarnation,
		_ring: &Keyring,
	) -> Result<(), KeyError> {
		Err(KeyError::Storage("read-only keyring".into()))
	}

	async fn device_keys(&self, _device: &DeviceId) -> Result<Option<DeviceKeys>, KeyError> {
		Ok(None)
	}
}

/// A store built over a whole account, shared by the drive helpers.
pub fn store_for(
	account: &Arc<Account>,
	org: &str,
	resource: &str,
	own: Option<DeviceId>,
) -> Arc<CloudStore> {
	Arc::new(CloudStore::new(account.clone(), org, resource, own))
}
