//! Persistence for paired devices and their connection info

use super::{DeviceInfo, SessionKeys};
use crate::crypto::key_manager::{KeyManager, KeyManagerError};
use crate::service::network::{NetworkingError, Result};
use chrono::{DateTime, Utc};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tracing::info;
use uuid::Uuid;

/// A revocation that ended access but may have left a saved pairing.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct RevokeError {
	/// Every device ID that was unpaired.
	pub device_ids: Vec<Uuid>,
	/// Their node, when it is known.
	pub node_id: Option<EndpointId>,
	pub source: NetworkingError,
}

/// Pairing type for a device relationship
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PairingType {
	Direct,
	Proxied,
}

impl Default for PairingType {
	fn default() -> Self {
		Self::Direct
	}
}

/// Persisted paired device data (plain data structure)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedPairedDevice {
	pub device_info: DeviceInfo,
	pub session_keys: SessionKeys,
	pub paired_at: DateTime<Utc>,
	pub last_connected_at: Option<DateTime<Utc>>,
	pub connection_attempts: u32,
	pub trust_level: TrustLevel,
	/// Cached relay URL for reconnection optimization (discovered via pkarr or connection)
	#[serde(default)]
	pub relay_url: Option<String>,
	#[serde(default)]
	pub pairing_type: PairingType,
	#[serde(default)]
	pub vouched_by: Option<Uuid>,
	#[serde(default)]
	pub vouched_at: Option<DateTime<Utc>>,
	/// Whether this device may call the agent write ops over remote ops.
	/// Off unless the owner turns it on, and reset when the device pairs again.
	#[serde(default)]
	pub allow_remote_agent_writes: bool,
}

/// Trust level for persistent connections
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TrustLevel {
	/// Device was manually paired and should auto-reconnect
	Trusted,
	/// Device connection failed multiple times, deprioritize
	Unreliable,
	/// Device manually disconnected, don't auto-reconnect
	Blocked,
}

impl Default for TrustLevel {
	fn default() -> Self {
		Self::Trusted
	}
}

/// Serializes every read-modify-write of the paired-device list in this
/// process. Each mutation loads the whole list and saves it back, so two
/// running at once would let the later save undo the earlier one, such as a
/// connection update restoring a remote write opt-in the owner just turned
/// off.
static LIST_WRITES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Device persistence manager
#[derive(Clone)]
pub struct DevicePersistence {
	key_manager: Arc<KeyManager>,
}

impl DevicePersistence {
	/// Create a new device persistence manager
	pub fn new(key_manager: Arc<KeyManager>) -> Self {
		Self { key_manager }
	}

	/// Generate key for a paired device
	fn device_key(device_id: Uuid) -> String {
		format!("paired_device_{}", device_id)
	}

	/// Key for the list of all paired device IDs
	const DEVICE_LIST_KEY: &'static str = "paired_devices_list";

	/// Get list of paired device IDs
	async fn get_device_list(&self) -> Result<Vec<Uuid>> {
		match self.key_manager.get_secret(Self::DEVICE_LIST_KEY).await {
			Ok(data) => {
				let device_ids: Vec<Uuid> =
					serde_json::from_slice(&data).map_err(|e| NetworkingError::Serialization(e))?;
				Ok(device_ids)
			}
			Err(_) => Ok(Vec::new()),
		}
	}

	/// Save list of paired device IDs
	async fn save_device_list(&self, device_ids: &[Uuid]) -> Result<()> {
		let data = serde_json::to_vec(device_ids).map_err(|e| NetworkingError::Serialization(e))?;
		self.key_manager
			.set_secret(Self::DEVICE_LIST_KEY, &data)
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to save device list: {}", e)))?;
		Ok(())
	}

	/// Save paired devices to key manager (encrypted)
	pub async fn save_paired_devices(
		&self,
		devices: &HashMap<Uuid, PersistedPairedDevice>,
	) -> Result<()> {
		let device_ids: Vec<Uuid> = devices.keys().copied().collect();
		self.save_device_list(&device_ids).await?;

		for (device_id, device) in devices {
			let key = Self::device_key(*device_id);
			let data = serde_json::to_vec(device).map_err(|e| NetworkingError::Serialization(e))?;
			self.key_manager
				.set_secret(&key, &data)
				.await
				.map_err(|e| {
					NetworkingError::Protocol(format!("Failed to save device {}: {}", device_id, e))
				})?;
		}

		println!("Saved {} paired devices (encrypted)", devices.len());
		Ok(())
	}

	/// Load paired devices from key manager (decrypt)
	pub async fn load_paired_devices(&self) -> Result<HashMap<Uuid, PersistedPairedDevice>> {
		let device_ids = self.get_device_list().await?;
		tracing::debug!("Loading {} device IDs from persistence", device_ids.len());
		let mut devices = HashMap::new();

		for device_id in device_ids {
			let key = Self::device_key(device_id);
			match self.key_manager.get_secret(&key).await {
				Ok(data) => match serde_json::from_slice::<PersistedPairedDevice>(&data) {
					Ok(device) => {
						if !device.session_keys.is_expired() {
							// Validate that send_key and receive_key are different
							if device.session_keys.send_key == device.session_keys.receive_key {
								tracing::error!(
									"Device {} has IDENTICAL send_key and receive_key - corrupted pairing! Re-pair this device.",
									device_id
								);
								// Skip loading this device - it's unusable
								continue;
							}

							tracing::debug!(
								"Loaded paired device: {} ({})",
								device.device_info.device_name,
								device_id
							);
							devices.insert(device_id, device);
						} else {
							tracing::warn!(
								"Device {} has expired session keys, skipping",
								device_id
							);
						}
					}
					Err(e) => {
						tracing::error!("Failed to deserialize device {}: {}", device_id, e);
					}
				},
				Err(e) => {
					tracing::error!("Failed to load device {}: {}", device_id, e);
				}
			}
		}

		tracing::debug!(
			"Successfully loaded {} paired devices from persistence",
			devices.len()
		);
		Ok(devices)
	}

	/// Add a newly paired device. It no longer counts as revoked.
	pub async fn add_paired_device(
		&self,
		device_id: Uuid,
		device_info: DeviceInfo,
		session_keys: SessionKeys,
		relay_url: Option<String>,
		pairing_type: PairingType,
		vouched_by: Option<Uuid>,
		vouched_at: Option<DateTime<Utc>>,
	) -> Result<()> {
		let _writing = LIST_WRITES.lock().await;
		let mut devices = self.load_paired_devices().await?;

		let node_id = device_info.network_fingerprint.node_id.parse().ok();
		let paired_device = PersistedPairedDevice {
			device_info,
			session_keys,
			paired_at: Utc::now(),
			last_connected_at: None,
			connection_attempts: 0,
			trust_level: TrustLevel::Trusted,
			relay_url,
			pairing_type,
			vouched_by,
			vouched_at,
			allow_remote_agent_writes: false,
		};

		devices.insert(device_id, paired_device);
		self.save_paired_devices(&devices).await?;
		self.forget_revoked(device_id, node_id).await;

		Ok(())
	}

	/// Update connection info for a device
	pub async fn update_device_connection(
		&self,
		device_id: Uuid,
		connected: bool,
		addresses: Option<Vec<String>>,
	) -> Result<()> {
		let _writing = LIST_WRITES.lock().await;
		let mut devices = self.load_paired_devices().await?;

		if let Some(device) = devices.get_mut(&device_id) {
			if connected {
				device.last_connected_at = Some(Utc::now());
				device.connection_attempts = 0; // Reset on successful connection

				// Restore trust to Trusted on successful connection
				if matches!(device.trust_level, TrustLevel::Unreliable) {
					device.trust_level = TrustLevel::Trusted;
				}
			} else {
				device.connection_attempts += 1;

				// Mark as unreliable after 5 failed attempts
				if device.connection_attempts >= 5 {
					device.trust_level = TrustLevel::Unreliable;
				}
			}

			self.save_paired_devices(&devices).await?;
		}

		Ok(())
	}

	/// Get a single paired device by ID
	pub async fn get_paired_device(
		&self,
		device_id: Uuid,
	) -> Result<Option<PersistedPairedDevice>> {
		let mut devices = self.load_paired_devices().await?;
		Ok(devices.remove(&device_id))
	}

	/// The device list for a removal, which must not take a list it cannot
	/// read for an empty one.
	async fn readable_device_list(&self) -> Result<Vec<Uuid>> {
		match self.key_manager.get_secret(Self::DEVICE_LIST_KEY).await {
			Ok(data) => serde_json::from_slice(&data).map_err(NetworkingError::Serialization),
			Err(
				KeyManagerError::KeyNotFound(_)
				| KeyManagerError::TableError(redb::TableError::TableDoesNotExist(_)),
			) => Ok(Vec::new()),
			Err(e) => Err(NetworkingError::Protocol(format!(
				"Failed to read the paired devices: {e}"
			))),
		}
	}

	/// The node in a saved record, or `None` when there is no usable record,
	/// which cannot come back as a pairing. A record that could not be read
	/// this time is an error, since it might.
	async fn saved_node(&self, device_id: Uuid) -> Result<Option<EndpointId>> {
		let data = match self
			.key_manager
			.get_secret(&Self::device_key(device_id))
			.await
		{
			Ok(data) => data,
			Err(
				KeyManagerError::KeyNotFound(_)
				| KeyManagerError::TableError(redb::TableError::TableDoesNotExist(_))
				| KeyManagerError::Decryption(_)
				| KeyManagerError::InvalidKeyFormat,
			) => return Ok(None),
			Err(e) => {
				return Err(NetworkingError::Protocol(format!(
					"Failed to read paired device {device_id}: {e}"
				)))
			}
		};
		Ok(serde_json::from_slice::<PersistedPairedDevice>(&data)
			.ok()
			.and_then(|device| {
				let node_id = device.device_info.network_fingerprint.node_id;
				node_id.parse().ok()
			}))
	}

	/// Remove a device, the other `known` IDs of its node, and every other
	/// record of that node, and remember that they were revoked. Returns the
	/// IDs that were saved.
	///
	/// `node_id` finds the other records when the device's own is unreadable.
	/// One failure does not stop the rest, and the first one is returned.
	pub async fn remove_paired_devices(
		&self,
		device_id: Uuid,
		known: &[Uuid],
		mut node_id: Option<EndpointId>,
	) -> std::result::Result<Vec<Uuid>, RevokeError> {
		let mut device_ids = known.to_vec();
		if !device_ids.contains(&device_id) {
			device_ids.push(device_id);
		}
		match self.remove_node(&mut device_ids, &mut node_id).await {
			Ok(removed) => Ok(removed),
			Err(source) => Err(RevokeError {
				device_ids,
				node_id,
				source,
			}),
		}
	}

	/// Adds the node and the IDs it finds to its arguments, so a caller has
	/// them when this fails.
	async fn remove_node(
		&self,
		device_ids: &mut Vec<Uuid>,
		node_id: &mut Option<EndpointId>,
	) -> Result<Vec<Uuid>> {
		let _writing = LIST_WRITES.lock().await;
		let mut result = Ok(());
		let mut listed = match self.readable_device_list().await {
			Ok(listed) => Some(listed),
			Err(e) => {
				result = Err(e);
				None
			}
		};

		let mut unread = Vec::new();
		for id in device_ids.iter() {
			if node_id.is_none() {
				match self.saved_node(*id).await {
					Ok(node) => *node_id = node,
					Err(e) => {
						unread.push(*id);
						result = result.and(Err(e));
					}
				}
			}
		}
		// An earlier attempt may have removed the record and then failed.
		for id in device_ids.iter() {
			if node_id.is_none() {
				*node_id = self.revoked_node(*id).await;
			}
		}

		// The given IDs go first, whatever state the other records are in. A
		// record that may still name the node stays until it can be read:
		// nothing else would lead to the node's other IDs.
		let mut removed = Vec::new();
		let (first, kept): (Vec<Uuid>, Vec<Uuid>) = device_ids
			.iter()
			.partition(|id| node_id.is_some() || !unread.contains(id));
		result = result.and(self.remember_revoked(&kept, *node_id).await);
		result = result.and(
			self.remove_records(&first, *node_id, &mut listed, &mut removed)
				.await,
		);

		if node_id.is_some() {
			let mut others = Vec::new();
			for id in listed.iter().flatten() {
				match self.saved_node(*id).await {
					Ok(node) if node == *node_id => others.push(*id),
					Ok(_) => {}
					Err(e) => result = result.and(Err(e)),
				}
			}
			others.retain(|id| !device_ids.contains(id));
			device_ids.extend(&others);
			result = result.and(
				self.remove_records(&others, *node_id, &mut listed, &mut removed)
					.await,
			);
		}

		info!("Removed {} paired devices from persistence", removed.len());
		result.map(|()| removed)
	}

	/// Remember these IDs as revoked, take them off `listed` and delete their
	/// records. Adds those that were listed to `removed`. Every step runs even
	/// when an earlier one fails.
	async fn remove_records(
		&self,
		device_ids: &[Uuid],
		node_id: Option<EndpointId>,
		listed: &mut Option<Vec<Uuid>>,
		removed: &mut Vec<Uuid>,
	) -> Result<()> {
		let mut result = self.remember_revoked(device_ids, node_id).await;
		if let Some(listed) = listed {
			let (gone, kept): (Vec<Uuid>, Vec<Uuid>) =
				listed.iter().partition(|id| device_ids.contains(id));
			if !gone.is_empty() {
				result = result.and(self.save_device_list(&kept).await);
				*listed = kept;
				removed.extend(gone);
			}
		}
		for id in device_ids {
			let deleted = self.key_manager.delete_secret(&Self::device_key(*id)).await;
			result = result.and(deleted.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to delete the keys of {id}: {e}"))
			}));
		}
		result
	}

	/// Key that exists while a node is revoked. Each revocation has its own,
	/// so a damaged one affects no other.
	fn revoked_node_key(node_id: EndpointId) -> String {
		format!("revoked_node_{node_id}")
	}

	/// Key that exists while a device ID is revoked. It holds the node ID, or
	/// nothing when that is unknown.
	fn revoked_device_key(device_id: Uuid) -> String {
		format!("revoked_device_{device_id}")
	}

	async fn remember_revoked(
		&self,
		device_ids: &[Uuid],
		node_id: Option<EndpointId>,
	) -> Result<()> {
		let node = node_id.map(|node| node.to_string()).unwrap_or_default();
		let keys = device_ids.iter().map(|id| Self::revoked_device_key(*id));
		let mut result = Ok(());
		for key in keys.chain(node_id.map(Self::revoked_node_key)) {
			let saved = self.key_manager.set_secret(&key, node.as_bytes()).await;
			result = result.and(saved.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to save the revocation: {e}"))
			}));
		}
		result
	}

	/// The node of a revoked device ID, if it was known.
	async fn revoked_node(&self, device_id: Uuid) -> Option<EndpointId> {
		let key = Self::revoked_device_key(device_id);
		let node = self.key_manager.get_secret(&key).await.ok()?;
		std::str::from_utf8(&node).ok()?.parse().ok()
	}

	/// Whether this device ID or node was revoked and has not paired since.
	/// Only a missing entry means it was not: any failure to read is an error.
	pub async fn was_revoked(&self, device_id: Uuid, node_id: Option<EndpointId>) -> Result<bool> {
		let keys = [
			Some(Self::revoked_device_key(device_id)),
			node_id.map(Self::revoked_node_key),
		];
		for key in keys.into_iter().flatten() {
			match self.key_manager.get_secret(&key).await {
				Ok(_) => return Ok(true),
				Err(KeyManagerError::KeyNotFound(_)) => {}
				Err(e) => {
					return Err(NetworkingError::Protocol(format!(
						"Failed to read whether {device_id} was revoked: {e}"
					)))
				}
			}
		}
		Ok(false)
	}

	/// Forget the revocation of a device that has paired again. One that
	/// stays behind only makes a later vouch ask for confirmation.
	async fn forget_revoked(&self, device_id: Uuid, node_id: Option<EndpointId>) {
		let keys = [
			Some(Self::revoked_device_key(device_id)),
			node_id.map(Self::revoked_node_key),
		];
		for key in keys.into_iter().flatten() {
			if let Err(KeyManagerError::KeyNotFound(_)) = self.key_manager.get_secret(&key).await {
				continue;
			}
			if let Err(e) = self.key_manager.delete_secret(&key).await {
				tracing::warn!("Failed to forget the revocation of {device_id}: {e}");
			}
		}
	}

	/// Whether a paired device may call the agent write ops over remote ops.
	/// A device that is not paired may not.
	pub async fn remote_agent_writes_allowed(&self, device_id: Uuid) -> Result<bool> {
		Ok(self
			.load_paired_devices()
			.await?
			.get(&device_id)
			.is_some_and(|device| device.allow_remote_agent_writes))
	}

	/// Turn a paired device's remote agent writes on or off. Returns false
	/// when the device is not paired.
	pub async fn set_remote_agent_writes(&self, device_id: Uuid, allow: bool) -> Result<bool> {
		let _writing = LIST_WRITES.lock().await;
		let mut devices = self.load_paired_devices().await?;
		let Some(device) = devices.get_mut(&device_id) else {
			return Ok(false);
		};
		device.allow_remote_agent_writes = allow;
		self.save_paired_devices(&devices).await?;
		Ok(true)
	}

	/// Set device trust level
	pub async fn set_device_trust_level(
		&self,
		device_id: Uuid,
		trust_level: TrustLevel,
	) -> Result<()> {
		let _writing = LIST_WRITES.lock().await;
		let mut devices = self.load_paired_devices().await?;

		if let Some(device) = devices.get_mut(&device_id) {
			device.trust_level = trust_level;
			self.save_paired_devices(&devices).await?;
		}

		Ok(())
	}

	/// Get devices that should auto-reconnect
	pub async fn get_auto_reconnect_devices(&self) -> Result<Vec<(Uuid, PersistedPairedDevice)>> {
		let devices = self.load_paired_devices().await?;

		let auto_reconnect: Vec<(Uuid, PersistedPairedDevice)> = devices
			.into_iter()
			.filter(|(device_id, device)| {
				let is_expired = device.session_keys.is_expired();
				let is_blocked = matches!(device.trust_level, TrustLevel::Blocked);

				// Simple rule: reconnect if paired, not blocked, and keys valid
				// Connection failures (Unreliable) don't prevent reconnection attempts
				let should_reconnect = !is_expired && !is_blocked;

				// Debug logging
				info!(
					"[AUTO-RECONNECT] Device {}: trust={:?}, expired={}, blocked={}, include={}",
					device.device_info.device_name,
					device.trust_level,
					is_expired,
					is_blocked,
					should_reconnect
				);

				should_reconnect
			})
			.collect();

		Ok(auto_reconnect)
	}

	/// Clean up expired devices
	pub async fn cleanup_expired_devices(&self) -> Result<usize> {
		let _writing = LIST_WRITES.lock().await;
		let initial_devices = self.load_paired_devices().await?;
		let initial_count = initial_devices.len();

		// The load_paired_devices method already filters out expired devices
		// Just save the filtered result
		self.save_paired_devices(&initial_devices).await?;

		Ok(initial_count - initial_devices.len())
	}

	/// Clear all paired devices
	pub async fn clear_all_devices(&self) -> Result<()> {
		let _writing = LIST_WRITES.lock().await;
		let device_ids = self.get_device_list().await?;

		for device_id in device_ids {
			let key = Self::device_key(device_id);
			if let Err(e) = self.key_manager.delete_secret(&key).await {
				eprintln!("Failed to delete device {}: {}", device_id, e);
			}
		}

		self.key_manager
			.delete_secret(Self::DEVICE_LIST_KEY)
			.await
			.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to clear device list: {}", e))
			})?;

		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::crypto::key_manager::{Access, KeyManager};
	use crate::service::network::utils::identity::NetworkFingerprint;
	use tempfile::TempDir;

	async fn create_test_persistence() -> (DevicePersistence, TempDir) {
		let temp_dir = TempDir::new().expect("Failed to create temp dir");
		let device_key_fallback = temp_dir.path().join("device_key");
		let key_manager = Arc::new(
			KeyManager::new_with_fallback(temp_dir.path().to_path_buf(), Some(device_key_fallback))
				.expect("Failed to create key manager"),
		);
		let persistence = DevicePersistence::new(key_manager);
		(persistence, temp_dir)
	}

	fn create_test_device_info() -> DeviceInfo {
		DeviceInfo {
			device_id: Uuid::new_v4(),
			device_name: "Test Device".to_string(),
			device_slug: "test-device".to_string(),
			device_type: super::super::DeviceType::Desktop,
			os_version: "Test OS 1.0".to_string(),
			app_version: "1.0.0".to_string(),
			network_fingerprint: NetworkFingerprint {
				node_id: "test_node_id".to_string(),
				public_key_hash: "test_hash".to_string(),
			},
			last_seen: Utc::now(),
		}
	}

	#[tokio::test]
	async fn test_add_and_load_paired_device() {
		let (persistence, _temp_dir) = create_test_persistence().await;

		let device_id = Uuid::new_v4();
		let device_info = create_test_device_info();
		let session_keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);

		// Add paired device
		persistence
			.add_paired_device(
				device_id,
				device_info.clone(),
				session_keys.clone(),
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await
			.unwrap();

		// Load devices
		let devices = persistence.load_paired_devices().await.unwrap();

		assert_eq!(devices.len(), 1);
		assert!(devices.contains_key(&device_id));

		let loaded_device = &devices[&device_id];
		assert_eq!(loaded_device.device_info.device_id, device_info.device_id);
		assert!(matches!(loaded_device.trust_level, TrustLevel::Trusted));
	}

	#[tokio::test]
	async fn test_auto_reconnect_devices() {
		let (persistence, _temp_dir) = create_test_persistence().await;

		let device_id = Uuid::new_v4();
		let device_info = create_test_device_info();
		let session_keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);

		persistence
			.add_paired_device(
				device_id,
				device_info,
				session_keys,
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await
			.unwrap();

		let auto_reconnect = persistence.get_auto_reconnect_devices().await.unwrap();
		assert_eq!(auto_reconnect.len(), 1);
		assert_eq!(auto_reconnect[0].0, device_id);
	}

	#[tokio::test]
	async fn test_trust_level_management() {
		let (persistence, _temp_dir) = create_test_persistence().await;

		let device_id = Uuid::new_v4();
		let device_info = create_test_device_info();
		let session_keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);

		persistence
			.add_paired_device(
				device_id,
				device_info,
				session_keys,
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await
			.unwrap();

		// Block the device
		persistence
			.set_device_trust_level(device_id, TrustLevel::Blocked)
			.await
			.unwrap();

		// Should not appear in auto-reconnect list
		let auto_reconnect = persistence.get_auto_reconnect_devices().await.unwrap();
		assert_eq!(auto_reconnect.len(), 0);
	}

	#[tokio::test]
	async fn test_encryption_decryption() {
		let (persistence, _temp_dir) = create_test_persistence().await;

		let device_id = Uuid::new_v4();
		let device_info = create_test_device_info();
		let session_keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);

		// Add device (this will encrypt and save)
		persistence
			.add_paired_device(
				device_id,
				device_info.clone(),
				session_keys.clone(),
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await
			.unwrap();

		// Load devices (this will decrypt)
		let loaded_devices = persistence.load_paired_devices().await.unwrap();

		assert_eq!(loaded_devices.len(), 1);
		assert!(loaded_devices.contains_key(&device_id));

		let loaded_device = &loaded_devices[&device_id];
		assert_eq!(loaded_device.device_info.device_id, device_info.device_id);
		assert_eq!(
			loaded_device.session_keys.shared_secret,
			session_keys.shared_secret
		);
	}

	#[tokio::test]
	async fn a_read_error_elsewhere_does_not_keep_the_removed_records() {
		let (persistence, _temp_dir) = create_test_persistence().await;
		let node_id = iroh::SecretKey::from_bytes(&[7; 32]).public();
		let [first, second, unreadable] = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
		for device_id in [first, second, unreadable] {
			let mut info = create_test_device_info();
			if device_id != unreadable {
				info.network_fingerprint.node_id = node_id.to_string();
			}
			let keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);
			persistence
				.add_paired_device(device_id, info, keys, None, PairingType::Direct, None, None)
				.await
				.unwrap();
		}
		let keys = &persistence.key_manager;
		let unread = DevicePersistence::device_key(unreadable);
		keys.set_fault(Access::Read, &unread, true);

		let failed = persistence.remove_paired_devices(first, &[], None).await;
		let mut found = failed.unwrap_err().device_ids;
		found.sort();
		let mut both = [first, second];
		both.sort();
		assert_eq!(found, both);
		for device_id in both {
			let record = keys
				.get_secret(&DevicePersistence::device_key(device_id))
				.await;
			assert!(matches!(record, Err(KeyManagerError::KeyNotFound(_))));
		}

		keys.set_fault(Access::Read, &unread, false);
		let left = persistence.load_paired_devices().await.unwrap();
		assert_eq!(left.into_keys().collect::<Vec<_>>(), [unreadable]);
	}

	#[tokio::test]
	async fn an_unread_record_keeps_leading_to_its_node() {
		let (persistence, _temp_dir) = create_test_persistence().await;
		let node_id = iroh::SecretKey::from_bytes(&[7; 32]).public();
		let [first, second] = [Uuid::new_v4(), Uuid::new_v4()];
		for device_id in [first, second] {
			let mut info = create_test_device_info();
			info.network_fingerprint.node_id = node_id.to_string();
			let keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);
			persistence
				.add_paired_device(device_id, info, keys, None, PairingType::Direct, None, None)
				.await
				.unwrap();
		}
		let record = DevicePersistence::device_key(first);
		persistence
			.key_manager
			.set_fault(Access::Read, &record, true);
		let failed = persistence.remove_paired_devices(first, &[], None).await;
		assert!(failed.is_err());

		// The other ID of the node is still found once the record is readable.
		persistence
			.key_manager
			.set_fault(Access::Read, &record, false);
		let removed = persistence.remove_paired_devices(first, &[], None).await;
		assert_eq!(removed.unwrap().len(), 2);
	}
}
