//! What this device sends to a peer stops when their pairing ends, and a
//! thumbnail request leaves an unpaired peer's folder gone. Loopback only, as
//! in the parent module.

use super::*;
use crate::infra::sync::NetworkTransport;
use crate::service::network::protocol::library_messages::LibraryMessage;
use crate::service::network::protocol::messaging::Message;
use crate::service::network::protocol::sync::messages::SyncMessage;
use crate::service::network::protocol::MessagingProtocolHandler;
use crate::service::network::remote_job_cache::RemoteJobCache;
use crate::service::network::utils::framing::testing::frame;
use crate::service::network::JobActivityClient;
use iroh::endpoint::{RecvStream, SendStream, TransportConfig, VarInt};

#[derive(Debug, Clone, Copy)]
enum Route {
	SyncMessage,
	SyncRequest,
	JobSubscription,
	LibraryRequest,
}

const ROUTES: [Route; 4] = [
	Route::SyncMessage,
	Route::SyncRequest,
	Route::JobSubscription,
	Route::LibraryRequest,
];

/// A service that can reach one paired peer.
struct Sender {
	service: NetworkingService,
	device_id: Uuid,
	remote: Endpoint,
	_known: (Connection, Connection),
	_dir: tempfile::TempDir,
}

impl Sender {
	/// `window` is how much of a stream the peer takes in without reading.
	async fn new(window: Option<u32>) -> Self {
		let (mut service, dir) = service().await;
		let near = endpoint(service.identity()).await;
		service.endpoint = Some(near.clone());
		let messaging = MessagingProtocolHandler::new(
			service.device_registry(),
			Some(near.clone()),
			service.active_connections(),
			None,
		);
		let protocols = service.protocol_registry();
		protocols
			.write()
			.await
			.register_handler(Arc::new(messaging))
			.unwrap();

		let peer = NetworkIdentity::new().await.unwrap();
		let device_id = Uuid::new_v4();
		pair_in(&service.device_registry(), device_id, &peer).await;
		let mut transport = TransportConfig::default();
		if let Some(window) = window {
			transport.stream_receive_window(VarInt::from_u32(window));
		}
		let remote = Endpoint::empty_builder(RelayMode::Disabled)
			.secret_key(peer.to_iroh_secret_key().unwrap())
			.alpns(
				[MESSAGING_ALPN, SYNC_ALPN, JOB_ACTIVITY_ALPN]
					.map(<[u8]>::to_vec)
					.to_vec(),
			)
			.transport_config(transport)
			.bind_addr_v4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
			.bind_addr_v6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
			.bind()
			.await
			.unwrap();
		// Requests dial by node ID, so make the address known.
		let known = tokio::join!(near.connect(address(&remote), MESSAGING_ALPN), async {
			remote.accept().await.unwrap().await.unwrap()
		});
		Self {
			service,
			device_id,
			remote,
			_known: (known.0.unwrap(), known.1),
			_dir: dir,
		}
	}

	/// Send on `route`, and return the error.
	async fn send(&self, route: Route) -> Option<String> {
		let (service, device_id) = (&self.service, self.device_id);
		let message = SyncMessage::Error {
			library_id: Uuid::nil(),
			message: "data".to_string(),
		};
		match route {
			Route::SyncMessage => service
				.send_sync_message(device_id, message)
				.await
				.err()
				.map(|e| e.to_string()),
			Route::SyncRequest => service
				.send_sync_request(device_id, message)
				.await
				.err()
				.map(|e| e.to_string()),
			Route::JobSubscription => JobActivityClient::new(
				service.endpoint().unwrap().clone(),
				service.active_connections(),
				Arc::new(RemoteJobCache::new()),
				service.device_registry(),
				None,
			)
			.subscribe_to_device(device_id, None)
			.await
			.err()
			.map(|e| e.to_string()),
			Route::LibraryRequest => service
				.send_library_request(
					device_id,
					LibraryMessage::DiscoveryRequest {
						request_id: Uuid::nil(),
					},
				)
				.await
				.err()
				.map(|e| e.to_string()),
		}
	}

	/// The peer's end of the stream a send on `route` opens.
	async fn accept(&self, route: Route) -> (Connection, Option<SendStream>, RecvStream) {
		let conn = self.remote.accept().await.unwrap().await.unwrap();
		if matches!(route, Route::SyncMessage) {
			let recv = conn.accept_uni().await.unwrap();
			(conn, None, recv)
		} else {
			let (send, recv) = conn.accept_bi().await.unwrap();
			(conn, Some(send), recv)
		}
	}

	/// Revoke, while the connections in use stay open. A newer connection can
	/// hide an older one from the list that revoking closes.
	async fn revoke_without_closing(&self) -> Vec<Connection> {
		let mut tracked = self.service.active_connections.write().await;
		let open = tracked.drain().map(|(_, conn)| conn).collect();
		drop(tracked);
		self.service.revoke_device(self.device_id).await.unwrap();
		open
	}
}

fn assert_stopped(route: Route, error: Option<String>) {
	let error = error.unwrap_or_else(|| panic!("{route:?} succeeded"));
	assert!(error.contains("no longer paired"), "{route:?}: {error}");
}

#[tokio::test]
async fn a_dial_stops_when_the_pairing_ends() {
	for route in ROUTES {
		let near = Sender::new(None).await;
		let peer = async {
			// Held without an answer, so the dial stays under way.
			let incoming = near.remote.accept().await.unwrap();
			near.service.revoke_device(near.device_id).await.unwrap();
			incoming
		};
		let (error, _incoming) =
			soon("the dial", async { tokio::join!(near.send(route), peer) }).await;
		assert_stopped(route, error);
	}
}

#[tokio::test]
async fn a_send_in_progress_stops_when_the_pairing_ends() {
	for route in ROUTES {
		// The peer takes one byte and reads nothing, so the send waits.
		let near = Sender::new(Some(1)).await;
		let peer = async {
			let stream = near.accept(route).await;
			let open = near.revoke_without_closing().await;
			(stream, open)
		};
		let (error, ((_conn, _send, mut recv), _open)) =
			soon("the send", async { tokio::join!(near.send(route), peer) }).await;
		assert_stopped(route, error);
		let received = soon("the end of the stream", recv.read_to_end(1024)).await;
		assert!(received.unwrap().len() <= 1, "{route:?} sent more");
	}
}

#[tokio::test]
async fn an_answer_after_the_pairing_is_not_returned() {
	let sync = SyncMessage::Error {
		library_id: Uuid::nil(),
		message: "late".to_string(),
	};
	let library = Message::Library(LibraryMessage::DiscoveryResponse {
		request_id: Uuid::nil(),
		libraries: Vec::new(),
	});
	for (route, answer) in [
		(Route::SyncRequest, serde_json::to_vec(&sync).unwrap()),
		(Route::LibraryRequest, serde_json::to_vec(&library).unwrap()),
	] {
		let near = Sender::new(None).await;
		let peer = async {
			let (conn, send, mut recv) = near.accept(route).await;
			recv.read_to_end(1024).await.unwrap();
			let open = near.revoke_without_closing().await;
			let mut send = send.unwrap();
			// Fails once this side has stopped reading.
			let _ = send.write_all(&frame(&answer)).await;
			let _ = send.finish();
			(conn, send, open)
		};
		let (error, _open) =
			soon("the answer", async { tokio::join!(near.send(route), peer) }).await;
		assert_stopped(route, error);
	}
}

/// A context whose thumbnail requests resolve a file that `device_id` shares.
struct Listing {
	near: Reaching,
	replicas: std::path::PathBuf,
	file: [(String, std::path::PathBuf); 1],
	/// Holds the artifact outside the replica folder, which stays free of
	/// open files: Windows does not remove a folder that has one.
	_artifacts: tempfile::TempDir,
}

impl Listing {
	async fn new() -> Self {
		use crate::service::mounts::peer::testing::publish;

		let near = Reaching::new().await;
		let device_id = near.device_id;
		let registry = near.service.device_registry();
		let (_, lease) = registry.read().await.lease_for_device(device_id).unwrap();
		let artifacts = tempfile::tempdir().unwrap();
		let root = format!("/{device_id}");
		publish(artifacts.path(), &lease, &root).await;
		let replicas = near.context.data_dir.join("mounts-remote");
		Self {
			replicas: replicas.join(device_id.simple().to_string()),
			file: [(
				device_id.to_string(),
				std::path::PathBuf::from(root).join("file.txt"),
			)],
			near,
			_artifacts: artifacts,
		}
	}

	/// Ask for the file's tile, which must be one a replica lists.
	async fn request(&self) {
		let identities =
			crate::service::thumbs::remote::request(&self.near.context, &self.file).await;
		assert!(identities[0].is_some());
	}

	async fn unpair(&self) {
		let device_id = self.near.device_id;
		self.near.service.revoke_device(device_id).await.unwrap();
	}
}

#[tokio::test]
async fn a_thumbnail_request_does_not_bring_back_a_dropped_replica_folder() {
	use crate::service::mounts::peer::drop_device_replicas;

	// While paired, a request makes its copy in the folder.
	let paired = Listing::new().await;
	std::fs::create_dir_all(&paired.replicas).unwrap();
	paired.request().await;
	let copied = std::fs::read_dir(&paired.replicas).unwrap().any(|file| {
		let name = file.unwrap().file_name();
		name.to_string_lossy().ends_with(".sidecars.db")
	});
	assert!(copied);

	// A request that found its file just before the replicas were dropped:
	// the share is still listed and the folder is already gone.
	let dropped = Listing::new().await;
	dropped.unpair().await;
	dropped.request().await;
	assert!(!dropped.replicas.exists());

	paired.unpair().await;
	for listing in [paired, dropped] {
		drop_device_replicas(&listing.near.context, listing.near.device_id).await;
	}
}
