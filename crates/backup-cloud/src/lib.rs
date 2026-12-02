//! # Spacedrive Cloud provider
//!
//! `sd-backup-cloud` is the daemon's client for Spacedrive Cloud: device
//! grant sign-in, the device registry, cloud drives, drive key requests, the
//! storage credential broker, and a [`BackupStore`](sd_backup::store::BackupStore)
//! over the drive heads. Every call goes from the daemon through a native
//! HTTP client, never from the webview, because the server refuses
//! state-changing requests that carry a foreign `Origin` header.
//!
//! Most of the server routes this crate calls are proposals the backend has
//! not built yet, so the crate is tested only against the in-process mock in
//! [`mock`] (feature `mock`). No default server origin exists: a caller must
//! name one, so nothing here reaches a real endpoint by accident.
//!
//! Keys and tokens live behind [`secrets::SecretStore`] under names that carry
//! the account id, so two accounts on one machine never mix keys. Every path
//! that deletes keys or revokes a registry record runs the fail-safe at-risk
//! test in [`risk`] first, and no other check gates those paths.
//!
//! ## Example
//! ```rust,no_run
//! use std::sync::Arc;
//! use sd_backup_cloud::{account::Account, http::CloudConfig, secrets::MemSecretStore};
//!
//! # async fn run() -> Result<(), sd_backup_cloud::CloudError> {
//! let config = CloudConfig::new("http://127.0.0.1:9000".parse().unwrap(), "2.0.0");
//! let mut grant = Account::start_sign_in(config, Arc::new(MemSecretStore::default()), "Laptop", "linux").await?;
//! tracing::info!(code = grant.user_code(), url = grant.verification_uri(), "approve this device");
//! let account = grant.finish().await?;
//! # Ok(())
//! # }
//! ```

pub mod account;
pub mod broker;
pub mod clock;
pub mod drives;
pub mod error;
pub mod fingerprint;
pub mod http;
pub mod keyring;
pub mod keys;
pub mod proof;
pub mod recovery;
pub mod risk;
pub mod secrets;
pub mod store;
pub mod wire;

#[cfg(feature = "mock")]
pub mod mock;

pub use error::CloudError;

pub type Result<T, E = CloudError> = std::result::Result<T, E>;
