//! # Drives
//!
//! A [`Drive`] is one space's backup in one store, seen from one device: the
//! drive id (which equals the space id), its incarnation, this device's
//! format device id, the store and the key provider.
//!
//! [`Drive::create`] sets a drive up. Keys and the first device list version
//! go first and the first root last, and every step finds and reuses what
//! an earlier crashed attempt left behind, so running it again finishes the
//! job instead of failing.
//!
//! [`Drive::read_head`] reads and checks the head root before any write. It
//! checks the root against the device list version it cites and checks that
//! this device is still listed in the latest device list. That check fails
//! closed. It is not the full device list chain verification, which lives
//! with the device list code.

use std::sync::Arc;

use bytes::Bytes;
use chrono::{SecondsFormat, Utc};

use sd_backup_format::{
	canonical::{canonicalize, parse},
	entropy::{random, OsEntropy},
	ids::{DeviceId, DriveId, Epoch, Incarnation, ObjectName, Timestamp, Version},
	keys::{derive, DriveKey, Keyring},
	model::{DeviceEntry, DeviceList, DeviceListKind, DirectoryNode, RootKind, RootRecord},
	object::{name_of, open_index, seal_index, IndexAad, DEFAULT_DECOMPRESSION_CAP},
	sign::{sign_device_list, verify_device_list, verify_root, verifying_key},
	wrap::{wrap_drive_key, wrapping_public_key, WrapBinding},
	SPEC_VERSION,
};

use crate::{
	commit::{commit_record, commit_root, find_root_version},
	error::{BackupError, Result},
	keys::{DeviceKeys, KeyProvider},
	store::{BackupStore, CommitContext, CommitOutcome, Head, HeadTag},
};

/// The client version this engine writes into roots, and the highest
/// `min_client_version` it will write under.
pub const CLIENT_VERSION: &str = "2.0.0";

/// How many versions [`Drive::read_head`] tries in each direction when it
/// looks for the number a head root opens under.
pub const HEAD_SEARCH_CAP: u32 = 1 << 20;

/// How many numbers a device list head is tried under. Device list
/// versions move far less often than roots.
const LIST_SEARCH_CAP: u32 = 4096;

/// The current time in the format's one timestamp spelling.
pub fn now() -> Timestamp {
	Timestamp::parse(&Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true))
		.expect("chrono writes the format's timestamp spelling")
}

/// A head root that opened, verified against the device list it cites, and
/// the tag to commit on top of it.
#[derive(Debug, Clone)]
pub struct VerifiedHead {
	pub record: RootRecord,
	pub name: ObjectName,
	pub tag: HeadTag,
	/// The latest device list version, which lists this device. A new root
	/// cites it.
	pub list_version: Version,
	pub list_name: ObjectName,
}

/// What [`Drive::create`] produced.
#[derive(Debug, Clone)]
pub struct DriveSummary {
	pub drive: DriveId,
	pub incarnation: Incarnation,
	pub root_version: Version,
	pub root_name: ObjectName,
}

/// Options for [`Drive::create`].
#[derive(Debug, Clone, Default)]
pub struct CreateOptions {
	/// The space's authority epoch, which the first root adopts.
	pub authority_epoch: u64,
}

pub struct Drive {
	pub store: Arc<dyn BackupStore>,
	pub keys: Arc<dyn KeyProvider>,
	pub drive: DriveId,
	pub incarnation: Incarnation,
	pub device: DeviceId,
}

impl Drive {
	/// Refuses a space id that is not a UUIDv7, since the drive id must be.
	pub fn new(
		store: Arc<dyn BackupStore>,
		keys: Arc<dyn KeyProvider>,
		space_id: [u8; 16],
		incarnation: Incarnation,
		device: DeviceId,
	) -> Result<Self> {
		let drive = DriveId::from_bytes(space_id).map_err(|_| BackupError::DriveIdNotV7)?;
		Ok(Self {
			store,
			keys,
			drive,
			incarnation,
			device,
		})
	}

	pub async fn keyring(&self) -> Result<Keyring> {
		self.keys
			.keyring(&self.drive, self.incarnation)
			.await?
			.filter(|ring| !ring.is_empty())
			.ok_or(BackupError::NoKeyring)
	}

	pub async fn device_keys(&self) -> Result<DeviceKeys> {
		self.keys
			.device_keys(&self.device)
			.await?
			.ok_or(BackupError::NoDeviceKeys)
	}

	/// Sets the drive up: probe, keyring, device list version 1, this
	/// device's wrapped keys, then the first root.
	pub async fn create(&self, opts: CreateOptions) -> Result<DriveSummary> {
		self.store.probe().await?;
		let device_keys = self.device_keys().await?;
		let keyring = match self.keys.keyring(&self.drive, self.incarnation).await? {
			Some(ring) if !ring.is_empty() => ring,
			_ => {
				let mut ring = Keyring::new();
				ring.insert(Epoch(1), DriveKey::from_bytes(random(&mut OsEntropy)));
				self.keys
					.store_keyring(&self.drive, self.incarnation, &ring)
					.await?;
				ring
			}
		};
		if self.store.read_head(Head::Root).await?.is_some() {
			return Err(BackupError::DriveExists);
		}
		let list = self.first_device_list(&keyring, &device_keys).await?;
		self.wrap_to_self(&keyring, &device_keys).await?;

		let (epoch, key) = keyring.current().ok_or(BackupError::NoKeyring)?;
		let empty = canonicalize(&DirectoryNode::with_entries(Vec::new()))?;
		let dir = seal_index(
			&derive(key),
			epoch,
			IndexAad::Directory { drive: self.drive },
			&empty,
			&mut OsEntropy,
		);
		self.store
			.put_object(&dir.name, Bytes::from(dir.bytes))
			.await?;
		let record = RootRecord {
			format: SPEC_VERSION,
			kind: RootKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version: Version(1),
			parent_version: None,
			prior_root_hash: None,
			created_at: now(),
			author_device_id: self.device.clone(),
			key_epoch: epoch,
			authority_epoch: opts.authority_epoch,
			authority_holder: None,
			device_list_version: list.version,
			device_list_hash: list.name,
			min_client_version: CLIENT_VERSION.to_string(),
			root: dir.name,
			supersedes: None,
			signature: None,
		};
		let (outcome, _, sealed) = commit_root(
			self.store.as_ref(),
			&keyring,
			&device_keys.signing,
			record,
			None,
			CommitContext {
				expected_epoch: opts.authority_epoch,
			},
			&mut OsEntropy,
		)
		.await?;
		match outcome {
			CommitOutcome::Committed { .. } => Ok(DriveSummary {
				drive: self.drive,
				incarnation: self.incarnation,
				root_version: Version(1),
				root_name: sealed.name,
			}),
			CommitOutcome::Stale { .. } => Err(BackupError::DriveExists),
		}
	}

	/// Writes device list version 1 listing only this device, or reuses the
	/// one an earlier attempt committed.
	async fn first_device_list(
		&self,
		keyring: &Keyring,
		device_keys: &DeviceKeys,
	) -> Result<CitedList> {
		let aad = IndexAad::DeviceList {
			drive: self.drive,
			incarnation: self.incarnation,
			version: Version(1),
		};
		if let Some(head) = self.store.read_head(Head::DeviceList).await? {
			let name = name_of(&head.bytes);
			let json = open_index(keyring, &name, &head.bytes, aad, DEFAULT_DECOMPRESSION_CAP)
				.map_err(|_| BackupError::DriveExists)?;
			let list: DeviceList = parse(&json)?;
			let mine = list.device(&self.device).is_some_and(|d| {
				d.signing_public_key == device_keys.signing.verifying_key().to_bytes()
			});
			if list.version != Version(1) || !mine {
				return Err(BackupError::DriveExists);
			}
			return Ok(CitedList {
				version: Version(1),
				name,
			});
		}
		let mut list = DeviceList {
			format: SPEC_VERSION,
			kind: DeviceListKind,
			drive_id: self.drive,
			incarnation: self.incarnation,
			version: Version(1),
			parent_hash: None,
			created_at: now(),
			author_device_id: self.device.clone(),
			devices: vec![DeviceEntry {
				device_id: self.device.clone(),
				signing_public_key: device_keys.signing.verifying_key().to_bytes(),
				wrapping_public_key: wrapping_public_key(&device_keys.wrapping),
				role: None,
				expires_at: None,
			}],
			recovers: None,
			repairs: None,
			root_basis: None,
			signature: None,
		};
		list.validate()?;
		sign_device_list(&device_keys.signing, &mut list)?;
		let (epoch, key) = keyring.current().ok_or(BackupError::NoKeyring)?;
		let sealed = seal_index(
			&derive(key),
			epoch,
			aad,
			&canonicalize(&list)?,
			&mut OsEntropy,
		);
		match commit_record(
			self.store.as_ref(),
			Head::DeviceList,
			&sealed,
			None,
			CommitContext::default(),
		)
		.await?
		{
			CommitOutcome::Committed { .. } => Ok(CitedList {
				version: Version(1),
				name: sealed.name,
			}),
			CommitOutcome::Stale { .. } => Err(BackupError::DriveExists),
		}
	}

	/// Wraps every epoch of the keyring to this device, so this device can
	/// fetch its own keys back from the store.
	async fn wrap_to_self(&self, keyring: &Keyring, device_keys: &DeviceKeys) -> Result<()> {
		let wrapping = wrapping_public_key(&device_keys.wrapping);
		for (epoch, key) in keyring.epochs() {
			let wrapped = wrap_drive_key(
				WrapBinding {
					drive: &self.drive,
					incarnation: self.incarnation,
					epoch,
					recipient: &self.device,
				},
				key,
				&wrapping,
				&self.device,
				&device_keys.signing,
				&mut OsEntropy,
			)?;
			self.store
				.put_wrapped_key(
					self.incarnation,
					&self.device,
					epoch,
					Bytes::from(canonicalize(&wrapped)?.into_bytes()),
				)
				.await?;
		}
		Ok(())
	}

	/// Reads the head root and checks it before a write: it opens, names
	/// this drive and incarnation, cites a device list version that lists
	/// its author under the key that signed it, and this device is listed
	/// in both that version and the latest device list.
	///
	/// `hint` is the version this device last saw, where the search for the
	/// head's number starts.
	pub async fn read_head(
		&self,
		keyring: &Keyring,
		hint: Version,
	) -> Result<Option<VerifiedHead>> {
		let Some(head) = self.store.read_head(Head::Root).await? else {
			return Ok(None);
		};
		let name = name_of(&head.bytes);
		let record = find_root_version(
			keyring,
			self.drive,
			self.incarnation,
			&name,
			&head.bytes,
			hint,
			HEAD_SEARCH_CAP,
		)
		.map_err(|e| BackupError::BadHead(e.to_string()))?;
		if record.format != SPEC_VERSION {
			return Err(BackupError::BadHead("unknown format".into()));
		}
		if newer_than(&record.min_client_version, CLIENT_VERSION) {
			return Err(BackupError::ClientTooOld(record.min_client_version.clone()));
		}
		let cited = self
			.open_list_by_name(
				keyring,
				&record.device_list_hash,
				record.device_list_version,
			)
			.await?;
		let author = cited
			.device(&record.author_device_id)
			.ok_or_else(|| BackupError::BadHead("root author is not in its device list".into()))?;
		verify_root(&record, &verifying_key(&author.signing_public_key)?)
			.map_err(|_| BackupError::BadHead("root signature".into()))?;
		self.check_listed(&cited)?;
		let (list_version, list_name) = self
			.check_latest_list(keyring, record.device_list_version)
			.await?;
		if list_version < record.device_list_version {
			return Err(BackupError::BadHead(
				"device list head is older than the version the root cites".into(),
			));
		}
		Ok(Some(VerifiedHead {
			record,
			name,
			tag: head.tag,
			list_version,
			list_name,
		}))
	}

	async fn check_latest_list(
		&self,
		keyring: &Keyring,
		cited: Version,
	) -> Result<(Version, ObjectName)> {
		let Some(head) = self.store.read_head(Head::DeviceList).await? else {
			return Err(BackupError::BadHead("no device list".into()));
		};
		let name = name_of(&head.bytes);
		let list = self
			.open_list_search(keyring, &name, &head.bytes, cited)
			.ok_or_else(|| BackupError::BadHead("device list head does not open".into()))?;
		verify_list_self(&list)?;
		self.check_listed(&list)?;
		Ok((list.version, name))
	}

	fn check_listed(&self, list: &DeviceList) -> Result<()> {
		if list.device(&self.device).is_some() {
			Ok(())
		} else {
			Err(BackupError::DeviceRevoked)
		}
	}

	/// Fetches a device list version by name and opens it. A version's AAD
	/// number is its parent's version plus one, which equals its own
	/// version except after a repair, so both are tried.
	async fn open_list_by_name(
		&self,
		keyring: &Keyring,
		name: &ObjectName,
		version: Version,
	) -> Result<DeviceList> {
		let bytes = self.store.get_object(name, None).await?;
		let list = [version, Version(version.0.saturating_sub(1))]
			.into_iter()
			.filter(|v| v.0 > 0)
			.find_map(|v| self.open_list_at(keyring, name, &bytes, v))
			.ok_or_else(|| BackupError::BadHead("cited device list does not open".into()))?;
		if list.version != version {
			return Err(BackupError::BadHead("cited device list version".into()));
		}
		verify_list_self(&list)?;
		Ok(list)
	}

	fn open_list_search(
		&self,
		keyring: &Keyring,
		name: &ObjectName,
		bytes: &[u8],
		from: Version,
	) -> Option<DeviceList> {
		let start = from.0.max(1);
		(start..start.saturating_add(LIST_SEARCH_CAP))
			.chain((1..start).rev().take(LIST_SEARCH_CAP as usize))
			.find_map(|v| self.open_list_at(keyring, name, bytes, Version(v)))
	}

	fn open_list_at(
		&self,
		keyring: &Keyring,
		name: &ObjectName,
		bytes: &[u8],
		aad_version: Version,
	) -> Option<DeviceList> {
		let json = open_index(
			keyring,
			name,
			bytes,
			IndexAad::DeviceList {
				drive: self.drive,
				incarnation: self.incarnation,
				version: aad_version,
			},
			DEFAULT_DECOMPRESSION_CAP,
		)
		.ok()?;
		let list: DeviceList = parse(&json).ok()?;
		(list.validate().is_ok()
			&& list.drive_id == self.drive
			&& list.incarnation == self.incarnation)
			.then_some(list)
	}
}

struct CitedList {
	version: Version,
	name: ObjectName,
}

/// Checks a device list version's signature against its author's key as
/// that same version lists it. A version whose author it does not list is
/// refused, which is stricter than the chain rules and never accepts more.
fn verify_list_self(list: &DeviceList) -> Result<()> {
	let author = list
		.device(&list.author_device_id)
		.ok_or_else(|| BackupError::BadHead("device list author is not listed".into()))?;
	verify_device_list(list, &verifying_key(&author.signing_public_key)?)
		.map_err(|_| BackupError::BadHead("device list signature".into()))
}

/// Whether dotted version `a` is above `b`. Missing parts count as zero and
/// anything unparsable counts as newer, so an odd value fails closed.
pub fn newer_than(a: &str, b: &str) -> bool {
	let parts = |s: &str| -> Option<Vec<u64>> {
		s.split(['.', '-'])
			.take(3)
			.map(|p| p.parse().ok())
			.collect()
	};
	match (parts(a), parts(b)) {
		(Some(mut a), Some(mut b)) => {
			a.resize(3, 0);
			b.resize(3, 0);
			a > b
		}
		_ => true,
	}
}
