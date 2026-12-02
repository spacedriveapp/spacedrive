//! # Storage credential broker
//!
//! Short-lived, drive-scoped API tokens that a remote machine uses to read
//! a drive or commit to it on a holder's behalf. A credential is never a
//! bucket key. It names an audience (a format device id and its Ed25519
//! key, which proves possession on every request), an access level, the
//! epoch the requester claims to hold, and lives at most 900 seconds.
//!
//! Every mint carries a [`UserApproval`]: how long the user agreed to let
//! the audience in. The server caps each credential at the end of that
//! approval and renewals never move it, so a credential can come back with
//! a shorter life than requested and the returned `expires_at` is the only
//! one that counts. The server cannot tell a mint the user approved from
//! one a program made up, so the limit holds only if mints come from user
//! actions; callers must build a [`UserApproval`] from what the user saw
//! and approved, never on their own.
//!
//! When the approval runs out, renewal fails with
//! [`CredentialError::ApprovalExpired`]: the user has to approve again, and
//! nothing here retries or mints a replacement. A credential the server no
//! longer knows fails with [`CredentialError::Revoked`] and is dropped.
//! Read credentials are never renewed.
//!
//! The Cloud implementation calls the backend's credential routes, which
//! are not built yet; their paths and bodies here are provisional. Who may
//! mint which access level is the backend's rule, not this client's: the
//! client checks only what it can (the lifetime cap, renewal after half
//! life, the approval window) and passes refusals through. Stores with no
//! way to mint short-lived credentials use [`NoBroker`], which refuses
//! every request.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Method;
use thiserror::Error;
use zeroize::Zeroizing;

use sd_backup_format::{
	b64,
	ids::{DeviceId, DriveId},
};

use crate::account::Account;
use crate::http::Request;
use crate::proof::Purpose;
use crate::wire::{self, Access};
use crate::CloudError;

/// The longest lifetime a credential may have.
pub const MAX_TTL: Duration = Duration::from_secs(900);
/// The shortest approval the server accepts.
pub const MIN_APPROVAL: Duration = Duration::from_secs(900);
/// The longest approval the server accepts.
pub const MAX_APPROVAL: Duration = Duration::from_secs(43_200);
/// The approval the server applies when a mint names none.
pub const DEFAULT_APPROVAL: Duration = Duration::from_secs(3600);

#[derive(Debug, Error)]
pub enum CredentialError {
	#[error("this store cannot mint short-lived credentials")]
	Unavailable,
	#[error("a credential lives at most 900 seconds")]
	TtlTooLong,
	#[error("renewal is allowed only after half of the credential's life")]
	TooEarly,
	#[error("the requester does not hold the drive's authority at that epoch")]
	NotAuthorityHolder,
	#[error("unknown credential")]
	Unknown,
	/// The user's approval ended. Ask the user again; never retry or mint a
	/// replacement on your own.
	#[error("the user's approval for this credential ended at {approved_until}")]
	ApprovalExpired {
		credential: CredentialId,
		approved_until: u64,
	},
	/// The server no longer honors this credential. It has been dropped.
	#[error("the credential was revoked or is no longer valid")]
	Revoked(CredentialId),
	#[error("read credentials are not renewed")]
	NotRenewable,
	#[error(transparent)]
	Cloud(#[from] CloudError),
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
#[error("an approval lasts 900 to 43200 seconds")]
pub struct ApprovalOutOfRange;

/// How long the user agreed to let one audience into a drive, as shown in
/// the approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserApproval {
	lifetime: Duration,
}

impl UserApproval {
	/// The approval the user granted, 900 to 43200 seconds.
	pub fn granted(lifetime: Duration) -> Result<Self, ApprovalOutOfRange> {
		if lifetime < MIN_APPROVAL || lifetime > MAX_APPROVAL {
			return Err(ApprovalOutOfRange);
		}
		Ok(UserApproval { lifetime })
	}

	pub fn lifetime(&self) -> Duration {
		self.lifetime
	}
}

#[derive(Clone, Debug)]
pub struct CredentialRequest {
	pub drive: DriveId,
	pub audience: DeviceId,
	pub audience_key: [u8; 32],
	pub access: Access,
	pub epoch: u64,
	pub ttl: Duration,
	pub approval: UserApproval,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CredentialId(pub String);

/// A minted credential. The token is shown once and never logged.
#[derive(Clone)]
pub struct StorageCredential {
	pub id: CredentialId,
	pub token: Zeroizing<String>,
	/// Unix seconds, as the server answered. Use this, not the requested
	/// lifetime.
	pub expires_at: u64,
	/// Unix seconds. No renewal reaches past it.
	pub approved_until: u64,
	pub drive: DriveId,
	pub epoch: u64,
	pub access: Access,
}

impl std::fmt::Debug for StorageCredential {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("StorageCredential")
			.field("id", &self.id)
			.field("expires_at", &self.expires_at)
			.field("approved_until", &self.approved_until)
			.field("epoch", &self.epoch)
			.field("access", &self.access)
			.finish_non_exhaustive()
	}
}

#[async_trait]
pub trait StorageCredentialBroker: Send + Sync {
	async fn mint(&self, req: CredentialRequest) -> Result<StorageCredential, CredentialError>;
	async fn renew(&self, credential: &CredentialId) -> Result<StorageCredential, CredentialError>;
	/// Revokes every credential of one audience on one drive.
	async fn revoke(&self, drive: DriveId, audience: &DeviceId) -> Result<(), CredentialError>;
}

/// For stores that cannot mint short-lived credentials, such as a plain
/// bucket under the user's own keys. Handing those keys out is never an
/// option.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoBroker;

#[async_trait]
impl StorageCredentialBroker for NoBroker {
	async fn mint(&self, _req: CredentialRequest) -> Result<StorageCredential, CredentialError> {
		Err(CredentialError::Unavailable)
	}
	async fn renew(&self, _c: &CredentialId) -> Result<StorageCredential, CredentialError> {
		Err(CredentialError::Unavailable)
	}
	async fn revoke(&self, _d: DriveId, _a: &DeviceId) -> Result<(), CredentialError> {
		Err(CredentialError::Unavailable)
	}
}

struct Issued {
	audience: String,
	org: String,
	resource: String,
	drive: DriveId,
	issued_at: u64,
	expires_at: u64,
	approved_until: u64,
	access: Access,
}

/// The broker over Spacedrive Cloud for one account.
pub struct CloudBroker {
	account: Arc<Account>,
	issued: Mutex<BTreeMap<CredentialId, Issued>>,
}

impl CloudBroker {
	pub fn new(account: Arc<Account>) -> Self {
		CloudBroker {
			account,
			issued: Mutex::new(BTreeMap::new()),
		}
	}

	pub fn account(&self) -> &Arc<Account> {
		&self.account
	}

	async fn locate(&self, drive: &DriveId) -> Result<(String, String), CredentialError> {
		let idx = self.account.index().await?;
		let entry = idx.drives.get(&drive.to_string()).ok_or_else(|| {
			CloudError::Refused(format!("this device holds no keys for drive {drive}"))
		})?;
		Ok((entry.org.clone(), entry.resource_id.clone()))
	}

	fn map(e: CloudError) -> CredentialError {
		match e.code() {
			Some("not_authority_holder") => CredentialError::NotAuthorityHolder,
			_ => CredentialError::Cloud(e),
		}
	}

	/// Live credentials on one drive with their approval windows. A record
	/// the list leaves out is kept: an expired token can still renew within
	/// its approval, and a revoked one is dropped when its renewal fails.
	pub async fn list(&self, drive: DriveId) -> Result<Vec<wire::CredentialInfo>, CredentialError> {
		let (org, resource) = self.locate(&drive).await?;
		let list: wire::CredentialList = self
			.account
			.call(
				&org,
				Request::new(
					Method::GET,
					format!("/v1/orgs/{org}/drives/{resource}/storage-credentials"),
				),
			)
			.await
			.and_then(|r| r.parse())
			.map_err(Self::map)?;
		let mut issued = self.issued.lock().expect("issued");
		for c in &list.credentials {
			if let Some(i) = issued.get_mut(&CredentialId(c.id.clone())) {
				i.expires_at = c.expires_at;
				i.approved_until = c.approved_until;
			}
		}
		Ok(list.credentials)
	}

	fn record(
		&self,
		audience: String,
		org: String,
		resource: String,
		drive: DriveId,
		r: wire::CredentialResponse,
	) -> StorageCredential {
		let now = self.account.http().clock().now();
		let id = CredentialId(r.id);
		self.issued.lock().expect("issued").insert(
			id.clone(),
			Issued {
				audience,
				org,
				resource,
				drive,
				issued_at: now,
				expires_at: r.expires_at,
				approved_until: r.approved_until,
				access: r.access,
			},
		);
		StorageCredential {
			id,
			token: Zeroizing::new(r.token),
			expires_at: r.expires_at,
			approved_until: r.approved_until,
			drive,
			epoch: r.epoch,
			access: r.access,
		}
	}
}

#[async_trait]
impl StorageCredentialBroker for CloudBroker {
	async fn mint(&self, req: CredentialRequest) -> Result<StorageCredential, CredentialError> {
		if req.ttl > MAX_TTL || req.ttl.is_zero() {
			return Err(CredentialError::TtlTooLong);
		}
		let (org, resource) = self.locate(&req.drive).await?;
		let body = wire::CredentialMint {
			audience: req.audience.as_str().to_string(),
			audience_key: b64::encode(&req.audience_key),
			access: req.access,
			epoch: req.epoch,
			ttl_seconds: req.ttl.as_secs(),
			approval_seconds: Some(req.approval.lifetime().as_secs()),
		};
		let key = self.account.signing_key();
		let resp: wire::CredentialResponse = self
			.account
			.call(
				&org,
				Request::new(
					Method::POST,
					format!("/v1/orgs/{org}/drives/{resource}/storage-credentials"),
				)
				.json(&body)
				.proof(&key, Purpose::CredentialMint),
			)
			.await
			.and_then(|r| r.parse())
			.map_err(Self::map)?;
		Ok(self.record(
			req.audience.as_str().to_string(),
			org,
			resource,
			req.drive,
			resp,
		))
	}

	async fn renew(&self, credential: &CredentialId) -> Result<StorageCredential, CredentialError> {
		let (audience, org, resource, drive) = {
			let issued = self.issued.lock().expect("issued");
			let i = issued.get(credential).ok_or(CredentialError::Unknown)?;
			let now = self.account.http().clock().now();
			if i.access == Access::Read {
				return Err(CredentialError::NotRenewable);
			}
			if now >= i.approved_until {
				return Err(CredentialError::ApprovalExpired {
					credential: credential.clone(),
					approved_until: i.approved_until,
				});
			}
			if now < i.issued_at + (i.expires_at.saturating_sub(i.issued_at)) / 2 {
				return Err(CredentialError::TooEarly);
			}
			(
				i.audience.clone(),
				i.org.clone(),
				i.resource.clone(),
				i.drive,
			)
		};
		let key = self.account.signing_key();
		let resp = self
			.account
			.call(
				&org,
				Request::new(
					Method::POST,
					format!(
						"/v1/orgs/{org}/drives/{resource}/storage-credentials/{}/renew",
						credential.0
					),
				)
				.proof(&key, Purpose::CredentialMint),
			)
			.await
			.and_then(|r| r.parse::<wire::CredentialResponse>());
		let resp = match resp {
			Ok(r) => r,
			Err(CloudError::ApprovalExpired) => {
				let mut issued = self.issued.lock().expect("issued");
				let approved_until = issued
					.remove(credential)
					.map(|i| i.approved_until)
					.unwrap_or_default();
				return Err(CredentialError::ApprovalExpired {
					credential: credential.clone(),
					approved_until,
				});
			}
			Err(e) if matches!(e, CloudError::Unauthorized) || e.code() == Some("not_found") => {
				self.issued.lock().expect("issued").remove(credential);
				return Err(CredentialError::Revoked(credential.clone()));
			}
			Err(e) => return Err(Self::map(e)),
		};
		self.issued.lock().expect("issued").remove(credential);
		Ok(self.record(audience, org, resource, drive, resp))
	}

	async fn revoke(&self, drive: DriveId, audience: &DeviceId) -> Result<(), CredentialError> {
		let (org, resource) = self.locate(&drive).await?;
		self.account
			.call(
				&org,
				Request::new(
					Method::DELETE,
					format!(
						"/v1/orgs/{org}/drives/{resource}/storage-credentials?audience={}",
						audience.as_str()
					),
				),
			)
			.await
			.map_err(Self::map)?;
		self.issued
			.lock()
			.expect("issued")
			.retain(|_, i| i.drive != drive || i.audience != audience.as_str());
		Ok(())
	}
}
