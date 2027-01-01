//! Client for subscribing to job activity from remote devices

use crate::service::network::core::JOB_ACTIVITY_ALPN;
use crate::service::network::{
	device::DeviceRegistry,
	protocol::job_activity::{JobActivityMessage, RemoteJobEvent, MAX_EVENT_SIZE},
	remote_job_cache::RemoteJobCache,
	utils::{framing, get_or_create_connection, SilentLogger},
	NetworkingError, Result,
};
use iroh::{endpoint::Connection, Endpoint, EndpointId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::sync::RwLock;
use tracing::{error, info};
use uuid::Uuid;

/// Client for subscribing to job activity from remote devices
pub struct JobActivityClient {
	endpoint: Endpoint,
	connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,
	remote_cache: Arc<RemoteJobCache>,
	device_registry: Arc<RwLock<DeviceRegistry>>,
	/// Devices with a live subscription stream. Guards against a second
	/// subscription to the same device, which would double-deliver every
	/// event; the receiver task removes its device when the stream closes,
	/// so a reconnect subscribes cleanly.
	subscribed: Arc<RwLock<HashSet<Uuid>>>,
	/// Event loop handle so connections this client dials are served too
	command_sender: Option<
		tokio::sync::mpsc::UnboundedSender<
			crate::service::network::core::event_loop::EventLoopCommand,
		>,
	>,
}

impl JobActivityClient {
	pub fn new(
		endpoint: Endpoint,
		connections: Arc<RwLock<HashMap<(EndpointId, Vec<u8>), Connection>>>,
		remote_cache: Arc<RemoteJobCache>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
		command_sender: Option<
			tokio::sync::mpsc::UnboundedSender<
				crate::service::network::core::event_loop::EventLoopCommand,
			>,
		>,
	) -> Self {
		Self {
			endpoint,
			connections,
			remote_cache,
			device_registry,
			command_sender,
			subscribed: Arc::new(RwLock::new(HashSet::new())),
		}
	}

	/// Subscribe to job activity from a remote device. A device that already
	/// has a live subscription is left alone.
	pub async fn subscribe_to_device(
		&self,
		device_id: Uuid,
		library_id: Option<Uuid>,
	) -> Result<()> {
		if !self.subscribed.write().await.insert(device_id) {
			return Ok(());
		}
		match self.open_subscription(device_id, library_id).await {
			Ok(()) => Ok(()),
			Err(err) => {
				self.subscribed.write().await.remove(&device_id);
				Err(err)
			}
		}
	}

	async fn open_subscription(&self, device_id: Uuid, library_id: Option<Uuid>) -> Result<()> {
		// Get node_id from device registry
		let (node_id, lease) = {
			let registry = self.device_registry.read().await;
			registry
				.lease_for_device(device_id)
				.ok_or_else(|| NetworkingError::DeviceNotFound(device_id))?
		};

		// Get or create connection
		let logger: Arc<dyn crate::service::network::NetworkLogger> = Arc::new(SilentLogger);
		let dial = get_or_create_connection(
			self.connections.clone(),
			&self.endpoint,
			node_id,
			JOB_ACTIVITY_ALPN,
			self.command_sender.as_ref(),
			&logger,
		);
		let conn = lease.while_paired(dial).await??;

		// Open stream
		let (send, recv) = lease
			.while_paired(conn.open_bi())
			.await?
			.map_err(|e| NetworkingError::ConnectionFailed(format!("open stream: {}", e)))?;
		let mut send = lease.guard(send);

		// Send subscribe message
		let subscribe_msg = JobActivityMessage::Subscribe { library_id };
		let msg_data = rmp_serde::to_vec_named(&subscribe_msg)
			.map_err(|e| NetworkingError::Protocol(format!("Serialization error: {}", e)))?;

		let len = (msg_data.len() as u32).to_be_bytes();
		send.write_all(&len)
			.await
			.map_err(|e| NetworkingError::Transport(format!("{}", e)))?;
		send.write_all(&msg_data)
			.await
			.map_err(|e| NetworkingError::Transport(format!("{}", e)))?;
		send.flush()
			.await
			.map_err(|e| NetworkingError::Transport(format!("{}", e)))?;

		info!("Subscribed to job activity from device {}", device_id);

		// Spawn receiver task
		let remote_cache = self.remote_cache.clone();
		let device_registry = self.device_registry.clone();
		let subscribed = self.subscribed.clone();
		let recv = lease.guard(recv);

		tokio::spawn(async move {
			Self::receive_events(device_id, recv, remote_cache, device_registry).await;
			subscribed.write().await.remove(&device_id);
		});

		Ok(())
	}

	/// Background task to receive and cache events from a remote device
	async fn receive_events<R: AsyncRead + Unpin>(
		device_id: Uuid,
		mut recv: R,
		remote_cache: Arc<RemoteJobCache>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
	) {
		// Get device name
		let device_name = {
			let registry = device_registry.read().await;
			registry
				.get_device_state(device_id)
				.and_then(|state| match state {
					crate::service::network::device::DeviceState::Paired { info, .. }
					| crate::service::network::device::DeviceState::Connected { info, .. }
					| crate::service::network::device::DeviceState::Disconnected { info, .. } => {
						Some(info.device_name.clone())
					}
					_ => None,
				})
				.unwrap_or_else(|| format!("Device {}", device_id))
		};

		loop {
			// Read length
			let Ok(msg_len) = framing::read_length(&mut recv).await else {
				info!("Job activity stream closed for device {}", device_id);
				break;
			};

			// Read message
			let msg_buf = match framing::read_payload(&mut recv, msg_len, MAX_EVENT_SIZE).await {
				Ok(data) => data,
				Err(e) => {
					error!("Failed to read from device {}: {}", device_id, e);
					break;
				}
			};

			// Deserialize
			let message: JobActivityMessage = match rmp_serde::from_slice(&msg_buf) {
				Ok(m) => m,
				Err(e) => {
					error!("Failed to deserialize: {}", e);
					continue;
				}
			};

			// Handle event
			if let JobActivityMessage::JobEvent {
				library_id, event, ..
			} = message
			{
				remote_cache
					.handle_event(device_id, device_name.clone(), library_id, event)
					.await;
			}
		}

		// Clean up cache when stream closes
		remote_cache.remove_device_jobs(device_id).await;
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::service::network::utils::framing::testing::{claim, frame, oversized, registry};

	fn progress(message: String) -> Vec<u8> {
		rmp_serde::to_vec_named(&JobActivityMessage::JobEvent {
			library_id: Uuid::nil(),
			device_id: Uuid::nil(),
			event: RemoteJobEvent::JobProgress {
				job_id: "job".to_string(),
				job_type: "copy".to_string(),
				progress: 0.5,
				message: Some(message),
				generic_progress: None,
				timestamp: chrono::DateTime::UNIX_EPOCH,
			},
		})
		.unwrap()
	}

	/// The largest event is applied, then a longer one ends the subscription
	/// although the peer keeps its side open.
	#[tokio::test]
	async fn events_are_read_up_to_the_limit() {
		// Both texts are past 64 KiB, so their own lengths encode alike.
		let overhead = progress("x".repeat(100_000)).len() - 100_000;
		let largest = progress("x".repeat(MAX_EVENT_SIZE - overhead));
		assert_eq!(largest.len(), MAX_EVENT_SIZE);

		for len in oversized(MAX_EVENT_SIZE) {
			let (registry, _dir) = registry();
			let cache = Arc::new(RemoteJobCache::new());
			let device_id = Uuid::new_v4();
			let (near, mut far) = tokio::io::duplex(1024 * 1024);
			let script = async {
				far.write_all(&frame(&largest)).await.unwrap();
				while cache.get_device_jobs(device_id).await.is_empty() {
					tokio::task::yield_now().await;
				}
				// The reader may close before it takes the trailing bytes.
				let _ = far.write_all(&claim(len)).await;
				far
			};
			let (_, _open) = tokio::join!(
				JobActivityClient::receive_events(device_id, near, cache.clone(), registry),
				script,
			);
			assert!(cache.get_device_jobs(device_id).await.is_empty());
		}
	}
}
