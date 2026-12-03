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
	sign::sign_device_list,
	wrap::{wrap_drive_key, wrapping_public_key, WrapBinding},
	SPEC_VERSION,
};

use crate::{
	commit::{commit_record, commit_root, find_root_version},
	devices::{
		chain::{replaces_removal_basis, root_accepted},
		rotate::signed_wrap,
		ChainStore, DeviceError, Devices,
	},
	error::{BackupError, Result},
	keys::{DeviceKeys, KeyProvider},
	store::{BackupStore, CommitContext, CommitOutcome, Head, HeadTag, SlotWrite},
};

/// The client version this engine writes into roots, and the highest
/// `min_client_version` it will write under.
pub const CLIENT_VERSION: &str = "2.0.0";

/// How many versions [`Drive::read_head`] tries in each direction when it
/// looks for the number a head root opens under.
pub const HEAD_SEARCH_CAP: u32 = 1 << 20;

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
	/// The device list as this drive handle has seen it. Kept for the
	/// handle's life so a fork whose other branch it saw earlier is noticed.
	devices: tokio::sync::OnceCell<tokio::sync::Mutex<Devices>>,
	/// Where every [`Devices`] made for this drive keeps its verified chain
	/// across restarts.
	chain: Option<Arc<dyn ChainStore>>,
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
			devices: tokio::sync::OnceCell::new(),
			chain: None,
		})
	}

	/// Keeps the device list this handle and every [`Devices`] made from it
	/// verify in `store`, so a restart starts from it.
	pub fn with_chain_store(mut self, store: Arc<dyn ChainStore>) -> Self {
		self.chain = Some(store);
		self
	}

	pub fn chain_store(&self) -> Option<Arc<dyn ChainStore>> {
		self.chain.clone()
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
				..CommitContext::default()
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
			let bytes = Bytes::from(canonicalize(&wrapped)?.into_bytes());
			// A slot an earlier attempt of this create filled holds this
			// device's signed wrap of the same keyring and is kept. Anything
			// else means the incarnation is not this device's to create.
			if let SlotWrite::Taken(held) = self
				.store
				.create_wrapped_key(self.incarnation, &self.device, epoch, bytes)
				.await?
			{
				let binding = WrapBinding {
					drive: &self.drive,
					incarnation: self.incarnation,
					epoch,
					recipient: &self.device,
				};
				if !signed_wrap(
					&held,
					binding,
					&wrapping,
					&self.device,
					&device_keys.signing.verifying_key(),
				) {
					return Err(BackupError::DriveExists);
				}
			}
		}
		Ok(())
	}

	/// Reads the head root and checks it before a write.
	///
	/// The device list is judged by the chain rules in
	/// [`crate::devices::chain`]: a version that breaks them is skipped and
	/// this device keeps writing under the last valid one, while a fork stops
	/// every write until a recovery resolves it. The head root must be one
	/// those rules accept, which covers its author's key in the version it
	/// cites and the window a later removal leaves it. This device must be
	/// listed in the current version. A root built on a refused root is
	/// refused too, so the roots below the head that a removal could have
	/// made invalid are walked and judged with it. When `checkpoint` names
	/// the latest version it verified before, the current version must
	/// descend from it, so an older head or a sibling line is refused even
	/// across restarts.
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

		let devices = self
			.devices
			.get_or_init(|| async { tokio::sync::Mutex::new(Devices::for_drive(self)) })
			.await
			.lock()
			.await;
		devices.cite_root(name, record.clone());
		devices
			.fetch_named(record.device_list_hash)
			.await
			.map_err(device_error)?;
		if let Some(checkpoint) = checkpoint {
			devices
				.fetch_named(checkpoint.name)
				.await
				.map_err(device_error)?;
		}
		devices
			.hold_head_chain(keyring, name, &record)
			.await
			.map_err(device_error)?;
		let view = devices.refresh().await.map_err(device_error)?;
		if view.forked() {
			return Err(BackupError::BadHead(
				"the device list is forked; resolve it before writing".into(),
			));
		}
		let (current, list) = view
			.current()
			.zip(view.current_list())
			.ok_or_else(|| BackupError::BadHead("no verified device list version".into()))?;
		if let Some(checkpoint) = checkpoint {
			if checkpoint.name != current && !view.held.is_ancestor(&checkpoint.name, &current) {
				return Err(BackupError::BadHead(
					"device list head is not a descendant of the version this device verified"
						.into(),
				));
			}
		}
		self.check_listed(list)?;
		let chain = devices.chain(&view.held);
		if root_accepted(&chain, &view.fork, &name) != Some(true) {
			return Err(BackupError::BadHead(
				"the head root is not accepted under the device list".into(),
			));
		}
		let replaced = replaces_removal_basis(&chain, &name, &record);
		if replaced {
			return Err(BackupError::BadHead(
				"the head root differs from the root a device removal was based on".into(),
			));
		}
		Ok(Some(VerifiedHead {
			record,
			name,
			tag: head.tag,
			list_version: list.version,
			list_name: current,
		}))
	}

	/// Every device list object this handle holds once `roots` are cited,
	/// and the device list head's tag. Refuses while the list is forked or
	/// its head has no verdict yet, since a collector must not delete while
	/// a reader could still need an object it cannot place.
	/// What the verified device removals pin as their `root_basis` at
	/// `version`, so a repair root's parent can be found off its prior links.
	pub async fn pinned_root(&self, version: Version) -> Result<crate::devices::chain::Pin> {
		let devices = self
			.devices
			.get_or_init(|| async { tokio::sync::Mutex::new(Devices::for_drive(self)) })
			.await
			.lock()
			.await;
		let view = devices.refresh().await.map_err(device_error)?;
		let chain = devices.chain(&view.held);
		Ok(crate::devices::chain::pinned_root(&chain, version))
	}

	pub async fn device_list_objects(
		&self,
		roots: impl IntoIterator<Item = (ObjectName, RootRecord)>,
	) -> Result<(std::collections::BTreeSet<ObjectName>, Option<HeadTag>)> {
		let devices = self
			.devices
			.get_or_init(|| async { tokio::sync::Mutex::new(Devices::for_drive(self)) })
			.await
			.lock()
			.await;
		for (name, record) in roots {
			devices.cite_root(name, record);
		}
		let view = devices.refresh().await.map_err(device_error)?;
		if view.forked() {
			return Err(BackupError::BadHead("the device list is forked".into()));
		}
		if view.head.is_some() && view.head_verdict != crate::devices::chain::Verdict::Valid {
			return Err(BackupError::BadHead(
				"the device list head has no valid verdict yet".into(),
			));
		}
		let mut names: std::collections::BTreeSet<ObjectName> =
			view.held.objects.keys().copied().collect();
		names.extend(view.head.as_ref().map(|(name, _)| *name));
		Ok((names, view.head_tag()))
	}

	fn check_listed(&self, list: &DeviceList) -> Result<()> {
		if list.device(&self.device).is_some() {
			Ok(())
		} else {
			Err(BackupError::DeviceRevoked)
		}
	}
}

struct CitedList {
	version: Version,
	name: ObjectName,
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

/// A chain error as the head check reports it. Store and key failures keep
/// their own kind so a caller can retry them; anything the chain rules
/// refuse is a bad head.
fn device_error(error: DeviceError) -> BackupError {
	match error {
		DeviceError::Backup(e) => e,
		DeviceError::Store(e) => BackupError::Store(e),
		other => BackupError::BadHead(other.to_string()),
	}
}
