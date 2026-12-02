//! Errors from the Cloud API and from the local steps around it.
//!
//! Messages never carry a token, a presigned URL or key material.

use serde_json::{Map, Value};
use thiserror::Error;

use sd_backup::devices::DeviceError;
use sd_backup::store::StoreError;
use sd_backup_format::FormatError;

use crate::risk::AtRiskDrive;
use crate::secrets::SecretError;

#[derive(Debug, Error)]
pub enum CloudError {
	/// An error envelope the client has no special handling for. Callers
	/// branch on `code`; unknown codes fall back on `status`.
	#[error("cloud API error {status} {code}: {message}")]
	Api {
		status: u16,
		code: String,
		message: String,
		extra: Map<String, Value>,
	},

	/// This registry device was revoked. The account's tokens are useless
	/// from now on.
	#[error("this device was removed from the organization")]
	DeviceRevoked,

	#[error("the session expired; sign in again")]
	Unauthorized,

	/// The user's approval behind a scoped credential ran out. Only the user
	/// can extend it, by approving again.
	#[error("the approval for this credential expired; ask the user again")]
	ApprovalExpired,

	#[error("the sign-in code expired before it was approved")]
	GrantExpired,

	#[error("the sign-in was denied in the browser")]
	GrantDenied,

	#[error("network error: {0}")]
	Transport(String),

	#[error("unexpected response from the server: {0}")]
	Decode(String),

	#[error("rate limited; gave up after {0} attempts")]
	RetriesExhausted(u32),

	#[error(transparent)]
	Secrets(#[from] SecretError),

	#[error("backup format: {0}")]
	Format(#[from] FormatError),

	#[error(transparent)]
	Device(#[from] DeviceError),

	#[error(transparent)]
	Store(#[from] StoreError),

	#[error("not signed in to Spacedrive Cloud")]
	NotSignedIn,

	/// The drive has no recovery blob, or the server keeps no recovery
	/// verifier for it, so the recovery key cannot be used on it.
	#[error("this drive has no recovery key set")]
	RecoveryMissing,

	#[error("not signed in to organization {0}")]
	NoSession(String),

	#[error("{0}")]
	Refused(String),

	/// The action would leave drives whose keys may exist only on this
	/// machine. It runs only after the user confirms each one by name.
	#[error("{} drive(s) need a typed confirmation first", .0.len())]
	ConfirmationRequired(Vec<AtRiskDrive>),

	#[error("the fingerprint does not match the device")]
	FingerprintMismatch,

	#[error(
		"the server could not be reached to revoke this device; confirm again to finish locally"
	)]
	RevokeUnreachable,
}

impl CloudError {
	/// The envelope code, if the server sent one.
	pub fn code(&self) -> Option<&str> {
		match self {
			CloudError::Api { code, .. } => Some(code),
			CloudError::DeviceRevoked => Some("device_revoked"),
			CloudError::Unauthorized => Some("unauthorized"),
			CloudError::RecoveryMissing => Some("recovery_missing"),
			CloudError::ApprovalExpired => Some("approval_expired"),
			_ => None,
		}
	}

	pub fn status(&self) -> Option<u16> {
		match self {
			CloudError::Api { status, .. } => Some(*status),
			_ => None,
		}
	}

	/// Whether the server never answered, as opposed to answering with a
	/// refusal.
	pub fn is_unreachable(&self) -> bool {
		match self {
			CloudError::Transport(_) | CloudError::RetriesExhausted(_) => true,
			CloudError::Api { status, .. } => *status >= 500,
			_ => false,
		}
	}
}
