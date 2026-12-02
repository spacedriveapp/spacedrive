//! # Storage credential broker
//!
//! Short-lived, drive-scoped API tokens that a remote machine uses to read
//! a drive or commit to it on a holder's behalf. A credential is never a
//! bucket key. It names an audience (a format device id and its Ed25519
//! key, which proves possession on every request), an access level, the
//! epoch the requester claims to hold, and lives at most 900 seconds.
//!
//! The Cloud implementation calls the backend's credential routes, which
//! are not built yet; their paths and bodies here are provisional. Who may
//! mint which access level is the backend's rule, not this client's: the
//! client checks only what it can (the lifetime cap, renewal after half
//! life) and passes refusals through. Stores with no way to mint
//! short-lived credentials use [`NoBroker`], which refuses every request.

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
	#[error(transparent)]
	Cloud(#[from] CloudError),
}

#[derive(Clone, Debug)]
pub struct CredentialRequest {
	pub drive: DriveId,
	pub audience: DeviceId,
	pub audience_key: [u8; 32],
	pub access: Access,
	pub epoch: u64,
	pub ttl: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CredentialId(pub String);

/// A minted credential. The token is shown once and never logged.
#[derive(Clone)]
pub struct StorageCredential {
	pub id: CredentialId,
	pub token: Zeroizing<String>,
	/// Unix seconds.
	pub expires_at: u64,
	pub drive: DriveId,
	pub epoch: u64,
	pub access: Access,
}

impl std::fmt::Debug for StorageCredential {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("StorageCredential")
			.field("id", &self.id)
			.field("expires_at", &self.expires_at)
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
			},
		);
		StorageCredential {
			id,
			token: Zeroizing::new(r.token),
			expires_at: r.expires_at,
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
		let resp: wire::CredentialResponse = self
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
			.and_then(|r| r.parse())
			.map_err(Self::map)?;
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
