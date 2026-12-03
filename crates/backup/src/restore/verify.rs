//! Root verification, root selection and the durable chain checkpoint.
//!
//! A root is accepted only after its name hash, its decryption under the
//! version its position names, its signature by a device the cited device
//! list holds, and its place in the history this device has already seen.
//! The highest verified root is kept in a [`ChainCheckpoint`], which is
//! security state: it lives outside any rebuildable upload database, and
//! losing it only costs the rollback protection of the next read.
//!
//! Historical roots are reached from the verified head through
//! `prior_root_hash`, so their authenticity rests on the head's signature
//! and the hash chain. Reading one never lowers the checkpoint. When the
//! walk reaches an object that retention already deleted, the reader says
//! which version is the oldest it can still reach instead of reporting
//! corruption.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tracing::warn;

use sd_backup_format::{
	canonical,
	ids::{DeviceId, DriveId, Incarnation, ObjectName, Timestamp, Version},
	keys::Keyring,
	model::RootRecord,
	object::{self, IndexAad, DEFAULT_DECOMPRESSION_CAP},
	sign, FormatError,
};

use crate::commit::prior_position;
use crate::keys::KeyProvider;

use super::{DriveContext, ObjectKind, ReadError, RootSelector, StoreHandle, VerifiedRoot};
use crate::store::{Head, StoreError};

/// How many versions the head search tries above and below its starting
/// point before it gives up. A plain bucket carries no plaintext version
/// beside the head, so a reader with no checkpoint searches up from 1; each
/// attempt is one failed decryption of a small object.
pub const HEAD_SEARCH_CAP: u32 = 1 << 20;

/// What a root signed under one device list version may rely on.
///
/// Produced by the device list chain verifier, which this module does not
/// implement. `removals` maps each removed device to the lowest
/// `root_basis.version` among the verified removals of it: a root by that
/// device above that version is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
	pub version: Version,
	pub signers: BTreeMap<DeviceId, [u8; 32]>,
	pub removals: BTreeMap<DeviceId, Version>,
	/// While the list is forked, no new root is accepted.
	pub forked: bool,
}

/// Verifies the device list chain up to a cited version.
#[async_trait]
pub trait MembershipSource: Send + Sync {
	/// Fetches the cited version, checks its hash against `hash`, verifies
	/// the chain to it and answers what a root signed under it may rely on.
	async fn membership(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		version: Version,
		hash: &ObjectName,
	) -> Result<Membership, ReadError>;

	/// Refuses the head root `head` when it, or a root below it, is refused
	/// under the device list. A root on a refused root is refused too, so a
	/// head whose own author is fine can still sit on a removed device's
	/// root that a still-listed device built on before it saw the removal.
	async fn check_head_chain(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		head: &ObjectName,
		record: &RootRecord,
	) -> Result<(), ReadError>;

	/// The root that the verified removals pin as their `root_basis` at
	/// `version`. A repair root whose `parent_version` is pinned builds on
	/// that root, even when the head it supersedes swapped it out. Removals
	/// that pin different roots there are an error, never `None`, so a
	/// reader cannot fall back to the swapped root.
	async fn pinned_root(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		version: Version,
	) -> Result<Option<ObjectName>, ReadError>;
}

/// Supplies the drive keys this device holds for one incarnation.
///
/// Where keys live and who may hold them is an open owner decision. A host
/// passes its [`KeyProvider`] through [`ProviderKeys`].
#[async_trait]
pub trait KeyringSource: Send + Sync {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, ReadError>;
}

/// Reads keyrings from the key provider the upload side uses, so a device
/// has one place that holds its drive keys.
pub struct ProviderKeys(pub Arc<dyn KeyProvider>);

#[async_trait]
impl KeyringSource for ProviderKeys {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, ReadError> {
		self.0
			.keyring(drive, incarnation)
			.await
			.map_err(|e| ReadError::Keys(e.to_string()))
	}
}

/// The highest root this device has verified for one drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
	pub incarnation: Incarnation,
	pub version: Version,
	pub hash: ObjectName,
	pub device_list_version: Version,
}

impl Checkpoint {
	fn position(&self) -> (u32, u32) {
		(self.incarnation.0, self.version.0)
	}
}

/// Durable rollback state, one checkpoint per drive.
#[async_trait]
pub trait ChainCheckpoint: Send + Sync {
	async fn load(&self, drive: &DriveId) -> Result<Option<Checkpoint>, ReadError>;

	/// Records `checkpoint` if it is above the stored one. Never lowers it.
	async fn advance(&self, drive: &DriveId, checkpoint: Checkpoint) -> Result<(), ReadError>;
}

/// A checkpoint held in memory, for tests and for readers that accept
/// losing rollback protection on restart.
#[derive(Default)]
pub struct MemCheckpoint(Mutex<BTreeMap<DriveId, Checkpoint>>);

#[async_trait]
impl ChainCheckpoint for MemCheckpoint {
	async fn load(&self, drive: &DriveId) -> Result<Option<Checkpoint>, ReadError> {
		Ok(self.0.lock().await.get(drive).cloned())
	}

	async fn advance(&self, drive: &DriveId, checkpoint: Checkpoint) -> Result<(), ReadError> {
		let mut held = self.0.lock().await;
		if held
			.get(drive)
			.is_none_or(|current| checkpoint.position() > current.position())
		{
			held.insert(*drive, checkpoint);
		}
		Ok(())
	}
}

/// A checkpoint per drive in a directory, one small JSON file each,
/// replaced atomically and synced before the reader relies on it.
pub struct FileCheckpoint {
	dir: PathBuf,
	lock: Mutex<()>,
}

impl FileCheckpoint {
	pub fn new(dir: impl Into<PathBuf>) -> Self {
		Self {
			dir: dir.into(),
			lock: Mutex::new(()),
		}
	}

	fn path(&self, drive: &DriveId) -> PathBuf {
		self.dir.join(format!("{drive}.json"))
	}

	async fn read(&self, drive: &DriveId) -> Result<Option<Checkpoint>, ReadError> {
		match tokio::fs::read(self.path(drive)).await {
			Ok(bytes) => serde_json::from_slice(&bytes)
				.map(Some)
				.map_err(|e| ReadError::Io(format!("checkpoint is unreadable: {e}"))),
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
			Err(e) => Err(e.into()),
		}
	}
}

#[async_trait]
impl ChainCheckpoint for FileCheckpoint {
	async fn load(&self, drive: &DriveId) -> Result<Option<Checkpoint>, ReadError> {
		let _held = self.lock.lock().await;
		self.read(drive).await
	}

	async fn advance(&self, drive: &DriveId, checkpoint: Checkpoint) -> Result<(), ReadError> {
		let _held = self.lock.lock().await;
		if let Some(current) = self.read(drive).await? {
			if checkpoint.position() <= current.position() {
				return Ok(());
			}
		}
		let bytes = serde_json::to_vec(&checkpoint).map_err(|e| ReadError::Io(e.to_string()))?;
		let (dir, path) = (self.dir.clone(), self.path(drive));
		tokio::task::spawn_blocking(move || -> std::io::Result<()> {
			use std::io::Write;
			std::fs::create_dir_all(&dir)?;
			let tmp = path.with_extension("json.part");
			let mut file = std::fs::File::create(&tmp)?;
			file.write_all(&bytes)?;
			file.sync_all()?;
			std::fs::rename(&tmp, &path)?;
			// The rename is durable only once the directory is.
			#[cfg(unix)]
			std::fs::File::open(&dir)?.sync_all()?;
			Ok(())
		})
		.await
		.map_err(|e| ReadError::Io(e.to_string()))??;
		Ok(())
	}
}

/// Everything root verification calls out to.
#[derive(Clone)]
pub struct VerifyDeps {
	pub store: StoreHandle,
	pub membership: Arc<dyn MembershipSource>,
	pub checkpoint: Arc<dyn ChainCheckpoint>,
}

/// Opens a root record under the version its position names and checks
/// what the record can show on its own.
pub fn open_root(
	keyring: &Keyring,
	cx: &DriveContext,
	name: &ObjectName,
	bytes: &[u8],
	version: Version,
) -> Result<RootRecord, ReadError> {
	let aad = IndexAad::Root {
		drive: cx.drive,
		incarnation: cx.incarnation,
		version,
	};
	let json = object::open_index(keyring, name, bytes, aad, DEFAULT_DECOMPRESSION_CAP)
		.map_err(|e| ReadError::corrupt(ObjectKind::Root, e))?;
	let record: RootRecord =
		canonical::parse(&json).map_err(|e| ReadError::corrupt(ObjectKind::Root, e))?;
	record
		.validate()
		.map_err(|e| ReadError::corrupt(ObjectKind::Root, e))?;
	if record.drive_id != cx.drive || record.incarnation != cx.incarnation {
		return Err(ReadError::WrongDrive {
			root: record.version.0,
		});
	}
	if record.version != version {
		return Err(ReadError::invalid(
			ObjectKind::Root,
			"signed version differs from its position",
		));
	}
	Ok(record)
}

/// Finds the version a head root opens under through the search the upload
/// side uses. A root binds its version in its AAD, so the version that opens
/// it is its version; the guesses are never trusted beyond that.
pub fn find_root_version(
	keyring: &Keyring,
	cx: &DriveContext,
	name: &ObjectName,
	bytes: &[u8],
	from: Version,
	cap: u32,
) -> Result<RootRecord, ReadError> {
	crate::commit::find_root_version(keyring, cx.drive, cx.incarnation, name, bytes, from, cap)
		.map_err(|error| match error {
			FormatError::Decrypt => ReadError::HeadUnopenable,
			error => ReadError::corrupt(ObjectKind::Root, error),
		})
}

/// Checks the signature and the author's standing under the device list
/// the root cites.
pub async fn check_author(
	deps: &VerifyDeps,
	cx: &DriveContext,
	record: &RootRecord,
) -> Result<Membership, ReadError> {
	let membership = deps
		.membership
		.membership(
			&cx.drive,
			cx.incarnation,
			record.device_list_version,
			&record.device_list_hash,
		)
		.await?;
	let root = record.version.0;
	let author = &record.author_device_id;
	let key = membership
		.signers
		.get(author)
		.ok_or_else(|| ReadError::UnknownAuthor {
			root,
			author: author.clone(),
		})?;
	let key = sign::verifying_key(key).map_err(|_| ReadError::BadSignature { root })?;
	sign::verify_root(record, &key).map_err(|_| ReadError::BadSignature { root })?;
	if let Some(basis) = membership.removals.get(author) {
		if record.version > *basis {
			return Err(ReadError::RevokedAuthor {
				root,
				author: author.clone(),
			});
		}
	}
	Ok(membership)
}

/// Checks one link of the history: `parent` is what `child` names as its
/// prior root.
fn check_link(child: &RootRecord, parent: &RootRecord) -> Result<(), ReadError> {
	// A repair root skips the invalid head it supersedes, so its parent sits
	// below it: two or more versions down its prior links, or one when the
	// parent is the pinned root that head swapped out.
	let adjacent = if child.supersedes.is_some() {
		parent.version < child.version
	} else {
		parent.version.0 + 1 == child.version.0
	};
	if Some(parent.version) != child.parent_version || !adjacent {
		return Err(ReadError::BrokenChain(child.version.0));
	}
	if child.device_list_version < parent.device_list_version {
		return Err(ReadError::DeviceListRollback {
			root: child.version.0,
			cited: child.device_list_version.0,
			parent: parent.device_list_version.0,
		});
	}
	if child.authority_epoch < parent.authority_epoch {
		return Err(ReadError::AuthorityRollback {
			root: child.version.0,
		});
	}
	Ok(())
}

/// One step down the history. `Ok(None)` means retention deleted the parent.
pub async fn parent_of(
	deps: &VerifyDeps,
	keyring: &Keyring,
	cx: &DriveContext,
	child: &RootRecord,
) -> Result<Option<(ObjectName, RootRecord)>, ReadError> {
	Ok(history_step(deps, keyring, cx, child)
		.await?
		.map(|step| (step.name, step.record)))
}

/// A parent in the verified history, with the stored roots a repair root
/// skipped on the way to it.
struct Step {
	name: ObjectName,
	record: RootRecord,
	superseded: Vec<(ObjectName, Version)>,
}

/// Finds `child`'s parent. For a repair root that is the last valid root
/// below the invalid head it supersedes, reached through that head's own
/// prior links, or the root a removal pinned at `parent_version` when the
/// root on those links there has another hash. The skipped roots are opened
/// only to find the way down: they are never part of the history a reader
/// returns.
async fn history_step(
	deps: &VerifyDeps,
	keyring: &Keyring,
	cx: &DriveContext,
	child: &RootRecord,
) -> Result<Option<Step>, ReadError> {
	let Some(target) = child.parent_version else {
		return Ok(None);
	};
	let broken = || ReadError::BrokenChain(child.version.0);
	if child.supersedes.is_some() && child.supersedes != child.prior_root_hash {
		return Err(broken());
	}
	let mut superseded = Vec::new();
	let mut at = child.clone();
	loop {
		let (name, version) = prior_position(&at).ok_or_else(broken)?;
		// Positions only go down, so a planted chain cannot loop or climb.
		if version >= at.version || version < target {
			return Err(broken());
		}
		if child.supersedes.is_some() && version == target {
			let pinned = deps
				.membership
				.pinned_root(&cx.drive, cx.incarnation, target)
				.await?
				.filter(|p| *p != name);
			if let Some(pinned) = pinned {
				let bytes = match deps.store.get_object(&pinned, None).await {
					Ok(bytes) => bytes,
					Err(StoreError::NotFound) => return Ok(None),
					Err(e) => return Err(e.into()),
				};
				let record = open_root(keyring, cx, &pinned, &bytes, version)?;
				check_link(child, &record)?;
				superseded.push((name, version));
				return Ok(Some(Step {
					name: pinned,
					record,
					superseded,
				}));
			}
		}
		let bytes = match deps.store.get_object(&name, None).await {
			Ok(bytes) => bytes,
			Err(StoreError::NotFound) => return Ok(None),
			Err(e) => return Err(e.into()),
		};
		let record = open_root(keyring, cx, &name, &bytes, version)?;
		if child.supersedes.is_none() || (version == target && !superseded.is_empty()) {
			check_link(child, &record)?;
			return Ok(Some(Step {
				name,
				record,
				superseded,
			}));
		}
		if version == target {
			return Err(broken());
		}
		superseded.push((name, version));
		at = record;
	}
}

/// Reads and verifies the head root, checks it against the checkpoint and
/// raises the checkpoint to it.
pub async fn verify_head(
	deps: &VerifyDeps,
	keyring: &Keyring,
	cx: &DriveContext,
) -> Result<VerifiedRoot, ReadError> {
	let head = deps
		.store
		.read_head(Head::Root)
		.await?
		.ok_or(ReadError::NoHead)?;
	let name = object::name_of(&head.bytes);
	let held = deps.checkpoint.load(&cx.drive).await?;
	let from = match &held {
		Some(cp) if cp.incarnation == cx.incarnation => cp.version,
		_ => Version(1),
	};
	let record = find_root_version(keyring, cx, &name, &head.bytes, from, HEAD_SEARCH_CAP)?;
	let served = (record.incarnation.0, record.version.0);

	if let Some(cp) = &held {
		if served < cp.position() || (served == cp.position() && name != cp.hash) {
			return Err(ReadError::Rollback {
				seen: cp.position(),
				served,
			});
		}
	}
	let newer = held.as_ref().is_none_or(|cp| served > cp.position());

	let membership = check_author(deps, cx, &record).await?;
	if membership.forked && newer {
		return Err(ReadError::Forked);
	}
	deps.membership
		.check_head_chain(&cx.drive, cx.incarnation, &name, &record)
		.await?;

	if newer {
		if let Some(cp) = held.as_ref().filter(|cp| cp.incarnation == cx.incarnation) {
			if record.device_list_version < cp.device_list_version {
				return Err(ReadError::DeviceListRollback {
					root: record.version.0,
					cited: record.device_list_version.0,
					parent: cp.device_list_version.0,
				});
			}
		}
		link_to_checkpoint(deps, keyring, cx, &record, held.as_ref()).await?;
	}

	deps.checkpoint
		.advance(
			&cx.drive,
			Checkpoint {
				incarnation: record.incarnation,
				version: record.version,
				hash: name,
				device_list_version: record.device_list_version,
			},
		)
		.await?;
	Ok(VerifiedRoot {
		drive: cx.drive,
		incarnation: cx.incarnation,
		version: record.version,
		name,
		record,
	})
}

/// Walks a newer head down to the checkpointed version and checks the hash
/// there, so a head on a different history is refused.
///
/// The walk fails closed: when this device holds a checkpoint for the
/// incarnation and the walk cannot reach it, because an object on the way
/// is gone or sealed under an epoch this device lacks, the head is refused.
/// A store could otherwise hide one parent to slip in a head from another
/// branch. Without a checkpoint only the head's own parent is checked, and a
/// missing parent is accepted, since there is nothing to roll back from.
async fn link_to_checkpoint(
	deps: &VerifyDeps,
	keyring: &Keyring,
	cx: &DriveContext,
	head: &RootRecord,
	held: Option<&Checkpoint>,
) -> Result<(), ReadError> {
	let held = held.filter(|cp| cp.incarnation == cx.incarnation);
	let mut child = head.clone();
	loop {
		let step = match history_step(deps, keyring, cx, &child).await {
			Err(ReadError::MissingEpoch(epoch)) => {
				if held.is_some() {
					return Err(ReadError::MissingEpoch(epoch));
				}
				warn!(drive = %cx.drive, epoch, "older roots use a drive key epoch this device lacks; only the head is checked");
				return Ok(());
			}
			other => other?,
		};
		let Some(Step {
			name,
			record: parent,
			superseded,
		}) = step
		else {
			return match held {
				Some(cp) => Err(ReadError::UnverifiedHistory {
					checkpoint: cp.version.0,
					reached: child.version.0,
				}),
				None => Ok(()),
			};
		};
		// A repair the head carries may skip the root this device verified
		// last. That root must be the one the repair superseded, or the
		// head is on another history.
		if let Some(cp) = held.filter(|cp| cp.version > parent.version) {
			return match superseded.iter().find(|(_, v)| *v == cp.version) {
				Some((n, _)) if *n == cp.hash => {
					warn!(drive = %cx.drive, version = cp.version.0, "a repair root superseded the root this device verified last");
					Ok(())
				}
				_ => Err(ReadError::Rollback {
					seen: cp.position(),
					served: (parent.incarnation.0, parent.version.0),
				}),
			};
		}
		match held {
			Some(cp) if parent.version == cp.version => {
				// A reader that verified the swapped root before it saw the
				// removal follows the repair onto the pinned root.
				let swapped = superseded
					.iter()
					.any(|(n, v)| *n == cp.hash && *v == cp.version);
				if swapped {
					warn!(drive = %cx.drive, version = cp.version.0, "a repair root superseded the root this device verified last");
				}
				return if name == cp.hash || swapped {
					Ok(())
				} else {
					Err(ReadError::Rollback {
						seen: cp.position(),
						served: (parent.incarnation.0, parent.version.0),
					})
				};
			}
			Some(_) => {}
			None => return Ok(()),
		}
		child = parent;
	}
}

/// Verifies the head and then selects the root `selector` names from the
/// retained history.
pub async fn select_root(
	deps: &VerifyDeps,
	keyring: &Keyring,
	cx: &DriveContext,
	selector: &RootSelector,
) -> Result<VerifiedRoot, ReadError> {
	let head = verify_head(deps, keyring, cx).await?;
	let wanted = |record: &RootRecord| match selector {
		RootSelector::Head => true,
		RootSelector::Version(v) => record.version == *v,
		RootSelector::At(t) => record.created_at <= *t,
	};
	if let RootSelector::Version(v) = selector {
		if *v > head.version {
			return Err(ReadError::FutureVersion(v.0));
		}
	}
	if wanted(&head.record) {
		return Ok(head);
	}
	let mut child = head.record.clone();
	loop {
		match parent_of(deps, keyring, cx, &child).await? {
			Some((name, parent)) => {
				if wanted(&parent) {
					check_author(deps, cx, &parent).await?;
					return Ok(VerifiedRoot {
						drive: cx.drive,
						incarnation: cx.incarnation,
						version: parent.version,
						name,
						record: parent,
					});
				}
				child = parent;
			}
			None => {
				return Err(match selector {
					RootSelector::Version(v) => ReadError::VersionPruned {
						requested: v.0,
						oldest: child.version.0,
					},
					_ => ReadError::NothingThatOld {
						oldest: child.version.0,
						oldest_at: child.created_at.as_str().to_string(),
					},
				});
			}
		}
	}
}

/// Whether `t` names a moment the format can carry.
pub fn timestamp(text: &str) -> Result<Timestamp, ReadError> {
	Timestamp::parse(text).map_err(|_| ReadError::BadPath(text.to_string()))
}
