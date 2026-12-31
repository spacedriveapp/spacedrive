//! Core networking engine with Iroh P2P

pub mod event_loop;
pub mod reconnect;

use crate::device::DeviceManager;
use crate::service::network::{
	device::{DeviceInfo, DeviceRegistry},
	protocol::{pairing::PairingProtocolHandler, sync::SyncMultiplexer, ProtocolRegistry},
	utils::{logging::NetworkLogger, NetworkIdentity},
	NetworkingError, Result,
};
use iroh::discovery::{dns::DnsDiscovery, mdns::MdnsDiscovery, pkarr::PkarrPublisher, Discovery};
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, Watcher};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, RwLock};
use uuid::Uuid;

pub use event_loop::{EventLoopCommand, NetworkingEventLoop};
pub use reconnect::{dial_role, DialRole, ReconnectSchedule};

/// Protocol ALPN identifiers
pub const PAIRING_ALPN: &[u8] = b"spacedrive/pairing/1";
pub const FILE_TRANSFER_ALPN: &[u8] = b"spacedrive/filetransfer/1";
pub const MESSAGING_ALPN: &[u8] = b"spacedrive/messaging/1";
pub const SYNC_ALPN: &[u8] = b"spacedrive/sync/1";
pub const JOB_ACTIVITY_ALPN: &[u8] = b"spacedrive/jobactivity/1";
pub const BYTERANGE_ALPN: &[u8] = b"spacedrive/byterange/1";
pub const REMOTE_OPS_ALPN: &[u8] = b"spacedrive/remoteops/1";

/// Environment variable naming a relay server to use instead of the n0 defaults.
///
/// A self-hosted relay, or the local one the relay pairing suite starts, so
/// a deployment or a CI job does not depend on the public relays.
pub const RELAY_URL_ENV: &str = "SD_RELAY_URL";

/// Environment variable that turns off mDNS discovery when set.
///
/// With mDNS on, two cores on one host find each other's direct addresses
/// before a relay path is ever needed; the relay pairing suite sets this so
/// the relay is the only way in.
pub const DISABLE_MDNS_ENV: &str = "SD_DISABLE_MDNS";

/// The relay `SD_RELAY_URL` names, if any.
fn configured_relay_url() -> Option<RelayUrl> {
	let value = std::env::var(RELAY_URL_ENV).ok()?;
	match value.parse::<RelayUrl>() {
		Ok(url) => Some(url),
		Err(e) => {
			tracing::warn!(
				"{RELAY_URL_ENV}={value:?} is not a relay URL ({e}); using the default relays"
			);
			None
		}
	}
}

/// Optional, fail-closed two-machine LAN profile. Addresses only replace
/// discovery; authentication and the normal pairing handshake are unchanged.
#[derive(Clone, Copy)]
struct LanPeer {
	local: std::net::SocketAddrV4,
	remote: std::net::SocketAddrV4,
	id: EndpointId,
}

fn lan_peer() -> Result<Option<LanPeer>> {
	parse_lan_peer(["SD_LAN_BIND", "SD_LAN_REMOTE", "SD_LAN_ID"].map(|key| std::env::var(key).ok()))
}

fn parse_lan_peer(values: [Option<String>; 3]) -> Result<Option<LanPeer>> {
	let invalid = || {
		NetworkingError::ConnectionFailed("SD_LAN_BIND, SD_LAN_REMOTE and SD_LAN_ID must name two different private IPv4 hosts, nonzero ports and a valid endpoint ID".into())
	};
	if values.iter().all(Option::is_none) {
		return Ok(None);
	}
	let [local, remote, id] = values;
	let peer = LanPeer {
		local: local.ok_or_else(invalid)?.parse().map_err(|_| invalid())?,
		remote: remote.ok_or_else(invalid)?.parse().map_err(|_| invalid())?,
		id: id.ok_or_else(invalid)?.parse().map_err(|_| invalid())?,
	};
	if peer.local.ip() == peer.remote.ip()
		|| [peer.local, peer.remote]
			.iter()
			.any(|addr| !addr.ip().is_private() || addr.port() == 0)
	{
		return Err(invalid());
	}
	Ok(Some(peer))
}

/// Central networking event types
#[derive(Debug, Clone)]
pub enum NetworkEvent {
	// Discovery events
	PeerDiscovered {
		node_id: EndpointId,
		node_addr: EndpointAddr,
	},
	PeerDisconnected {
		node_id: EndpointId,
	},

	// Pairing events
	PairingRequest {
		session_id: Uuid,
		device_info: DeviceInfo,
		node_id: EndpointId,
	},
	PairingSessionDiscovered {
		session_id: Uuid,
		node_id: EndpointId,
		node_addr: EndpointAddr,
		device_info: DeviceInfo,
	},
	PairingCompleted {
		device_id: Uuid,
		device_info: DeviceInfo,
	},
	PairingFailed {
		session_id: Uuid,
		reason: String,
	},

	// Connection events
	ConnectionEstablished {
		device_id: Uuid,
		node_id: EndpointId,
	},
	ConnectionLost {
		device_id: Uuid,
		node_id: EndpointId,
	},
	MessageReceived {
		from: Uuid,
		protocol: String,
		data: Vec<u8>,
	},
}

/// Main networking service using Iroh
pub struct NetworkingService {
	/// Iroh endpoint for all networking
	endpoint: Option<Endpoint>,

	/// Our network identity
	identity: NetworkIdentity,

	/// Our Iroh node ID
	node_id: EndpointId,

	/// Discovery service for finding peers
	discovery: Option<Box<dyn Discovery>>,

	/// Shutdown sender for stopping the event loop
	shutdown_sender: Arc<RwLock<Option<mpsc::UnboundedSender<()>>>>,

	/// Command sender for sending commands to the event loop
	command_sender: Option<mpsc::UnboundedSender<event_loop::EventLoopCommand>>,

	/// Registry for protocol handlers
	protocol_registry: Arc<RwLock<ProtocolRegistry>>,

	/// Registry for device state and connections
	device_registry: Arc<RwLock<DeviceRegistry>>,

	/// Event sender for broadcasting network events (broadcast channel allows multiple subscribers)
	event_sender: broadcast::Sender<NetworkEvent>,

	/// Active connections tracker (keyed by EndpointId and ALPN)
	/// Each ALPN protocol requires its own connection since ALPN is negotiated at connection establishment
	active_connections: Arc<RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>>,

	/// Nodes that already have connection watchers spawned (to prevent duplicates)
	watched_nodes: Arc<RwLock<std::collections::HashSet<EndpointId>>>,

	/// Devices with a reconnection loop in flight, so the periodic sweep and
	/// connection-lost handling never run two dial loops for one device
	reconnecting: Arc<RwLock<std::collections::HashSet<Uuid>>>,

	/// Long-running tasks (periodic reconnection) aborted on shutdown so they
	/// release their endpoint clones
	background_tasks: Arc<RwLock<Vec<tokio::task::JoinHandle<()>>>>,

	/// Sync multiplexer for routing sync messages to correct library
	sync_multiplexer: Arc<SyncMultiplexer>,

	/// Logger for networking operations
	logger: Arc<dyn NetworkLogger>,
}

impl NetworkingService {
	/// Create a new networking service
	pub async fn new(
		device_manager: Arc<DeviceManager>,
		key_manager: Arc<crate::crypto::key_manager::KeyManager>,
		data_dir: impl AsRef<std::path::Path>,
		logger: Arc<dyn NetworkLogger>,
	) -> Result<Self> {
		// Generate network identity from master key
		let device_key = device_manager
			.master_key()
			.await
			.map_err(|e| NetworkingError::Protocol(format!("Failed to get device key: {}", e)))?;
		let identity = NetworkIdentity::from_device_key(&device_key).await?;

		// Convert identity to Iroh format
		let secret_key = identity.to_iroh_secret_key()?;
		let node_id = secret_key.public();

		// Create event broadcast channel (capacity of 1000 events)
		// Using broadcast allows multiple subscribers (NetworkEventBridge + PeerSync instances)
		let (event_sender, _) = broadcast::channel(1000);

		// Create registries
		let protocol_registry = Arc::new(RwLock::new(ProtocolRegistry::new()));
		let device_registry = Arc::new(RwLock::new(DeviceRegistry::new(
			device_manager,
			key_manager,
			logger.clone(),
		)));

		// Create sync multiplexer for multi-library sync routing
		let sync_multiplexer = Arc::new(SyncMultiplexer::new(device_registry.clone()));

		Ok(Self {
			endpoint: None,
			identity,
			node_id,
			discovery: None,
			shutdown_sender: Arc::new(RwLock::new(None)),
			command_sender: None,
			protocol_registry,
			device_registry,
			event_sender,
			active_connections: Arc::new(RwLock::new(std::collections::HashMap::new())),
			watched_nodes: Arc::new(RwLock::new(std::collections::HashSet::new())),
			reconnecting: Arc::new(RwLock::new(std::collections::HashSet::new())),
			background_tasks: Arc::new(RwLock::new(Vec::new())),
			sync_multiplexer,
			logger,
		})
	}

	/// Set the event bus for emitting resource change events
	///
	/// This enables the device registry to emit ResourceChanged events
	/// when paired devices change state (paired/connected/disconnected).
	pub async fn set_event_bus(&self, event_bus: std::sync::Arc<crate::infra::event::EventBus>) {
		let mut registry = self.device_registry.write().await;
		registry.set_event_bus(event_bus);
	}

	/// Set the library manager for querying complete device data
	///
	/// This enables the device registry to emit complete device data with hardware_model
	/// by querying the library database instead of just using network DeviceInfo.
	pub async fn set_library_manager(
		&self,
		library_manager: std::sync::Weak<crate::library::LibraryManager>,
	) {
		let mut registry = self.device_registry.write().await;
		registry.set_library_manager(library_manager);
	}

	/// Start the networking service
	pub async fn start(&mut self) -> Result<()> {
		// Check if already started
		if self.endpoint.is_some() {
			self.logger
				.info("Networking service already started, skipping")
				.await;
			return Ok(());
		}

		// Create Iroh endpoint with discovery and relay configuration
		let secret_key = self.identity.to_iroh_secret_key()?;

		self.logger
			.info(&format!(
				"Creating endpoint with mDNS + pkarr discovery for node {}",
				self.node_id
			))
			.await;

		// Create endpoint with combined discovery:
		// - mDNS for local network discovery
		// - PkarrPublisher to publish our address to dns.iroh.link (enables remote discovery)
		// - DnsDiscovery to resolve other nodes from dns.iroh.link
		//
		// mDNS is best-effort: on hosts where another service (e.g. avahi-daemon
		// on most Linux boxes / TrueNAS) already owns UDP :5353, Iroh's own mDNS
		// service can't bind and endpoint creation fails wholesale. Fall back to
		// pkarr + DNS-only discovery in that case — remote pairing via node ID
		// continues to work, we just lose local-network auto-discovery.
		let lan = lan_peer()?;
		let relay_mode = if lan.is_some() {
			RelayMode::Disabled
		} else {
			match configured_relay_url() {
				Some(url) => {
					self.logger
						.info(&format!("Using relay {url} from {RELAY_URL_ENV}"))
						.await;
					RelayMode::Custom(iroh::RelayMap::from(url))
				}
				None => RelayMode::Default,
			}
		};
		let build_endpoint = |with_mdns: bool| {
			let relay_mode = relay_mode.clone();
			let mut builder = Endpoint::builder()
				.secret_key(secret_key.clone())
				.alpns(vec![
					PAIRING_ALPN.to_vec(),
					FILE_TRANSFER_ALPN.to_vec(),
					MESSAGING_ALPN.to_vec(),
					SYNC_ALPN.to_vec(),
					JOB_ACTIVITY_ALPN.to_vec(),
					BYTERANGE_ALPN.to_vec(),
					REMOTE_OPS_ALPN.to_vec(),
				])
				.relay_mode(relay_mode);
			if let Some(peer) = lan {
				let peers = iroh::discovery::static_provider::StaticProvider::new();
				peers
					.add_endpoint_info(EndpointAddr::new(peer.id).with_ip_addr(peer.remote.into()));
				builder = builder
					.clear_discovery()
					.discovery(peers)
					.bind_addr_v4(peer.local)
					.bind_addr_v6(std::net::SocketAddrV6::new(
						std::net::Ipv6Addr::LOCALHOST,
						0,
						0,
						0,
					));
			} else {
				builder = builder
					.discovery(PkarrPublisher::n0_dns())
					.discovery(DnsDiscovery::n0_dns())
					.bind_addr_v4(std::net::SocketAddrV4::new(
						std::net::Ipv4Addr::UNSPECIFIED,
						0,
					))
					.bind_addr_v6(std::net::SocketAddrV6::new(
						std::net::Ipv6Addr::UNSPECIFIED,
						0,
						0,
						0,
					));
				if with_mdns {
					builder = builder.discovery(MdnsDiscovery::builder());
				}
			}
			builder.bind()
		};

		let mdns_disabled = lan.is_some() || std::env::var_os(DISABLE_MDNS_ENV).is_some();
		if mdns_disabled {
			self.logger
				.info(&format!("mDNS discovery disabled by {DISABLE_MDNS_ENV}"))
				.await;
		}
		let endpoint = match build_endpoint(!mdns_disabled).await {
			Ok(ep) => {
				self.logger
					.info(if lan.is_some() {
						"Direct LAN endpoint: static peer only, relay and public discovery disabled"
					} else if mdns_disabled {
						"Endpoint bound successfully with pkarr + DNS discovery"
					} else {
						"Endpoint bound successfully with mDNS + pkarr discovery enabled"
					})
					.await;
				ep
			}
			Err(e) => {
				let err_str = e.to_string().to_lowercase();
				if err_str.contains("mdns") {
					self.logger
						.warn(&format!(
							"mDNS discovery unavailable ({}); retrying with pkarr + DNS only. \
							 Local-network auto-discovery is disabled on this host, but remote \
							 pairing via node ID will still work.",
							e
						))
						.await;
					let ep = build_endpoint(false).await.map_err(|e| {
						NetworkingError::Transport(format!("Failed to create endpoint: {}", e))
					})?;
					self.logger
						.info("Endpoint bound successfully without mDNS (pkarr + DNS only)")
						.await;
					ep
				} else {
					return Err(NetworkingError::Transport(format!(
						"Failed to create endpoint: {}",
						e
					)));
				}
			}
		};

		if let Some(peer) = lan {
			if !endpoint
				.bound_sockets()
				.contains(&std::net::SocketAddr::V4(peer.local))
			{
				return Err(NetworkingError::ConnectionFailed(
					"LAN port unavailable".into(),
				));
			}
		}
		// Store endpoint reference for other methods
		self.endpoint = Some(endpoint.clone());

		// Create and start event loop
		let event_loop = NetworkingEventLoop::new(
			endpoint,
			self.protocol_registry.clone(),
			self.device_registry.clone(),
			self.event_sender.clone(),
			self.identity.clone(),
			self.active_connections.clone(),
			self.reconnecting.clone(),
			self.logger.clone(),
		);

		// Store shutdown and command senders before starting
		let shutdown_sender = event_loop.shutdown_sender();
		let command_sender = event_loop.command_sender();

		// Start the event processing in background
		event_loop.start().await?;

		// Store senders for later use
		*self.shutdown_sender.write().await = Some(shutdown_sender);
		self.command_sender = Some(command_sender);

		// Load and attempt to reconnect to paired devices
		self.load_and_reconnect_devices().await?;

		// Start periodic reconnection attempts
		self.start_periodic_reconnection().await;

		Ok(())
	}

	/// Load paired devices from persistence and attempt reconnection
	async fn load_and_reconnect_devices(&mut self) -> Result<()> {
		let mut device_registry = self.device_registry.write().await;

		// Load paired devices from persistence
		let loaded_device_ids = device_registry.load_paired_devices().await?;
		self.logger
			.debug(&format!(
				"Loaded {} paired devices from persistence",
				loaded_device_ids.len()
			))
			.await;

		// Get devices that should auto-reconnect
		let auto_reconnect_devices = device_registry.get_auto_reconnect_devices().await?;
		self.logger
			.debug(&format!(
				"Found {} devices for auto-reconnection",
				auto_reconnect_devices.len()
			))
			.await;

		drop(device_registry); // Release the lock for async operations

		// Give discovery service time to start up before attempting reconnections
		tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

		// Start background reconnection attempts
		self.start_background_reconnection(auto_reconnect_devices)
			.await;

		Ok(())
	}

	/// Start background reconnection attempts for paired devices
	async fn start_background_reconnection(
		&self,
		auto_reconnect_devices: Vec<(Uuid, crate::service::network::device::PersistedPairedDevice)>,
	) {
		for (device_id, persisted_device) in auto_reconnect_devices {
			let command_sender = self.command_sender.clone();
			let endpoint = self.endpoint.clone();
			let device_registry = self.device_registry.clone();
			let reconnecting = self.reconnecting.clone();
			let logger = self.logger.clone();

			tokio::spawn(async move {
				Self::attempt_device_reconnection(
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

	/// Run one bounded dial loop for a paired device.
	///
	/// The lower EndpointId dials first and the other side waits a grace
	/// period, which avoids both sides racing into duplicate connections while
	/// still guaranteeing that one side dials even when the initiator's retry
	/// state was lost (see `reconnect`). Each dial is bounded by a timeout so a
	/// hung discovery never stalls the schedule, and the loop stops as soon as
	/// the registry shows the device connected, whichever side made it so.
	pub(crate) async fn attempt_device_reconnection(
		device_id: Uuid,
		persisted_device: crate::service::network::device::PersistedPairedDevice,
		command_sender: Option<tokio::sync::mpsc::UnboundedSender<EventLoopCommand>>,
		endpoint: Option<Endpoint>,
		device_registry: Arc<RwLock<DeviceRegistry>>,
		reconnecting: Arc<RwLock<std::collections::HashSet<Uuid>>>,
		logger: Arc<dyn NetworkLogger>,
	) {
		let (endpoint, sender) = match (endpoint, command_sender) {
			(Some(endpoint), Some(sender)) => (endpoint, sender),
			_ => {
				logger.warn("No endpoint available for reconnection").await;
				return;
			}
		};

		let remote_node_id = match persisted_device
			.device_info
			.network_fingerprint
			.node_id
			.parse::<EndpointId>()
		{
			Ok(id) => id,
			Err(e) => {
				logger
					.warn(&format!("Failed to parse remote node ID: {}", e))
					.await;
				return;
			}
		};

		if !reconnecting.write().await.insert(device_id) {
			logger
				.debug(&format!(
					"Reconnection to {} already in progress, not starting another",
					persisted_device.device_info.device_name
				))
				.await;
			return;
		}

		let mut schedule = ReconnectSchedule::new(dial_role(&endpoint.id(), &remote_node_id));
		logger
			.info(&format!(
				"Reconnecting to {} as {:?} (EndpointId rule: {} vs {}), first dial in {:?}",
				persisted_device.device_info.device_name,
				schedule.role(),
				endpoint.id(),
				remote_node_id,
				schedule.initial_delay()
			))
			.await;
		tokio::time::sleep(schedule.initial_delay()).await;

		loop {
			let already_connected = matches!(
				device_registry.read().await.get_device_state(device_id),
				Some(crate::service::network::device::DeviceState::Connected { .. })
			);
			if already_connected || endpoint.is_closed() {
				logger
					.debug(&format!(
						"Stopping reconnection loop for device {} (connected or endpoint closed)",
						device_id
					))
					.await;
				break;
			}

			let node_addr = EndpointAddr::new(remote_node_id);
			let dial = tokio::time::timeout(
				reconnect::CONNECT_TIMEOUT,
				endpoint.connect(node_addr, MESSAGING_ALPN),
			)
			.await;

			match dial {
				Ok(Ok(conn)) => {
					logger
						.info(&format!("Successfully connected to device {}", device_id))
						.await;
					let _ = sender.send(EventLoopCommand::TrackOutboundConnection {
						node_id: remote_node_id,
						conn,
					});
					let _ = sender.send(EventLoopCommand::ConnectionEstablished {
						device_id,
						node_id: remote_node_id,
					});
					break;
				}
				Ok(Err(e)) => {
					logger
						.info(&format!(
							"Connection attempt {} failed for device {}: {}",
							schedule.attempts() + 1,
							device_id,
							e
						))
						.await;
				}
				Err(_) => {
					logger
						.info(&format!(
							"Connection attempt {} timed out for device {}",
							schedule.attempts() + 1,
							device_id
						))
						.await;
				}
			}

			match schedule.next_delay() {
				Some(delay) => tokio::time::sleep(delay).await,
				None => {
					logger
						.warn(&format!(
							"Giving up on device {} after {} attempts; the periodic sweep will retry",
							device_id,
							schedule.attempts()
						))
						.await;
					break;
				}
			}
		}

		reconnecting.write().await.remove(&device_id);
	}

	/// Start periodic reconnection attempts for disconnected devices
	///
	/// This is the safety net behind the event-driven loop: a device whose
	/// dial loop exhausted, or whose peer vanished without a clean close, gets
	/// a fresh schedule on every tick while it stays unconnected.
	async fn start_periodic_reconnection(&self) {
		let device_registry = self.device_registry.clone();
		let command_sender = self.command_sender.clone();
		let endpoint = self.endpoint.clone();
		let reconnecting = self.reconnecting.clone();
		let logger = self.logger.clone();

		let task = tokio::spawn(async move {
			let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(30));

			loop {
				interval.tick().await;

				let auto_reconnect_devices = {
					let registry = device_registry.read().await;
					match registry.get_auto_reconnect_devices().await {
						Ok(devices) => devices,
						Err(_) => continue,
					}
				};

				for (device_id, persisted_device) in auto_reconnect_devices {
					// Every paired device loads as Paired and only becomes
					// Disconnected after a session drops, so a peer that was
					// unreachable when this device started is still Paired and
					// needs dialing just the same.
					let is_unconnected = {
						let registry = device_registry.read().await;
						match registry.get_device_state(device_id) {
							Some(state) => matches!(
								state,
								crate::service::network::device::DeviceState::Paired { .. }
									| crate::service::network::device::DeviceState::Disconnected { .. }
							),
							None => true,
						}
					};
					if !is_unconnected || reconnecting.read().await.contains(&device_id) {
						continue;
					}

					logger
						.info(&format!(
							"Attempting periodic reconnection to device: {}",
							device_id
						))
						.await;
					let cmd_sender = command_sender.clone();
					let ep = endpoint.clone();
					let registry = device_registry.clone();
					let in_flight = reconnecting.clone();
					let logger_clone = logger.clone();
					tokio::spawn(async move {
						Self::attempt_device_reconnection(
							device_id,
							persisted_device,
							cmd_sender,
							ep,
							registry,
							in_flight,
							logger_clone,
						)
						.await;
					});
				}
			}
		});
		self.background_tasks.write().await.push(task);
	}

	/// Start periodic health checks for connected devices
	async fn start_health_check_task(&self) {
		let device_registry = self.device_registry.clone();
		let command_sender = self.command_sender.clone();
		let endpoint = self.endpoint.clone();
		let logger = self.logger.clone();
		let active_connections = self.active_connections.clone();

		tokio::spawn(async move {
			let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
			let mut failed_pings: std::collections::HashMap<uuid::Uuid, u32> =
				std::collections::HashMap::new();

			loop {
				interval.tick().await;

				// Get all connected devices
				let connected_devices: Vec<(uuid::Uuid, iroh::EndpointId)> = {
					let registry = device_registry.read().await;
					registry
						.get_all_devices()
						.into_iter()
						.filter_map(|(device_id, state)| {
							if let crate::service::network::device::DeviceState::Connected {
								info,
								..
							} = state
							{
								if let Ok(node_id) =
									info.network_fingerprint.node_id.parse::<iroh::EndpointId>()
								{
									Some((device_id, node_id))
								} else {
									None
								}
							} else {
								None
							}
						})
						.collect()
				};

				if !connected_devices.is_empty() {
					logger
						.debug(&format!(
							"Health check: pinging {} connected devices",
							connected_devices.len()
						))
						.await;
				}

				for (device_id, node_id) in connected_devices {
					// Check if connection still exists
					let has_connection = {
						let connections = active_connections.read().await;
						connections.keys().any(|(nid, _alpn)| *nid == node_id)
					};

					if !has_connection {
						// Connection was lost but device is still marked as connected
						logger
							.warn(&format!(
								"Device {} marked as connected but no active connection found",
								device_id
							))
							.await;

						if let Some(sender) = &command_sender {
							let _ = sender.send(crate::service::network::core::event_loop::EventLoopCommand::ConnectionLost {
								device_id,
								node_id,
								reason: "Connection not found in active connections".to_string(),
							});
						}
						failed_pings.remove(&device_id);
						continue;
					}

					// Send ping message using existing connection
					let ping_msg = crate::service::network::protocol::messaging::Message::Ping {
						timestamp: chrono::Utc::now(),
						payload: None,
					};

					if let Ok(ping_data) = serde_json::to_vec(&ping_msg) {
						// Use existing connection from active_connections
						let connections = active_connections.read().await;
						let conn_opt = connections
							.iter()
							.find(|((nid, _alpn), _conn)| *nid == node_id)
							.map(|(_key, conn)| conn.clone());
						let ping_result = if let Some(conn) = conn_opt {
							tokio::time::timeout(tokio::time::Duration::from_secs(10), async {
								match conn.open_bi().await {
									Ok((mut send, mut recv)) => {
										use tokio::io::{AsyncReadExt, AsyncWriteExt};

										// Send ping with length prefix
										let len = ping_data.len() as u32;
										if send.write_all(&len.to_be_bytes()).await.is_err() {
											return false;
										}
										if send.write_all(&ping_data).await.is_err() {
											return false;
										}
										if send.flush().await.is_err() {
											return false;
										}

										// Wait for pong response
										let mut len_buf = [0u8; 4];
										if recv.read_exact(&mut len_buf).await.is_err() {
											return false;
										}
										let resp_len = u32::from_be_bytes(len_buf) as usize;

										let mut resp_buf = vec![0u8; resp_len];
										if recv.read_exact(&mut resp_buf).await.is_err() {
											return false;
										}

										// Verify it's a pong
										if let Ok(msg) = serde_json::from_slice::<
											crate::service::network::protocol::messaging::Message,
										>(&resp_buf)
										{
											matches!(msg, crate::service::network::protocol::messaging::Message::Pong { .. })
										} else {
											false
										}
									}
									Err(_) => false,
								}
							})
							.await
						} else {
							// No active connection found
							logger
								.warn(&format!(
									"No active connection for health check to device {}",
									device_id
								))
								.await;
							Ok(false)
						};
						drop(connections);

						match ping_result {
							Ok(true) => {
								// Ping successful, reset failure count
								failed_pings.remove(&device_id);
								logger
									.debug(&format!(
										"Health check: device {} responded to ping",
										device_id
									))
									.await;
							}
							Ok(false) | Err(_) => {
								// Ping failed or timed out
								let fail_count = failed_pings.entry(device_id).or_insert(0);
								*fail_count += 1;

								logger
									.warn(&format!(
										"Health check: device {} failed ping (attempt {}/3)",
										device_id, fail_count
									))
									.await;

								if *fail_count >= 3 {
									// Device has failed 3 consecutive pings, mark as disconnected
									logger
										.error(&format!(
												"Health check: device {} failed 3 consecutive pings, marking as disconnected",
												device_id
											))
										.await;

									if let Some(sender) = &command_sender {
										let _ = sender.send(crate::service::network::core::event_loop::EventLoopCommand::ConnectionLost {
												device_id,
												node_id,
												reason: "Failed health check (3 consecutive ping timeouts)".to_string(),
											});
									}
									failed_pings.remove(&device_id);
								}
							}
						}
					}
				}
			}
		});
	}

	/// Stop the networking service
	pub async fn shutdown(&self) -> Result<()> {
		// Send goodbye messages to all connected devices
		self.logger
			.info("Sending disconnect notifications to connected devices")
			.await;

		let connected_devices: Vec<(uuid::Uuid, iroh::EndpointId)> = {
			let registry = self.device_registry.read().await;
			registry
				.get_all_devices()
				.into_iter()
				.filter_map(|(device_id, state)| {
					if let crate::service::network::device::DeviceState::Connected {
						info, ..
					} = state
					{
						if let Ok(node_id) =
							info.network_fingerprint.node_id.parse::<iroh::EndpointId>()
						{
							Some((device_id, node_id))
						} else {
							None
						}
					} else {
						None
					}
				})
				.collect()
		};

		// Send goodbye message to each connected device
		let device_count = connected_devices.len();
		for (device_id, node_id) in connected_devices {
			let goodbye_msg = crate::service::network::protocol::messaging::Message::Goodbye {
				reason: "Daemon shutting down".to_string(),
				timestamp: chrono::Utc::now(),
			};

			if let Ok(goodbye_data) = serde_json::to_vec(&goodbye_msg) {
				if let Some(command_sender) = &self.command_sender {
					// Best effort - don't block if it fails
					let _ = command_sender.send(EventLoopCommand::SendMessageToNode {
						node_id,
						protocol: "messaging".to_string(),
						data: goodbye_data,
					});
				}
			}

			self.logger
				.debug(&format!(
					"Sent disconnect notification to device {}",
					device_id
				))
				.await;
		}

		// Give messages time to be sent
		if device_count > 0 {
			tokio::time::sleep(std::time::Duration::from_millis(500)).await;
		}

		if let Some(shutdown_sender) = self.shutdown_sender.write().await.take() {
			let _ = shutdown_sender.send(());
			// Wait a bit for graceful shutdown
			tokio::time::sleep(std::time::Duration::from_millis(100)).await;
		}

		for task in self.background_tasks.write().await.drain(..) {
			task.abort();
		}

		// Closing the endpoint sends CONNECTION_CLOSE to every peer so they
		// see the drop at once instead of at QUIC idle timeout, and stops the
		// old socket answering for our node id once a new endpoint takes over
		// (an in-process restart with the same identity).
		if let Some(endpoint) = &self.endpoint {
			endpoint.close().await;
			self.active_connections.write().await.clear();
			self.logger.info("Endpoint closed").await;
		}
		Ok(())
	}

	/// Subscribe to network events
	///
	/// Returns a new receiver that will receive all network events.
	/// Can be called multiple times to create multiple subscribers.
	pub fn subscribe_events(&self) -> broadcast::Receiver<NetworkEvent> {
		self.event_sender.subscribe()
	}

	/// Get our network identity
	pub fn identity(&self) -> &NetworkIdentity {
		&self.identity
	}

	/// Get our node ID
	pub fn node_id(&self) -> EndpointId {
		self.node_id
	}

	/// Get connected devices
	pub async fn get_connected_devices(&self) -> Vec<DeviceInfo> {
		self.device_registry.read().await.get_connected_devices()
	}

	/// Get raw connected nodes directly from endpoint
	pub async fn get_raw_connected_nodes(&self) -> Vec<EndpointId> {
		let connections = self.active_connections.read().await;
		// Extract unique EndpointIds from (EndpointId, ALPN) keys
		let mut node_ids: Vec<EndpointId> = connections
			.keys()
			.map(|(node_id, _alpn)| *node_id)
			.collect();
		node_ids.sort();
		node_ids.dedup();
		node_ids
	}

	/// Send a message to a device
	pub async fn send_message(&self, device_id: Uuid, protocol: &str, data: Vec<u8>) -> Result<()> {
		if let Some(command_sender) = &self.command_sender {
			let command = event_loop::EventLoopCommand::SendMessage {
				device_id,
				protocol: protocol.to_string(),
				data,
			};

			command_sender.send(command).map_err(|_| {
				NetworkingError::ConnectionFailed("Event loop not running".to_string())
			})?;

			Ok(())
		} else {
			Err(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))
		}
	}

	/// Send a library request to a device and wait for response
	///
	/// Uses shared connection cache via MessagingProtocolHandler (Iroh best practice)
	pub async fn send_library_request(
		&self,
		device_id: Uuid,
		request: crate::service::network::protocol::library_messages::LibraryMessage,
	) -> Result<crate::service::network::protocol::library_messages::LibraryMessage> {
		// Get node_id from device registry
		let registry = self.device_registry.read().await;
		let node_id = registry
			.get_node_by_device(device_id)
			.ok_or_else(|| NetworkingError::DeviceNotFound(device_id))?;
		drop(registry);

		// Get messaging handler from protocol registry
		let protocol_registry = self.protocol_registry.read().await;
		let handler = protocol_registry.get_handler("messaging").ok_or_else(|| {
			NetworkingError::Protocol("Messaging handler not registered".to_string())
		})?;

		// Downcast to MessagingProtocolHandler to access send_library_message method
		let messaging_handler = handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::MessagingProtocolHandler>()
			.ok_or_else(|| {
				NetworkingError::Protocol("Invalid messaging handler type".to_string())
			})?;

		drop(protocol_registry);

		// Delegate to handler (uses shared connection cache + timeout)
		messaging_handler
			.send_library_message(node_id, request)
			.await
	}

	/// Get protocol registry for registering new protocols
	pub fn protocol_registry(&self) -> Arc<RwLock<ProtocolRegistry>> {
		self.protocol_registry.clone()
	}

	/// Get device registry for device management
	pub fn device_registry(&self) -> Arc<RwLock<DeviceRegistry>> {
		self.device_registry.clone()
	}

	/// Resolve the pinned endpoint to the device registered by the pairing handshake.
	pub async fn lan_target(&self) -> Option<crate::ops::network::status::output::LanTarget> {
		let peer = lan_peer().ok()??;
		let registry = self.device_registry.read().await;
		let device_id = registry.get_device_by_node(peer.id);
		let info = registry
			.get_paired_devices()
			.into_iter()
			.find(|info| Some(info.device_id) == device_id);
		Some(crate::ops::network::status::output::LanTarget {
			device_id,
			device_slug: info.as_ref().map(|v| v.device_slug.clone()),
			device_name: info.map(|v| v.device_name),
			address: peer.remote.to_string(),
		})
	}

	/// Actual transport for the configured LAN peer, if LAN mode is enabled.
	pub fn lan_route(&self) -> Option<String> {
		let peer = lan_peer().ok()??;
		let ep = self.endpoint.as_ref()?;
		Some(
			ep.conn_type(peer.id)
				.map(|mut w| w.get().to_string())
				.unwrap_or_else(|| "none".into()),
		)
	}

	/// Get the Iroh endpoint for network communication.
	pub fn endpoint(&self) -> Option<&Endpoint> {
		self.endpoint.as_ref()
	}

	/// Get the active connections cache shared with the event loop
	pub fn active_connections(
		&self,
	) -> Arc<RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>> {
		self.active_connections.clone()
	}

	/// Get the sync multiplexer for registering library sync handlers
	pub fn sync_multiplexer(&self) -> &Arc<SyncMultiplexer> {
		&self.sync_multiplexer
	}

	/// Publish a discovery record for pairing session
	// Note: Discovery for pairing is now handled via mDNS user_data field
	// - Initiator: Sets user_data to session_id via endpoint.set_user_data_for_discovery()
	// - Joiner: Filters endpoint.discovery_stream() for matching session_id in user_data
	// This leverages Iroh's native mDNS capabilities without needing custom key-value storage

	/// Get currently connected nodes for direct pairing attempts
	pub async fn get_connected_nodes(&self) -> Vec<EndpointId> {
		// Get connected nodes from device registry
		let registry = self.device_registry.read().await;
		registry.get_connected_nodes()
	}

	/// Get the local device ID
	pub fn device_id(&self) -> Uuid {
		self.identity.device_id()
	}

	/// Get the command sender for the event loop
	pub fn command_sender(&self) -> Option<&mpsc::UnboundedSender<event_loop::EventLoopCommand>> {
		self.command_sender.as_ref()
	}

	/// Send message to a specific node (bypassing device lookup)
	pub async fn send_message_to_node(
		&self,
		node_id: EndpointId,
		protocol: &str,
		data: Vec<u8>,
	) -> Result<()> {
		if let Some(command_sender) = &self.command_sender {
			let command = event_loop::EventLoopCommand::SendMessageToNode {
				node_id,
				protocol: protocol.to_string(),
				data,
			};

			command_sender.send(command).map_err(|_| {
				NetworkingError::ConnectionFailed("Event loop not running".to_string())
			})?;

			Ok(())
		} else {
			Err(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))
		}
	}

	/// Strip IP addresses from an EndpointAddr to force relay-only connection
	/// Note: In v0.95+, EndpointAddr is immutable. This creates a minimal EndpointAddr
	/// with just the ID - Iroh will use discovery to find relay URLs if needed.
	fn strip_ip_addresses(endpoint_addr: EndpointAddr) -> EndpointAddr {
		// Create a minimal EndpointAddr with just the ID
		// Iroh's discovery system will handle finding relay URLs
		EndpointAddr::new(endpoint_addr.id)
	}

	/// Spawn a background task to watch for connection closure
	///
	/// This provides instant reactivity when connections drop by waiting on
	/// Iroh's Connection::closed() future, instead of relying on the 10-second
	/// polling interval in update_connection_states().
	async fn spawn_connection_watcher(&self, conn: Connection, node_id: EndpointId) {
		spawn_connection_watcher_task(
			conn,
			node_id,
			self.watched_nodes.clone(),
			self.device_registry.clone(),
			self.active_connections.clone(),
			self.logger.clone(),
		)
		.await;
	}

	/// Connect to a node at a specific address
	///
	/// # Parameters
	/// * `node_addr` - The node address to connect to
	/// * `force_relay` - If true, strip direct addresses and only use relay
	pub async fn connect_to_node(
		&self,
		endpoint_addr: EndpointAddr,
		force_relay: bool,
	) -> Result<()> {
		let endpoint_addr = if force_relay {
			Self::strip_ip_addresses(endpoint_addr)
		} else {
			endpoint_addr
		};
		if let Some(endpoint) = &self.endpoint {
			// Use pairing ALPN for initial connection during pairing
			let conn = endpoint
				.connect(endpoint_addr.clone(), PAIRING_ALPN)
				.await
				.map_err(|e| {
					NetworkingError::ConnectionFailed(format!("Failed to connect: {}", e))
				})?;

			// Track the outbound connection (with PAIRING_ALPN)
			let remote_id = endpoint_addr.id;
			{
				let mut connections = self.active_connections.write().await;
				connections.insert((remote_id, PAIRING_ALPN.to_vec()), conn.clone());
				self.logger
					.info(&format!(
						"Tracked outbound pairing connection to {}",
						remote_id
					))
					.await;
			}

			// Spawn a task to watch for connection closure for instant reactivity
			self.spawn_connection_watcher(conn, remote_id).await;

			Ok(())
		} else {
			Err(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))
		}
	}

	/// Get our node address for advertising
	pub fn get_node_addr(&self) -> Result<Option<EndpointAddr>> {
		if let Some(endpoint) = &self.endpoint {
			Ok(Some(endpoint.addr()))
		} else {
			Err(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))
		}
	}

	/// Get the configured relay URL
	pub async fn get_relay_url(&self) -> Option<String> {
		if let Some(endpoint) = &self.endpoint {
			// In v0.95+, get relay URL from the endpoint address
			endpoint
				.addr()
				.relay_urls()
				.next()
				.map(|url| url.to_string())
		} else {
			None
		}
	}

	/// Try to discover the initiator via mDNS (fast for local networks)
	async fn try_mdns_discovery(&self, session_id: Uuid, force_relay: bool) -> Result<()> {
		use futures::StreamExt;

		let endpoint = self
			.endpoint
			.as_ref()
			.ok_or(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))?;

		// Create mDNS discovery service to subscribe to events
		// Note: In v0.95+, we need to get discovery services individually and subscribe
		let endpoint_id = endpoint.id();
		let mdns_discovery = MdnsDiscovery::builder().build(endpoint_id).map_err(|e| {
			NetworkingError::ConnectionFailed(format!("Failed to create mDNS discovery: {}", e))
		})?;
		let mut discovery_stream = mdns_discovery.subscribe().await;
		let session_id_str = session_id.to_string();
		let timeout = tokio::time::Duration::from_secs(5); // Shorter timeout for mDNS
		let start = tokio::time::Instant::now();

		self.logger
			.debug(&format!(
				"[mDNS] Looking for pairing session: {}",
				session_id_str
			))
			.await;

		while start.elapsed() < timeout {
			tokio::select! {
				Some(event) = discovery_stream.next() => {
					match event {
						iroh::discovery::mdns::DiscoveryEvent::Discovered { endpoint_info, .. } => {
							// Check if this node is broadcasting our session_id
							if let Some(user_data) = endpoint_info.data.user_data() {
								if user_data.as_ref() == session_id_str {
									let endpoint_id = endpoint_info.endpoint_id;
									self.logger
										.info(&format!(
											"[mDNS] Found pairing initiator: {} with {} IP addresses",
											endpoint_id.fmt_short(),
											endpoint_info.data.ip_addrs().count()
										))
										.await;

									// Build EndpointAddr from discovery info
									let node_addr = endpoint_info.into_endpoint_addr();

									// Try to connect to the initiator
									if let Err(e) = self.connect_to_node(node_addr.clone(), force_relay).await {
										self.logger
											.warn(&format!("[mDNS] Failed to connect to initiator: {}", e))
											.await;
									} else {
										self.logger.info("[mDNS] Successfully connected to initiator!").await;
										return Ok(());
									}
								}
							}
						}
						iroh::discovery::mdns::DiscoveryEvent::Expired { .. } => {
							// Node expired, continue searching
						}
					}
				}
				_ = tokio::time::sleep(tokio::time::Duration::from_millis(100)) => {
					// Continue polling
				}
			}
		}

		// mDNS timeout
		Err(NetworkingError::ConnectionFailed(
			"mDNS discovery timeout - initiator not found on local network".to_string(),
		))
	}

	/// Try to discover the initiator via pkarr/DNS (works across networks)
	/// Pkarr discovery automatically resolves node_id to relay_url and direct addresses
	async fn try_relay_discovery(
		&self,
		pairing_code: &crate::service::network::protocol::pairing::PairingCode,
	) -> Result<()> {
		// Get the EndpointId from the pairing code
		let node_id = pairing_code.node_id().ok_or_else(|| {
			NetworkingError::ConnectionFailed(
				"Pairing code missing EndpointId - cannot use pkarr discovery for remote pairing"
					.to_string(),
			)
		})?;

		let endpoint = self
			.endpoint
			.as_ref()
			.ok_or(NetworkingError::ConnectionFailed(
				"Networking not started".to_string(),
			))?;

		self.logger
			.info(&format!(
				"[Pkarr] Attempting to discover and connect to initiator {} via pkarr/DNS",
				node_id.fmt_short()
			))
			.await;

		// Just provide the node_id - pkarr discovery will automatically:
		// 1. Query dns.iroh.link/pkarr for the node's published address info
		// 2. Get the relay_url and any direct addresses
		// 3. Try to connect via the best available path
		//
		// A configured relay is shared by every device set up with it, so the
		// initiator is dialed through it without waiting on pkarr.
		let node_addr = match configured_relay_url() {
			Some(url) => EndpointAddr::new(node_id).with_relay_url(url),
			None => EndpointAddr::new(node_id),
		};

		self.logger
			.debug("[Pkarr] Querying dns.iroh.link for node address...")
			.await;

		// Try to connect - pkarr discovery runs in the background
		// 30 seconds to account for:
		// - DNS/pkarr lookup time (can be slow on first query)
		// - DHT propagation delays
		// - Relay connection establishment
		let timeout = tokio::time::Duration::from_secs(30);
		match tokio::time::timeout(timeout, endpoint.connect(node_addr, PAIRING_ALPN)).await {
			Ok(Ok(conn)) => {
				self.logger
					.info("[Pkarr] Successfully connected to initiator via relay!")
					.await;

				// Track the connection for the pairing protocol
				{
					let mut connections = self.active_connections.write().await;
					connections.insert((node_id, PAIRING_ALPN.to_vec()), conn.clone());
				}

				// Spawn a task to watch for connection closure for instant reactivity
				self.spawn_connection_watcher(conn, node_id).await;

				Ok(())
			}
			Ok(Err(e)) => {
				self.logger
					.error(&format!(
						"[Pkarr] Connection failed: {}. This may indicate the initiator hasn't published to dns.iroh.link yet, or network issues.",
						e
					))
					.await;
				Err(NetworkingError::ConnectionFailed(format!(
					"Failed to connect via pkarr discovery: {}",
					e
				)))
			}
			Err(_timeout) => {
				self.logger
					.error("[Pkarr] Connection timeout after 30 seconds. Possible causes:")
					.await;
				self.logger
					.error("  - Initiator hasn't finished publishing to dns.iroh.link (needs ~5 seconds)")
					.await;
				self.logger
					.error("  - Network blocking access to dns.iroh.link or relay servers")
					.await;
				self.logger
					.error("  - Initiator is offline or unreachable")
					.await;
				Err(NetworkingError::ConnectionFailed(
					"Pkarr discovery connection timeout - see logs for details".to_string(),
				))
			}
		}
	}

	/// Start pairing as an initiator (generates pairing code)
	///
	/// # Parameters
	/// * `force_relay` - If true, only use relay connections (no direct addresses). Useful for testing.
	pub async fn start_pairing_as_initiator(&self, force_relay: bool) -> Result<(String, u32)> {
		// Get pairing handler from protocol registry
		let registry = self.protocol_registry();
		let pairing_handler =
			registry
				.read()
				.await
				.get_handler("pairing")
				.ok_or(NetworkingError::Protocol(
					"Pairing protocol not registered".to_string(),
				))?;

		// Cast to pairing handler to access pairing-specific methods
		let pairing_handler = pairing_handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::PairingProtocolHandler>()
			.ok_or(NetworkingError::Protocol(
				"Invalid pairing handler type".to_string(),
			))?;

		// Get our node ID for inclusion in QR code (enables pkarr lookup for remote pairing)
		let initiator_node_id = self.node_id();

		// Generate pairing code with node_id for remote discovery via pkarr
		// Note: relay_url is no longer included - joiner discovers it via pkarr/DNS
		let pairing_code = crate::service::network::protocol::pairing::PairingCode::generate()?
			.with_node_id(initiator_node_id);

		let session_id = pairing_code.session_id();

		// Start pairing session with the derived session_id
		pairing_handler
			.start_pairing_session_with_id(session_id, pairing_code.clone())
			.await?;

		// Register in device registry
		let initiator_device_id = self.device_id();
		let node_addr = self
			.get_node_addr()?
			.unwrap_or(EndpointAddr::new(initiator_node_id));
		let device_registry = self.device_registry();
		{
			let mut registry = device_registry.write().await;
			registry.start_pairing(
				initiator_device_id,
				initiator_node_id,
				session_id,
				node_addr,
			)?;
		}

		if lan_peer()?.is_some() {
			return Ok((pairing_code.to_string(), 300));
		}
		// Publish pairing session via mDNS using user_data field
		// The joiner will filter discovered nodes by this session_id
		let endpoint = self.endpoint.as_ref().ok_or(NetworkingError::Protocol(
			"Networking not started".to_string(),
		))?;

		let user_data = iroh::endpoint_info::UserData::try_from(session_id.to_string())
			.map_err(|e| NetworkingError::Protocol(format!("Failed to create user data: {}", e)))?;

		endpoint.set_user_data_for_discovery(Some(user_data));

		self.logger
			.info(&format!(
				"Broadcasting pairing session {} via mDNS",
				session_id
			))
			.await;

		// Wait for mDNS re-advertisement to propagate
		tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

		// Ensure relay connection is established before pkarr publishing
		// In v0.95+, we wait for the endpoint to be online (has relay + direct addresses)
		self.logger
			.info("Waiting for endpoint to come online...")
			.await;
		endpoint.online().await;
		let relay_url = endpoint
			.addr()
			.relay_urls()
			.next()
			.map(|u| u.to_string())
			.unwrap_or_else(|| "unknown".to_string());
		self.logger
			.info(&format!("Endpoint online, relay: {}", relay_url))
			.await;

		// Give pkarr sufficient time to publish our node address to dns.iroh.link
		// Pkarr publishing to DHT can take 3-10 seconds to propagate
		self.logger
			.info("Waiting for pkarr to publish node address to dns.iroh.link...")
			.await;
		tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;

		self.logger
			.info(&format!(
				"Pairing session {} ready for cross-network discovery via pkarr",
				session_id
			))
			.await;

		let expires_in = 300; // 5 minutes

		Ok((pairing_code.to_string(), expires_in))
	}

	/// Start pairing as a joiner (connects using pairing code string)
	///
	/// # Parameters
	/// * `code` - The BIP39 pairing code
	/// * `force_relay` - If true, only use relay connections (no direct/mDNS). Useful for testing.
	pub async fn start_pairing_as_joiner(&self, code: &str, force_relay: bool) -> Result<()> {
		// Parse BIP39 pairing code
		let pairing_code =
			crate::service::network::protocol::pairing::PairingCode::from_string(code)?;
		self.start_pairing_as_joiner_with_code(pairing_code, force_relay)
			.await
	}

	/// Start pairing as a joiner (connects using parsed pairing code)
	///
	/// # Parameters
	/// * `pairing_code` - The parsed pairing code
	/// * `force_relay` - If true, only use relay connections (no direct/mDNS). Useful for testing.
	pub async fn start_pairing_as_joiner_with_code(
		&self,
		pairing_code: crate::service::network::protocol::pairing::PairingCode,
		force_relay: bool,
	) -> Result<()> {
		let session_id = pairing_code.session_id();

		// Get pairing handler
		let registry = self.protocol_registry();
		let pairing_handler =
			registry
				.read()
				.await
				.get_handler("pairing")
				.ok_or(NetworkingError::Protocol(
					"Pairing protocol not registered".to_string(),
				))?;
		let pairing_handler = pairing_handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::PairingProtocolHandler>()
			.ok_or(NetworkingError::Protocol(
				"Invalid pairing handler type".to_string(),
			))?;

		// Clone pairing code for relay discovery to avoid borrow issues
		let pairing_code_clone = pairing_code.clone();

		// Join pairing session
		pairing_handler
			.join_pairing_session(session_id, pairing_code_clone.clone())
			.await?;

		// Implement dual-path discovery: try mDNS first (fast for local), then relay (for remote)
		// If force_relay is true, skip mDNS and only use relay
		// If pairing code has no node_id (text-based), only use mDNS (local network only)
		let has_node_id = pairing_code_clone.node_id().is_some();

		if force_relay {
			self.logger
				.info("Force relay mode: skipping mDNS, using relay only")
				.await;
		} else if !has_node_id {
			self.logger
				.info("Text-based pairing code detected - using mDNS only (local network)")
				.await;
		} else {
			self.logger
				.info("Starting dual-path discovery: mDNS (local) + Relay (remote)")
				.await;
		}

		let lan = lan_peer()?;
		let discovery_result = if let Some(peer) = lan {
			if force_relay || pairing_code_clone.node_id().is_some_and(|id| id != peer.id) {
				return Err(NetworkingError::ConnectionFailed(
					"Pairing target does not match the LAN profile".into(),
				));
			}
			let addr = EndpointAddr::new(peer.id).with_ip_addr(peer.remote.into());
			tokio::time::timeout(
				std::time::Duration::from_secs(15),
				self.connect_to_node(addr, false),
			)
			.await
			.map_err(|_| {
				NetworkingError::ConnectionFailed("Direct LAN connection timed out".into())
			})?
		} else if force_relay {
			// Force relay: only try relay discovery
			match self.try_relay_discovery(&pairing_code_clone).await {
				Ok(()) => {
					self.logger
						.info("Connected via relay (force relay mode)")
						.await;
					Ok(())
				}
				Err(e) => {
					self.logger
						.error(&format!("Relay discovery failed: {}", e))
						.await;
					Err(e)
				}
			}
		} else if !has_node_id {
			// Text-based pairing code: only use mDNS (local network only)
			match self.try_mdns_discovery(session_id, force_relay).await {
				Ok(()) => {
					self.logger.info("Connected via mDNS (local network)").await;
					Ok(())
				}
				Err(e) => {
					self.logger
						.warn(&format!("mDNS discovery failed: {}", e))
						.await;
					self.logger
						.info("Text-based pairing codes only work on local networks. Use QR code for cross-network pairing.")
						.await;
					Err(e)
				}
			}
		} else {
			// Normal mode with node_id: race mDNS and relay, but only fail if
			// BOTH fail. `tokio::select!` resolves on the first completed branch
			// including errors, which means a host that can't bind mDNS (e.g.
			// where avahi owns :5353) would have its instant mDNS failure abort
			// pairing before relay discovery gets a chance. `select_ok` picks
			// the first Ok and only returns an error when every branch errors.
			use futures::future::{select_ok, FutureExt};

			let logger_mdns = self.logger.clone();
			let logger_relay = self.logger.clone();
			let mdns_fut = self
				.try_mdns_discovery(session_id, force_relay)
				.inspect(move |r| {
					let logger = logger_mdns.clone();
					if let Err(e) = r {
						let msg = format!("mDNS discovery failed: {}", e);
						tokio::spawn(async move { logger.warn(&msg).await });
					}
				})
				.boxed();
			let relay_fut = self
				.try_relay_discovery(&pairing_code_clone)
				.inspect(move |r| {
					let logger = logger_relay.clone();
					if let Err(e) = r {
						let msg = format!("Relay discovery failed: {}", e);
						tokio::spawn(async move { logger.warn(&msg).await });
					}
				})
				.boxed();

			match select_ok([mdns_fut, relay_fut]).await {
				Ok(((), _)) => {
					self.logger.info("Connected (dual-path discovery)").await;
					Ok(())
				}
				Err(e) => Err(e),
			}
		};

		// Handle the discovery result
		match discovery_result {
			Ok(()) => {
				self.logger
					.info("Successfully discovered and connected to initiator!")
					.await;
			}
			Err(e) => {
				self.logger
					.error(&format!("Both mDNS and relay discovery failed: {}", e))
					.await;
				self.logger
					.info("Ensure both devices are on the same network or try again")
					.await;
				return Err(e);
			}
		}

		// Wait a moment for connections to be properly tracked
		tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

		// Send pairing request to any connected nodes
		let connected_nodes = self.get_raw_connected_nodes().await;
		self.logger
			.debug(&format!(
				"Found {} raw connected nodes",
				connected_nodes.len()
			))
			.await;

		// If no nodes are connected yet, try to discover all peers on the network
		// and attempt to connect to each one - the initiator will respond to our pairing request
		if connected_nodes.is_empty() {
			self.logger
				.info("No connected nodes found, attempting to discover all peers on local network...")
				.await;

			// Get all discovered peers through the endpoint's discovery service
			if let Some(endpoint) = &self.endpoint {
				// LocalSwarmDiscovery should have discovered peers by now
				// We need to try connecting to all discovered nodes since we don't know which one is the initiator

				// Get our own node address to broadcast it
				let our_node_addr = endpoint.addr();

				self.logger
					.info(&format!(
						"Our node address for pairing: {:?}",
						our_node_addr
					))
					.await;

				// Since we can't directly query discovered nodes from LocalSwarmDiscovery,
				// we'll implement a broadcast approach where we try to connect to any node
				// that might be listening with the pairing ALPN

				// For now, let's wait a bit longer for discovery and connection attempts
				self.logger
					.info("Waiting additional time for local network discovery...")
					.await;
				tokio::time::sleep(tokio::time::Duration::from_secs(3)).await;

				// Check again for connected nodes
				let connected_nodes = self.get_raw_connected_nodes().await;
				if connected_nodes.is_empty() {
					self.logger
						.warn("Still no connected nodes after extended discovery period")
						.await;
					self.logger
						.info("Ensure both devices are on the same local network and the initiator is running")
						.await;

					return Err(NetworkingError::Protocol(
						"Failed to discover initiator on local network. Ensure both devices are on the same network.".to_string()
					));
				}
			}
		}

		let mut connected_nodes = self.get_raw_connected_nodes().await;
		if let Some(peer) = lan {
			connected_nodes.retain(|id| *id == peer.id);
		}

		if !connected_nodes.is_empty() {
			self.logger
				.info(&format!(
					"Found {} connected nodes, sending pairing requests...",
					connected_nodes.len()
				))
				.await;
			for node_id in connected_nodes {
				// Get local device info
				let local_device_info = {
					let device_registry = self.device_registry();
					let registry = device_registry.read().await;
					registry.get_local_device_info().unwrap_or_else(|_| {
						crate::service::network::device::DeviceInfo {
							device_id: self.device_id(),
							device_name: "Joiner Device".to_string(),
							device_slug: crate::device::get_current_device_slug(),
							device_type: crate::service::network::device::DeviceType::Desktop,
							os_version: std::env::consts::OS.to_string(),
							app_version: env!("CARGO_PKG_VERSION").to_string(),
							network_fingerprint: self.identity().network_fingerprint(),
							last_seen: chrono::Utc::now(),
						}
					})
				};

				let pairing_request =
					crate::service::network::protocol::pairing::messages::PairingMessage::PairingRequest {
						session_id,
						device_info: local_device_info,
						public_key: self.identity().public_key_bytes(),
					};

				// Send via Iroh stream using the pairing handler and wait for response
				if let Some(endpoint) = &self.endpoint {
					let registry = self.protocol_registry();
					let guard = registry.read().await;
					if let Some(handler) = guard.get_handler("pairing") {
						if let Some(pairing_handler) =
							handler.as_any().downcast_ref::<PairingProtocolHandler>()
						{
							self.logger
								.info(&format!("Sending pairing request to node {}", node_id))
								.await;
							match pairing_handler
								.send_pairing_message_to_node(endpoint, node_id, &pairing_request)
								.await
							{
								Ok(Some(response)) => {
									self.logger.info("Received response from Initiator!").await;
									// Process the response via the trait's handle_response method
									if let Ok(msg_bytes) = serde_json::to_vec(&response) {
										let device_id = self.device_id(); // Joiner's own device ID
										let _ = handler
											.handle_response(device_id, node_id, msg_bytes)
											.await;
									}
									// Stop sending more requests since we got a response
									break;
								}
								Ok(None) => {
									self.logger
										.warn("No response received from Initiator")
										.await;
								}
								Err(e) => {
									self.logger
										.error(&format!("Failed to send pairing request: {}", e))
										.await;
								}
							}
						}
					}
				}
			}
		}

		// Ensure pairing requests are sent with polling
		self.ensure_pairing_requests_sent(session_id).await?;

		Ok(())
	}

	/// Get the PairingCode object for the current session (for generating QR codes)
	/// This is useful for getting the full pairing code with relay info
	pub async fn get_pairing_code_for_current_session(
		&self,
	) -> Result<Option<crate::service::network::protocol::pairing::PairingCode>> {
		// Get pairing handler from protocol registry
		let registry = self.protocol_registry();
		let pairing_handler =
			registry
				.read()
				.await
				.get_handler("pairing")
				.ok_or(NetworkingError::Protocol(
					"Pairing protocol not registered".to_string(),
				))?;

		// Cast to pairing handler
		let pairing_handler = pairing_handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::PairingProtocolHandler>()
			.ok_or(NetworkingError::Protocol(
				"Invalid pairing handler type".to_string(),
			))?;

		// Get the current pairing code
		Ok(pairing_handler.get_current_pairing_code().await)
	}

	/// Get current pairing status
	pub async fn get_pairing_status(&self) -> Result<Vec<crate::service::network::PairingSession>> {
		// Get pairing handler from protocol registry
		let registry = self.protocol_registry();
		let pairing_handler =
			registry
				.read()
				.await
				.get_handler("pairing")
				.ok_or(NetworkingError::Protocol(
					"Pairing protocol not registered".to_string(),
				))?;

		// Downcast to concrete pairing handler type to access sessions
		if let Some(pairing_handler) = pairing_handler
			.as_any()
			.downcast_ref::<crate::service::network::protocol::PairingProtocolHandler>(
		) {
			let sessions = pairing_handler.get_active_sessions().await;
			Ok(sessions)
		} else {
			Err(NetworkingError::Protocol(
				"Failed to downcast pairing handler".to_string(),
			))
		}
	}

	/// Enhanced pairing request sending with robust active polling
	async fn ensure_pairing_requests_sent(&self, session_id: uuid::Uuid) -> Result<()> {
		const MAX_WAIT_TIME: u64 = 15000; // 15 seconds
		const POLL_INTERVAL: u64 = 500; // Check every 500ms
		let start_time = std::time::Instant::now();

		loop {
			// First, check if the session has already advanced
			let registry = self.protocol_registry();
			let registry_guard = registry.read().await;
			if let Some(pairing_handler) = registry_guard.get_handler("pairing") {
				if let Some(handler) = pairing_handler
					.as_any()
					.downcast_ref::<crate::service::network::protocol::PairingProtocolHandler>(
				) {
					let sessions = handler.get_active_sessions().await;
					if let Some(session) = sessions.iter().find(|s| s.id == session_id) {
						if !matches!(
							session.state,
							crate::service::network::protocol::pairing::PairingState::Scanning
						) {
							return Ok(());
						}
					}
				}
			}
			drop(registry_guard);

			// Check for connected nodes and send the request
			let connected_nodes = self.get_raw_connected_nodes().await;
			if !connected_nodes.is_empty() {
				for node_id in &connected_nodes {
					let local_device_info = {
						let device_registry = self.device_registry();
						let registry = device_registry.read().await;
						registry.get_local_device_info().unwrap_or_else(|_| {
							crate::service::network::device::DeviceInfo {
								device_id: self.device_id(),
								device_name: "Joiner's Test Device".to_string(),
								device_slug: crate::device::get_current_device_slug(),
								device_type: crate::service::network::device::DeviceType::Desktop,
								os_version: std::env::consts::OS.to_string(),
								app_version: env!("CARGO_PKG_VERSION").to_string(),
								network_fingerprint: self.identity().network_fingerprint(),
								last_seen: chrono::Utc::now(),
							}
						})
					};

					let pairing_request =
						crate::service::network::protocol::pairing::messages::PairingMessage::PairingRequest {
							session_id,
							device_info: local_device_info,
							public_key: self.identity().public_key_bytes(),
						};

					// Send via Iroh stream using the pairing handler and wait for response
					if let Some(endpoint) = &self.endpoint {
						let registry = self.protocol_registry();
						let guard = registry.read().await;
						if let Some(handler) = guard.get_handler("pairing") {
							if let Some(pairing_handler) =
								handler.as_any().downcast_ref::<PairingProtocolHandler>()
							{
								match pairing_handler
									.send_pairing_message_to_node(
										endpoint,
										*node_id,
										&pairing_request,
									)
									.await
								{
									Ok(Some(response)) => {
										self.logger
											.info("Received challenge response from Initiator!")
											.await;
										// Process the response via the trait's handle_response method
										if let Ok(msg_bytes) = serde_json::to_vec(&response) {
											let device_id = self.device_id(); // Joiner's own device ID
											let _ = handler
												.handle_response(device_id, *node_id, msg_bytes)
												.await;
										}
										// Return early since we got a response
										return Ok(());
									}
									Ok(None) => {
										self.logger
											.warn("No response received in ensure_pairing_requests_sent")
											.await;
									}
									Err(e) => {
										self.logger
											.error(&format!("Failed to send pairing request in ensure_pairing_requests_sent: {}", e))
											.await;
									}
								}
							}
						}
					}
				}
			}

			// Check for timeout
			if start_time.elapsed().as_millis() > MAX_WAIT_TIME as u128 {
				return Err(NetworkingError::Protocol(
					"Pairing timeout: Did not receive challenge from Initiator.".to_string(),
				));
			}

			tokio::time::sleep(tokio::time::Duration::from_millis(POLL_INTERVAL)).await;
		}
	}
}

/// Shared helper function to spawn a background task that watches for connection closure
///
/// This provides instant reactivity when connections drop by waiting on
/// Iroh's Connection::closed() future, instead of relying on the 10-second
/// polling interval in update_connection_states().
async fn spawn_connection_watcher_task(
	conn: Connection,
	node_id: EndpointId,
	watched_nodes: Arc<RwLock<std::collections::HashSet<EndpointId>>>,
	device_registry: Arc<RwLock<DeviceRegistry>>,
	active_connections: Arc<RwLock<std::collections::HashMap<(EndpointId, Vec<u8>), Connection>>>,
	logger: Arc<dyn NetworkLogger>,
) {
	// Check if we already have a watcher for this node
	{
		let mut watched = watched_nodes.write().await;
		if watched.contains(&node_id) {
			// Already watching this node, skip to prevent duplicates
			return;
		}
		watched.insert(node_id);
	}

	tokio::spawn(async move {
		// Wait for the connection to close
		let close_reason = conn.closed().await;

		// Get the ALPN for this specific connection
		let alpn_bytes = conn.alpn().to_vec();

		logger
			.info(&format!(
				"Connection to {} (ALPN: {:?}) closed instantly: {:?}",
				node_id,
				String::from_utf8_lossy(&alpn_bytes),
				close_reason
			))
			.await;

		// Always remove from watched nodes when watcher completes.
		// This allows future connection closures to spawn new watchers.
		{
			let mut watched = watched_nodes.write().await;
			watched.remove(&node_id);
		}

		// Remove only this specific connection; a newer one under the same
		// key stays.
		event_loop::remove_closed_connection(&active_connections, node_id, &conn).await;
		let has_other_connections = {
			let connections = active_connections.read().await;
			connections.keys().any(|(nid, _)| *nid == node_id)
		};

		// Only mark device as offline if ALL connections are gone
		if !has_other_connections {
			// Find the device ID for this node and update state
			let mut registry = device_registry.write().await;
			if let Some(device_id) = registry.get_device_by_node_id(node_id) {
				// Use update_device_from_connection with is_connected=false (all connections closed)
				if let Err(e) = registry
					.update_device_from_connection(
						device_id, node_id, false, // is_connected
						None,  // latency
					)
					.await
				{
					logger
						.warn(&format!(
							"Failed to update device {} after all connections closed: {}",
							device_id, e
						))
						.await;
				} else {
					logger
						.info(&format!(
							"Device {} marked as offline after all connections closed",
							device_id
						))
						.await;
				}
			}
		} else {
			logger
				.info(&format!(
					"Connection to {} (ALPN: {:?}) closed, but other connections remain active",
					node_id,
					String::from_utf8_lossy(&alpn_bytes)
				))
				.await;
		}
	});
}

// Ensure NetworkingService is Send + Sync for proper async usage
unsafe impl Send for NetworkingService {}
unsafe impl Sync for NetworkingService {}

#[cfg(test)]
mod lan_profile_tests {
	use super::*;

	fn profile() -> [Option<String>; 3] {
		[
			Some("10.42.0.10:47963".into()),
			Some("10.42.0.11:47963".into()),
			Some(iroh::SecretKey::from_bytes(&[7u8; 32]).public().to_string()),
		]
	}

	#[test]
	fn absent_profile_preserves_default_networking() {
		assert!(parse_lan_peer([None, None, None]).unwrap().is_none());
	}

	#[test]
	fn complete_profile_keeps_the_peer_identity() {
		let values = profile();
		let expected = values[2].clone().unwrap();
		let peer = parse_lan_peer(values).unwrap().unwrap();
		assert_eq!(peer.id.to_string(), expected);
		assert_eq!(peer.remote.to_string(), "10.42.0.11:47963");
	}

	#[test]
	fn partial_profile_is_an_error_instead_of_enabling_relays() {
		for i in 0..3 {
			let mut values = profile();
			values[i] = None;
			assert!(parse_lan_peer(values).is_err());
		}
	}

	#[test]
	fn unusable_or_non_lan_addresses_are_rejected() {
		for address in [
			"0.0.0.0:47963",
			"127.0.0.1:47963",
			"8.8.8.8:47963",
			"10.42.0.11:0",
			"[::1]:47963",
			"bad",
		] {
			let mut values = profile();
			values[1] = Some(address.into());
			assert!(parse_lan_peer(values).is_err(), "{address}");
		}
		let mut values = profile();
		values[1] = values[0].clone();
		assert!(parse_lan_peer(values).is_err());
		let mut values = profile();
		values[2] = Some("invalid".into());
		assert!(parse_lan_peer(values).is_err());
	}
}
