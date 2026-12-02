//! Engine errors.
//!
//! Messages name what failed and never carry key material, plaintext paths
//! of a drive's files, or content hashes, so they are safe to log.

use thiserror::Error;

use sd_backup_format::FormatError;

use crate::{keys::KeyError, store::StoreError};

#[derive(Debug, Error)]
pub enum BackupError {
	#[error(transparent)]
	Store(#[from] StoreError),

	#[error("backup format: {0}")]
	Format(#[from] FormatError),

	#[error(transparent)]
	Key(#[from] KeyError),

	#[error("this device holds no keyring for the drive")]
	NoKeyring,

	#[error("this device has no keys under its device id")]
	NoDeviceKeys,

	#[error("drive id is not a UUIDv7, so it cannot be a backup drive")]
	DriveIdNotV7,

	#[error("the drive already has a root")]
	DriveExists,

	#[error("the drive has no root yet")]
	NoDrive,

	#[error("this device is not in the drive's device list")]
	DeviceRevoked,

	#[error("the drive's head does not verify: {0}")]
	BadHead(String),

	#[error("the head root was written by a newer client ({0})")]
	ClientTooOld(String),

	#[error("local authority epoch {local} does not match the drive's {drive}")]
	AuthorityEpoch { local: u64, drive: u64 },

	#[error("gave up after {0} commit attempts lost to other writers")]
	RetriesExhausted(u32),

	#[error("pending chunk references are not defined in format version 1")]
	PendingUnsupported,

	#[error("local backup state: {0}")]
	State(String),

	#[error("reading the space: {0}")]
	Source(String),

	#[error("garbage collection is running on this drive; try again once it finishes")]
	CollectorRunning,

	#[error("this device's lease on the drive lapsed before the commit")]
	LeaseLapsed,

	#[error("garbage collection refused: {0}")]
	GcRefused(String),

	#[error("io: {0}")]
	Io(#[from] std::io::Error),
}

impl From<sqlx::Error> for BackupError {
	fn from(e: sqlx::Error) -> Self {
		BackupError::State(e.to_string())
	}
}

pub type Result<T, E = BackupError> = std::result::Result<T, E>;
