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

/// The key expiry of a pairing that was revoked but could not be removed.
/// Only pairing again replaces the keys.
const REVOKED_KEYS_EXPIRY: DateTime<Utc> = DateTime::<Utc>::UNIX_EPOCH;

fn node_of(device: &PersistedPairedDevice) -> Option<EndpointId> {
	device.device_info.network_fingerprint.node_id.parse().ok()
}

/// Serializes every read-modify-write of the saved pairings in this
/// process. Each mutation reads what it changes and saves it back, so two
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

	/// Save one device's record. The list of paired devices stays as it is.
	async fn save_device(&self, device_id: Uuid, device: &PersistedPairedDevice) -> Result<()> {
		let data = serde_json::to_vec(device).map_err(NetworkingError::Serialization)?;
		self.key_manager
			.set_secret(&Self::device_key(device_id), &data)
			.await
			.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to save device {device_id}: {e}"))
			})
	}

	/// The saved record of a device, paired or not, or `None` when there is
	/// no usable record, which cannot come back as a pairing. A record that
	/// could not be read this time is an error, since it might.
	async fn saved_record(&self, device_id: Uuid) -> Result<Option<PersistedPairedDevice>> {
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
		match serde_json::from_slice(&data) {
			Ok(device) => Ok(Some(device)),
			Err(e) => {
				tracing::error!("Failed to deserialize device {}: {}", device_id, e);
				Ok(None)
			}
		}
	}

	/// Whether a saved pairing was revoked, so that it does not count as one.
	async fn is_revoked_record(
		&self,
		device_id: Uuid,
		device: &PersistedPairedDevice,
	) -> Result<bool> {
		if device.session_keys.expires_at == Some(REVOKED_KEYS_EXPIRY) {
			return Ok(true);
		}
		self.has_revocation(device_id, node_of(device)).await
	}

	/// Load paired devices from key manager (decrypt). A revoked device is
	/// left out, also when its record is still there or it cannot be ruled
	/// out.
	pub async fn load_paired_devices(&self) -> Result<HashMap<Uuid, PersistedPairedDevice>> {
		let device_ids = self.get_device_list().await?;
		tracing::debug!("Loading {} device IDs from persistence", device_ids.len());
		let mut devices = HashMap::new();

		for device_id in device_ids {
			let device = match self.saved_record(device_id).await {
				Ok(Some(device)) => device,
				Ok(None) => continue,
				Err(e) => {
					tracing::error!("{e}");
					continue;
				}
			};
			if device.session_keys.is_expired() {
				if device.session_keys.expires_at == Some(REVOKED_KEYS_EXPIRY) {
					tracing::warn!(
						"Device {device_id} was revoked, but its saved pairing could not be removed, skipping"
					);
				} else {
					tracing::warn!("Device {} has expired session keys, skipping", device_id);
				}
				continue;
			}
			// Validate that send_key and receive_key are different
			if device.session_keys.send_key == device.session_keys.receive_key {
				tracing::error!(
					"Device {} has IDENTICAL send_key and receive_key - corrupted pairing! Re-pair this device.",
					device_id
				);
				// Skip loading this device - it's unusable
				continue;
			}
			match self.is_revoked_record(device_id, &device).await {
				Ok(false) => {}
				Ok(true) => {
					// Never cleared here: an unfinished revocation looks
					// the same as a record a new pairing left behind.
					tracing::warn!(
						"Device {device_id} has a saved pairing and a revocation record, so it is not loaded. Either revoking it did not finish, or an earlier build kept the record when it paired again. If it should be paired, pair with it directly again"
					);
					continue;
				}
				Err(e) => {
					tracing::error!("{e}");
					continue;
				}
			}

			tracing::debug!(
				"Loaded paired device: {} ({})",
				device.device_info.device_name,
				device_id
			);
			devices.insert(device_id, device);
		}

		tracing::debug!(
			"Successfully loaded {} paired devices from persistence",
			devices.len()
		);
		Ok(devices)
	}

	/// Add a newly paired device. It no longer counts as revoked, and the
	/// same transaction that saves it forgets the revocation.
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
		// A list that can never be read again is replaced. Any other failure
		// stops here, so that the list is not overwritten.
		let mut listed = match self.key_manager.get_secret(Self::DEVICE_LIST_KEY).await {
			Err(KeyManagerError::Decryption(_)) => Vec::new(),
			_ => self.readable_device_list().await?,
		};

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
		let node_id = node_of(&paired_device);
		let record = serde_json::to_vec(&paired_device).map_err(NetworkingError::Serialization)?;
		let mut set = vec![(Self::device_key(device_id), record)];
		let mut delete = Vec::new();

		let revocations = [
			Some(Self::revoked_device_key(device_id)),
			node_id.map(Self::revoked_node_key),
		];
		for key in revocations.into_iter().flatten() {
			if !matches!(
				self.key_manager.get_secret(&key).await,
				Err(KeyManagerError::KeyNotFound(_))
			) {
				delete.push(key);
			}
		}

		// Records a failed revocation left for this node go now.
		if let Some(node_id) = node_id {
			let mut left = Vec::new();
			for id in listed.iter().copied().filter(|id| *id != device_id) {
				let Ok(Some(device)) = self.saved_record(id).await else {
					continue;
				};
				if node_of(&device) == Some(node_id)
					&& self.is_revoked_record(id, &device).await.unwrap_or(false)
				{
					left.push(id);
				}
			}
			listed.retain(|id| !left.contains(id));
			for id in left {
				set.push((
					Self::revoked_device_key(id),
					node_id.to_string().into_bytes(),
				));
				delete.push(Self::device_key(id));
			}
		}

		if !listed.contains(&device_id) {
			listed.push(device_id);
		}
		let list = serde_json::to_vec(&listed).map_err(NetworkingError::Serialization)?;
		set.push((Self::DEVICE_LIST_KEY.to_string(), list));

		self.key_manager
			.apply_secrets(&set, &delete)
			.await
			.map_err(|e| {
				NetworkingError::Protocol(format!("Failed to save device {device_id}: {e}"))
			})
	}

	/// Update connection info for a device
	pub async fn update_device_connection(
		&self,
		device_id: Uuid,
		connected: bool,
		addresses: Option<Vec<String>>,
	) -> Result<()> {
		let _writing = LIST_WRITES.lock().await;

		if let Some(mut device) = self.saved_record(device_id).await? {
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

			self.save_device(device_id, &device).await?;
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

	/// The node in a saved record, see `saved_record`.
	async fn saved_node(&self, device_id: Uuid) -> Result<Option<EndpointId>> {
		Ok(self
			.saved_record(device_id)
			.await?
			.as_ref()
			.and_then(node_of))
	}

	/// Remove a device, the other `known` IDs of its node, and every other
	/// record of that node, and remember that they were revoked. Returns the
	/// IDs that were saved.
	///
	/// `node_id` finds the other records when the device's own is unreadable.
	/// One failure does not stop the rest, and the first one is returned. It
	/// is also an error when the node stays unknown, since only the ID is
	/// then remembered.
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
		let listed = match self.readable_device_list().await {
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
		let mut unread_revocations = Vec::new();
		for id in device_ids.iter() {
			if node_id.is_none() {
				match self.revoked_node(*id).await {
					Ok(node) => *node_id = node,
					Err(e) => {
						unread_revocations.push(*id);
						result = result.and(Err(e));
					}
				}
			}
		}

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
			device_ids.extend(others);
		}

		// A record that may still name the node stays until it can be read:
		// nothing else would lead to the node's other IDs.
		let gone: Vec<Uuid> = device_ids
			.iter()
			.copied()
			.filter(|id| node_id.is_some() || !unread.contains(id))
			.collect();
		// An unknown node is never written over one that may be recorded.
		let node = node_id.map(|node| node.to_string()).unwrap_or_default();
		let revocations: Vec<(String, Vec<u8>)> = device_ids
			.iter()
			.filter(|id| node_id.is_some() || !unread_revocations.contains(id))
			.map(|id| Self::revoked_device_key(*id))
			.chain(node_id.map(Self::revoked_node_key))
			.map(|key| (key, node.clone().into_bytes()))
			.collect();

		let mut set = revocations.clone();
		let mut removed = Vec::new();
		if let Some(listed) = listed {
			let (listed_gone, kept): (Vec<Uuid>, Vec<Uuid>) =
				listed.into_iter().partition(|id| gone.contains(id));
			if !listed_gone.is_empty() {
				let list = serde_json::to_vec(&kept).map_err(NetworkingError::Serialization)?;
				set.push((Self::DEVICE_LIST_KEY.to_string(), list));
				removed = listed_gone;
			}
		}
		let delete: Vec<String> = gone.iter().map(|id| Self::device_key(*id)).collect();

		if let Err(e) = self.key_manager.apply_secrets(&set, &delete).await {
			result = result.and(Err(NetworkingError::Protocol(format!(
				"Failed to save the revocation: {e}"
			))));
			// The pairings are still saved, and lead to the node. Keep as
			// much of the revocation as single writes allow. After an I/O
			// error each write reopens the database first, so they are
			// saved if the disk works again by then.
			for (key, value) in &revocations {
				if let Err(e) = self.key_manager.set_secret(key, value).await {
					tracing::warn!("Failed to save the revocation: {e}");
				}
			}
			for id in &gone {
				self.expire(*id).await;
			}
		}
		if node_id.is_none() {
			result = result.and(Err(NetworkingError::Protocol(
				"The node of this device is unknown, so only its ID is recorded as revoked. Revoking it again will not change that"
					.to_string(),
			)));
		}

		info!("Removed {} paired devices from persistence", removed.len());
		result.map(|()| removed)
	}

	/// Expire the keys of a saved pairing, so that it does not load.
	async fn expire(&self, device_id: Uuid) {
		let Ok(Some(mut device)) = self.saved_record(device_id).await else {
			return;
		};
		device.session_keys.expires_at = Some(REVOKED_KEYS_EXPIRY);
		if let Err(e) = self.save_device(device_id, &device).await {
			tracing::warn!("{e}");
		}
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

	/// The node of a revoked device ID, if it was known.
	async fn revoked_node(&self, device_id: Uuid) -> Result<Option<EndpointId>> {
		let key = Self::revoked_device_key(device_id);
		match self.key_manager.get_secret(&key).await {
			Ok(node) => Ok(std::str::from_utf8(&node)
				.ok()
				.and_then(|node| node.parse().ok())),
			Err(
				KeyManagerError::KeyNotFound(_)
				| KeyManagerError::TableError(redb::TableError::TableDoesNotExist(_)),
			) => Ok(None),
			Err(e) => Err(NetworkingError::Protocol(format!(
				"Failed to read the revocation of {device_id}: {e}"
			))),
		}
	}

	/// Whether there is a revocation record for this device ID or node. Only
	/// a missing entry means there is none: any failure to read is an error.
	async fn has_revocation(&self, device_id: Uuid, node_id: Option<EndpointId>) -> Result<bool> {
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

	/// Whether this device ID or node was revoked and has not paired since,
	/// also when all that says so is a pairing a failed revocation left. Any
	/// failure to read is an error.
	pub async fn was_revoked(&self, device_id: Uuid, node_id: Option<EndpointId>) -> Result<bool> {
		if self.has_revocation(device_id, node_id).await? {
			return Ok(true);
		}
		for id in self.readable_device_list().await? {
			let Some(device) = self.saved_record(id).await? else {
				continue;
			};
			let named = id == device_id || (node_id.is_some() && node_of(&device) == node_id);
			if named && self.is_revoked_record(id, &device).await? {
				return Ok(true);
			}
		}
		Ok(false)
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
		self.save_device(device_id, device).await?;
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
			self.save_device(device_id, device).await?;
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
	async fn pairing_keeps_a_list_it_could_not_read() {
		let (persistence, _temp_dir) = create_test_persistence().await;
		let [first, second] = [Uuid::new_v4(), Uuid::new_v4()];
		let pair = |device_id| {
			let keys = SessionKeys::from_shared_secret(vec![1, 2, 3, 4]);
			let info = create_test_device_info();
			persistence.add_paired_device(
				device_id,
				info,
				keys,
				None,
				PairingType::Direct,
				None,
				None,
			)
		};
		pair(first).await.unwrap();
		let list = DevicePersistence::DEVICE_LIST_KEY;

		persistence.key_manager.set_fault(Access::Read, list, true);
		assert!(pair(second).await.is_err());
		persistence.key_manager.set_fault(Access::Read, list, false);
		let left = persistence.load_paired_devices().await.unwrap();
		assert_eq!(left.into_keys().collect::<Vec<_>>(), [first]);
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
