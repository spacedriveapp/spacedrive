//! # Device list
//!
//! The signed chain that says which devices may sign roots for a drive, and
//! the writer that keeps it: attaching a device after a fingerprint check,
//! revoking one, rotating the drive key, repairing past a faulty head,
//! resolving a fork, and superseding a root head the list refuses.
//!
//! [`chain`] holds the reader rules over objects a caller already fetched and
//! does no I/O. [`Devices`] fetches, judges and commits through the same
//! conditional head commit as roots. [`policy`] decides who may sign.
//!
//! Key custody, who may commit a device list change on a hosted backend, and
//! whether a drive that cannot be recovered is acceptable are open owner
//! decisions. Nothing here settles them: keys come from a
//! [`KeyProvider`](crate::keys::KeyProvider), the signing policy is a trait,
//! and a hosted removal is refused until the hosted provider can revoke the
//! device's registration first.

pub mod attach;
pub mod chain;
pub mod checkpoint;
pub mod fork;
pub mod membership;
pub mod policy;
pub mod registry;
pub mod revoke;
pub mod rotate;
pub mod supersede;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;

use thiserror::Error;

use sd_backup_format::ids::{DeviceId, Version};
use sd_backup_format::FormatError;

use crate::keys::KeyError;
use crate::store::StoreError;
use crate::BackupError;

pub use attach::{AttachInbox, AttachRequest, BucketAttachInbox, Fingerprint, MemAttachInbox};
pub use checkpoint::{ChainRecord, ChainStore, FileChainStore, MemChainStore};
pub use membership::{ChainMembership, Sightings};
pub use registry::{Devices, ListView};
pub use revoke::RevokeOutcome;
pub use supersede::RootRepair;

#[derive(Debug, Error)]
pub enum DeviceError {
	#[error(transparent)]
	Backup(#[from] BackupError),

	#[error(transparent)]
	Store(#[from] StoreError),

	#[error("backup format: {0}")]
	Format(#[from] FormatError),

	#[error(transparent)]
	Key(#[from] KeyError),

	#[error("the drive has no device list yet")]
	NoDeviceList,

	#[error("the device list is forked; only a recovery may be committed")]
	Forked,

	#[error("the device list is not forked")]
	NotForked,

	#[error("no verified device list version to build on yet")]
	NoVerifiedVersion,

	#[error("the device list head has no verdict yet; fetch and try again")]
	HeadPending,

	#[error("this device is not listed in the version it would build on")]
	NotListed,

	#[error("device {0} is not listed")]
	UnknownDevice(DeviceId),

	#[error("device {0} is listed with other keys")]
	KeysDiffer(DeviceId),

	#[error(
		"device {0} or its signing key was removed from this drive and cannot be listed again"
	)]
	Removed(DeviceId),

	#[error("the confirmed fingerprint does not match the request")]
	FingerprintMismatch,

	#[error("no wrapped keys for this device yet; the approver has not finished")]
	NoKeysYet,

	#[error("a wrapped key does not verify: {0}")]
	BadWrap(&'static str),

	#[error("the store holds a different key for epoch {0:?} than this device")]
	ConflictingEpoch(sd_backup_format::ids::Epoch),

	#[error("a rotation to epoch {0:?} is already published; import it with import_keys")]
	RotationPending(sd_backup_format::ids::Epoch),

	#[error("another device rotated to epoch {0:?} at the same time; nothing was stored locally")]
	RotationConflict(sd_backup_format::ids::Epoch),

	#[error("device {0} is listed, so a rotation must keep it; revoke it first to cut it off")]
	NotKept(DeviceId),

	#[error(
		"the wrapped key slot of device {0} for epoch {1:?} already holds another device's wrap"
	)]
	WrapTaken(DeviceId, sd_backup_format::ids::Epoch),

	#[error("device list checkpoint: {0}")]
	Checkpoint(String),

	#[error("no tip pair this device may sign a recovery for")]
	NotEligible,

	#[error("the drive has no verified root to sign a removal against")]
	NoRootBasis,

	#[error("the removal is not on the device list line this device reads")]
	RemovalNotCurrent,

	#[error("the root head is not accepted under the device list, and no repair root can keep every honest root below it")]
	RootNeedsRepair,

	#[error("the root head is at version {head}, below the root a verified removal pinned at version {basis}; the head was rolled back")]
	HeadBelowRemovalBasis { head: u32, basis: u32 },

	#[error("{0} objects the repair root would reuse are gone from the store")]
	ReusedObjectsMissing(usize),

	#[error("removing a device on a hosted backend needs its registration revoked first, which the hosted provider does")]
	HostedRevocation,

	#[error(
		"a hosted backend takes wrapped keys only as one batch, which the hosted provider writes"
	)]
	HostedWraps,

	#[error("this device would be removed by the change it signs")]
	SelfRemoval,

	#[error("the version this device built is not valid: {0}")]
	SelfCheck(&'static str),

	#[error("version number {0:?} has no successor; the drive needs a new incarnation")]
	Overflow(Version),

	#[error("gave up after {0} commit attempts lost to other writers")]
	RetriesExhausted(u32),
}

pub type Result<T, E = DeviceError> = std::result::Result<T, E>;
