//! Where cloud tokens and keys live on this machine.
//!
//! Every cloud secret is one named entry in a [`SecretStore`]. In the daemon
//! that store is the device's key manager, which encrypts each value under
//! the device key. Names carry the account id, so signing out and back in as
//! another person never mixes their keys, and they use underscores only,
//! like the key manager's other entries.
//!
//! The [`Index`] is the non-secret map of which accounts, orgs, drives and
//! retired registry records have entries, so sign-out and device removal can
//! find what they delete without listing the store.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroizing;

/// Serializes every read-modify-write of the index in this process. The
/// index holds every account, so a per-account lock would let two accounts
/// overwrite each other's updates.
pub static INDEX_LOCK: LazyLock<tokio::sync::Mutex<()>> =
	LazyLock::new(|| tokio::sync::Mutex::new(()));

#[derive(Debug, Error)]
pub enum SecretError {
	#[error("secret storage failed: {0}")]
	Storage(String),
	#[error("secret {0} is malformed")]
	Malformed(&'static str),
}

#[async_trait]
pub trait SecretStore: Send + Sync {
	async fn set(&self, name: &str, value: &[u8]) -> Result<(), SecretError>;
	async fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError>;
	/// Deleting a missing entry succeeds.
	async fn delete(&self, name: &str) -> Result<(), SecretError>;
}

/// Secrets in process memory, for tests. `fail_on_set` makes every write of
/// one name fail, so a test can stop a multi-step flow partway.
#[derive(Default)]
pub struct MemSecretStore {
	entries: Mutex<BTreeMap<String, Vec<u8>>>,
	fail_on_set: Mutex<Option<String>>,
}

impl MemSecretStore {
	pub fn names(&self) -> Vec<String> {
		self.entries
			.lock()
			.expect("secrets")
			.keys()
			.cloned()
			.collect()
	}

	pub fn fail_on_set(&self, prefix: Option<&str>) {
		*self.fail_on_set.lock().expect("secrets") = prefix.map(str::to_string);
	}
}

#[async_trait]
impl SecretStore for MemSecretStore {
	async fn set(&self, name: &str, value: &[u8]) -> Result<(), SecretError> {
		if let Some(prefix) = &*self.fail_on_set.lock().expect("secrets") {
			if name.starts_with(prefix.as_str()) {
				return Err(SecretError::Storage("injected failure".into()));
			}
		}
		self.entries
			.lock()
			.expect("secrets")
			.insert(name.to_string(), value.to_vec());
		Ok(())
	}

	async fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
		Ok(self
			.entries
			.lock()
			.expect("secrets")
			.get(name)
			.map(|v| Zeroizing::new(v.clone())))
	}

	async fn delete(&self, name: &str) -> Result<(), SecretError> {
		self.entries.lock().expect("secrets").remove(name);
		Ok(())
	}
}

/// Entry names. Ids are the server's `usr_`, `org_` and `dev_` ids and the
/// format drive id, none of which contains a `/`.
pub mod names {
	pub const INDEX: &str = "cloud_index";

	/// Refresh tokens, one per org the device is registered in, as a JSON
	/// map from org id to token.
	pub fn refresh(account: &str) -> String {
		format!("cloud_account_{account}_refresh")
	}
	/// Never written: access tokens live in memory only. Sign-out still
	/// deletes the name in case another build wrote it.
	pub fn access(account: &str) -> String {
		format!("cloud_account_{account}_access")
	}
	pub fn device_sign(account: &str) -> String {
		format!("cloud_device_{account}_sign")
	}
	pub fn device_wrap(account: &str) -> String {
		format!("cloud_device_{account}_wrap")
	}
	pub fn device_id(account: &str, org: &str) -> String {
		format!("cloud_device_{account}_{org}_id")
	}
	pub fn format_id(account: &str, drive: &str) -> String {
		format!("cloud_drive_{account}_{drive}_format_id")
	}
	pub fn keyring(account: &str, drive: &str) -> String {
		format!("cloud_drive_{account}_{drive}_keyring")
	}
	pub fn retired_sign(account: &str, old: &str) -> String {
		format!("cloud_retired_{account}_{old}_sign")
	}
	pub fn retired_wrap(account: &str, old: &str) -> String {
		format!("cloud_retired_{account}_{old}_wrap")
	}
	pub fn retired_format_id(account: &str, old: &str, drive: &str) -> String {
		format!("cloud_retired_{account}_{old}_{drive}_format_id")
	}
	pub fn retired_keyring(account: &str, old: &str, drive: &str) -> String {
		format!("cloud_retired_{account}_{old}_{drive}_keyring")
	}
}

/// One drive this account holds keys for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveEntry {
	pub org: String,
	/// The server's `drv_` id, for URLs.
	pub resource_id: String,
	pub incarnation: u32,
	/// The name the user gave the drive; the server only holds it encrypted.
	pub name: String,
}

/// Entries kept under an old registry record by the sign-in exception.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retired {
	pub org: String,
	pub drives: BTreeMap<String, DriveEntry>,
	/// The server reported this record revoked. Its keyrings stay, marked,
	/// and are never used to attach.
	pub revoked: bool,
	/// The record used the account key pair this machine still holds. A
	/// drive under such a record is never asked for again under that key,
	/// since one signing key never holds two format ids in a drive.
	#[serde(default)]
	pub current_keys: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIndex {
	/// The current registry device in each org.
	pub orgs: BTreeMap<String, String>,
	/// Orgs this machine holds a refresh token for.
	pub sessions: BTreeSet<String>,
	pub drives: BTreeMap<String, DriveEntry>,
	pub retired: BTreeMap<String, Retired>,
	/// Orgs whose record already carries the wrapping key.
	#[serde(default)]
	pub registered: BTreeSet<String>,
	/// Orgs where the server reported this device's record revoked.
	#[serde(default)]
	pub device_removed: BTreeSet<String>,
	/// Drives this account was detached from. Under one signing key per
	/// account it can never hold a second format id there, so it never
	/// asks for keys to them again.
	#[serde(default)]
	pub detached: BTreeSet<String>,
	/// Drives this account asked for keys to and does not hold yet.
	#[serde(default)]
	pub pending: BTreeMap<String, DriveEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
	pub accounts: BTreeMap<String, AccountIndex>,
}

impl Index {
	pub async fn load(store: &dyn SecretStore) -> Result<Index, SecretError> {
		match store.get(names::INDEX).await? {
			Some(bytes) => {
				serde_json::from_slice(&bytes).map_err(|_| SecretError::Malformed("index"))
			}
			None => Ok(Index::default()),
		}
	}

	pub async fn save(&self, store: &dyn SecretStore) -> Result<(), SecretError> {
		let bytes = serde_json::to_vec(self).map_err(|_| SecretError::Malformed("index"))?;
		store.set(names::INDEX, &bytes).await
	}
}
