//! Networking event loop for handling Iroh connections and messages

use crate::service::network::{
	core::{
		NetworkEvent, BYTERANGE_ALPN, FILE_TRANSFER_ALPN, JOB_ACTIVITY_ALPN, MESSAGING_ALPN,
		PAIRING_ALPN, REMOTE_OPS_ALPN, SYNC_ALPN,
	},
	device::{DeviceRegistry, PairingLease},
	protocol::{pairing::PendingCompletion, ProtocolRegistry},
	utils::{logging::NetworkLogger, NetworkIdentity},
	NetworkingError, Result,
};
use iroh::endpoint::Connection;
use iroh::EndpointId;
use iroh::{Endpoint, EndpointAddr};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, mpsc, RwLock};
use uuid::Uuid;

/// Commands that can be sent to the event loop
#[derive(Debug)]
pub enum EventLoopCommand {
	// Connection management
	ConnectionEstablished {
		device_id: Uuid,
		node_id: EndpointId,
	},
	ConnectionLost {
		device_id: Uuid,
		node_id: EndpointId,
		reason: String,
	},
	TrackOutboundConnection {
		node_id: EndpointId,
		conn: Connection,
	},

	// Message sending
	SendMessage {
		device_id: Uuid,
		protocol: String,
		data: Vec<u8>,
	},
	SendMessageToNode {
		node_id: EndpointId,
		protocol: String,
		data: Vec<u8>,
	},
	/// A pairing message that introduces devices. `leases` holds those of its
	/// recipient and of every device it introduces. It is dropped if any of
	/// them is unpaired before the message is written.
	SendVouch {
		node_id: EndpointId,
		data: Vec<u8>,
		leases: Vec<PairingLease>,
	},
	/// The end of a vouch, for the device that was vouched for. It is dropped
	/// if that device is unpaired before it is written, and lists only the
	/// accepted devices still paired then.
	SendCompletion {
		node_id: EndpointId,
		completion: Box<PendingCompletion>,
		lease: PairingLease,
	},

	// Shutdown
	Shutdown,
}

/// Connections by remote node and ALPN.
pub type ActiveConnections =
	Arc<RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>>;

/// Drop `conn` from the map only if it is the connection stored under its key.
///
/// An incoming connection and an outbound one opened for a single message
/// share a key when they carry the same ALPN. Removing by key when the older
/// one closes would take the newer one's last handle, so QUIC closes it
/// under the peer before the message has been read.
pub(crate) async fn remove_closed_connection(
	connections: &ActiveConnections,
	node_id: EndpointId,
	conn: &Connection,
) -> bool {
	let key = (node_id, conn.alpn().to_vec());
	let mut connections = connections.write().await;
	match connections.get(&key) {
		Some(active) if active.stable_id() == conn.stable_id() => {
			connections.remove(&key);
			true
		}
		_ => false,
	}
}

/// Networking event loop that processes Iroh connections
pub struct NetworkingEventLoop {
	/// Iroh endpoint
	endpoint: Endpoint,

	/// Protocol registry for routing messages
	protocol_registry: Arc<RwLock<ProtocolRegistry>>,

	/// Device registry for managing device state
	device_registry: Arc<RwLock<DeviceRegistry>>,

	/// Event sender for broadcasting network events (broadcast channel allows multiple subscribers)
	event_sender: broadcast::Sender<NetworkEvent>,

	/// Command receiver
	command_rx: mpsc::UnboundedReceiver<EventLoopCommand>,

	/// Command sender (for cloning)
	command_tx: mpsc::UnboundedSender<EventLoopCommand>,

	/// Shutdown receiver
	shutdown_rx: mpsc::UnboundedReceiver<()>,

	/// Shutdown sender (for cloning)
	shutdown_tx: mpsc::UnboundedSender<()>,

	/// Our network identity
	identity: NetworkIdentity,

	/// Active connections tracker (keyed by EndpointId and ALPN)
	active_connections: Arc<RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>>,

	/// Nodes that already have connection watchers spawned (to prevent duplicates)
	watched_nodes: Arc<RwLock<std::collections::HashSet<EndpointId>>>,

	/// Devices with a reconnection loop in flight (shared with the service)
	reconnecting: Arc<RwLock<std::collections::HashSet<Uuid>>>,

	/// Logger for event loop operations
	logger: Arc<dyn NetworkLogger>,
}

impl NetworkingEventLoop {
	/// Create a new networking event loop
	pub fn new(
		endpoint: Endpoint,
		protocol_registry: Arc<RwLock<ProtocolRegistry>>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
		event_sender: broadcast::Sender<NetworkEvent>,
		identity: NetworkIdentity,
		active_connections: Arc<
			RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>,
		>,
		reconnecting: Arc<RwLock<std::collections::HashSet<Uuid>>>,
		logger: Arc<dyn NetworkLogger>,
	) -> Self {
		let (command_tx, command_rx) = mpsc::unbounded_channel();
		let (shutdown_tx, shutdown_rx) = mpsc::unbounded_channel();

		Self {
			endpoint,
			protocol_registry,
			device_registry,
			event_sender,
			command_rx,
			command_tx,
			shutdown_rx,
			shutdown_tx,
			identity,
			active_connections,
			reconnecting,
			watched_nodes: Arc::new(RwLock::new(std::collections::HashSet::new())),
			logger,
		}
	}

	/// Get the command sender for sending commands to the event loop
	pub fn command_sender(&self) -> mpsc::UnboundedSender<EventLoopCommand> {
		self.command_tx.clone()
	}

	/// Get the shutdown sender
	pub fn shutdown_sender(&self) -> mpsc::UnboundedSender<()> {
		self.shutdown_tx.clone()
	}

	/// Start the event loop (consumes self)
	pub async fn start(mut self) -> Result<()> {
		// Spawn the event loop task
		let logger = self.logger.clone();
		tokio::spawn(async move {
			if let Err(e) = self.run().await {
				logger
					.error(&format!("Networking event loop error: {}", e))
					.await;
			}
		});

		Ok(())
	}

	/// Main event loop
	async fn run(&mut self) -> Result<()> {
		self.logger.info("Networking event loop started").await;

		// Create interval for connection state monitoring
		let mut connection_monitor_interval =
			tokio::time::interval(tokio::time::Duration::from_secs(10));

		loop {
			tokio::select! {
				// Handle incoming connections
				Some(incoming) = self.endpoint.accept() => {
					let conn = match incoming.await {
						Ok(c) => c,
						Err(e) => {
							self.logger.error(&format!("Failed to establish connection: {}", e)).await;
							continue;
						}
					};

					// Handle the connection based on ALPN
					self.handle_connection(conn).await;
				}

				// Handle commands
				Some(cmd) = self.command_rx.recv() => {
					match cmd {
						EventLoopCommand::Shutdown => {
							self.logger.info("Shutting down networking event loop").await;
							break;
						}
						_ => self.handle_command(cmd).await,
					}
				}

				// Monitor connection state and update DeviceRegistry
				_ = connection_monitor_interval.tick() => {
					self.update_connection_states().await;
				}

				// Handle shutdown signal
				Some(_) = self.shutdown_rx.recv() => {
					self.logger.info("Received shutdown signal").await;
					break;
				}
			}
		}

		self.logger.info("Networking event loop stopped").await;
		Ok(())
	}

	/// Handle an incoming connection
	async fn handle_connection(&self, conn: Connection) {
		// Extract the remote node ID from the connection (now infallible in v0.95+)
		let remote_node_id = conn.remote_id();

		super::close_when_unpaired(&conn, remote_node_id, &self.device_registry).await;

		// Track the connection (keyed by node_id and alpn)
		{
			let alpn_bytes = conn.alpn().to_vec();
			let mut connections = self.active_connections.write().await;
			connections.insert((remote_node_id, alpn_bytes), conn.clone());
		}

		// Spawn a task to watch for connection closure for instant reactivity
		self.spawn_connection_watcher(conn.clone(), remote_node_id)
			.await;

		// For now, we'll need to detect ALPN from the first stream
		// TODO: Find the correct way to get ALPN from iroh Connection
		let alpn = PAIRING_ALPN; // Default to pairing, will be overridden based on stream detection

		self.logger
			.info(&format!("Incoming connection from {:?}", remote_node_id))
			.await;

		// Check if this is a paired device and mark as connected immediately
		let paired_device_id = {
			let registry = self.device_registry.read().await;
			registry.get_paired_device_by_node(remote_node_id)
		};

		if let Some(device_id) = paired_device_id {
			self.logger
				.info("Paired device connected - marking as connected")
				.await;

			// Mark device as connected immediately when connection arrives
			let _ = self
				.command_tx
				.send(EventLoopCommand::ConnectionEstablished {
					device_id,
					node_id: remote_node_id,
				});
		}

		self.logger
			.debug("Detecting protocol from incoming streams...")
			.await;

		// Clone necessary components for the spawned task
		let protocol_registry = self.protocol_registry.clone();
		let device_registry = self.device_registry.clone();
		let event_sender = self.event_sender.clone();
		let command_sender = self.command_tx.clone();
		let active_connections = self.active_connections.clone();
		let logger = self.logger.clone();

		// Spawn a task to handle this connection
		tokio::spawn(async move {
			// Handle incoming connection by accepting streams and routing based on content
			Self::handle_incoming_connection(
				conn.clone(),
				protocol_registry,
				device_registry,
				event_sender,
				command_sender,
				remote_node_id,
				logger.clone(),
			)
			.await;

			// Only remove connection if it's actually closed
			if conn.close_reason().is_some() {
				let removed =
					remove_closed_connection(&active_connections, remote_node_id, &conn).await;
				logger
					.info(&format!(
						"Connection to {} closed{}",
						remote_node_id,
						if removed {
							" and removed"
						} else {
							"; a newer one under the same key stays"
						}
					))
					.await;
			} else {
				logger
					.debug(&format!(
						"Connection to {} still active after stream handling",
						remote_node_id
					))
					.await;
			}
		});
	}

	/// Handle an incoming connection by detecting protocol from streams
	async fn handle_incoming_connection(
		conn: Connection,
		protocol_registry: Arc<RwLock<ProtocolRegistry>>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
		event_sender: broadcast::Sender<NetworkEvent>,
		command_sender: mpsc::UnboundedSender<EventLoopCommand>,
		remote_node_id: EndpointId,
		logger: Arc<dyn NetworkLogger>,
	) {
		loop {
			// Try to accept different types of streams
			tokio::select! {
				// Try bidirectional stream (pairing/messaging)
				bi_result = conn.accept_bi() => {
					match bi_result {
						Ok((send, recv)) => {
					// If this is a paired device connecting to us, mark it as connected
					let paired_device_id = device_registry
						.read()
						.await
						.get_paired_device_by_node(remote_node_id);
					if let Some(device_id) = paired_device_id {
						let _ = command_sender.send(EventLoopCommand::ConnectionEstablished {
							device_id,
							node_id: remote_node_id,
						});
					}

					// Route to handler based on ALPN
					let alpn_bytes = conn.alpn().to_vec();

					if alpn_bytes == MESSAGING_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("messaging") {
							logger.info("Routing to messaging handler (ALPN match)").await;
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == PAIRING_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("pairing") {
							logger.info("Routing to pairing handler (ALPN match)").await;
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == FILE_TRANSFER_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("file_transfer") {
							logger.info("Routing to file_transfer handler (ALPN match)").await;
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == SYNC_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("sync") {
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == JOB_ACTIVITY_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("job_activity") {
							logger.info("Routing to job_activity handler (ALPN match)").await;
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == BYTERANGE_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("byterange") {
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else if alpn_bytes == REMOTE_OPS_ALPN {
						let registry = protocol_registry.read().await;
						if let Some(handler) = registry.get_handler("remote_ops") {
							handler
								.handle_stream(Box::new(send), Box::new(recv), remote_node_id)
								.await;
						}
						continue;
					} else {
						logger
							.warn(&format!(
								"Unknown ALPN: {:?}",
								String::from_utf8_lossy(&alpn_bytes)
							))
							.await;
						continue;
					}
				}
					Err(e) => {
						// Check if the QUIC connection itself is closed
						if conn.close_reason().is_some() {
							logger.info(&format!("Connection closed: {:?}", conn.close_reason())).await;

							// Fire ConnectionLost event if this was a paired device
							let registry = device_registry.read().await;
							if let Some(device_id) = registry.get_paired_device_by_node(remote_node_id) {
								logger.info(&format!("Connection lost for device {} - connection closed", device_id)).await;
								let _ = command_sender.send(EventLoopCommand::ConnectionLost {
									device_id,
									node_id: remote_node_id,
									reason: "Connection closed".to_string(),
								});
							}
							break;
						} else {
							// Stream error but connection still alive - just continue accepting
							logger.debug(&format!("No more streams to accept ({}), but connection still alive", e)).await;
							// Don't break - connection is still valid, just no streams right now
						}
					}
					}
				}
				// Try unidirectional stream (file transfer)
				 uni_result = conn.accept_uni() => {
					match uni_result {
						Ok(recv) => {
							logger.debug(&format!("Accepted unidirectional stream from {}", remote_node_id)).await;

							// Get ALPN to determine which protocol handler to use
							let alpn_bytes = conn.alpn().to_vec();
							let registry = protocol_registry.read().await;

							// Route based on ALPN
							if alpn_bytes == SYNC_ALPN {
								if let Some(handler) = registry.get_handler("sync") {
									logger.info("Directing unidirectional stream to sync handler").await;
									handler.handle_stream(
										Box::new(tokio::io::empty()), // No send stream for unidirectional
										Box::new(recv),
										remote_node_id,
									).await;
								}
							} else if alpn_bytes == FILE_TRANSFER_ALPN {
								if let Some(handler) = registry.get_handler("file_transfer") {
									logger.debug("Directing unidirectional stream to file transfer handler").await;
									handler.handle_stream(
										Box::new(tokio::io::empty()), // No send stream for unidirectional
										Box::new(recv),
										remote_node_id,
									).await;
								}
							} else {
								logger.debug(&format!("Unknown ALPN for unidirectional stream: {:?}", alpn_bytes)).await;
							}
						}
					Err(e) => {
						// Check if the QUIC connection itself is closed
						if conn.close_reason().is_some() {
							logger.info(&format!("Connection closed: {:?}", conn.close_reason())).await;

							// Fire ConnectionLost event if this was a paired device
							let registry = device_registry.read().await;
							if let Some(device_id) = registry.get_paired_device_by_node(remote_node_id) {
								logger.info(&format!("Connection lost for device {} - connection closed", device_id)).await;
								let _ = command_sender.send(EventLoopCommand::ConnectionLost {
									device_id,
									node_id: remote_node_id,
									reason: "Connection closed".to_string(),
								});
							}
							break;
						} else {
							// Stream error but connection still alive - just continue accepting
							logger.debug(&format!("No more streams to accept ({}), but connection still alive", e)).await;
							// Don't break - connection is still valid, just no streams right now
						}
					}
					}
				}
			}
		}
	}

	/// Handle a command from the main thread
	async fn handle_command(&self, command: EventLoopCommand) {
		match command {
			EventLoopCommand::ConnectionEstablished { device_id, node_id } => {
				// Update device registry
				let mut registry = self.device_registry.write().await;
				if let Err(e) = registry.set_device_connected(device_id, node_id).await {
					self.logger
						.warn(&format!("Ignoring a connection report: {}", e))
						.await;
					return;
				}
				drop(registry);

				// Send connection event
				let _ = self
					.event_sender
					.send(NetworkEvent::ConnectionEstablished { device_id, node_id });
			}

			EventLoopCommand::SendMessage {
				device_id,
				protocol,
				data,
			} => {
				// Look up node ID for device
				let node_id = {
					let registry = self.device_registry.read().await;
					registry.get_node_id_for_device(device_id)
				};

				if let Some(node_id) = node_id {
					// Send to node
					self.send_to_node(node_id, &protocol, || Ok(data), &[])
						.await;
				} else {
					self.logger
						.warn(&format!("No node ID found for device {}", device_id))
						.await;
				}
			}

			EventLoopCommand::SendMessageToNode {
				node_id,
				protocol,
				data,
			} => {
				self.send_to_node(node_id, &protocol, || Ok(data), &[])
					.await;
			}

			EventLoopCommand::SendVouch {
				node_id,
				data,
				leases,
			} => {
				self.send_to_node(node_id, "pairing", || Ok(data), &leases)
					.await;
			}

			EventLoopCommand::SendCompletion {
				node_id,
				completion,
				lease,
			} => {
				self.send_to_node(node_id, "pairing", || completion.encode(), &[lease])
					.await;
			}

			EventLoopCommand::ConnectionLost {
				device_id,
				node_id,
				reason,
			} => {
				// Check if device is already disconnected to prevent infinite loops
				let should_process = {
					let registry = self.device_registry.read().await;
					if registry.get_node_by_device(device_id) != Some(node_id) {
						// The device was unpaired or uses another node now.
						false
					} else if let Some(state) = registry.get_device_state(device_id) {
						// Only process if device is Connected or Paired (not already Disconnected)
						matches!(
							state,
							crate::service::network::device::DeviceState::Connected { .. }
								| crate::service::network::device::DeviceState::Paired { .. }
						)
					} else {
						false
					}
				};

				if !should_process {
					self.logger
						.debug(&format!(
						"Ignoring ConnectionLost for device {} (already disconnected or unpaired)",
						device_id
					))
						.await;
					return;
				}

				// A closed connection is routine: sync and remote ops open one
				// per request and drop it. The device is lost only when no
				// live connection to it remains, so prune the closed ones and
				// keep the device connected while any survive — the durable
				// job-activity stream, most of the time.
				let still_connected = {
					let mut connections = self.active_connections.write().await;
					connections.retain(|(nid, _alpn), conn| {
						*nid != node_id || conn.close_reason().is_none()
					});
					connections.keys().any(|(nid, _alpn)| *nid == node_id)
				};
				if still_connected {
					self.logger
						.debug(&format!(
							"A connection to device {} closed, but another is live; staying connected",
							device_id
						))
						.await;
					return;
				}

				self.logger
					.info(&format!(
						"Connection lost to device {} (node: {}): {}",
						device_id, node_id, reason
					))
					.await;

				// Update device registry to mark as disconnected
				let mut registry = self.device_registry.write().await;
				if let Err(e) = registry
					.mark_disconnected(
						device_id,
						crate::service::network::device::DisconnectionReason::ConnectionLost,
					)
					.await
				{
					self.logger
						.warn(&format!(
							"Could not mark device {} as disconnected: {}",
							device_id, e
						))
						.await;
					// Don't trigger reconnection if we couldn't mark as disconnected
					return;
				}

				// Send connection lost event
				let _ = self
					.event_sender
					.send(NetworkEvent::ConnectionLost { device_id, node_id });

				// Trigger immediate reconnection attempt with exponential backoff
				self.logger
					.info(&format!(
						"Triggering reconnection attempt for device {}",
						device_id
					))
					.await;

				// Get device info for reconnection
				if let Ok(auto_reconnect_devices) = registry.get_auto_reconnect_devices().await {
					if let Some((_, persisted_device)) = auto_reconnect_devices
						.into_iter()
						.find(|(id, _)| *id == device_id)
					{
						let command_sender = Some(self.command_tx.clone());
						let endpoint = Some(self.endpoint.clone());
						let device_registry = self.device_registry.clone();
						let reconnecting = self.reconnecting.clone();
						let logger = self.logger.clone();

						tokio::spawn(async move {
							crate::service::network::core::NetworkingService::attempt_device_reconnection(
								device_id,
								persisted_device,
								command_sender,
								endpoint,
								device_registry,
								reconnecting,
								logger,
							)
							.await;
						});
					}
				}
			}

			EventLoopCommand::TrackOutboundConnection { node_id, conn } => {
				let alpn_bytes = conn.alpn().to_vec();

				// A dial can finish after its device was unpaired. Watch before
				// checking, so an unpairing in between is not missed.
				super::close_when_unpaired(&conn, node_id, &self.device_registry).await;
				let paired = {
					let registry = self.device_registry.read().await;
					registry.get_paired_device_by_node(node_id).is_some()
				};
				if !paired && alpn_bytes != PAIRING_ALPN {
					super::close_unpaired(&conn);
					remove_closed_connection(&self.active_connections, node_id, &conn).await;
					return;
				}

				// Add outbound connection to active connections map
				{
					let mut connections = self.active_connections.write().await;
					connections.insert((node_id, alpn_bytes.clone()), conn.clone());
				}

				// Spawn a task to watch for connection closure for instant reactivity
				self.spawn_connection_watcher(conn.clone(), node_id).await;

				self.logger
					.info(&format!(
						"Tracking outbound connection to {} (ALPN: {:?}), spawning stream handler",
						node_id,
						String::from_utf8_lossy(&alpn_bytes)
					))
					.await;

				// Spawn handler task to accept incoming streams on this outbound connection
				// This is critical - Iroh connections are bidirectional, so we need to listen
				// for streams even on connections we initiated
				let protocol_registry = self.protocol_registry.clone();
				let device_registry = self.device_registry.clone();
				let event_sender = self.event_sender.clone();
				let command_sender = self.command_tx.clone();
				let logger = self.logger.clone();
				let active_connections = self.active_connections.clone();

				tokio::spawn(async move {
					Self::handle_incoming_connection(
						conn.clone(),
						protocol_registry,
						device_registry,
						event_sender,
						command_sender,
						node_id,
						logger.clone(),
					)
					.await;

					// Clean up when handler exits
					if conn.close_reason().is_some() {
						let removed =
							remove_closed_connection(&active_connections, node_id, &conn).await;
						logger
							.info(&format!(
								"Outbound connection to {} closed{}",
								node_id,
								if removed {
									" and removed"
								} else {
									"; a newer one under the same key stays"
								}
							))
							.await;
					}
				});
			}

			EventLoopCommand::Shutdown => {
				// Handled in main loop
			}
		}
	}

	/// Send a message to a specific node, unless one of `leases` has ended by
	/// the time it can be written. `data` is called at that time.
	async fn send_to_node(
		&self,
		node_id: EndpointId,
		protocol: &str,
		data: impl FnOnce() -> serde_json::Result<Vec<u8>> + Send,
		leases: &[PairingLease],
	) {
		self.logger
			.debug(&format!("Sending {} message to {}", protocol, node_id))
			.await;

		// Determine ALPN based on protocol
		let alpn = match protocol {
			"pairing" => PAIRING_ALPN,
			"file_transfer" => {
				self.logger
					.debug(&format!(
						"Using ALPN: {:?}",
						String::from_utf8_lossy(FILE_TRANSFER_ALPN)
					))
					.await;
				FILE_TRANSFER_ALPN
			}
			"messaging" => MESSAGING_ALPN,
			_ => {
				self.logger
					.error(&format!("Unknown protocol: {}", protocol))
					.await;
				return;
			}
		};

		// Create node address (Iroh will use existing connection if available)
		let node_addr = EndpointAddr::new(node_id);

		// Connect with specific ALPN
		self.logger
			.debug(&format!(
				"Attempting to connect to {} with ALPN: {:?}",
				node_id,
				String::from_utf8_lossy(alpn)
			))
			.await;
		match self.endpoint.connect(node_addr, alpn).await {
			Ok(conn) => {
				self.logger
					.debug(&format!(
						"Successfully connected to {} with ALPN: {:?}",
						node_id,
						String::from_utf8_lossy(alpn)
					))
					.await;
				// Track the connection
				{
					let mut connections = self.active_connections.write().await;
					let alpn_bytes = conn.alpn().to_vec();
					connections.insert((node_id, alpn_bytes), conn.clone());
				}

				// Spawn a task to watch for connection closure for instant reactivity
				self.spawn_connection_watcher(conn.clone(), node_id).await;

				// Open appropriate stream based on protocol
				match protocol {
					"pairing" | "messaging" => {
						// Bidirectional stream
						match conn.open_bi().await {
							Ok((mut send, _recv)) => {
								if !leases.iter().all(PairingLease::is_active) {
									self.logger
.info("Dropped a message to or about a device that is no longer paired")
.await;
									return;
								}

								let data = match data() {
									Ok(data) => data,
									Err(e) => {
										self.logger
											.error(&format!(
												"Failed to encode {} message: {}",
												protocol, e
											))
											.await;
										return;
									}
								};

								// Both handlers read a length before the message
								let len = data.len() as u32;
								if let Err(e) = send.write_all(&len.to_be_bytes()).await {
									self.logger
										.error(&format!(
											"Failed to write {} message length: {}",
											protocol, e
										))
										.await;
									return;
								}

								// Send the data
								if let Err(e) = send.write_all(&data).await {
									self.logger
										.error(&format!(
											"Failed to send {} message: {}",
											protocol, e
										))
										.await;
								} else {
									self.logger
										.info(&format!(
											"Successfully sent {} message to {}",
											protocol, node_id
										))
										.await;
								}

								// Flush the stream to ensure data is sent
								if let Err(e) = send.flush().await {
									self.logger
										.error(&format!(
											"Failed to flush {} stream: {}",
											protocol, e
										))
										.await;
								}

								let _ = send.finish();

								// Hold a handle until the peer acknowledges the bytes:
								// the map entry is the only other one, and the next
								// message to the same node replaces it. Off the event
								// loop, which must keep accepting meanwhile.
								let held = conn.clone();
								let logger = self.logger.clone();
								let protocol = protocol.to_string();
								tokio::spawn(async move {
									let outcome = tokio::time::timeout(
										tokio::time::Duration::from_secs(5),
										send.stopped(),
									)
									.await;
									let problem = match outcome {
										Ok(Ok(None)) => None,
										Ok(Ok(Some(code))) => {
											Some(format!("peer stopped the stream ({code})"))
										}
										Ok(Err(e)) => Some(format!("connection lost ({e})")),
										Err(_) => Some("no acknowledgement within 5s".to_string()),
									};
									if let Some(problem) = problem {
										logger
											.warn(&format!(
												"The {} message to {} may not have arrived: {}",
												protocol, node_id, problem
											))
											.await;
									}
									drop(held);
								});
							}
							Err(e) => {
								self.logger
									.error(&format!("Failed to open {} stream: {}", protocol, e))
									.await;
							}
						}
					}
					"file_transfer" => {
						// Unidirectional stream
						self.logger
							.debug(&format!("Opening unidirectional stream to {}", node_id))
							.await;
						match conn.open_uni().await {
							Ok(mut send) => {
								self.logger.debug("Opened stream, sending data").await;
								// Send with the expected format for file transfer protocol
								// Transfer type: 0 for file metadata request
								if let Err(e) = send.write_all(&[0u8]).await {
									self.logger
										.error(&format!(
											"Failed to write file transfer type: {}",
											e
										))
										.await;
									return;
								}

								let data = match data() {
									Ok(data) => data,
									Err(e) => {
										self.logger
											.error(&format!("Failed to encode message: {}", e))
											.await;
										return;
									}
								};

								// Send message length (big-endian u32)
								let len = data.len() as u32;
								if let Err(e) = send.write_all(&len.to_be_bytes()).await {
									self.logger
										.error(&format!(
											"Failed to write file transfer message length: {}",
											e
										))
										.await;
									return;
								}

								// Send the actual message data
								if let Err(e) = send.write_all(&data).await {
									self.logger
										.error(&format!("Failed to send file transfer data: {}", e))
										.await;
								} else {
									self.logger
										.debug(&format!("Successfully sent {} bytes", data.len()))
										.await;
								}
								let _ = send.finish();
							}
							Err(e) => {
								self.logger
									.error(&format!("Failed to open stream: {}", e))
									.await;
							}
						}
					}
					_ => {}
				}
			}
			Err(e) => {
				self.logger
					.error(&format!("Failed to connect to {}: {}", node_id, e))
					.await;
			}
		}
	}

	/// Update DeviceRegistry connection states based on tracked connections and latency
	///
	/// This monitors Iroh connections and updates the DeviceRegistry state accordingly.
	/// Devices transition to Connected when Iroh reports an active connection, and back
	/// to Paired when the connection is lost. This is cosmetic only - sync routing uses
	/// is_node_connected() which queries Iroh directly.
	async fn update_connection_states(&self) {
		// Lock registry for updates
		let mut registry = self.device_registry.write().await;

		// Get all tracked connections
		let active_connections = self.active_connections.read().await;
		let connected_node_ids: std::collections::HashSet<EndpointId> = active_connections
			.keys()
			.map(|(node_id, _alpn)| *node_id)
			.collect();

		// Update devices that we have active connections to
		for node_id in &connected_node_ids {
			// Check if connection is still alive via latency
			let latency = self.endpoint.latency(*node_id);
			let is_connected = latency.is_some();

			if is_connected {
				// Find device for this node
				if let Some(device_id) = registry.get_device_by_node_id(*node_id) {
					// Update to Connected state if not already
					if let Err(e) = registry
						.update_device_from_connection(device_id, *node_id, true, latency)
						.await
					{
						self.logger
							.debug(&format!(
								"Failed to update device {} connection state: {}",
								device_id, e
							))
							.await;
					}
				}
			}
		}

		// Check devices that are marked as Connected in registry but no longer have active connections
		// These devices have silently disconnected and need to be transitioned back to Paired
		let all_devices = registry.get_all_devices();
		for (device_id, state) in all_devices {
			if let crate::service::network::device::DeviceState::Connected { info, .. } = state {
				// Get the node_id for this device
				if let Ok(node_id) = info.network_fingerprint.node_id.parse::<EndpointId>() {
					// Check if this node still has an active connection
					let has_active_connection = connected_node_ids.contains(&node_id)
						&& self.endpoint.latency(node_id).is_some();

					if !has_active_connection {
						self.logger
							.info(&format!(
								"Device {} ({}) is marked Connected but has no active connection - transitioning to Paired",
								device_id, info.device_name
							))
							.await;

						// Transition to Paired state
						if let Err(e) = registry
							.update_device_from_connection(device_id, node_id, false, None)
							.await
						{
							self.logger
								.warn(&format!(
									"Failed to transition stale device {} to Paired: {}",
									device_id, e
								))
								.await;
						}
					}
				}
			}
		}
	}

	/// Spawn a background task to watch for connection closure
	///
	/// This provides instant reactivity when connections drop, instead of waiting
	/// for the 10-second polling interval in update_connection_states().
	async fn spawn_connection_watcher(&self, conn: Connection, node_id: EndpointId) {
		super::spawn_connection_watcher_task(
			conn,
			node_id,
			self.watched_nodes.clone(),
			self.device_registry.clone(),
			self.active_connections.clone(),
			self.logger.clone(),
		)
		.await;
	}
}
