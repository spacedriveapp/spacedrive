//! Every route except pairing answers paired devices only. Each case
//! runs one request per route through the real stream handlers, over an
//! in-memory stream and scratch data.

use super::{
	byterange::{
		read_frame, write_frame, ByteRangeProtocolHandler, ByteRangeRequest, ByteRangeResponse,
	},
	job_activity::{JobActivityMessage, JobActivityProtocolHandler},
	library_messages::LibraryMessage,
	messaging::{Message, MessagingProtocolHandler},
	remote_ops::{RemoteOpRequest, RemoteOpResponse, RemoteOpsProtocolHandler},
	sync::{SyncMessage, SyncMultiplexer, SyncProtocolHandler},
	FileTransferMessage, FileTransferProtocolHandler, ProtocolHandler,
};
use crate::infra::event::{Event, EventBus};
use crate::ops::files::fixture::Fixture;
use crate::service::network::device::{
	DeviceInfo, DeviceRegistry, DeviceType, DisconnectionReason, PairingType, SessionKeys,
};
use crate::service::network::utils::{
	framing::{
		read_message,
		testing::{frame, run_stream},
	},
	NetworkIdentity, SilentLogger,
};
use iroh::{EndpointAddr, EndpointId};
use serde::Serialize;
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::sync::RwLock;
use uuid::Uuid;

const CONTENT: &[u8] = b"file content";
const REFUSAL: &str = "device not paired";

#[derive(Debug, PartialEq)]
pub(super) enum Answer {
	Served,
	Refused,
}

/// What each route answered.
#[derive(Debug, PartialEq)]
pub(super) struct Answers {
	byte_range: Answer,
	remote_op: Answer,
	file_transfer: Answer,
	library_message: Answer,
	job_activity: Answer,
	sync: Answer,
	library_sync: Answer,
}

pub(super) const SERVED: Answers = Answers {
	byte_range: Answer::Served,
	remote_op: Answer::Served,
	file_transfer: Answer::Served,
	library_message: Answer::Served,
	job_activity: Answer::Served,
	sync: Answer::Served,
	library_sync: Answer::Served,
};
pub(super) const REFUSED: Answers = Answers {
	byte_range: Answer::Refused,
	remote_op: Answer::Refused,
	file_transfer: Answer::Refused,
	library_message: Answer::Refused,
	job_activity: Answer::Refused,
	sync: Answer::Refused,
	library_sync: Answer::Refused,
};

/// Every handler over one scratch core and one registry.
pub(super) struct Host {
	pub(super) fixture: Fixture,
	pub(super) registry: Arc<RwLock<DeviceRegistry>>,
	pub(super) byte_ranges: ByteRangeProtocolHandler,
	pub(super) remote_ops: RemoteOpsProtocolHandler,
	pub(super) files: FileTransferProtocolHandler,
	pub(super) messaging: MessagingProtocolHandler,
	pub(super) jobs: JobActivityProtocolHandler,
	pub(super) events: Arc<EventBus>,
}

impl Host {
	pub(super) async fn new() -> Self {
		let fixture = Fixture::new().await;
		std::fs::write(fixture.source.join("a.txt"), CONTENT).unwrap();
		let context = fixture.core.context.clone();
		let registry = Arc::new(RwLock::new(empty_registry(&fixture)));
		let mut files = FileTransferProtocolHandler::new_default(Arc::new(SilentLogger));
		files.set_device_registry(registry.clone());
		files.set_context(context.clone());
		let mut messaging =
			MessagingProtocolHandler::new(registry.clone(), None, Default::default(), None);
		messaging.set_context(context.clone());
		let events = Arc::new(EventBus::default());
		Self {
			files,
			messaging,
			jobs: JobActivityProtocolHandler::new(
				events.clone(),
				registry.clone(),
				None,
				Default::default(),
				Uuid::new_v4(),
				None,
			),
			events,
			byte_ranges: ByteRangeProtocolHandler::new(context.clone(), registry.clone()),
			remote_ops: RemoteOpsProtocolHandler::new(context, registry.clone()),
			fixture,
			registry,
		}
	}

	pub(super) async fn pair(
		&self,
		device_id: Uuid,
		peer: &NetworkIdentity,
		pairing_type: PairingType,
	) {
		let info = DeviceInfo {
			device_id,
			device_name: "peer".to_string(),
			device_slug: "peer".to_string(),
			device_type: DeviceType::Desktop,
			os_version: "test".to_string(),
			app_version: "test".to_string(),
			network_fingerprint: peer.network_fingerprint(),
			last_seen: chrono::Utc::now(),
		};
		self.registry
			.write()
			.await
			.complete_pairing(
				device_id,
				info,
				SessionKeys::from_shared_secret(vec![9; 32]),
				None,
				pairing_type,
				None,
				None,
			)
			.await
			.unwrap();
	}

	/// What revoking a device does to the registry.
	pub(super) async fn revoke(&self, device_id: Uuid) {
		let mut registry = self.registry.write().await;
		assert_eq!(
			registry.revoke_device(device_id).await.unwrap(),
			[device_id]
		);
	}

	/// Start over with only what the registry stored on disk.
	pub(super) async fn restart(&self) {
		let mut restored = empty_registry(&self.fixture);
		restored.load_paired_devices().await.unwrap();
		*self.registry.write().await = restored;
	}

	/// Use every route as `node`.
	pub(super) async fn answers(&self, node: EndpointId) -> Answers {
		let read = ByteRangeRequest::Read {
			path: self.fixture.source.join("a.txt"),
			offset: 0,
			len: CONTENT.len() as u64,
		};
		let reply = exchange(&self.byte_ranges, node, &read).await;
		let mut reply = reply.as_slice();
		let byte_range = match read_frame(&mut reply).await.unwrap() {
			ByteRangeResponse::ReadHeader { len } => {
				assert_eq!(len, CONTENT.len() as u64);
				assert_eq!(reply, CONTENT);
				Answer::Served
			}
			ByteRangeResponse::Error(error) if error == REFUSAL => {
				assert!(reply.is_empty());
				Answer::Refused
			}
			other => panic!("unexpected {other:?}"),
		};

		let call = RemoteOpRequest::Call {
			method: "query:core.status".to_string(),
			library_id: None,
			payload: serde_json::Value::Null,
		};
		let reply = exchange(&self.remote_ops, node, &call).await;
		let remote_op = match read_frame(&mut reply.as_slice()).await.unwrap() {
			RemoteOpResponse::Ok(_) => Answer::Served,
			RemoteOpResponse::Err(error) if error == REFUSAL => Answer::Refused,
			other => panic!("unexpected {other:?}"),
		};
		let served = |served| match served {
			true => Answer::Served,
			false => Answer::Refused,
		};
		let pull = rmp_serde::to_vec(&FileTransferMessage::PullRequest {
			transfer_id: Uuid::new_v4(),
			source_path: self.fixture.source.join("a.txt"),
			requested_by: Uuid::new_v4(),
		})
		.unwrap();
		let mut stream = vec![0u8];
		stream.extend(frame(&pull));
		let (reply, _) = run_stream(&self.files, node, stream).await;
		let pulled = reply.windows(CONTENT.len()).any(|bytes| bytes == CONTENT);

		let ask = serde_json::to_vec(&Message::Library(LibraryMessage::DiscoveryRequest {
			request_id: Uuid::new_v4(),
		}))
		.unwrap();
		let (reply, _) = run_stream(&self.messaging, node, frame(&ask)).await;
		let listed = !reply.is_empty();

		let sync = serde_json::to_vec(&SyncMessage::SharedChangeRequest {
			library_id: Uuid::new_v4(),
			since_hlc: None,
			limit: 1,
			include_snapshot: false,
		})
		.unwrap();
		let multiplexer = SyncMultiplexer::new(self.registry.clone());
		let (reply, _) = run_stream(&multiplexer, node, frame(&sync)).await;
		// A library's own handler answers only while that library syncs, so
		// what shows here is whether it read the request.
		let library = SyncProtocolHandler::new(Uuid::new_v4(), self.registry.clone());
		let (_, reads) = run_stream(&library, node, frame(&sync)).await;

		Answers {
			byte_range,
			remote_op,
			file_transfer: served(pulled),
			library_message: served(listed),
			job_activity: served(self.receives_job_events(node).await),
			sync: served(!reply.is_empty()),
			library_sync: served(reads.bytes > 0),
		}
	}

	/// Whether a subscription from `node` is sent an event.
	async fn receives_job_events(&self, node: EndpointId) -> bool {
		let (near, mut far) = tokio::io::duplex(64 * 1024);
		let read = async move { read_message(&mut far, 64 * 1024).await.is_ok() };
		let serve = async {
			let request = std::io::Cursor::new(job_subscription());
			let stream = self
				.jobs
				.handle_stream(Box::new(near), Box::new(request), node);
			tokio::join!(stream, read).1
		};
		tokio::select! {
			received = serve => received,
			_ = self.emit_job_events() => unreachable!(),
		}
	}

	/// Emit job events for as long as it is polled.
	pub(super) async fn emit_job_events(&self) {
		loop {
			self.events.emit(Event::JobStarted {
				job_id: "job".to_string(),
				job_type: "copy".to_string(),
				device_id: Uuid::nil(),
			});
			tokio::task::yield_now().await;
		}
	}
}

pub(super) fn job_subscription() -> Vec<u8> {
	frame(&rmp_serde::to_vec_named(&JobActivityMessage::Subscribe { library_id: None }).unwrap())
}

fn empty_registry(fixture: &Fixture) -> DeviceRegistry {
	let context = &fixture.core.context;
	DeviceRegistry::new(
		context.device_manager.clone(),
		context.key_manager.clone(),
		Arc::new(SilentLogger),
	)
}

/// Send one request to `handler` as `node` and return the whole reply.
async fn exchange(
	handler: &dyn ProtocolHandler,
	node: EndpointId,
	request: &impl Serialize,
) -> Vec<u8> {
	let mut sent = Vec::new();
	write_frame(&mut sent, request).await.unwrap();
	let (near, mut far) = tokio::io::duplex(64 * 1024);
	let mut reply = Vec::new();
	let (_, read) = tokio::join!(
		handler.handle_stream(Box::new(near), Box::new(std::io::Cursor::new(sent)), node),
		far.read_to_end(&mut reply),
	);
	read.unwrap();
	reply
}

#[tokio::test]
async fn an_unknown_node_is_refused() {
	let host = Host::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	assert_eq!(host.answers(peer.node_id()).await, REFUSED);
}

#[tokio::test]
async fn a_discovered_node_is_refused() {
	let host = Host::new().await;
	let node = NetworkIdentity::new().await.unwrap().node_id();
	host.registry
		.write()
		.await
		.add_discovered_node(Uuid::new_v4(), node, EndpointAddr::new(node));
	assert_eq!(host.answers(node).await, REFUSED);
}

#[tokio::test]
async fn a_node_is_served_only_once_pairing_completes() {
	let host = Host::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let node = peer.node_id();
	let device_id = Uuid::new_v4();
	host.registry
		.write()
		.await
		.start_pairing(device_id, node, Uuid::new_v4(), EndpointAddr::new(node))
		.unwrap();
	assert_eq!(host.answers(node).await, REFUSED);

	host.pair(device_id, &peer, PairingType::Direct).await;
	assert_eq!(host.answers(node).await, SERVED);
}

#[tokio::test]
async fn a_revoked_device_is_refused() {
	let host = Host::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let device_id = Uuid::new_v4();
	host.pair(device_id, &peer, PairingType::Direct).await;
	assert_eq!(host.answers(peer.node_id()).await, SERVED);
	host.revoke(device_id).await;
	assert_eq!(host.answers(peer.node_id()).await, REFUSED);
}

#[tokio::test]
async fn a_revoked_device_stays_refused_after_a_connection_report() {
	let host = Host::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let node = peer.node_id();
	let device_id = Uuid::new_v4();
	host.pair(device_id, &peer, PairingType::Direct).await;
	host.revoke(device_id).await;
	assert!(host
		.registry
		.write()
		.await
		.set_device_connected(device_id, node)
		.await
		.is_err());
	assert_eq!(host.answers(node).await, REFUSED);
}

#[tokio::test]
async fn a_node_its_device_no_longer_uses_is_refused() {
	let host = Host::new().await;
	let old = NetworkIdentity::new().await.unwrap();
	let new = NetworkIdentity::new().await.unwrap();
	let device_id = Uuid::new_v4();
	host.pair(device_id, &old, PairingType::Direct).await;
	host.pair(device_id, &new, PairingType::Direct).await;
	assert_eq!(host.answers(old.node_id()).await, REFUSED);
	assert_eq!(host.answers(new.node_id()).await, SERVED);
}

#[tokio::test]
async fn a_paired_device_is_served_in_every_paired_state() {
	let host = Host::new().await;
	for pairing_type in [PairingType::Direct, PairingType::Proxied] {
		let peer = NetworkIdentity::new().await.unwrap();
		let node = peer.node_id();
		let device_id = Uuid::new_v4();
		let case = format!("{pairing_type:?}");
		host.pair(device_id, &peer, pairing_type).await;
		assert_eq!(host.answers(node).await, SERVED, "{case}: paired");

		for state in ["connected", "reconnected"] {
			let mut registry = host.registry.write().await;
			registry
				.set_device_connected(device_id, node)
				.await
				.unwrap();
			drop(registry);
			assert_eq!(host.answers(node).await, SERVED, "{case}: {state}");

			let mut registry = host.registry.write().await;
			registry
				.mark_disconnected(device_id, DisconnectionReason::ConnectionLost)
				.await
				.unwrap();
			drop(registry);
			assert_eq!(host.answers(node).await, SERVED, "{case}: disconnected");
		}

		host.restart().await;
		assert_eq!(host.answers(node).await, SERVED, "{case}: restarted");
	}
}
