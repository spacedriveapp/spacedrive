//! What ends when a pairing does: running streams, lookups by node, and the
//! saved record. In-memory streams and scratch data only. The time limit only
//! turns a stream that never ends into a failure; no test waits for it.

use super::paired_access_tests::{job_subscription, Host, REFUSED, SERVED};
use super::{
	byterange::{write_frame, ByteRangeRequest},
	remote_ops::{RemoteOpRequest, RemoteOpResponse},
	FileMetadata, FileTransferMessage, ProtocolHandler, TransferMode,
};
use crate::context::CoreContext;
use crate::infra::action::{error::ActionError, CoreAction};
use crate::infra::event::log_emitter::{global_log_bus, set_global_log_bus, LogMessage};
use crate::infra::event::Event;
use crate::ops::network::revoke::{DeviceRevokeAction, DeviceRevokeInput, DeviceRevokeOutput};
use crate::service::network::device::{DeviceRegistry, DeviceState, PairingType};
use crate::service::network::utils::{
	framing::{read_message, testing::frame},
	NetworkIdentity, SilentLogger,
};
use crate::service::network::NetworkingService;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::sync::RwLock;
use uuid::Uuid;

/// More than any buffer between a handler and its reader.
const LARGE: usize = 4 * 1024 * 1024;

async fn soon<T>(what: &str, future: impl Future<Output = T>) -> T {
	tokio::time::timeout(std::time::Duration::from_secs(30), future)
		.await
		.unwrap_or_else(|_| panic!("{what} did not finish"))
}

async fn paired() -> (Host, NetworkIdentity, Uuid) {
	let host = Host::new().await;
	let peer = NetworkIdentity::new().await.unwrap();
	let device_id = Uuid::new_v4();
	host.pair(device_id, &peer, PairingType::Direct).await;
	(host, peer, device_id)
}

/// Serve one stream while `script` drives the other end, which stays open
/// until the handler has returned.
async fn while_serving<T>(
	handler: &dyn ProtocolHandler,
	peer: &NetworkIdentity,
	script: impl Future<Output = T>,
	near: DuplexStream,
) -> T {
	let (recv, send) = tokio::io::split(near);
	let serve = handler.handle_stream(Box::new(send), Box::new(recv), peer.node_id());
	soon("the stream", async { tokio::join!(serve, script).1 }).await
}

fn transfer(message: &FileTransferMessage) -> Vec<u8> {
	let mut framed = vec![0u8];
	framed.extend(frame(&rmp_serde::to_vec(message).unwrap()));
	framed
}

async fn next_transfer(far: &mut DuplexStream) -> Option<FileTransferMessage> {
	far.read_u8().await.ok()?;
	let message = read_message(far, 1024 * 1024).await.ok()?;
	Some(rmp_serde::from_slice(&message).unwrap())
}

#[tokio::test]
async fn revoking_stops_a_running_pull() {
	// Pairing again at once does not bring the old stream back.
	for pair_again in [false, true] {
		let (host, peer, device_id) = paired().await;
		let source = host.fixture.source.join("large.bin");
		std::fs::write(&source, vec![7u8; LARGE]).unwrap();
		let (near, mut far) = tokio::io::duplex(64 * 1024);
		let script = async {
			let request = transfer(&FileTransferMessage::PullRequest {
				transfer_id: Uuid::new_v4(),
				source_path: source.clone(),
				requested_by: device_id,
			});
			far.write_all(&request).await.unwrap();
			let answer = next_transfer(&mut far).await;
			assert!(matches!(
				answer,
				Some(FileTransferMessage::PullResponse { accepted: true, .. })
			));
			let chunk = next_transfer(&mut far).await;
			assert!(matches!(chunk, Some(FileTransferMessage::FileChunk { .. })));

			host.revoke(device_id).await;
			if pair_again {
				host.pair(device_id, &peer, PairingType::Direct).await;
			}
			let mut rest = 0;
			while let Some(message) = next_transfer(&mut far).await {
				match message {
					FileTransferMessage::FileChunk { data, .. } => rest += data.len(),
					other => panic!("unexpected {other:?}"),
				}
			}
			rest
		};
		let rest = while_serving(&host.files, &peer, script, near).await;
		assert!(rest < LARGE / 2, "{rest} bytes followed the revocation");
		let expected = if pair_again { SERVED } else { REFUSED };
		assert_eq!(host.answers(peer.node_id()).await, expected);
	}
}

#[tokio::test]
async fn revoking_stops_a_running_push() {
	fn names(dir: &Path) -> Vec<String> {
		let entries = std::fs::read_dir(dir).unwrap();
		let mut names: Vec<_> = entries
			.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
			.collect();
		names.sort();
		names
	}

	let (host, peer, device_id) = paired().await;
	let destination = host.fixture.destination.join("old.bin");
	std::fs::write(&destination, b"old").unwrap();
	let before = names(&host.fixture.destination);
	let chunk = vec![7u8; 64 * 1024];
	let transfer_id = Uuid::new_v4();
	let (near, mut far) = tokio::io::duplex(64 * 1024);
	let script = async {
		let request = transfer(&FileTransferMessage::TransferRequest {
			transfer_id,
			file_metadata: FileMetadata {
				name: "old.bin".to_string(),
				size: 2 * chunk.len() as u64,
				modified: None,
				is_directory: false,
				checksum: None,
				mime_type: None,
			},
			transfer_mode: TransferMode::TrustedCopy,
			chunk_size: chunk.len() as u32,
			total_chunks: 2,
			destination_path: destination.to_string_lossy().into_owned(),
		});
		far.write_all(&request).await.unwrap();
		let first = transfer(&FileTransferMessage::FileChunk {
			transfer_id,
			chunk_index: 0,
			data: chunk.clone(),
			nonce: [0; 12],
			chunk_checksum: *blake3::hash(&chunk).as_bytes(),
		});
		far.write_all(&first).await.unwrap();
		// Once the whole chunk is on disk, the handler waits for the next one.
		let landed = || {
			let entries = std::fs::read_dir(&host.fixture.destination).unwrap();
			entries
				.filter_map(|entry| entry.ok()?.metadata().ok())
				.any(|metadata| metadata.len() == chunk.len() as u64)
		};
		while !landed() {
			tokio::task::yield_now().await;
		}
		for _ in 0..100 {
			tokio::task::yield_now().await;
		}
		host.revoke(device_id).await;
		// The sender keeps its side open.
		far
	};
	let _far = while_serving(&host.files, &peer, script, near).await;
	soon("removing the partial", async {
		while names(&host.fixture.destination) != before {
			tokio::task::yield_now().await;
		}
	})
	.await;
	assert_eq!(std::fs::read(&destination).unwrap(), b"old");
}

#[tokio::test]
async fn revoking_stops_a_running_range_read() {
	let (host, peer, device_id) = paired().await;
	let path = host.fixture.source.join("large.bin");
	std::fs::write(&path, vec![7u8; LARGE]).unwrap();
	let (near, mut far) = tokio::io::duplex(64 * 1024);
	let script = async {
		let request = ByteRangeRequest::Read {
			path,
			offset: 0,
			len: LARGE as u64,
		};
		write_frame(&mut far, &request).await.unwrap();
		far.read_exact(&mut [0u8; 1024]).await.unwrap();
		host.revoke(device_id).await;
		let mut rest = Vec::new();
		far.read_to_end(&mut rest).await.unwrap();
		rest.len()
	};
	let rest = while_serving(&host.byte_ranges, &peer, script, near).await;
	assert!(rest <= 64 * 1024, "{rest} bytes followed the revocation");
}

#[tokio::test]
async fn revoking_ends_a_stream_that_has_not_sent_its_request() {
	let (host, peer, device_id) = paired().await;
	let handlers: [&dyn ProtocolHandler; 4] =
		[&host.remote_ops, &host.byte_ranges, &host.files, &host.jobs];
	for handler in handlers {
		let (near, mut far) = tokio::io::duplex(1024);
		let script = async {
			// One byte in, so the handler is past its check and waiting.
			far.write_u8(0).await.unwrap();
			for _ in 0..100 {
				tokio::task::yield_now().await;
			}
			host.revoke(device_id).await;
			far
		};
		let mut far = while_serving(handler, &peer, script, near).await;
		let mut reply = Vec::new();
		far.read_to_end(&mut reply).await.unwrap();
		assert!(reply.is_empty(), "{}", handler.protocol_name());
		host.pair(device_id, &peer, PairingType::Direct).await;
	}
}

#[tokio::test]
async fn revoking_ends_a_job_subscription() {
	let (host, peer, device_id) = paired().await;
	let (near, mut far) = tokio::io::duplex(64 * 1024);
	let script = async {
		far.write_all(&job_subscription()).await.unwrap();
		tokio::select! {
			event = read_message(&mut far, 64 * 1024) => { event.unwrap(); }
			_ = host.emit_job_events() => unreachable!(),
		}
		host.revoke(device_id).await;
		far
	};
	let _far = while_serving(&host.jobs, &peer, script, near).await;
}

#[tokio::test]
async fn revoking_ends_a_log_subscription() {
	set_global_log_bus(Default::default());
	let bus = global_log_bus().unwrap();
	let (host, peer, device_id) = paired().await;
	let (near, mut far) = tokio::io::duplex(64 * 1024);
	let script = async {
		let mut request = Vec::new();
		write_frame(
			&mut request,
			&RemoteOpRequest::SubscribeLogs { filter: None },
		)
		.await
		.unwrap();
		far.write_all(&request).await.unwrap();
		let emit = async {
			loop {
				bus.emit(LogMessage {
					timestamp: chrono::Utc::now(),
					level: "INFO".to_string(),
					target: "test".to_string(),
					message: "line".to_string(),
					job_id: None,
					library_id: None,
				});
				tokio::task::yield_now().await;
			}
		};
		let line = tokio::select! {
			line = read_message(&mut far, 64 * 1024) => line.unwrap(),
			_ = emit => unreachable!(),
		};
		let line = rmp_serde::from_slice(&line).unwrap();
		assert!(matches!(line, RemoteOpResponse::Log(_)));
		host.revoke(device_id).await;
		far
	};
	let _far = while_serving(&host.remote_ops, &peer, script, near).await;
}

#[tokio::test]
async fn a_late_report_leaves_the_node_with_its_current_device() {
	let (host, peer, old_id) = paired().await;
	let node = peer.node_id();
	host.revoke(old_id).await;
	let mut registry = host.registry.write().await;
	assert!(registry.set_device_connected(old_id, node).await.is_err());
	let _ = registry
		.update_device_from_connection(old_id, node, true, None)
		.await;
	assert_eq!(registry.get_device_by_node(node), None);
	drop(registry);

	let new_id = Uuid::new_v4();
	host.pair(new_id, &peer, PairingType::Direct).await;
	let mut registry = host.registry.write().await;
	assert!(registry.set_device_connected(old_id, node).await.is_err());
	let _ = registry
		.update_device_from_connection(old_id, node, true, None)
		.await;
	assert_eq!(registry.get_device_by_node(node), Some(new_id));
	drop(registry);
	assert_eq!(host.answers(node).await, SERVED);
}

#[tokio::test]
async fn a_replaced_node_no_longer_stands_for_its_device() {
	let host = Host::new().await;
	let device_id = Uuid::new_v4();
	let mut replaced = Vec::new();
	// Several, since a lookup over a hash map can pick the right one by luck.
	for _ in 0..8 {
		let peer = NetworkIdentity::new().await.unwrap();
		host.pair(device_id, &peer, PairingType::Direct).await;
		replaced.push(peer.node_id());
	}
	let current = replaced.pop().unwrap();

	let mut registry = host.registry.write().await;
	assert_eq!(registry.get_node_by_device(device_id), Some(current));
	for old in &replaced {
		assert_eq!(registry.get_device_by_node(*old), None);
		assert!(registry
			.set_device_connected(device_id, *old)
			.await
			.is_err());
		let _ = registry
			.update_device_from_connection(device_id, *old, true, None)
			.await;
		assert_eq!(registry.get_device_by_node(*old), None);
		assert!(matches!(
			registry.get_device_state(device_id),
			Some(DeviceState::Paired { .. })
		));
	}
	registry
		.set_device_connected(device_id, current)
		.await
		.unwrap();
	drop(registry);
	host.revoke(device_id).await;
	for node in replaced.into_iter().chain([current]) {
		assert_eq!(host.answers(node).await, REFUSED);
	}
}

#[tokio::test]
async fn revoking_covers_every_id_of_the_node() {
	let (host, peer, first) = paired().await;
	let second = Uuid::new_v4();
	host.pair(second, &peer, PairingType::Direct).await;
	let other = NetworkIdentity::new().await.unwrap();
	host.pair(Uuid::new_v4(), &other, PairingType::Direct).await;

	let mut revoked = host
		.registry
		.write()
		.await
		.revoke_device(first)
		.await
		.unwrap();
	revoked.sort();
	let mut both = [first, second];
	both.sort();
	assert_eq!(revoked, both);
	for case in ["running", "restarted"] {
		assert_eq!(host.answers(peer.node_id()).await, REFUSED, "{case}");
		assert_eq!(host.answers(other.node_id()).await, SERVED, "{case}");
		host.restart().await;
	}
}

#[tokio::test]
async fn a_revoked_device_can_pair_again() {
	let (host, peer, device_id) = paired().await;
	host.revoke(device_id).await;
	host.restart().await;
	assert_eq!(host.answers(peer.node_id()).await, REFUSED);
	host.pair(device_id, &peer, PairingType::Direct).await;
	assert_eq!(host.answers(peer.node_id()).await, SERVED);
	host.restart().await;
	assert_eq!(host.answers(peer.node_id()).await, SERVED);
}

/// A networking service that holds the saved pairings, set on `context`.
async fn start_networking(context: &Arc<CoreContext>) -> Arc<RwLock<DeviceRegistry>> {
	let networking = NetworkingService::new(
		context.device_manager.clone(),
		context.key_manager.clone(),
		&context.data_dir,
		Arc::new(SilentLogger),
	)
	.await
	.unwrap();
	let registry = networking.device_registry();
	registry.write().await.load_paired_devices().await.unwrap();
	context.set_networking(Arc::new(networking)).await;
	registry
}

async fn revoke_action(
	context: &Arc<CoreContext>,
	device_id: Uuid,
) -> Result<DeviceRevokeOutput, ActionError> {
	let input = DeviceRevokeInput {
		device_id,
		remove_from_library: false,
	};
	let action = DeviceRevokeAction::from_input(input).unwrap();
	action.execute(context.clone()).await
}

#[tokio::test]
async fn revoking_reports_a_record_it_could_not_remove() {
	let (host, peer, device_id) = paired().await;
	let context = host.fixture.core.context.clone();
	let registry = start_networking(&context).await;
	let revoke = || revoke_action(&context, device_id);

	let keys = &context.key_manager;
	let list = keys.get_secret("paired_devices_list").await.unwrap();
	let record = format!("paired_device_{device_id}");
	let saved = keys.get_secret(&record).await.unwrap();
	keys.set_secret("paired_devices_list", b"damaged")
		.await
		.unwrap();
	assert!(revoke().await.is_err());
	let node = peer.node_id();
	assert_eq!(registry.read().await.get_paired_device_by_node(node), None);

	// With the list back, an unreadable record is removed all the same.
	keys.set_secret("paired_devices_list", &list).await.unwrap();
	keys.set_secret(&record, b"damaged").await.unwrap();
	assert!(revoke().await.unwrap().revoked);
	assert!(keys.get_secret(&record).await.is_err());
	keys.set_secret(&record, &saved).await.unwrap();
	host.restart().await;
	assert_eq!(host.answers(node).await, REFUSED);
}

#[tokio::test]
async fn revoking_again_after_a_failure_covers_every_id_of_the_node() {
	let (host, peer, first) = paired().await;
	let second = Uuid::new_v4();
	host.pair(second, &peer, PairingType::Direct).await;
	let context = host.fixture.core.context.clone();
	let registry = start_networking(&context).await;
	let mut both = [first, second];
	both.sort();

	let keys = &context.key_manager;
	let list = keys.get_secret("paired_devices_list").await.unwrap();
	let damaged = b"damaged";
	keys.set_secret("paired_devices_list", damaged)
		.await
		.unwrap();
	let mut events = context.events.subscribe();
	assert!(revoke_action(&context, first).await.is_err());
	let mut deleted = Vec::new();
	while let Ok(event) = events.try_recv() {
		if let Event::ResourceDeleted { resource_id, .. } = event {
			deleted.push(resource_id);
		}
	}
	deleted.sort();
	assert_eq!(deleted, both, "both were cleaned up");

	// It still fails while the list does.
	assert!(revoke_action(&context, first).await.is_err());

	// The record of the ID that is asked for no longer names the node.
	keys.set_secret("paired_devices_list", &list).await.unwrap();
	let record = format!("paired_device_{first}");
	keys.set_secret(&record, damaged).await.unwrap();
	let mut revoked = registry.write().await.revoke_device(first).await.unwrap();
	revoked.sort();
	assert_eq!(revoked, both);
	host.restart().await;
	assert_eq!(host.answers(peer.node_id()).await, REFUSED);
	let record = format!("paired_device_{second}");
	assert!(keys.get_secret(&record).await.is_err());
}

#[tokio::test]
async fn an_operation_does_not_start_once_the_pairing_has_ended() {
	let (host, peer, device_id) = paired().await;
	let persistence = host.registry.read().await.persistence();
	assert!(persistence
		.set_remote_agent_writes(device_id, true)
		.await
		.unwrap());
	let call = |lease| {
		let host = &host;
		async move {
			let method = "action:agent.make_dir.input".to_string();
			let payload = serde_json::json!({});
			let ops = &host.remote_ops;
			match ops.respond_leased_call(&lease, method, None, payload).await {
				RemoteOpResponse::Err(error) => error,
				other => panic!("unexpected {other:?}"),
			}
		}
	};
	let lease = || async {
		let registry = host.registry.read().await;
		registry.lease_for_node(peer.node_id()).unwrap()
	};

	// While paired, the operation runs and finds its input incomplete.
	assert_ne!(call(lease().await).await, "device not paired");

	// The permission check waits for the registry while the pairing ends.
	let mut waiting = Box::pin(call(lease().await));
	let mut registry = host.registry.write().await;
	tokio::select! {
		biased;
		_ = &mut waiting => panic!("the check did not wait"),
		_ = std::future::ready(()) => {}
	}
	registry.remove_device(device_id).unwrap();
	drop(registry);
	assert_eq!(soon("the call", waiting).await, "device not paired");
}
