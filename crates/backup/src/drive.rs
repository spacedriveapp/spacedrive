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

/// The latest device list version a device has verified. Kept as security
/// state: a later head must descend from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListCheckpoint {
	pub version: Version,
	pub name: ObjectName,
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

impl VerifiedHead {
	/// The device list checkpoint this head was verified under.
	pub fn checkpoint(&self) -> ListCheckpoint {
		ListCheckpoint {
			version: self.list_version,
			name: self.list_name,
		}
	}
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

	/// Reads the head root and checks it before a write.
	///
	/// The device list is walked from its head down to version 1 by parent
	/// hash, and every version after the first must be signed by a device
	/// its parent lists, under the key the parent lists. A device dropped
	/// from the list therefore cannot sign its way back in. Versions that
	/// skip a number, repair or recover are refused until the full chain
	/// rules handle them. When `checkpoint` names the latest version this
	/// device verified before, the walk must pass through it, so a sibling
	/// line or an older head is refused instead of followed.
	///
	/// The root must cite a version on that line, be signed by a device the
	/// cited version lists, and its author must still be listed in the
	/// latest version unless the version that removed it set a root basis
	/// at or above the root. This device must be in the latest version.
	///
	/// `hint` is the root version this device last saw, where the search for
	/// the head's number starts.
	pub async fn read_head(
		&self,
		keyring: &Keyring,
		hint: Version,
		checkpoint: Option<&ListCheckpoint>,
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
		let chain = self
			.walk_lists(keyring, record.device_list_version, checkpoint)
			.await?;
		let (latest, latest_name) = chain.last().expect("walk returns at least version 1");
		self.check_listed(latest)?;
		let (cited, cited_name) = chain
			.get(record.device_list_version.0 as usize - 1)
			.filter(|(list, _)| list.version == record.device_list_version)
			.ok_or_else(|| {
				BackupError::BadHead("root cites a device list version past the head".into())
			})?;
		if *cited_name != record.device_list_hash {
			return Err(BackupError::BadHead(
				"root cites a device list off the verified line".into(),
			));
		}
		let author = cited
			.device(&record.author_device_id)
			.ok_or_else(|| BackupError::BadHead("root author is not in its device list".into()))?;
		verify_root(&record, &verifying_key(&author.signing_public_key)?)
			.map_err(|_| BackupError::BadHead("root signature".into()))?;
		let author_key = author.signing_public_key;
		for (list, _) in chain.iter().skip(record.device_list_version.0 as usize) {
			let still = list
				.device(&record.author_device_id)
				.is_some_and(|d| d.signing_public_key == author_key);
			if !still {
				let basis = list.root_basis.as_ref().ok_or_else(|| {
					BackupError::BadHead("device removal without a root basis".into())
				})?;
				if basis.version == record.version && basis.hash != name {
					return Err(BackupError::BadHead(
						"root differs from the root basis of a device removal".into(),
					));
				}
				if record.version > basis.version {
					return Err(BackupError::BadHead(
						"root author was removed from the device list below this root".into(),
					));
				}
				break;
			}
		}
		Ok(Some(VerifiedHead {
			record,
			name,
			tag: head.tag,
			list_version: latest.version,
			list_name: *latest_name,
		}))
	}

	/// The device list from version 1 to the head, each version checked
	/// against its parent. Index `n` holds version `n + 1`.
	async fn walk_lists(
		&self,
		keyring: &Keyring,
		hint: Version,
		checkpoint: Option<&ListCheckpoint>,
	) -> Result<Vec<(DeviceList, ObjectName)>> {
		let bad = |what: &str| BackupError::BadHead(what.into());
		let Some(head) = self.store.read_head(Head::DeviceList).await? else {
			return Err(bad("no device list"));
		};
		let head_name = name_of(&head.bytes);
		let from = checkpoint.map_or(hint, |c| c.version.max(hint));
		let (top, aad) = self
			.open_list_search(keyring, &head_name, &head.bytes, from)
			.ok_or_else(|| bad("device list head does not open"))?;
		if aad != top.version {
			return Err(bad("device list head skips a version"));
		}
		let mut chain = vec![(top, head_name)];
		loop {
			let (current, _) = chain.last().expect("non-empty");
			if current.recovers.is_some() || current.repairs.is_some() {
				return Err(bad(
					"device list repairs and recoveries are not handled yet",
				));
			}
			if current.version == Version(1) {
				break;
			}
			let parent_name = current
				.parent_hash
				.ok_or_else(|| bad("device list version without a parent"))?;
			let want = Version(current.version.0 - 1);
			let bytes = self.store.get_object(&parent_name, None).await?;
			let parent = self
				.open_list_at(keyring, &parent_name, &bytes, want)
				.filter(|list| list.version == want)
				.ok_or_else(|| bad("device list parent does not open at its version"))?;
			chain.push((parent, parent_name));
		}
		chain.reverse();
		verify_list_self(&chain[0].0)?;
		for pair in chain.windows(2) {
			let (parent, child) = (&pair[0].0, &pair[1].0);
			let signer = parent
				.device(&child.author_device_id)
				.filter(|d| d.role.is_none())
				.ok_or_else(|| {
					bad("device list version signed by a device its parent does not list")
				})?;
			verify_device_list(child, &verifying_key(&signer.signing_public_key)?)
				.map_err(|_| bad("device list signature"))?;
		}
		check_membership_rules(&chain)?;
		if let Some(checkpoint) = checkpoint {
			let on_line =
				chain
					.get(checkpoint.version.0 as usize - 1)
					.is_some_and(|(list, name)| {
						list.version == checkpoint.version && *name == checkpoint.name
					});
			if !on_line {
				return Err(bad(
					"device list head is not a descendant of the version this device verified",
				));
			}
		}
		Ok(chain)
	}

	fn check_listed(&self, list: &DeviceList) -> Result<()> {
		if list.device(&self.device).is_some() {
			Ok(())
		} else {
			Err(BackupError::DeviceRevoked)
		}
	}

	fn open_list_search(
		&self,
		keyring: &Keyring,
		name: &ObjectName,
		bytes: &[u8],
		from: Version,
	) -> Option<(DeviceList, Version)> {
		let start = from.0.max(1);
		(start..start.saturating_add(LIST_SEARCH_CAP))
			.chain((1..start).rev().take(LIST_SEARCH_CAP as usize))
			.find_map(|v| {
				self.open_list_at(keyring, name, bytes, Version(v))
					.map(|list| (list, Version(v)))
			})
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

/// Membership rules along one line from version 1: a listed id keeps its
/// key, a removed id or its key never comes back, no key sits under two
/// ids, and every version that removes a device names a root basis.
fn check_membership_rules(chain: &[(DeviceList, ObjectName)]) -> Result<()> {
	let bad = |what: &str| BackupError::BadHead(what.into());
	let mut removed_ids = std::collections::HashSet::new();
	let mut removed_keys = std::collections::HashSet::new();
	for (i, (list, _)) in chain.iter().enumerate() {
		let mut keys = std::collections::HashSet::new();
		for entry in &list.devices {
			if !keys.insert(entry.signing_public_key) {
				return Err(bad("device list lists one key under two ids"));
			}
			if removed_ids.contains(&entry.device_id)
				|| removed_keys.contains(&entry.signing_public_key)
			{
				return Err(bad("device list re-lists a removed device"));
			}
		}
		let Some((parent, _)) = i.checked_sub(1).map(|p| &chain[p]) else {
			continue;
		};
		let mut removes = false;
		for entry in &parent.devices {
			match list.device(&entry.device_id) {
				Some(now) if now.signing_public_key != entry.signing_public_key => {
					return Err(bad("device list changes a listed device's key"));
				}
				Some(_) => {}
				None => {
					removes = true;
					removed_ids.insert(entry.device_id.clone());
					removed_keys.insert(entry.signing_public_key);
				}
			}
		}
		if removes && list.root_basis.is_none() {
			return Err(bad("device list removes a device without a root basis"));
		}
	}
	Ok(())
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
