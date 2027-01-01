//! Connections of an unpaired device close. Two endpoints on loopback, with no
//! discovery and no relay. The time limit only turns a hang into a failure.

mod sends;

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
		.alpns(
			[
				MESSAGING_ALPN,
				PAIRING_ALPN,
				REMOTE_OPS_ALPN,
				BYTERANGE_ALPN,
			]
			.map(<[u8]>::to_vec)
			.to_vec(),
		)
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

fn peer_info(device_id: Uuid, peer: &NetworkIdentity) -> DeviceInfo {
	DeviceInfo {
		device_id,
		device_name: "peer".to_string(),
		device_slug: "peer".to_string(),
		device_type: Default::default(),
		os_version: "test".to_string(),
		app_version: "test".to_string(),
		network_fingerprint: peer.network_fingerprint(),
		last_seen: chrono::Utc::now(),
	}
}

async fn pair_in(registry: &RwLock<DeviceRegistry>, device_id: Uuid, peer: &NetworkIdentity) {
	let info = peer_info(device_id, peer);
	let keys = crate::service::network::device::SessionKeys::from_shared_secret(vec![9; 32]);
	registry
		.write()
		.await
		.complete_pairing(device_id, info, keys, None, Default::default(), None, None)
		.await
		.unwrap();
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
		pair_in(&self.registry, device_id, peer).await;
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

/// A service that is not started, on scratch data.
async fn service() -> (NetworkingService, tempfile::TempDir) {
	use crate::crypto::key_manager::KeyManager;
	let dir = tempfile::tempdir().unwrap();
	let path = dir.path().to_path_buf();
	let keys = KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key")));
	let keys = Arc::new(keys.unwrap());
	let devices = DeviceManager::init(&path, keys.clone(), Some("local".to_string()));
	let devices = Arc::new(devices.unwrap());
	let service = NetworkingService::new(devices, keys, &path, Arc::new(SilentLogger));
	(service.await.unwrap(), dir)
}

#[tokio::test]
async fn revoking_through_the_service_ends_the_vouching_session() {
	let (service, _dir) = service().await;
	let (commands, _receiver) = mpsc::unbounded_channel();
	let pairing = Arc::new(PairingProtocolHandler::new(
		service.identity().clone(),
		service.device_registry(),
		Arc::new(SilentLogger),
		commands,
		None,
		service.active_connections(),
	));
	let protocols = service.protocol_registry();
	protocols
		.write()
		.await
		.register_handler(pairing.clone())
		.unwrap();
	let peer = NetworkIdentity::new().await.unwrap();
	let device_id = Uuid::new_v4();
	pair_in(&service.device_registry(), device_id, &peer).await;
	let session_id = Uuid::new_v4();
	pairing
		.create_vouching_session(session_id, &peer_info(device_id, &peer))
		.await
		.unwrap();

	assert_eq!(service.revoke_device(device_id).await.unwrap(), [device_id]);
	assert!(pairing.get_vouching_session(session_id).await.is_none());
}

#[tokio::test]
async fn a_vouch_is_dropped_if_its_device_is_unpaired_before_it_is_written() {
	let local = Local::new().await;
	let [vouchee, other, target] = [
		NetworkIdentity::new().await.unwrap(),
		NetworkIdentity::new().await.unwrap(),
		NetworkIdentity::new().await.unwrap(),
	];
	let [device_id, other_id] = [Uuid::new_v4(), Uuid::new_v4()];
	local.pair(device_id, &vouchee).await;
	local.pair(other_id, &other).await;
	let leases = {
		let registry = local.registry.read().await;
		[device_id, other_id].map(|id| registry.lease_for_device(id).unwrap().1)
	};
	let remote = endpoint(&target).await;
	let accept = || async { remote.accept().await.unwrap().await.unwrap() };
	// The event loop dials by node ID, so make the address known.
	let known = tokio::join!(
		local.endpoint.connect(address(&remote), MESSAGING_ALPN),
		accept()
	);

	local.revoke(device_id).await;
	for vouchee in leases {
		let command = EventLoopCommand::SendVouch {
			node_id: target.node_id(),
			data: b"vouch".to_vec(),
			leases: vec![vouchee],
		};
		local.commands.send(command).unwrap();
	}
	let mut open = Vec::new();
	for expected in [&b""[..], &b"\0\0\0\x05vouch"[..]] {
		let conn = soon("a connection", accept()).await;
		let (_, mut recv) = soon("a stream", conn.accept_bi()).await.unwrap();
		let data = soon("the message", recv.read_to_end(64)).await.unwrap();
		assert_eq!(data, expected);
		open.push(conn);
	}
	drop(known);
}

/// Connect two new endpoints, once per protocol. Returns the near sides, and
/// what keeps them open.
async fn connections(
	peer: &NetworkIdentity,
) -> ([Connection; 2], (Endpoint, Endpoint, Vec<Connection>)) {
	let near = endpoint(&NetworkIdentity::new().await.unwrap()).await;
	let far = endpoint(peer).await;
	let (mut ours, mut theirs) = (Vec::new(), Vec::new());
	for alpn in [MESSAGING_ALPN, PAIRING_ALPN] {
		let (conn, accepted) = tokio::join!(near.connect(address(&far), alpn), async {
			far.accept().await.unwrap().await.unwrap()
		});
		ours.push(conn.unwrap());
		theirs.push(accepted);
	}
	(ours.try_into().unwrap(), (near, far, theirs))
}

#[tokio::test]
async fn a_late_report_keeps_the_connections_of_a_new_pairing() {
	for paired_again in [true, false] {
		let (registry, _dir) = registry();
		let peer = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		let reports = registry.read().await.subscribe_unpaired();
		pair_in(&registry, device_id, &peer).await;
		{
			let mut registry = registry.write().await;
			registry.revoke_device(device_id).await.unwrap();
		}
		if paired_again {
			pair_in(&registry, device_id, &peer).await;
		}

		// These open before the report of the revocation is handled.
		let ([messaging, pairing], _open) = connections(&peer).await;
		let tracked: event_loop::ActiveConnections = Default::default();
		for conn in [&messaging, &pairing] {
			let key = (peer.node_id(), conn.alpn().to_vec());
			tracked.write().await.insert(key, conn.clone());
		}
		let mut closer = Box::pin(close_tracked_when_unpaired(
			reports,
			registry.clone(),
			tracked.clone(),
		));
		// It handles the one report without waiting, then waits for the next.
		tokio::select! {
			biased;
			_ = &mut closer => panic!("the registry is still there"),
			_ = std::future::ready(()) => {}
		}
		assert_eq!(messaging.close_reason().is_none(), paired_again);
		assert!(pairing.close_reason().is_none());
		let expected = if paired_again { 2 } else { 1 };
		assert_eq!(tracked.read().await.len(), expected);
	}
}

#[tokio::test]
async fn revoking_through_the_service_closes_tracked_connections_before_it_returns() {
	let (service, _dir) = service().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let device_id = Uuid::new_v4();
	pair_in(&service.device_registry(), device_id, &peer).await;
	let (ours, _open) = connections(&peer).await;
	for conn in &ours {
		let key = (peer.node_id(), conn.alpn().to_vec());
		let mut tracked = service.active_connections.write().await;
		tracked.insert(key, conn.clone());
	}
	service.revoke_device(device_id).await.unwrap();
	assert!(ours.iter().all(|conn| conn.close_reason().is_some()));
	assert!(service.active_connections.read().await.is_empty());
}

/// A context on scratch data whose service can reach one paired device. No
/// core runs, so nothing looks at the mounted volumes.
struct Reaching {
	context: Arc<crate::context::CoreContext>,
	service: Arc<NetworkingService>,
	device_id: Uuid,
	remote: Endpoint,
	_known: (Connection, Connection),
	_dir: tempfile::TempDir,
}

impl Reaching {
	async fn new() -> Self {
		use crate::crypto::key_manager::KeyManager;
		use crate::infra::event::EventBus;
		use crate::volume::{VolumeDetectionConfig, VolumeManager};
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().to_path_buf();
		let keys = KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key")));
		let keys = Arc::new(keys.unwrap());
		let devices = DeviceManager::init(&path, keys.clone(), Some("local".to_string()));
		let devices = Arc::new(devices.unwrap());
		let logger = Arc::new(SilentLogger);
		let mut service = NetworkingService::new(devices.clone(), keys.clone(), &path, logger)
			.await
			.unwrap();
		let near = endpoint(service.identity()).await;
		service.endpoint = Some(near.clone());

		let peer = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		pair_in(&service.device_registry(), device_id, &peer).await;
		let remote = endpoint(&peer).await;
		// Requests dial by node ID, so make the address known.
		let known = tokio::join!(near.connect(address(&remote), MESSAGING_ALPN), async {
			remote.accept().await.unwrap().await.unwrap()
		});

		let events = Arc::new(EventBus::default());
		let config = VolumeDetectionConfig::default();
		let volumes = VolumeManager::new(devices.device_id().unwrap(), config, events.clone());
		let volumes = Arc::new(volumes);
		let context = crate::context::CoreContext::new(events, devices, None, volumes, keys, path);
		let (context, service) = (Arc::new(context), Arc::new(service));
		context.set_networking(service.clone()).await;
		Self {
			context,
			service,
			device_id,
			remote,
			_known: (known.0.unwrap(), known.1),
			_dir: dir,
		}
	}

	async fn accept(
		&self,
	) -> (
		Connection,
		iroh::endpoint::SendStream,
		iroh::endpoint::RecvStream,
	) {
		let conn = self.remote.accept().await.unwrap().await.unwrap();
		let (send, recv) = conn.accept_bi().await.unwrap();
		(conn, send, recv)
	}
}

#[tokio::test]
async fn a_large_outgoing_request_stops_when_the_pairing_ends() {
	// More than the other side takes in without reading.
	let large = "x".repeat(8 * 1024 * 1024);
	for route in ["remote op", "byte range"] {
		let near = Reaching::new().await;
		let (context, device_id) = (&near.context, near.device_id);
		let request = async {
			let error = if route == "remote op" {
				let payload = serde_json::Value::String(large.clone());
				let method = "query:core.status";
				crate::service::network::protocol::remote_ops::call(
					context, device_id, method, None, payload,
				)
				.await
				.unwrap_err()
			} else {
				let path = std::path::PathBuf::from(&large);
				crate::service::mounts::peer::read_range(context, device_id, path, 0, 1)
					.await
					.unwrap_err()
			};
			error.to_string()
		};
		let peer = async {
			let mut stream = near.accept().await;
			stream.2.read_exact(&mut [0; 1024]).await.unwrap();
			near.service.revoke_device(device_id).await.unwrap();
			// It stays connected and reads no further.
			stream
		};
		let (error, _stream) = soon(route, async { tokio::join!(request, peer) }).await;
		assert!(error.contains("no longer paired"), "{route}: {error}");
	}
}

#[tokio::test]
async fn a_sync_that_outlasts_the_pairing_leaves_nothing_behind() {
	use crate::service::mounts::peer::{drop_device_replicas, published_facts, sync_device};
	use crate::service::network::protocol::byterange::{
		read_frame, write_frame, ByteRangeRequest, ByteRangeResponse,
	};
	let near = Reaching::new().await;
	let (context, device_id) = (&near.context, near.device_id);
	let sync = sync_device(context, device_id, "peer".to_string());
	let owner = async {
		let mut open = Vec::new();
		loop {
			let (conn, mut send, mut recv) = near.accept().await;
			let response = match read_frame(&mut recv).await.unwrap() {
				ByteRangeRequest::ListSources => ByteRangeResponse::Sources(Vec::new()),
				// The last request of a sync without sources.
				ByteRangeRequest::DeviceFacts => {
					near.service.revoke_device(device_id).await.unwrap();
					return (open, conn, send);
				}
				_ => ByteRangeResponse::Error("not now".to_string()),
			};
			write_frame(&mut send, &response).await.unwrap();
			open.push((conn, send));
		}
	};
	let (synced, _open) = soon("the sync", async { tokio::join!(sync, owner) }).await;
	assert!(synced.is_err());
	drop_device_replicas(context, device_id).await;
	let replicas = context.data_dir.join("mounts-remote");
	let replicas = replicas.join(device_id.simple().to_string());
	assert!(!replicas.exists());
	assert!(!context.data_dir.join("mounts-revoked").exists());
	assert!(!published_facts().await.contains_key(&device_id));
}

#[tokio::test]
async fn dropping_replicas_waits_for_a_sync_that_is_finishing() {
	use crate::service::mounts::peer::{drop_device_replicas, testing::hold_sync};
	let near = Reaching::new().await;
	let (context, device_id) = (&near.context, near.device_id);
	let syncing = hold_sync(device_id).await;
	near.service.revoke_device(device_id).await.unwrap();
	let mut dropping = Box::pin(drop_device_replicas(context, device_id));
	for _ in 0..100 {
		assert!(futures::poll!(dropping.as_mut()).is_pending());
		tokio::task::yield_now().await;
	}
	// What the sync still writes is dropped after it.
	let replicas = context.data_dir.join("mounts-remote");
	let replicas = replicas.join(device_id.simple().to_string());
	std::fs::create_dir_all(&replicas).unwrap();
	drop(syncing);
	soon("dropping", dropping).await;
	assert!(!replicas.exists());
}

#[tokio::test]
async fn an_old_cleanup_keeps_what_a_newer_pairing_synced() {
	use crate::service::mounts::peer::{drop_device_replicas, sync_device};
	use crate::service::network::protocol::byterange::{
		read_frame, write_frame, ByteRangeRequest, ByteRangeResponse,
	};
	let near = Reaching::new().await;
	let (context, device_id) = (&near.context, near.device_id);
	let replicas = context.data_dir.join("mounts-remote");
	let replicas = replicas.join(device_id.simple().to_string());
	std::fs::create_dir_all(&replicas).unwrap();
	std::fs::write(replicas.join("old"), b"old").unwrap();

	near.service.revoke_device(device_id).await.unwrap();
	let peer = near.remote.secret_key().public();
	let mut info = peer_info(device_id, &NetworkIdentity::new().await.unwrap());
	info.network_fingerprint.node_id = peer.to_string();
	let keys = crate::service::network::device::SessionKeys::from_shared_secret(vec![8; 32]);
	near.service
		.device_registry()
		.write()
		.await
		.complete_pairing(device_id, info, keys, None, Default::default(), None, None)
		.await
		.unwrap();

	// The new pairing's sync runs before the cleanup of the old one.
	let owner = async {
		let mut open = Vec::new();
		loop {
			let (conn, mut send, mut recv) = near.accept().await;
			let response = match read_frame(&mut recv).await.unwrap() {
				ByteRangeRequest::ListSources => ByteRangeResponse::Sources(Vec::new()),
				_ => ByteRangeResponse::Error("not now".to_string()),
			};
			write_frame(&mut send, &response).await.unwrap();
			open.push((conn, send));
		}
	};
	soon("the sync", async {
		tokio::select! {
			synced = sync_device(context, device_id, "peer".to_string()) => synced.unwrap(),
			_ = owner => unreachable!(),
		}
	})
	.await;
	assert!(!replicas.join("old").exists());
	let synced: Vec<_> = std::fs::read_dir(&replicas).unwrap().collect();
	assert!(!synced.is_empty());

	assert_eq!(drop_device_replicas(context, device_id).await, 0);
	assert!(replicas.exists());
}

#[tokio::test]
async fn unpairing_again_removes_replicas_that_were_left_behind() {
	use crate::service::mounts::peer::drop_device_replicas;
	let near = Reaching::new().await;
	let (context, device_id) = (&near.context, near.device_id);
	near.service.revoke_device(device_id).await.unwrap();
	drop_device_replicas(context, device_id).await;
	let replicas = context.data_dir.join("mounts-remote");
	let replicas = replicas.join(device_id.simple().to_string());
	std::fs::create_dir_all(&replicas).unwrap();

	near.service.revoke_device(device_id).await.unwrap();
	drop_device_replicas(context, device_id).await;
	assert!(!replicas.exists());
}
