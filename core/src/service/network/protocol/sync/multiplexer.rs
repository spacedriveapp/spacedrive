//! Sync Protocol Multiplexer
//!
//! Routes sync messages to the correct library's SyncProtocolHandler.
//! Solves the problem of multiple libraries trying to register sync handlers
//! when the protocol registry only allows one handler per protocol name.

use super::{
	handler::SyncProtocolHandler,
	messages::{SyncMessage, MAX_REQUEST_SIZE, MAX_RESPONSE_SIZE},
};
use crate::service::{
	network::{
		device::{DeviceRegistry, DeviceState},
		protocol::ProtocolEvent,
		utils::framing,
		NetworkingError, Result,
	},
	sync::{peer::PeerSync, BackfillManager},
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Multiplexes sync messages to the correct library based on library_id
pub struct SyncMultiplexer {
	/// Map of library_id to sync protocol handler
	libraries: Arc<RwLock<HashMap<Uuid, Arc<SyncProtocolHandler>>>>,
	/// Device registry for node_id → device_id mapping
	device_registry: Arc<RwLock<DeviceRegistry>>,
	/// Libraries a peer keeps sending for that this device no longer holds,
	/// keyed by (device, library) with the connection they were last reported
	/// on. A member that deleted its copy still sits in the other members'
	/// device table, so every catch-up they run would otherwise log an error
	/// here; one warning per connection is enough.
	absent_library_warned: Mutex<HashMap<(Uuid, Uuid), Option<DateTime<Utc>>>>,
}

impl SyncMultiplexer {
	/// Create a new sync multiplexer
	pub fn new(device_registry: Arc<RwLock<DeviceRegistry>>) -> Self {
		info!("Creating SyncMultiplexer for multi-library sync routing");
		Self {
			libraries: Arc::new(RwLock::new(HashMap::new())),
			device_registry,
			absent_library_warned: Mutex::new(HashMap::new()),
		}
	}

	/// Register a library's sync handler
	pub async fn register_library(
		&self,
		library_id: Uuid,
		peer_sync: Arc<PeerSync>,
		backfill_manager: Arc<BackfillManager>,
	) {
		let mut handler = SyncProtocolHandler::new(library_id, self.device_registry.clone());
		handler.set_peer_sync(peer_sync);
		handler.set_backfill_manager(backfill_manager.clone());
		handler.set_metrics(backfill_manager.metrics().clone());

		let mut libraries = self.libraries.write().await;
		libraries.insert(library_id, Arc::new(handler));
		info!("Registered sync handler for library {}", library_id);
	}

	/// Unregister a library's sync handler
	pub async fn unregister_library(&self, library_id: Uuid) {
		let mut libraries = self.libraries.write().await;
		libraries.remove(&library_id);
		info!("Unregistered sync handler for library {}", library_id);
	}

	/// Handle sync message by routing to correct library
	///
	/// A message for a library this device does not hold is answered with
	/// `SyncMessage::Error` when the peer waits for a reply, so its catch-up
	/// fails at once with the reason and backs off instead of waiting on a
	/// closed stream; a notification for such a library is dropped.
	async fn handle_sync_message(
		&self,
		from_device: Uuid,
		message: SyncMessage,
	) -> Result<Option<SyncMessage>> {
		let library_id = message.library_id();

		let handler = {
			let libraries = self.libraries.read().await;
			libraries.get(&library_id).cloned()
		};
		let Some(handler) = handler else {
			self.note_absent_library(from_device, library_id).await;
			if !message.is_request() {
				return Ok(None);
			}
			return Ok(Some(SyncMessage::Error {
				library_id,
				message: format!("library {} not present on this device", library_id),
			}));
		};

		// Delegate to the library's sync protocol handler
		handler.handle_sync_message(from_device, message).await
	}

	/// Log one warning per connection for a peer that keeps syncing a
	/// library this device no longer holds; later messages on the same
	/// connection go to debug.
	async fn note_absent_library(&self, from_device: Uuid, library_id: Uuid) {
		let connected_at = {
			let registry = self.device_registry.read().await;
			match registry.get_device_state(from_device) {
				Some(DeviceState::Connected { connected_at, .. }) => Some(*connected_at),
				_ => None,
			}
		};
		let first_this_connection = {
			let mut warned = self.absent_library_warned.lock().unwrap();
			warned.insert((from_device, library_id), connected_at) != Some(connected_at)
		};
		if first_this_connection {
			warn!(
				library_id = %library_id,
				from_device = %from_device,
				"Peer is syncing a library this device does not hold; it still lists this device as a member"
			);
		} else {
			debug!(
				library_id = %library_id,
				from_device = %from_device,
				"Dropping sync message for a library this device does not hold"
			);
		}
	}
}

#[async_trait]
impl crate::service::network::protocol::ProtocolHandler for SyncMultiplexer {
	fn protocol_name(&self) -> &str {
		"sync"
	}

	fn as_any(&self) -> &dyn std::any::Any {
		self
	}

	async fn handle_stream(
		&self,
		mut send: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
		mut recv: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
		remote_node_id: iroh::EndpointId,
	) {
		use tokio::io::AsyncWriteExt;

		// Map node_id to device_id
		let lease = {
			let registry = self.device_registry.read().await;
			registry.lease_for_node(remote_node_id)
		};

		let lease = match lease {
			Some(lease) => lease,
			None => {
				warn!(
					"SyncMultiplexer: Received stream from unknown node {}, closing",
					remote_node_id
				);
				return;
			}
		};

		let from_device = lease.device_id();
		let mut send = lease.guard(send);
		let mut recv = lease.guard(recv);

		// Read request with length prefix
		let req_len = match framing::read_length(&mut recv).await {
			Ok(len) => len,
			Err(e) => {
				tracing::debug!(
					"SyncMultiplexer: Failed to read length (likely connection test): {}",
					e
				);
				return;
			}
		};

		let req_buf = match framing::read_payload(&mut recv, req_len, MAX_REQUEST_SIZE).await {
			Ok(data) => data,
			Err(e) => {
				tracing::error!("SyncMultiplexer: Failed to read request: {}", e);
				return;
			}
		};

		// Deserialize to get library_id
		let message: SyncMessage = match serde_json::from_slice(&req_buf) {
			Ok(msg) => msg,
			Err(e) => {
				tracing::error!("SyncMultiplexer: Failed to deserialize: {}", e);
				return;
			}
		};

		let library_id = message.library_id();
		tracing::debug!(
			"SyncMultiplexer: Routing message for library {} from device {}",
			library_id,
			from_device
		);

		// Handle and get response
		let response_opt = match self.handle_sync_message(from_device, message).await {
			Ok(resp) => resp,
			Err(e) => {
				tracing::error!("SyncMultiplexer: Failed to handle message: {}", e);
				return;
			}
		};

		// Send response if needed
		if let Some(response) = response_opt {
			let resp_bytes = match response.encode_response(MAX_RESPONSE_SIZE) {
				Ok(bytes) => bytes,
				Err(e) => {
					tracing::error!("SyncMultiplexer: Failed to serialize response: {}", e);
					return;
				}
			};

			let len = resp_bytes.len() as u32;
			if let Err(e) = send.write_all(&len.to_be_bytes()).await {
				tracing::error!("SyncMultiplexer: Failed to send response length: {}", e);
				return;
			}
			if let Err(e) = send.write_all(&resp_bytes).await {
				tracing::error!("SyncMultiplexer: Failed to send response: {}", e);
				return;
			}
			let _ = send.flush().await;
		}
	}

	async fn handle_request(&self, from_device: Uuid, request: Vec<u8>) -> Result<Vec<u8>> {
		let message: SyncMessage =
			serde_json::from_slice(&request).map_err(|e| NetworkingError::Serialization(e))?;

		match self.handle_sync_message(from_device, message).await? {
			Some(response) => {
				serde_json::to_vec(&response).map_err(|e| NetworkingError::Serialization(e))
			}
			None => Ok(Vec::new()),
		}
	}

	async fn handle_response(
		&self,
		from_device: Uuid,
		_from_node: iroh::EndpointId,
		response: Vec<u8>,
	) -> Result<()> {
		if response.is_empty() {
			return Ok(());
		}

		let message: SyncMessage =
			serde_json::from_slice(&response).map_err(|e| NetworkingError::Serialization(e))?;

		// Process response message
		self.handle_sync_message(from_device, message).await?;

		Ok(())
	}

	async fn handle_event(&self, _event: ProtocolEvent) -> Result<()> {
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::service::network::utils::framing::testing::{
		claim, frame, oversized, pair, pairing_node, registry, run_stream, unknown_node, Reads,
		LENGTH_ONLY,
	};

	#[tokio::test]
	async fn requests_are_read_up_to_the_limit() {
		let (registry, _dir) = registry();
		let (_, node) = pair(&registry).await;
		let multiplexer = SyncMultiplexer::new(registry);
		let mut request = serde_json::to_vec(&SyncMessage::SharedChangeRequest {
			library_id: Uuid::new_v4(),
			since_hlc: None,
			limit: 1,
			include_snapshot: false,
		})
		.unwrap();
		request.resize(MAX_REQUEST_SIZE, b' ');
		let (reply, _) = run_stream(&multiplexer, node, frame(&request)).await;
		assert!(matches!(
			serde_json::from_slice(&reply[4..]).unwrap(),
			SyncMessage::Error { .. }
		));

		for len in oversized(MAX_REQUEST_SIZE) {
			let (reply, reads) = run_stream(&multiplexer, node, claim(len)).await;
			assert!(reply.is_empty());
			assert_eq!(reads, LENGTH_ONLY);
		}
	}

	#[tokio::test]
	async fn a_node_that_is_not_paired_is_not_read() {
		let (registry, _dir) = registry();
		let nodes = [unknown_node().await, pairing_node(&registry).await];
		let multiplexer = SyncMultiplexer::new(registry);
		for node in nodes {
			let (reply, reads) = run_stream(&multiplexer, node, claim(100)).await;
			assert!(reply.is_empty());
			assert_eq!(reads, Reads::default());
		}
	}
}
