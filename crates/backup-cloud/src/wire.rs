//! Request and response bodies of the Cloud API.
//!
//! Field names follow the published API where it fixes them. Where the API
//! leaves a name open (the token exchange and refresh bodies, the key
//! request list, the named-copy and credential responses) the name here is
//! provisional and lives only in this module, so a change is one edit.

use serde::{Deserialize, Serialize};

pub use sd_backup_format::model::{RecoveryBlob, WrappedKey};

pub use crate::recovery::RecoveryProofKey;

/// The RFC 8628 grant type.
pub const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceAuthorizationRequest {
	pub name: String,
	pub platform: String,
	pub client_version: String,
	/// Raw 32-byte Ed25519 public key, base64url.
	pub public_key: String,
	/// The existing registry device this grant binds to, sent with a
	/// rebind proof by that device's key.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub device_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceAuthorization {
	pub device_code: String,
	pub user_code: String,
	pub verification_uri: String,
	pub expires_in: u64,
	pub interval: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenRequest {
	pub grant_type: String,
	pub device_code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenResponse {
	pub access_token: String,
	pub refresh_token: String,
	pub expires_in: u64,
	/// The registry device id, `dev_...`.
	pub device_id: String,
	/// The org the user picked on the approval page.
	pub organization_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefreshRequest {
	pub refresh_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefreshResponse {
	pub access_token: String,
	pub refresh_token: String,
	pub expires_in: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct User {
	pub id: String,
	pub email: String,
	pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Membership {
	pub organization_id: String,
	pub organization_name: String,
	pub member_id: String,
	pub role: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
	pub user: User,
	pub active_organization_id: Option<String>,
	pub memberships: Vec<Membership>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateOrg {
	pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceResource {
	pub id: String,
	pub user_id: String,
	pub name: String,
	pub platform: String,
	pub signing_public_key: String,
	pub wrapping_public_key: Option<String>,
	pub fingerprint: Option<String>,
	#[serde(default)]
	pub peer_node_id: Option<String>,
	#[serde(default)]
	pub peer_node_proof: Option<String>,
	pub created_at: String,
	#[serde(default)]
	pub last_seen_at: Option<String>,
	pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceRegistry {
	pub devices: Vec<DeviceResource>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegisterKeys {
	pub wrapping_public_key: String,
	pub proof: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub peer_node_id: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub peer_node_proof: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FormatDriveCreate {
	pub drive_id: String,
	pub name: String,
	pub format_device_id: String,
	pub incarnation: u32,
	pub key_epoch: u32,
	pub wrapped_keys: Vec<WrappedKey>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub recovery: Option<RecoveryBlob>,
	/// Sent exactly when `recovery` is.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub recovery_proof_key: Option<RecoveryProofKey>,
}

/// A new key epoch. `recovery` replaces the drive's blob and must come with
/// its proof key; a drive that has a blob refuses a rotation without one.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeysRotate {
	pub key_epoch: u32,
	pub wrapped_keys: Vec<WrappedKey>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub recovery: Option<RecoveryBlob>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub recovery_proof_key: Option<RecoveryProofKey>,
}

/// Attach by recovery key: this device's own wraps for every epoch and a
/// MAC proving it knows the key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelfAttach {
	pub format_device_id: String,
	pub wrapped_keys: Vec<WrappedKey>,
	pub recovery_proof: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveResource {
	/// The server's resource id, `drv_...`, for URLs only.
	pub id: String,
	/// The format drive id. Legacy drives have none.
	#[serde(default)]
	pub drive_id: Option<String>,
	#[serde(default)]
	pub incarnation: Option<u32>,
	pub name: String,
	#[serde(default)]
	pub key_epoch: Option<u32>,
	#[serde(default)]
	pub attached: Option<bool>,
	pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Drives {
	pub drives: Vec<DriveResource>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeysMine {
	pub incarnation: u32,
	pub current_epoch: u32,
	pub keys: Vec<WrappedKey>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyRequestCreate {
	pub format_device_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyRequest {
	pub id: String,
	/// The requesting registry device.
	pub device_id: String,
	pub format_device_id: String,
	pub status: String,
	pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyRequests {
	pub requests: Vec<KeyRequest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Approve {
	pub wrapped_keys: Vec<WrappedKey>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadRead {
	pub version: u32,
	pub incarnation: u32,
	/// The encrypted record, base64url.
	pub record: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub authority_epoch: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadCommit {
	pub base_version: Option<u32>,
	pub prior_hash: Option<String>,
	pub version: u32,
	pub record: String,
	pub refs: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub expected_epoch: Option<u32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub authority_epoch: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeadCommitted {
	pub version: u32,
}

/// A root or device-list version fetched by name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamedCopy {
	pub record: String,
	pub committed_version: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
	Read,
	Claim,
	ReadWrite,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialMint {
	/// Format device id of the audience.
	pub audience: String,
	/// The audience's Ed25519 public key, base64url.
	pub audience_key: String,
	pub access: Access,
	pub epoch: u64,
	pub ttl_seconds: u64,
	/// How long the user's approval lasts; renewals never pass it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub approval_seconds: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialResponse {
	pub id: String,
	pub token: String,
	/// Unix seconds. Never later than `approved_until`, so it can be sooner
	/// than the requested lifetime.
	pub expires_at: u64,
	/// Unix seconds. The end of the user's approval.
	pub approved_until: u64,
	pub epoch: u64,
	pub access: Access,
}

/// One live credential as the list route shows it, without its token.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialInfo {
	pub id: String,
	pub audience: String,
	pub access: Access,
	pub epoch: u64,
	pub expires_at: u64,
	pub approved_until: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialList {
	pub credentials: Vec<CredentialInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ErrorBody {
	pub code: String,
	pub message: String,
}
