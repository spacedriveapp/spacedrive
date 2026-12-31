//! Connections of an unpaired device close. Two endpoints on loopback, with no
//! discovery and no relay. The time limit only turns a hang into a failure.

use super::*;
use crate::service::network::utils::framing::testing::registry;
use crate::service::network::utils::SilentLogger;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};

async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
	tokio::time::timeout(std::time::Duration::from_secs(30), future)
		.await
		.unwrap_or_else(|_| panic!("{what} did not happen"))
}

async fn endpoint(identity: &NetworkIdentity) -> Endpoint {
	Endpoint::empty_builder(RelayMode::Disabled)
		.secret_key(identity.to_iroh_secret_key().unwrap())
		.alpns(vec![MESSAGING_ALPN.to_vec(), PAIRING_ALPN.to_vec()])
		.bind_addr_v4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
		.bind_addr_v6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
		.bind()
		.await
		.unwrap()
}

fn address(endpoint: &Endpoint) -> EndpointAddr {
	let sockets = endpoint.bound_sockets();
	let socket = sockets.into_iter().find(|s| s.is_ipv4()).unwrap();
	EndpointAddr::new(endpoint.id()).with_ip_addr(socket)
}

/// A running event loop with its own registry.
struct Local {
	endpoint: Endpoint,
	registry: Arc<RwLock<DeviceRegistry>>,
	commands: mpsc::UnboundedSender<EventLoopCommand>,
	events: broadcast::Receiver<NetworkEvent>,
	_dir: tempfile::TempDir,
}

impl Local {
	async fn new() -> Self {
		let (registry, dir) = registry();
		let identity = NetworkIdentity::new().await.unwrap();
		let endpoint = endpoint(&identity).await;
		let (event_sender, events) = broadcast::channel(64);
		let event_loop = NetworkingEventLoop::new(
			endpoint.clone(),
			Arc::new(RwLock::new(ProtocolRegistry::new())),
			registry.clone(),
			event_sender,
			identity,
			Default::default(),
			Default::default(),
			Arc::new(SilentLogger),
		);
		let commands = event_loop.command_sender();
		event_loop.start().await.unwrap();
		Self {
			endpoint,
			registry,
			commands,
			events,
			_dir: dir,
		}
	}

	async fn pair(&self, device_id: Uuid, peer: &NetworkIdentity) {
		let info = DeviceInfo {
			device_id,
			device_name: "peer".to_string(),
			device_slug: "peer".to_string(),
			device_type: Default::default(),
			os_version: "test".to_string(),
			app_version: "test".to_string(),
			network_fingerprint: peer.network_fingerprint(),
			last_seen: chrono::Utc::now(),
		};
		let keys = crate::service::network::device::SessionKeys::from_shared_secret(vec![9; 32]);
		self.registry
			.write()
			.await
			.complete_pairing(device_id, info, keys, None, Default::default(), None, None)
			.await
			.unwrap();
	}

	async fn revoke(&self, device_id: Uuid) {
		let mut registry = self.registry.write().await;
		registry.revoke_device(device_id).await.unwrap();
	}

	/// The device in the next connection event.
	async fn connected(&mut self) -> Uuid {
		soon("a connection", async {
			loop {
				if let NetworkEvent::ConnectionEstablished { device_id, .. } =
					self.events.recv().await.unwrap()
				{
					return device_id;
				}
			}
		})
		.await
	}
}

#[tokio::test]
async fn revoking_closes_every_connection_of_the_device() {
	let mut local = Local::new().await;
	let [peer, other] = [
		NetworkIdentity::new().await.unwrap(),
		NetworkIdentity::new().await.unwrap(),
	];
	let [device_id, other_id] = [Uuid::new_v4(), Uuid::new_v4()];
	local.pair(device_id, &peer).await;
	local.pair(other_id, &other).await;
	let peer = (endpoint(&peer).await, peer);
	let other = (endpoint(&other).await, other);
	let at = address(&local.endpoint);

	// The second one hides the first in the list of tracked connections.
	let mut connections = Vec::new();
	for _ in 0..2 {
		connections.push(peer.0.connect(at.clone(), MESSAGING_ALPN).await.unwrap());
		assert_eq!(local.connected().await, device_id);
	}
	let kept = other.0.connect(at.clone(), MESSAGING_ALPN).await.unwrap();
	assert_eq!(local.connected().await, other_id);

	local.revoke(device_id).await;
	for connection in &connections {
		soon("closing", connection.closed()).await;
	}
	assert!(kept.close_reason().is_none());

	// It can still reach this device to pair, and connects as before then.
	let pairing = peer.0.connect(at.clone(), PAIRING_ALPN).await.unwrap();
	local.pair(device_id, &peer.1).await;
	let again = peer.0.connect(at, MESSAGING_ALPN).await.unwrap();
	assert_eq!(local.connected().await, device_id);
	assert!(again.close_reason().is_none());
	assert!(pairing.close_reason().is_none());
}

#[tokio::test]
async fn a_dial_that_outlasts_the_pairing_is_closed() {
	let mut local = Local::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let remote = endpoint(&peer).await;
	let [device_id, other_id] = [Uuid::new_v4(), Uuid::new_v4()];
	local.pair(device_id, &peer).await;
	let (near, far) = tokio::join!(
		local.endpoint.connect(address(&remote), MESSAGING_ALPN),
		async { remote.accept().await.unwrap().await.unwrap() }
	);
	local.revoke(device_id).await;

	let node_id = peer.node_id();
	let conn = near.unwrap();
	for command in [
		EventLoopCommand::TrackOutboundConnection { node_id, conn },
		EventLoopCommand::ConnectionEstablished { device_id, node_id },
	] {
		local.commands.send(command).unwrap();
	}
	soon("closing", far.closed()).await;

	// The late report is dropped: the next event is another device's.
	let other = NetworkIdentity::new().await.unwrap();
	local.pair(other_id, &other).await;
	let report = EventLoopCommand::ConnectionEstablished {
		device_id: other_id,
		node_id: other.node_id(),
	};
	local.commands.send(report).unwrap();
	assert_eq!(local.connected().await, other_id);
	let registry = local.registry.read().await;
	assert_eq!(registry.get_device_by_node(node_id), None);
}
