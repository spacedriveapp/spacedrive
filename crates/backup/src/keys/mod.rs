//! # Key provider
//!
//! The engine never decides where drive keys and device keys live. It asks a
//! [`KeyProvider`] for them, so the answer to who holds keys can change
//! without touching upload, restore or the device list. Each format device id
//! has its own signing and wrapping keys, so rotating a device to a new id
//! also rotates its keys.
//!
//! Only [`MemKeyProvider`] exists here, and only for tests. A provider that
//! persists keys on a real device waits on the custody decision.

#[cfg(any(test, feature = "test-support"))]
use std::{collections::HashMap, sync::Mutex};

use async_trait::async_trait;
use thiserror::Error;
use x25519_dalek::StaticSecret;

use sd_backup_format::ids::{DeviceId, DriveId, Incarnation};
use sd_backup_format::keys::Keyring;

/// One device id's secret keys.
#[derive(Clone)]
pub struct DeviceKeys {
	pub signing: ed25519_dalek::SigningKey,
	pub wrapping: StaticSecret,
}

impl std::fmt::Debug for DeviceKeys {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("DeviceKeys(..)")
	}
}

/// Key provider failures. Messages never carry key material.
#[derive(Debug, Error)]
pub enum KeyError {
	#[error("no key provider is configured")]
	Unavailable,
	#[error("key storage failed: {0}")]
	Storage(String),
}

/// Where the engine gets drive keyrings and device keys.
#[async_trait]
pub trait KeyProvider: Send + Sync {
	/// The keyring of one drive incarnation, or `None` if this device holds
	/// none.
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, KeyError>;

	/// Persists a keyring, every epoch of it, after attach or rotation.
	async fn store_keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		ring: &Keyring,
	) -> Result<(), KeyError>;

	/// The keys of one format device id, or `None` if this device has none
	/// under that id.
	async fn device_keys(&self, device: &DeviceId) -> Result<Option<DeviceKeys>, KeyError>;
}

/// Keys held in memory, for tests. Nothing survives the process.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct MemKeyProvider {
	rings: Mutex<HashMap<(DriveId, Incarnation), Keyring>>,
	devices: Mutex<HashMap<DeviceId, DeviceKeys>>,
}

#[cfg(any(test, feature = "test-support"))]
impl MemKeyProvider {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn insert_device(&self, id: DeviceId, keys: DeviceKeys) {
		self.devices.lock().expect("key map").insert(id, keys);
	}

	/// Test device keys derived from a public label. Never use them for a
	/// real drive.
	pub fn test_device_keys(label: &str) -> DeviceKeys {
		let seed = sd_backup_format::keys::test_key(&format!("device signing {label}"));
		let wrap = sd_backup_format::keys::test_key(&format!("device wrapping {label}"));
		DeviceKeys {
			signing: ed25519_dalek::SigningKey::from_bytes(seed.expose()),
			wrapping: StaticSecret::from(*wrap.expose()),
		}
	}
}

#[cfg(any(test, feature = "test-support"))]
#[async_trait]
impl KeyProvider for MemKeyProvider {
	async fn keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
	) -> Result<Option<Keyring>, KeyError> {
		Ok(self
			.rings
			.lock()
			.expect("key map")
			.get(&(*drive, incarnation))
			.cloned())
	}

	async fn store_keyring(
		&self,
		drive: &DriveId,
		incarnation: Incarnation,
		ring: &Keyring,
	) -> Result<(), KeyError> {
		self.rings
			.lock()
			.expect("key map")
			.insert((*drive, incarnation), ring.clone());
		Ok(())
	}

	async fn device_keys(&self, device: &DeviceId) -> Result<Option<DeviceKeys>, KeyError> {
		Ok(self.devices.lock().expect("key map").get(device).cloned())
	}
}

/// A provider that holds nothing, for hosts where no custody model is
/// configured. Every request for keys fails with [`KeyError::Unavailable`].
#[derive(Debug, Default, Clone, Copy)]
pub struct NoKeys;

#[async_trait]
impl KeyProvider for NoKeys {
	async fn keyring(&self, _: &DriveId, _: Incarnation) -> Result<Option<Keyring>, KeyError> {
		Err(KeyError::Unavailable)
	}

	async fn store_keyring(
		&self,
		_: &DriveId,
		_: Incarnation,
		_: &Keyring,
	) -> Result<(), KeyError> {
		Err(KeyError::Unavailable)
	}

	async fn device_keys(&self, _: &DeviceId) -> Result<Option<DeviceKeys>, KeyError> {
		Err(KeyError::Unavailable)
	}
}
