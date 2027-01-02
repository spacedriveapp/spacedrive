//! Pairing message validation, driven through `handle_pairing_message` with
//! in-process handlers. Nothing here opens a socket: each node's outgoing
//! messages are read from its command channel and handed to the other node.

use super::*;
use crate::crypto::key_manager::{Access, KeyManager};
use crate::device::DeviceManager;
use crate::service::network::core::event_loop::{EventLoopCommand, NetworkingEventLoop};
use crate::service::network::utils::SilentLogger;
use std::collections::BTreeMap;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

mod disk_errors;
#[path = "prompt_tests.rs"]
mod prompt_tests;

pub(super) struct Node {
	pub(super) handler: PairingProtocolHandler,
	pub(super) registry: Arc<RwLock<DeviceRegistry>>,
	pub(super) identity: NetworkIdentity,
	commands: UnboundedReceiver<EventLoopCommand>,
	pub(super) info: DeviceInfo,
	pub(super) dir: TempDir,
	keys: Arc<KeyManager>,
	devices: Arc<DeviceManager>,
}

impl Node {
	pub(super) async fn new(name: &str) -> Self {
		let dir = TempDir::new().unwrap();
		let path = dir.path().to_path_buf();
		let keys = Arc::new(
			KeyManager::new_with_fallback(path.clone(), Some(path.join("device_key"))).unwrap(),
		);
		let devices =
			Arc::new(DeviceManager::init(&path, keys.clone(), Some(name.to_string())).unwrap());
		let registry = Arc::new(RwLock::new(DeviceRegistry::new(
			devices.clone(),
			keys.clone(),
			Arc::new(SilentLogger),
		)));
		let identity = NetworkIdentity::new().await.unwrap();
		let (handler, commands) = Self::handler(&identity, &registry, &dir).await;
		let info = handler.get_device_info().await.unwrap();
		Self {
			handler,
			registry,
			identity,
			commands,
			info,
			dir,
			keys,
			devices,
		}
	}

	async fn handler(
		identity: &NetworkIdentity,
		registry: &Arc<RwLock<DeviceRegistry>>,
		dir: &TempDir,
	) -> (PairingProtocolHandler, UnboundedReceiver<EventLoopCommand>) {
		let (tx, commands) = unbounded_channel();
		let handler = PairingProtocolHandler::new(
			identity.clone(),
			registry.clone(),
			Arc::new(SilentLogger),
			tx,
			None,
			Arc::new(RwLock::new(HashMap::new())),
		);
		handler
			.init_vouching_queue(dir.path().to_path_buf())
			.await
			.unwrap();
		(handler, commands)
	}

	/// Replace the handler, keeping only what is stored on disk.
	async fn restart(&mut self) {
		let (handler, commands) = Self::handler(&self.identity, &self.registry, &self.dir).await;
		self.handler = handler;
		self.commands = commands;
	}

	/// Start the registry over with only what it stored.
	async fn restart_registry(&self) {
		let (devices, keys) = (self.devices.clone(), self.keys.clone());
		let mut restored = DeviceRegistry::new(devices, keys, Arc::new(SilentLogger));
		restored.load_paired_devices().await.unwrap();
		*self.registry.write().await = restored;
	}

	async fn revoke(&self, device: Uuid) -> bool {
		let mut registry = self.registry.write().await;
		registry.revoke_device(device).await.is_ok()
	}

	pub(super) fn id(&self) -> Uuid {
		self.info.device_id
	}

	pub(super) fn node(&self) -> EndpointId {
		self.identity.node_id()
	}

	pub(super) async fn receive(&self, message: PairingMessage, from: EndpointId) {
		let _ = self.handler.handle_pairing_message(message, from).await;
	}

	/// The next pairing message this node sent, with its destination.
	fn sent(&mut self) -> Option<(EndpointId, PairingMessage)> {
		while let Ok(command) = self.commands.try_recv() {
			let (node_id, data) = match command {
				EventLoopCommand::SendMessageToNode { node_id, data, .. }
				| EventLoopCommand::SendVouch { node_id, data, .. } => (node_id, data),
				EventLoopCommand::SendCompletion {
					node_id,
					completion,
					..
				} => (node_id, completion.encode().unwrap()),
				_ => continue,
			};
			return Some((node_id, serde_json::from_slice(&data).unwrap()));
		}
		None
	}

	/// Everything the registry holds, in memory and on disk.
	pub(super) async fn paired(&self) -> (BTreeMap<Uuid, String>, BTreeMap<Uuid, String>) {
		let registry = self.registry.read().await;
		let memory = registry
			.get_all_devices()
			.into_iter()
			.map(|(id, state)| (id, format!("{state:?}")))
			.collect();
		let stored = registry
			.persistence()
			.load_paired_devices()
			.await
			.unwrap()
			.into_iter()
			.map(|(id, device)| (id, format!("{device:?}")))
			.collect();
		(memory, stored)
	}

	pub(super) async fn keys_for(&self, device: Uuid) -> Option<SessionKeys> {
		self.registry.read().await.get_session_keys(device)
	}

	pub(super) async fn register(&self, info: &DeviceInfo, pairing_type: PairingType) {
		self.registry
			.write()
			.await
			.complete_pairing(
				info.device_id,
				info.clone(),
				keys(9),
				None,
				pairing_type,
				None,
				None,
			)
			.await
			.unwrap();
	}
}

fn keys(seed: u8) -> SessionKeys {
	SessionKeys::from_shared_secret(vec![seed; 32])
}

/// Info for a device that exists only as an entry in a message.
pub(super) async fn other_device(name: &str) -> DeviceInfo {
	let identity = NetworkIdentity::new().await.unwrap();
	DeviceInfo {
		device_id: Uuid::new_v4(),
		device_name: name.to_string(),
		device_slug: name.to_string(),
		device_type: crate::service::network::device::DeviceType::Desktop,
		os_version: "test".to_string(),
		app_version: "test".to_string(),
		network_fingerprint: identity.network_fingerprint(),
		last_seen: chrono::Utc::now(),
	}
}

fn entry(info: &DeviceInfo) -> AcceptedDevice {
	AcceptedDevice {
		device_info: info.clone(),
		session_keys: keys(3),
	}
}

fn completion(
	session_id: Uuid,
	voucher_device_id: Uuid,
	accepted_by: Vec<AcceptedDevice>,
) -> PairingMessage {
	PairingMessage::ProxyPairingComplete {
		session_id,
		voucher_device_id,
		accepted_by,
		rejected_by: Vec::new(),
	}
}

pub(super) async fn open_session(initiator: &Node, joiner: &Node) -> Uuid {
	let code = PairingCode::generate().unwrap();
	let session_id = code.session_id();
	initiator
		.handler
		.start_pairing_session_with_id(session_id, code.clone())
		.await
		.unwrap();
	joiner
		.handler
		.join_pairing_session(session_id, code)
		.await
		.unwrap();
	session_id
}

pub(super) fn pairing_request(session_id: Uuid, joiner: &Node) -> PairingMessage {
	PairingMessage::PairingRequest {
		session_id,
		device_info: joiner.info.clone(),
		public_key: joiner.identity.public_key_bytes(),
	}
}

/// What a node answers to `message`, if it answers.
pub(super) async fn answer(
	node: &Node,
	message: PairingMessage,
	from: EndpointId,
) -> Option<PairingMessage> {
	let answer = node.handler.handle_pairing_message(message, from).await;
	let answer = answer.ok().flatten()?;
	Some(serde_json::from_slice(&answer).unwrap())
}

/// Ask to join and return the challenge with the initiator's device info.
pub(super) async fn challenge(
	initiator: &Node,
	joiner: &Node,
	session_id: Uuid,
) -> (Vec<u8>, DeviceInfo) {
	let request = pairing_request(session_id, joiner);
	match answer(initiator, request, joiner.node()).await {
		Some(PairingMessage::Challenge {
			challenge,
			device_info,
			confirms_code: true,
			..
		}) => (challenge, device_info),
		_ => panic!("expected a challenge"),
	}
}

/// Run the handshake up to the joiner's response.
pub(super) async fn respond(
	initiator: &Node,
	joiner: &Node,
	session_id: Uuid,
) -> (PairingMessage, joiner::ExpectedCompletion) {
	let (challenge, info) = challenge(initiator, joiner, session_id).await;
	joiner
		.handler
		.handle_pairing_challenge(session_id, challenge, info, true, initiator.node())
		.await
		.unwrap()
}

pub(super) async fn state(node: &Node, session_id: Uuid) -> PairingState {
	let sessions = node.handler.active_sessions.read().await;
	sessions[&session_id].state.clone()
}

/// Pair two nodes directly, over an in-memory stream.
pub(super) async fn pair(initiator: &Node, joiner: &Node) -> Uuid {
	let session_id = open_session(initiator, joiner).await;
	let (near, far) = tokio::io::duplex(64 * 1024);
	let (near_recv, near_send) = tokio::io::split(near);
	let (far_recv, far_send) = tokio::io::split(far);
	let (_, joined) = tokio::join!(
		initiator
			.handler
			.handle_stream(Box::new(near_send), Box::new(near_recv), joiner.node()),
		joiner
			.handler
			.join_over_stream(session_id, far_send, far_recv, initiator.node()),
	);
	joined.unwrap();

	assert!(initiator.keys_for(joiner.id()).await.is_some());
	assert!(joiner.keys_for(initiator.id()).await.is_some());
	session_id
}

/// The request the voucher queued for `target`.
async fn queued_request(voucher: &Node, target: Uuid) -> PairingMessage {
	let queue = voucher.handler.vouching_queue.read().await.clone().unwrap();
	let queued = queue
		.list_entries()
		.await
		.unwrap()
		.into_iter()
		.find(|queued| queued.target_device_id == target)
		.unwrap();
	PairingMessage::ProxyPairingRequest {
		session_id: queued.session_id,
		vouchee_device_info: queued.vouchee_device_info,
		vouchee_public_key: queued.vouchee_public_key,
		voucher_device_id: queued.voucher_device_id,
		voucher_signature: queued.voucher_signature,
		timestamp: queued.created_at,
		proxied_session_keys: queued.proxied_session_keys,
	}
}

/// A signed request from `voucher` for a device it names.
fn vouch_request(voucher: &Node, info: &DeviceInfo) -> PairingMessage {
	let session_id = Uuid::new_v4();
	let timestamp = chrono::Utc::now();
	let public_key = vec![1; 32];
	let payload = voucher
		.handler
		.build_vouch_payload(session_id, info, &public_key, timestamp);
	PairingMessage::ProxyPairingRequest {
		session_id,
		vouchee_device_info: info.clone(),
		vouchee_public_key: public_key,
		voucher_device_id: voucher.id(),
		voucher_signature: voucher.handler.sign_vouch_payload(&payload).unwrap(),
		timestamp,
		proxied_session_keys: keys(3),
	}
}

/// Answer a session's prompt about the device and node it showed.
async fn confirm(node: &Node, session_id: Uuid, accepted: bool) -> Result<()> {
	let (device, vouchee_node) = {
		let pending = node.handler.pending_proxy_confirmations.read().await;
		let open = pending.get(&session_id).expect("a prompt is open");
		(open.vouchee_device_info.device_id, open.vouchee_node_id)
	};
	node.handler
		.confirm_proxy_pairing(session_id, device, vouchee_node, accepted)
		.await
}

/// A registry change made while a message is being handled.
enum Change<'a> {
	Pair(&'a DeviceInfo),
	Trust(Uuid, TrustLevel),
}

/// Handle `message` with a writer queued behind every use the handler makes
/// of the registry. The registry lock is first come, first served, so a
/// handler that asks for it again while still holding it never finishes.
///
/// With `change`, the writer at that turn makes it. Returns whether that turn
/// came before the handler finished.
async fn receive_between_writers(
	node: &Node,
	message: PairingMessage,
	from: EndpointId,
	change: Option<(usize, Change<'_>)>,
) -> bool {
	let mut changed = false;
	let writers = async {
		let mut held = node.registry.clone().write_owned().await;
		for turn in 0.. {
			if let Some((_, change)) = change.as_ref().filter(|(at, _)| *at == turn) {
				match change {
					Change::Pair(info) => held
						.complete_pairing(
							info.device_id,
							(*info).clone(),
							keys(9),
							None,
							PairingType::Direct,
							None,
							None,
						)
						.await
						.unwrap(),
					Change::Trust(device, level) => {
						let persistence = held.persistence();
						persistence
							.set_device_trust_level(*device, level.clone())
							.await
							.unwrap();
					}
				}
				changed = true;
			}
			// The handler runs until it queues for the registry.
			tokio::task::yield_now().await;
			let mut next = Box::pin(node.registry.clone().write_owned());
			assert!(futures::poll!(next.as_mut()).is_pending());
			drop(held);
			held = next.await;
		}
	};
	let handled = tokio::time::timeout(std::time::Duration::from_secs(20), async {
		tokio::select! {
			biased;
			_ = writers => unreachable!(),
			_ = node.receive(message, from) => {}
		}
	})
	.await;
	assert!(handled.is_ok(), "the handler waits for a lock it holds");
	changed
}

/// The target's answer to a vouch.
fn vouch_answer(session_id: Uuid, target: Uuid, accepted: bool) -> PairingMessage {
	PairingMessage::ProxyPairingResponse {
		session_id,
		accepting_device_id: target,
		accepted,
		reason: None,
	}
}

async fn vouch_status(voucher: &Node, session_id: Uuid, target: Uuid) -> VouchStatus {
	let session = voucher.handler.get_vouching_session(session_id).await;
	let vouches = session.unwrap().vouches;
	let vouch = vouches.into_iter().find(|vouch| vouch.device_id == target);
	vouch.unwrap().status
}

/// The devices accepted and rejected in the one completion `voucher` sent.
fn only_completion(voucher: &mut Node) -> (PairingMessage, Vec<Uuid>, Vec<Uuid>) {
	let (_, message) = voucher.sent().expect("the round completes");
	assert!(voucher.sent().is_none(), "one completion");
	let PairingMessage::ProxyPairingComplete {
		accepted_by,
		rejected_by,
		..
	} = &message
	else {
		panic!("expected a completion");
	};
	let accepted = accepted_by
		.iter()
		.map(|device| device.device_info.device_id)
		.collect();
	let rejected = rejected_by.iter().map(|device| device.device_id).collect();
	(message, accepted, rejected)
}

async fn stored(node: &Node, device: Uuid) -> PersistedPairedDevice {
	let persistence = node.registry.read().await.persistence();
	persistence
		.get_paired_device(device)
		.await
		.unwrap()
		.unwrap()
}

/// The reason in the rejection `node` sent to `to`.
fn rejection(node: &mut Node, to: EndpointId) -> String {
	match node.sent() {
		Some((
			node_id,
			PairingMessage::ProxyPairingResponse {
				accepted: false,
				reason: Some(reason),
				..
			},
		)) if node_id == to => reason,
		_ => panic!("expected a rejection"),
	}
}

async fn assert_paired_by_vouch(vouchee: &Node, target: &Node, voucher: Uuid) {
	let near = vouchee.keys_for(target.id()).await.expect("vouchee side");
	let far = target.keys_for(vouchee.id()).await.expect("target side");
	assert!(near.send_key == far.receive_key);
	assert!(near.receive_key == far.send_key);
	for (node, peer) in [(vouchee, target.id()), (target, vouchee.id())] {
		let persistence = node.registry.read().await.persistence();
		let stored = persistence.get_paired_device(peer).await.unwrap().unwrap();
		assert!(matches!(stored.pairing_type, PairingType::Proxied));
		assert_eq!(stored.vouched_by, Some(voucher));
	}
}

/// Run a whole vouch and return the voucher's completion for the vouchee.
async fn vouch(
	voucher: &mut Node,
	vouchee: &Node,
	target: &mut Node,
	session_id: Uuid,
	auto_accept: bool,
) -> PairingMessage {
	target
		.handler
		.set_proxy_config(ProxyPairingConfig {
			auto_accept_vouched: auto_accept,
			..Default::default()
		})
		.await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![target.id()])
		.await
		.unwrap();
	let request = queued_request(voucher, target.id()).await;
	target.receive(request, voucher.node()).await;
	if !auto_accept {
		assert!(target.keys_for(vouchee.id()).await.is_none());
		confirm(&target, session_id, true).await.unwrap();
	}
	let (to, response) = target.sent().expect("target answers the voucher");
	assert_eq!(to, voucher.node());
	voucher.receive(response, target.node()).await;
	let (to, complete) = voucher.sent().expect("voucher completes the vouch");
	assert_eq!(to, vouchee.node());
	complete
}

/// Assert that `node` ignores `message` and its registry stays as it was.
pub(super) async fn assert_refused(
	node: &Node,
	message: PairingMessage,
	from: EndpointId,
	case: &str,
) {
	let before = node.paired().await;
	node.receive(message, from).await;
	// Not assert_eq: the registry holds session keys.
	assert!(before == node.paired().await, "{case}");
}

#[tokio::test]
async fn vouch_completes_on_both_sides() {
	for auto_accept in [true, false] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let mut target = Node::new("target").await;
		pair(&voucher, &target).await;
		let session_id = pair(&voucher, &vouchee).await;

		let complete = vouch(&mut voucher, &vouchee, &mut target, session_id, auto_accept).await;
		vouchee.receive(complete, voucher.node()).await;
		assert_paired_by_vouch(&vouchee, &target, voucher.id()).await;
	}
}

#[tokio::test]
async fn vouch_completes_after_the_vouchee_restarts() {
	let mut voucher = Node::new("voucher").await;
	let mut vouchee = Node::new("vouchee").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	let session_id = pair(&voucher, &vouchee).await;
	vouchee.restart().await;

	let complete = vouch(&mut voucher, &vouchee, &mut target, session_id, true).await;
	vouchee.receive(complete, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &target, voucher.id()).await;
}

#[tokio::test]
async fn vouch_completion_may_arrive_before_the_direct_one() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;

	// Finish the direct pairing on the voucher's side only.
	let session_id = open_session(&voucher, &vouchee).await;
	let (response, expected) = respond(&voucher, &vouchee, session_id).await;
	let completed = answer(&voucher, response, vouchee.node()).await.unwrap();

	let complete = vouch(&mut voucher, &vouchee, &mut target, session_id, true).await;
	tokio::join!(vouchee.receive(complete, voucher.node()), async {
		tokio::time::sleep(std::time::Duration::from_millis(250)).await;
		vouchee
			.handler
			.handle_completion(expected, completed)
			.await
			.unwrap();
	});
	assert_paired_by_vouch(&vouchee, &target, voucher.id()).await;
}

#[tokio::test]
async fn completion_requires_the_paired_voucher() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let second = Node::new("second").await;
	let session_id = pair(&voucher, &vouchee).await;
	pair(&second, &vouchee).await;
	let added = other_device("added").await;
	let unpaired = NetworkIdentity::new().await.unwrap().node_id();

	for (from, named, case) in [
		(unpaired, voucher.id(), "unpaired sender"),
		(unpaired, Uuid::new_v4(), "unpaired sender and voucher"),
		(second.node(), voucher.id(), "sender is not the voucher"),
		(second.node(), second.id(), "session has another voucher"),
		(voucher.node(), second.id(), "voucher names another device"),
	] {
		let message = completion(session_id, named, vec![entry(&added)]);
		assert_refused(&vouchee, message, from, case).await;
	}

	// None of those used up the session.
	let message = completion(session_id, voucher.id(), vec![entry(&added)]);
	vouchee.receive(message, voucher.node()).await;
	assert!(vouchee.keys_for(added.device_id).await.is_some());
}

#[tokio::test]
async fn completion_requires_a_trusted_direct_voucher() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;
	let added = other_device("added").await;
	let message = completion(session_id, voucher.id(), vec![entry(&added)]);

	let persistence = vouchee.registry.read().await.persistence();
	for level in [TrustLevel::Unreliable, TrustLevel::Blocked] {
		persistence
			.set_device_trust_level(voucher.id(), level)
			.await
			.unwrap();
		assert_refused(&vouchee, message.clone(), voucher.node(), "trust level").await;
	}

	vouchee.register(&voucher.info, PairingType::Proxied).await;
	assert_refused(&vouchee, message, voucher.node(), "proxied voucher").await;
}

#[tokio::test]
async fn completion_requires_a_waiting_session() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;
	let first = other_device("first").await;
	let later = other_device("later").await;

	let unknown = completion(Uuid::new_v4(), voucher.id(), vec![entry(&later)]);
	assert_refused(&vouchee, unknown, voucher.node(), "unknown session").await;

	let message = completion(session_id, voucher.id(), vec![entry(&first)]);
	vouchee.receive(message, voucher.node()).await;
	assert!(vouchee.keys_for(first.device_id).await.is_some());
	let again = completion(session_id, voucher.id(), vec![entry(&later)]);
	assert_refused(&vouchee, again, voucher.node(), "used session").await;

	// The voucher's own side of the session is not waiting for a completion.
	let own = completion(session_id, vouchee.id(), vec![entry(&later)]);
	assert_refused(&voucher, own, vouchee.node(), "not the vouchee").await;
}

#[tokio::test]
async fn completion_requires_an_unexpired_session() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;

	let path = vouchee.dir.path().join("networking/vouching_queue.db");
	let db = sea_orm::Database::connect(format!("sqlite://{}", path.display()))
		.await
		.unwrap();
	let _ = sea_orm::ConnectionTrait::execute_unprepared(
		&db,
		"UPDATE expected_completions SET expires_at = 1",
	)
	.await;

	let added = other_device("added").await;
	let message = completion(session_id, voucher.id(), vec![entry(&added)]);
	assert_refused(&vouchee, message, voucher.node(), "expired session").await;
}

#[tokio::test]
async fn completion_registers_only_new_devices() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;
	let known = other_device("known").await;
	vouchee.register(&known, PairingType::Direct).await;
	let valid = other_device("valid").await;

	let with_id = |id: Uuid| {
		let mut info = valid.clone();
		info.device_id = id;
		info
	};
	let with_node = |from: &DeviceInfo| {
		let mut info = valid.clone();
		info.device_id = Uuid::new_v4();
		info.network_fingerprint = from.network_fingerprint.clone();
		info
	};
	let mut mixed_up = with_node(&known);
	mixed_up.device_id = voucher.id();
	let mut unreadable_node = valid.clone();
	unreadable_node.device_id = Uuid::new_v4();
	unreadable_node.network_fingerprint.node_id = "not a node".to_string();
	let other = other_device("other").await;
	let mut same_keys = entry(&other);
	same_keys.session_keys.send_key = same_keys.session_keys.receive_key.clone();

	for (bad, case) in [
		(entry(&with_id(known.device_id)), "paired id, new node"),
		(entry(&with_node(&known)), "paired node, new id"),
		(entry(&mixed_up), "paired id, another paired node"),
		(entry(&with_id(voucher.id())), "the voucher's id"),
		(entry(&with_id(vouchee.id())), "this device's id"),
		(entry(&with_node(&vouchee.info)), "this device's node"),
		(entry(&unreadable_node), "unreadable node"),
		(same_keys, "identical keys"),
	] {
		let alone = completion(session_id, voucher.id(), vec![bad.clone()]);
		assert_refused(&vouchee, alone, voucher.node(), case).await;
		// A valid entry beside it is not registered either.
		let mixed = completion(session_id, voucher.id(), vec![entry(&valid), bad]);
		assert_refused(&vouchee, mixed, voucher.node(), case).await;
	}
	for (second, case) in [
		(valid.clone(), "same device twice"),
		(with_node(&valid), "same node twice"),
	] {
		let entries = vec![entry(&valid), entry(&second)];
		let message = completion(session_id, voucher.id(), entries);
		assert_refused(&vouchee, message, voucher.node(), case).await;
	}

	let message = completion(session_id, voucher.id(), vec![entry(&valid)]);
	vouchee.receive(message, voucher.node()).await;
	assert!(vouchee.keys_for(valid.device_id).await.is_some());
}

#[tokio::test]
async fn vouch_response_must_come_from_its_target() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let target = Node::new("target").await;
	let second = Node::new("second").await;
	pair(&voucher, &target).await;
	pair(&voucher, &second).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![target.id()])
		.await
		.unwrap();

	let answer = |device: Uuid, accepted: bool| PairingMessage::ProxyPairingResponse {
		session_id,
		accepting_device_id: device,
		accepted,
		reason: None,
	};
	let unpaired = NetworkIdentity::new().await.unwrap().node_id();
	for (device, from) in [
		(target.id(), unpaired),
		(target.id(), second.node()),
		(target.id(), vouchee.node()),
		(second.id(), second.node()),
	] {
		for accepted in [true, false] {
			voucher.receive(answer(device, accepted), from).await;
			let session = voucher
				.handler
				.get_vouching_session(session_id)
				.await
				.unwrap();
			assert_eq!(session.vouches.len(), 1);
			assert!(matches!(session.vouches[0].status, VouchStatus::Queued));
			assert!(voucher.sent().is_none());
		}
	}

	voucher
		.receive(answer(target.id(), true), target.node())
		.await;
	assert!(matches!(
		voucher.sent(),
		Some((_, PairingMessage::ProxyPairingComplete { .. }))
	));
}

#[tokio::test]
async fn joiner_ignores_direct_messages_on_other_streams() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let other = other_device("other").await;
	let from = other.network_fingerprint.node_id.parse().unwrap();
	let before = joiner.paired().await;

	let challenge = PairingMessage::Challenge {
		session_id,
		challenge: vec![5; 32],
		device_info: other,
		confirms_code: true,
	};
	joiner.receive(challenge, from).await;
	for success in [true, false] {
		let complete = PairingMessage::Complete {
			session_id,
			success,
			reason: None,
			confirmation: None,
		};
		joiner.receive(complete, from).await;
	}

	assert!(before == joiner.paired().await);
	let sessions = joiner.handler.get_active_sessions().await;
	assert!(matches!(sessions[0].state, PairingState::Scanning));
}

#[tokio::test]
async fn direct_messages_must_match_their_sender() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;
	let session_id = open_session(&initiator, &joiner).await;

	// A request carries its sender's key.
	let request = pairing_request(session_id, &joiner);
	let answer = initiator
		.handler
		.handle_pairing_message(request.clone(), second.node())
		.await;
	assert!(answer.is_err());

	let (response, _) = respond(&initiator, &joiner, session_id).await;
	let mut from_second = response.clone();
	if let PairingMessage::Response { device_info, .. } = &mut from_second {
		*device_info = second.info.clone();
	}
	assert_refused(&initiator, from_second.clone(), second.node(), "sender").await;
	assert_refused(&initiator, from_second, joiner.node(), "device info").await;

	initiator.receive(response, joiner.node()).await;
	assert!(initiator.keys_for(joiner.id()).await.is_some());
}

#[tokio::test]
async fn pairing_request_requires_an_open_session() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;

	// Unknown to this device.
	let request = pairing_request(Uuid::new_v4(), &second);
	let answer = initiator
		.handler
		.handle_pairing_message(request, second.node())
		.await;
	assert!(answer.is_err());
	assert!(initiator.handler.get_active_sessions().await.is_empty());

	// Joined by this device, then finished on both.
	let session_id = open_session(&initiator, &joiner).await;
	let request = pairing_request(session_id, &second);
	let answer = joiner
		.handler
		.handle_pairing_message(request, second.node())
		.await;
	assert!(answer.is_err());

	let session_id = pair(&initiator, &joiner).await;
	for node in [&initiator, &joiner] {
		let request = pairing_request(session_id, &second);
		let answer = node
			.handler
			.handle_pairing_message(request, second.node())
			.await;
		assert!(answer.is_err());
	}
}

#[tokio::test]
async fn joiner_requires_the_initiators_own_device_info() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let other = other_device("other").await;

	let (mut near, far) = tokio::io::duplex(64 * 1024);
	for message in [
		PairingMessage::Challenge {
			session_id,
			challenge: vec![5; 32],
			device_info: other,
			confirms_code: true,
		},
		PairingMessage::Complete {
			session_id,
			success: true,
			reason: None,
			confirmation: None,
		},
	] {
		let data = serde_json::to_vec(&message).unwrap();
		near.write_all(&(data.len() as u32).to_be_bytes())
			.await
			.unwrap();
		near.write_all(&data).await.unwrap();
	}
	let (recv, send) = tokio::io::split(far);
	let before = joiner.paired().await;
	let result = joiner
		.handler
		.join_over_stream(session_id, send, recv, initiator.node())
		.await;
	assert!(result.is_err());
	assert!(before == joiner.paired().await);
}

#[tokio::test]
async fn vouch_request_must_name_a_new_device() {
	let voucher = Node::new("voucher").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;
	let valid = other_device("valid").await;
	let mut own_id = valid.clone();
	own_id.device_id = target.id();
	let mut voucher_node = valid.clone();
	voucher_node.network_fingerprint = voucher.info.network_fingerprint.clone();

	let request = |info: &DeviceInfo| vouch_request(&voucher, info);
	assert_refused(&target, request(&own_id), voucher.node(), "own id").await;
	assert_refused(
		&target,
		request(&voucher_node),
		voucher.node(),
		"known node",
	)
	.await;

	target.receive(request(&valid), voucher.node()).await;
	assert!(target.keys_for(valid.device_id).await.is_some());
}

#[tokio::test]
async fn vouching_ends_once_a_device_has_accepted() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut target = Node::new("target").await;
	let second = Node::new("second").await;
	pair(&voucher, &target).await;
	pair(&voucher, &second).await;
	let session_id = pair(&voucher, &vouchee).await;
	let answer = |device: Uuid, accepted: bool| PairingMessage::ProxyPairingResponse {
		session_id,
		accepting_device_id: device,
		accepted,
		reason: None,
	};

	// A round that no device accepted can be repeated.
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![second.id()])
		.await
		.unwrap();
	voucher
		.receive(answer(second.id(), false), second.node())
		.await;
	let (_, complete) = voucher.sent().expect("the round completes");
	vouchee.receive(complete, voucher.node()).await;

	let complete = vouch(&mut voucher, &vouchee, &mut target, session_id, true).await;
	vouchee.receive(complete, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &target, voucher.id()).await;

	// A repeated answer does not open the session again.
	for repeated in [None, Some(false)] {
		if let Some(accepted) = repeated {
			voucher
				.receive(answer(target.id(), accepted), target.node())
				.await;
		}
		let error = voucher
			.handler
			.start_proxy_vouching(session_id, vec![second.id()])
			.await
			.expect_err("the session is finished");
		assert!(error.to_string().contains("already accepted a vouch"));
		let queue = voucher.handler.vouching_queue.read().await.clone().unwrap();
		assert!(queue.list_entries().await.unwrap().is_empty());
		assert!(voucher.sent().is_none());
		let session = voucher.handler.get_vouching_session(session_id).await;
		assert_eq!(session.unwrap().vouches[0].device_id, target.id());
	}
}

#[tokio::test]
async fn vouching_round_is_not_replaced_after_an_acceptance() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut first = Node::new("first").await;
	let mut second = Node::new("second").await;
	pair(&voucher, &first).await;
	pair(&voucher, &second).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![first.id(), second.id()])
		.await
		.unwrap();

	let request = queued_request(&voucher, first.id()).await;
	first.receive(request, voucher.node()).await;
	let (_, response) = first.sent().unwrap();
	voucher.receive(response, first.node()).await;
	let again = voucher
		.handler
		.start_proxy_vouching(session_id, vec![second.id()])
		.await;
	assert!(again.is_err());

	// The round still finishes for both devices.
	let request = queued_request(&voucher, second.id()).await;
	second.receive(request, voucher.node()).await;
	let (_, response) = second.sent().unwrap();
	voucher.receive(response, second.node()).await;
	let (_, complete) = voucher.sent().expect("the round completes");
	vouchee.receive(complete, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &first, voucher.id()).await;
	assert_paired_by_vouch(&vouchee, &second, voucher.id()).await;
}

#[tokio::test]
async fn completion_keeps_devices_already_paired() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut first = Node::new("first").await;
	let mut second = Node::new("second").await;
	pair(&voucher, &first).await;
	pair(&voucher, &second).await;
	pair(&first, &vouchee).await;
	let session_id = pair(&voucher, &vouchee).await;

	// Only the vouchee still lists the first device.
	{
		let mut registry = first.registry.write().await;
		registry.revoke_device(vouchee.id()).await.unwrap();
	}
	let persistence = vouchee.registry.read().await.persistence();
	persistence
		.set_device_trust_level(first.id(), TrustLevel::Unreliable)
		.await
		.unwrap();

	// With no new device, nothing changes and the session stays open.
	let only_known = completion(session_id, voucher.id(), vec![entry(&first.info)]);
	assert_refused(&vouchee, only_known, voucher.node(), "no new device").await;

	voucher
		.handler
		.start_proxy_vouching(session_id, vec![first.id(), second.id()])
		.await
		.unwrap();
	let first_id = first.id();
	for target in [&mut first, &mut second] {
		let request = queued_request(&voucher, target.id()).await;
		target.receive(request, voucher.node()).await;
		if target.id() == first_id {
			// It unpaired the vouchee, so it is asked.
			confirm(target, session_id, true).await.unwrap();
		}
		let (_, response) = target.sent().unwrap();
		voucher.receive(response, target.node()).await;
	}
	let (_, complete) = voucher.sent().expect("the round completes");
	let PairingMessage::ProxyPairingComplete { accepted_by, .. } = &complete else {
		panic!("expected a completion");
	};
	assert_eq!(accepted_by.len(), 2);

	let (memory, disk) = vouchee.paired().await;
	vouchee.receive(complete, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &second, voucher.id()).await;
	let (memory_after, disk_after) = vouchee.paired().await;
	assert!(memory[&first.id()] == memory_after[&first.id()]);
	assert!(disk[&first.id()] == disk_after[&first.id()]);
}

#[tokio::test]
async fn vouch_rejection_does_not_hold_the_registry() {
	let voucher = Node::new("voucher").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	let known = other_device("known").await;
	target.register(&known, PairingType::Direct).await;

	let request = vouch_request(&voucher, &known);
	receive_between_writers(&target, request, voucher.node(), None).await;
	assert_eq!(
		rejection(&mut target, voucher.node()),
		"Device already paired"
	);
}

#[tokio::test]
async fn confirmation_repeats_the_vouch_checks() {
	let voucher = Node::new("voucher").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	target
		.handler
		.set_proxy_config(ProxyPairingConfig {
			auto_accept_vouched: false,
			..Default::default()
		})
		.await;

	// The device pairs directly while the prompt is open.
	let vouchee = other_device("vouchee").await;
	let request = vouch_request(&voucher, &vouchee);
	let PairingMessage::ProxyPairingRequest { session_id, .. } = &request else {
		unreachable!();
	};
	let session_id = *session_id;
	target.receive(request, voucher.node()).await;
	target.register(&vouchee, PairingType::Direct).await;
	let before = target.paired().await;
	let confirmed = confirm(&target, session_id, true).await;
	assert!(before == target.paired().await);
	assert!(confirmed.is_err());
	assert_eq!(
		rejection(&mut target, voucher.node()),
		"Device already paired"
	);

	// The voucher loses its trust while the prompt is open.
	let vouchee = other_device("vouchee").await;
	let request = vouch_request(&voucher, &vouchee);
	let PairingMessage::ProxyPairingRequest { session_id, .. } = &request else {
		unreachable!();
	};
	let session_id = *session_id;
	target.receive(request, voucher.node()).await;
	let persistence = target.registry.read().await.persistence();
	persistence
		.set_device_trust_level(voucher.id(), TrustLevel::Blocked)
		.await
		.unwrap();
	let before = target.paired().await;
	let confirmed = confirm(&target, session_id, true).await;
	assert!(before == target.paired().await);
	assert!(confirmed.is_err());
	assert_eq!(
		rejection(&mut target, voucher.node()),
		"Voucher not trusted for proxy pairing"
	);
}

#[tokio::test]
async fn automatic_acceptance_keeps_a_direct_pairing() {
	let voucher = Node::new("voucher").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;

	// Pair the device directly at each point where the handler lets go of
	// the registry.
	let mut turns = 0;
	loop {
		let vouchee = other_device("vouchee").await;
		let request = vouch_request(&voucher, &vouchee);
		let pair = Some((turns, Change::Pair(&vouchee)));
		if !receive_between_writers(&target, request, voucher.node(), pair).await {
			break;
		}
		let kept = stored(&target, vouchee.device_id).await;
		assert!(
			matches!(kept.pairing_type, PairingType::Direct),
			"turn {turns}"
		);
		assert!(kept.session_keys.send_key == keys(9).send_key);
		turns += 1;
	}
	assert!(turns >= 3, "only {turns} turns");
}

#[tokio::test]
async fn automatic_acceptance_requires_a_trusted_voucher() {
	let voucher = Node::new("voucher").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	let persistence = target.registry.read().await.persistence();

	// The trust changes before each of the handler's three uses of the
	// registry, the last of which stores the device.
	for turn in 0..3 {
		persistence
			.set_device_trust_level(voucher.id(), TrustLevel::Trusted)
			.await
			.unwrap();
		let vouchee = other_device("vouchee").await;
		let request = vouch_request(&voucher, &vouchee);
		let change = Some((turn, Change::Trust(voucher.id(), TrustLevel::Blocked)));
		assert!(receive_between_writers(&target, request, voucher.node(), change).await);
		let (memory, disk) = target.paired().await;
		assert!(!memory.contains_key(&vouchee.device_id), "turn {turn}");
		assert!(!disk.contains_key(&vouchee.device_id), "turn {turn}");
		assert_eq!(
			rejection(&mut target, voucher.node()),
			"Voucher not trusted for proxy pairing",
			"turn {turn}"
		);
	}
}

#[tokio::test]
async fn completion_with_one_conflict_changes_nothing() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;
	let known = other_device("known").await;
	let other = other_device("other").await;
	vouchee.register(&known, PairingType::Direct).await;
	vouchee.register(&other, PairingType::Direct).await;
	let new = other_device("new").await;
	let mut conflicting = other_device("conflicting").await;
	conflicting.device_id = other.device_id;

	let entries = [entry(&known), entry(&new), entry(&conflicting)];
	for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
		let entries = order.map(|at| entries[at].clone()).to_vec();
		let message = completion(session_id, voucher.id(), entries);
		assert_refused(&vouchee, message, voucher.node(), "one conflict").await;
	}

	// The session still takes a completion without the conflict.
	let message = completion(session_id, voucher.id(), vec![entry(&known), entry(&new)]);
	vouchee.receive(message, voucher.node()).await;
	assert!(vouchee.keys_for(new.device_id).await.is_some());
}

#[tokio::test]
async fn acceptance_after_unreachable_is_ignored() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let first = Node::new("first").await;
	let mut second = Node::new("second").await;
	pair(&voucher, &first).await;
	pair(&voucher, &second).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![first.id(), second.id()])
		.await
		.unwrap();

	// The first device's request went unanswered for a day.
	let queue = voucher.handler.vouching_queue.read().await.clone().unwrap();
	let sent_at = chrono::Utc::now() - chrono::Duration::days(1);
	queue
		.update_status(
			session_id,
			first.id(),
			VouchQueueStatus::Waiting,
			1,
			Some(sent_at),
		)
		.await
		.unwrap();
	voucher.handler.process_vouching_queue().await.unwrap();
	let status = vouch_status(&voucher, session_id, first.id()).await;
	assert!(matches!(status, VouchStatus::Unreachable));

	let bus = Arc::new(EventBus::default());
	let mut events = bus.subscribe();
	voucher.handler.set_event_bus(bus).await;
	voucher
		.receive(vouch_answer(session_id, first.id(), true), first.node())
		.await;
	let status = vouch_status(&voucher, session_id, first.id()).await;
	assert!(matches!(status, VouchStatus::Unreachable));
	assert!(events.try_recv().is_err(), "nothing changed");
	assert!(voucher.sent().is_none());

	voucher
		.receive(vouch_answer(session_id, second.id(), false), second.node())
		.await;
	let (message, accepted, rejected) = only_completion(&mut voucher);
	assert!(accepted.is_empty());
	assert_eq!(rejected, [first.id(), second.id()]);
	vouchee.receive(message, voucher.node()).await;

	// No device was accepted, so the session takes another round.
	let complete = vouch(&mut voucher, &vouchee, &mut second, session_id, true).await;
	vouchee.receive(complete, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &second, voucher.id()).await;
}

#[tokio::test]
async fn acceptance_before_waiting_is_kept() {
	for others in [0, 1] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let mut first = Node::new("first").await;
		let second = Node::new("second").await;
		pair(&voucher, &first).await;
		pair(&voucher, &second).await;
		let session_id = pair(&voucher, &vouchee).await;
		let targets = [first.id(), second.id()][..=others].to_vec();
		voucher
			.handler
			.start_proxy_vouching(session_id, targets)
			.await
			.unwrap();
		let request = queued_request(&voucher, first.id()).await;
		first.receive(request, voucher.node()).await;
		let (_, response) = first.sent().unwrap();
		voucher.receive(response, first.node()).await;

		// The two writes that follow sending a request, made after its answer.
		let bus = Arc::new(EventBus::default());
		let mut events = bus.subscribe();
		voucher.handler.set_event_bus(bus).await;
		let queue = voucher.handler.vouching_queue.read().await.clone().unwrap();
		queue
			.update_status(
				session_id,
				first.id(),
				VouchQueueStatus::Waiting,
				1,
				Some(chrono::Utc::now()),
			)
			.await
			.unwrap();
		voucher
			.handler
			.update_vouch_status(session_id, first.id(), VouchStatus::Waiting, None)
			.await
			.unwrap();
		let status = vouch_status(&voucher, session_id, first.id()).await;
		assert!(matches!(status, VouchStatus::Accepted));
		assert!(events.try_recv().is_err(), "nothing changed");
		let queued = queue.list_entries().await.unwrap();
		assert!(queued
			.iter()
			.all(|queued| queued.target_device_id != first.id()));
		let again = voucher
			.handler
			.start_proxy_vouching(session_id, vec![second.id()])
			.await;
		assert!(again.is_err());

		if others > 0 {
			voucher
				.receive(vouch_answer(session_id, second.id(), false), second.node())
				.await;
		}
		let (message, accepted, _) = only_completion(&mut voucher);
		assert_eq!(accepted, [first.id()]);
		vouchee.receive(message, voucher.node()).await;
		assert_paired_by_vouch(&vouchee, &first, voucher.id()).await;
	}
}

#[tokio::test]
async fn rejection_after_acceptance_is_ignored() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut first = Node::new("first").await;
	let second = Node::new("second").await;
	pair(&voucher, &first).await;
	pair(&voucher, &second).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![first.id(), second.id()])
		.await
		.unwrap();
	let request = queued_request(&voucher, first.id()).await;
	first.receive(request, voucher.node()).await;
	let (_, response) = first.sent().unwrap();
	voucher.receive(response, first.node()).await;

	let bus = Arc::new(EventBus::default());
	let mut events = bus.subscribe();
	voucher.handler.set_event_bus(bus).await;
	voucher
		.receive(vouch_answer(session_id, first.id(), false), first.node())
		.await;
	let status = vouch_status(&voucher, session_id, first.id()).await;
	assert!(matches!(status, VouchStatus::Accepted));
	let kept = voucher.handler.vouching_keys.read().await;
	assert!(kept.contains_key(&(session_id, first.id())), "keys");
	drop(kept);
	assert!(events.try_recv().is_err(), "nothing changed");

	voucher
		.receive(vouch_answer(session_id, second.id(), false), second.node())
		.await;
	let (message, accepted, rejected) = only_completion(&mut voucher);
	assert_eq!(accepted, [first.id()]);
	assert_eq!(rejected, [second.id()]);
	vouchee.receive(message, voucher.node()).await;
	assert_paired_by_vouch(&vouchee, &first, voucher.id()).await;
}

#[tokio::test]
async fn another_round_starts_with_fresh_statuses() {
	// The first round is replaced while one device is pending, or once both
	// have rejected.
	for finished in [false, true] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let mut first = Node::new("first").await;
		let mut second = Node::new("second").await;
		pair(&voucher, &first).await;
		pair(&voucher, &second).await;
		let session_id = pair(&voucher, &vouchee).await;
		let targets = vec![first.id(), second.id()];
		voucher
			.handler
			.start_proxy_vouching(session_id, targets.clone())
			.await
			.unwrap();
		voucher
			.receive(vouch_answer(session_id, first.id(), false), first.node())
			.await;
		if finished {
			voucher
				.receive(vouch_answer(session_id, second.id(), false), second.node())
				.await;
			let (message, accepted, _) = only_completion(&mut voucher);
			assert!(accepted.is_empty());
			vouchee.receive(message, voucher.node()).await;
		}

		let session = voucher
			.handler
			.start_proxy_vouching(session_id, targets.clone())
			.await
			.unwrap();
		assert_eq!(session.vouches.len(), 2);
		assert!(session
			.vouches
			.iter()
			.all(|vouch| matches!(vouch.status, VouchStatus::Queued)));
		for target in [&mut first, &mut second] {
			let request = queued_request(&voucher, target.id()).await;
			target.receive(request, voucher.node()).await;
			let (_, response) = target.sent().unwrap();
			voucher.receive(response, target.node()).await;
		}
		let (message, accepted, _) = only_completion(&mut voucher);
		assert_eq!(accepted, targets);
		vouchee.receive(message, voucher.node()).await;
		assert_paired_by_vouch(&vouchee, &first, voucher.id()).await;
		assert_paired_by_vouch(&vouchee, &second, voucher.id()).await;
	}
}

/// Connect `node` to `target` over loopback, until `node` counts it as
/// connected. The connection lasts as long as what is returned.
async fn reach(node: &mut Node, target: &Node) -> (Endpoint, Connection) {
	let remote = confirmation_tests::loopback_endpoint(target, 8).await;
	node.handler.endpoint = Some(confirmation_tests::loopback_endpoint(node, 8).await);
	let far = confirmation_tests::connect(node, &remote).await;
	let local = node.handler.endpoint.as_ref().unwrap();
	let mut path = local.conn_type(target.node()).unwrap();
	let connected = async {
		while local.latency(target.node()).is_none() {
			path.updated().await.unwrap();
		}
	};
	tokio::time::timeout(std::time::Duration::from_secs(30), connected)
		.await
		.expect("the target is connected");
	(remote, far)
}

async fn queued(node: &Node) -> Vec<VouchingQueueEntry> {
	let queue = node.handler.vouching_queue.read().await.clone().unwrap();
	queue.list_entries().await.unwrap()
}

#[tokio::test]
async fn revoking_a_device_drops_its_queued_vouches() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let other = Node::new("other").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;
	let revoked = pair(&voucher, &vouchee).await;
	let kept = pair(&voucher, &other).await;
	for session_id in [revoked, kept] {
		let targets = vec![target.id()];
		let handler = &voucher.handler;
		handler
			.start_proxy_vouching(session_id, targets)
			.await
			.unwrap();
	}
	assert_eq!(queued(&voucher).await.len(), 2);

	let ids = {
		let mut registry = voucher.registry.write().await;
		registry.revoke_device(vouchee.id()).await.unwrap()
	};
	voucher.handler.forget_devices(&ids).await.unwrap();
	assert_eq!(queued(&voucher).await.len(), 1);
	let handler = &voucher.handler;
	assert!(handler.get_vouching_session(revoked).await.is_none());
	assert!(handler.get_vouching_session(kept).await.is_some());
	assert!(!handler.active_sessions.read().await.contains_key(&revoked));
	let keys: Vec<_> = handler.vouching_keys.read().await.keys().copied().collect();
	assert_eq!(keys, [(kept, target.id())]);

	// Only the other device's vouch goes out.
	let _connection = reach(&mut voucher, &target).await;
	voucher.handler.process_vouching_queue().await.unwrap();
	let (_, message) = voucher.sent().expect("the other vouch is sent");
	assert!(matches!(
		message,
		PairingMessage::ProxyPairingRequest { session_id, .. } if session_id == kept
	));
	assert!(voucher.sent().is_none());

	voucher.restart().await;
	let left = queued(&voucher).await;
	assert_eq!(left.len(), 1);
	assert_eq!(left[0].session_id, kept);
}

#[tokio::test]
async fn a_vouch_left_in_the_queue_is_not_sent_for_an_unpaired_device() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;
	let session_id = pair(&voucher, &vouchee).await;
	let targets = vec![target.id()];
	voucher
		.handler
		.start_proxy_vouching(session_id, targets.clone())
		.await
		.unwrap();
	let _connection = reach(&mut voucher, &target).await;

	// Revoked without the cleanup, as when that fails.
	{
		let mut registry = voucher.registry.write().await;
		registry.revoke_device(vouchee.id()).await.unwrap();
	}
	let left = queued(&voucher).await;
	assert_eq!(left.len(), 1);
	let sent = voucher.handler.send_vouch(target.node(), &left[0]).await;
	assert!(!sent.unwrap());
	voucher.handler.process_vouching_queue().await.unwrap();
	assert!(voucher.sent().is_none());
	assert!(queued(&voucher).await.is_empty());

	let again = voucher
		.handler
		.start_proxy_vouching(session_id, targets)
		.await;
	assert!(again.is_err());
	assert!(voucher.sent().is_none());
}

#[tokio::test]
async fn a_vouch_for_a_paired_device_is_sent() {
	// Queued while the target is away, or sent at once.
	for at_once in [false, true] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let target = Node::new("target").await;
		pair(&voucher, &target).await;
		let session_id = pair(&voucher, &vouchee).await;
		let mut connection = None;
		if at_once {
			connection = Some(reach(&mut voucher, &target).await);
		}
		voucher
			.handler
			.start_proxy_vouching(session_id, vec![target.id()])
			.await
			.unwrap();
		if !at_once {
			assert!(voucher.sent().is_none());
			connection = Some(reach(&mut voucher, &target).await);
			voucher.handler.process_vouching_queue().await.unwrap();
		}
		let (node, request) = voucher.sent().expect("the vouch is sent");
		assert_eq!(node, target.node());
		target.receive(request, voucher.node()).await;
		assert!(target.keys_for(vouchee.id()).await.is_some());
		drop(connection);
	}
}

/// A target that paired `voucher` and then unpaired the returned device.
async fn target_without(voucher: &Node) -> (Node, DeviceInfo) {
	let target = Node::new("target").await;
	pair(voucher, &target).await;
	let removed = other_device("removed").await;
	target.register(&removed, PairingType::Direct).await;
	assert!(target.revoke(removed.device_id).await);
	(target, removed)
}

/// Deliver a vouch for `info`. Returns its session and whether the device was
/// accepted at once; if not, the target must be asking about it.
async fn deliver(voucher: &Node, target: &mut Node, info: &DeviceInfo) -> (Uuid, bool) {
	let request = vouch_request(voucher, info);
	let PairingMessage::ProxyPairingRequest { session_id, .. } = &request else {
		unreachable!();
	};
	let session_id = *session_id;
	target.receive(request, voucher.node()).await;
	let accepted = target.keys_for(info.device_id).await.is_some();
	let pending = target.handler.pending_proxy_confirmations.read().await;
	assert_eq!(pending.contains_key(&session_id), !accepted);
	drop(pending);
	assert_eq!(target.sent().is_some(), accepted, "only an answer is sent");
	(session_id, accepted)
}

#[tokio::test]
async fn a_vouch_for_an_unpaired_device_asks_first() {
	let voucher = Node::new("voucher").await;
	let (mut target, removed) = target_without(&voucher).await;
	let mut same_node = removed.clone();
	same_node.device_id = Uuid::new_v4();
	let mut same_id = other_device("same id").await;
	same_id.device_id = removed.device_id;

	for restarted in [false, true] {
		if restarted {
			target.restart_registry().await;
		}
		for info in [&removed, &same_node, &same_id] {
			assert!(!deliver(&voucher, &mut target, info).await.1);
		}
		// Others are still accepted at once.
		let other = other_device("other").await;
		assert!(deliver(&voucher, &mut target, &other).await.1);
	}

	// Accepting it here pairs it, and settles the matter.
	let (session_id, _) = deliver(&voucher, &mut target, &removed).await;
	let confirmed = confirm(&target, session_id, true).await;
	confirmed.unwrap();
	target.restart_registry().await;
	assert!(target.keys_for(removed.device_id).await.is_some());
	let registry = target.registry.read().await;
	assert!(!registry.vouch_needs_confirmation(&removed).await);
}

#[tokio::test]
async fn a_vouch_asks_first_when_the_record_cannot_be_read() {
	let voucher = Node::new("voucher").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	let info = other_device("vouchee").await;
	let node = &info.network_fingerprint.node_id;
	for key in [
		format!("revoked_node_{node}"),
		format!("revoked_device_{}", info.device_id),
	] {
		target.keys.set_fault(Access::Read, &key, true);
		assert!(!deliver(&voucher, &mut target, &info).await.1, "{key}");
		target.keys.set_fault(Access::Read, &key, false);
	}
	assert!(deliver(&voucher, &mut target, &info).await.1);
}

#[tokio::test]
async fn unpairing_reports_a_record_it_could_not_write() {
	let voucher = Node::new("voucher").await;
	for restarted in [false, true] {
		let mut target = Node::new("target").await;
		pair(&voucher, &target).await;
		let info = other_device("removed").await;
		target.register(&info, PairingType::Direct).await;
		let key = format!("revoked_node_{}", info.network_fingerprint.node_id);

		target.keys.set_fault(Access::Write, &key, true);
		assert!(!target.revoke(info.device_id).await);
		assert!(!target.revoke(info.device_id).await, "it still fails");
		assert!(!target.paired().await.1.contains_key(&info.device_id));
		if restarted {
			target.restart_registry().await;
		}
		assert!(!deliver(&voucher, &mut target, &info).await.1);

		// Repeating it saves the node, even when only the ID was saved before.
		target.keys.set_fault(Access::Write, &key, false);
		assert!(target.revoke(info.device_id).await);
		assert!(target.keys.get_secret(&key).await.is_ok());
	}
}

/// The same device, as a vouch might name it after it got a new ID.
fn under_new_id(info: &DeviceInfo) -> DeviceInfo {
	let mut info = info.clone();
	info.device_id = Uuid::new_v4();
	info
}

#[tokio::test]
async fn unpairing_survives_a_restart_when_its_record_could_not_be_written() {
	let voucher = Node::new("voucher").await;
	let mut target = Node::new("target").await;
	pair(&voucher, &target).await;
	let info = other_device("removed").await;
	target.register(&info, PairingType::Direct).await;
	let keys = [
		format!("revoked_node_{}", info.network_fingerprint.node_id),
		format!("revoked_device_{}", info.device_id),
	];
	for key in &keys {
		target.keys.set_fault(Access::Write, key, true);
	}
	assert!(!target.revoke(info.device_id).await);

	target.restart_registry().await;
	assert!(target.keys_for(info.device_id).await.is_none());
	let registry = target.registry.read().await;
	assert!(registry.get_device_state(info.device_id).is_none());
	drop(registry);
	assert!(!deliver(&voucher, &mut target, &under_new_id(&info)).await.1);
	let mut same_id = other_device("same id").await;
	same_id.device_id = info.device_id;
	assert!(!deliver(&voucher, &mut target, &same_id).await.1);
	assert!(!target.revoke(info.device_id).await, "nothing is recorded");

	// The saved pairing still leads to the node.
	for key in &keys {
		target.keys.set_fault(Access::Write, key, false);
	}
	assert!(target.revoke(info.device_id).await);
	target.restart_registry().await;
	assert!(!deliver(&voucher, &mut target, &under_new_id(&info)).await.1);
}

#[tokio::test]
async fn pairing_again_under_a_new_id_clears_what_a_failed_removal_left() {
	let target = Node::new("target").await;
	let info = other_device("removed").await;
	target.register(&info, PairingType::Direct).await;
	let key = format!("revoked_node_{}", info.network_fingerprint.node_id);
	target.keys.set_fault(Access::Write, &key, true);
	assert!(!target.revoke(info.device_id).await);
	target.keys.set_fault(Access::Write, &key, false);

	let renamed = under_new_id(&info);
	target.register(&renamed, PairingType::Direct).await;
	target.restart_registry().await;
	assert!(target.keys_for(renamed.device_id).await.is_some());
	assert!(target.keys_for(info.device_id).await.is_none());
	let record = format!("paired_device_{}", info.device_id);
	assert!(target.keys.get_secret(&record).await.is_err());
}

#[tokio::test]
async fn unpairing_ends_access_when_every_write_fails() {
	let target = Node::new("target").await;
	let info = other_device("removed").await;
	target.register(&info, PairingType::Direct).await;
	let node = info.network_fingerprint.node_id.parse().unwrap();
	for key in [
		format!("revoked_node_{node}"),
		format!("revoked_device_{}", info.device_id),
		format!("paired_device_{}", info.device_id),
		"paired_devices_list".to_string(),
	] {
		target.keys.set_fault(Access::Write, &key, true);
	}
	let lease = target.registry.read().await.lease_for_node(node).unwrap();

	assert!(!target.revoke(info.device_id).await);
	assert!(!lease.is_active());
	let registry = target.registry.read().await;
	assert!(registry.lease_for_node(node).is_none());
	let reconnect = registry.get_auto_reconnect_devices().await.unwrap();
	assert!(reconnect.is_empty());
}

#[tokio::test]
async fn a_saved_pairing_with_a_revocation_record_does_not_load() {
	let target = Node::new("target").await;
	let device = Node::new("device").await;
	pair(&target, &device).await;
	for key in [
		format!("revoked_node_{}", device.node()),
		format!("revoked_device_{}", device.id()),
	] {
		// As left by a stop between saving the record and removing the pairing.
		let node = device.node().to_string();
		target.keys.set_secret(&key, node.as_bytes()).await.unwrap();
		target.restart_registry().await;
		assert!(target.keys_for(device.id()).await.is_none(), "{key}");
		let registry = target.registry.read().await;
		assert!(registry.get_device_state(device.id()).is_none(), "{key}");
		drop(registry);

		pair(&target, &device).await;
		target.restart_registry().await;
		assert!(target.keys_for(device.id()).await.is_some(), "{key}");
	}
}

#[tokio::test]
async fn unpairing_again_keeps_the_node_when_its_record_cannot_be_read() {
	let voucher = Node::new("voucher").await;
	let (mut target, info) = target_without(&voucher).await;
	target.restart_registry().await;
	let key = format!("revoked_device_{}", info.device_id);

	target.keys.set_fault(Access::Read, &key, true);
	assert!(!target.revoke(info.device_id).await);
	target.keys.set_fault(Access::Read, &key, false);

	let node = target.keys.get_secret(&key).await.unwrap();
	assert_eq!(node, info.network_fingerprint.node_id.as_bytes());
	assert!(target.revoke(info.device_id).await);
	assert!(!deliver(&voucher, &mut target, &under_new_id(&info)).await.1);
}

#[tokio::test]
async fn unpairing_an_unknown_device_is_not_a_success() {
	let target = Node::new("target").await;
	assert!(!target.revoke(Uuid::new_v4()).await);
}

#[tokio::test]
async fn pairing_directly_again_settles_an_earlier_removal() {
	let voucher = Node::new("voucher").await;
	let target = Node::new("target").await;
	let device = Node::new("device").await;
	pair(&voucher, &target).await;
	pair(&target, &device).await;
	assert!(target.revoke(device.id()).await);
	assert!(device.revoke(target.id()).await);
	target.restart_registry().await;

	pair(&target, &device).await;
	for restarted in [false, true] {
		if restarted {
			target.restart_registry().await;
		}
		assert!(target.keys_for(device.id()).await.is_some());
		let registry = target.registry.read().await;
		assert!(!registry.vouch_needs_confirmation(&device.info).await);
	}
}

#[tokio::test]
async fn a_completion_leaves_out_a_device_that_was_unpaired_here() {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let session_id = pair(&voucher, &vouchee).await;
	let removed = other_device("removed").await;
	let added = other_device("added").await;
	vouchee.register(&removed, PairingType::Direct).await;
	assert!(vouchee.revoke(removed.device_id).await);
	vouchee.restart_registry().await;

	let only = completion(session_id, voucher.id(), vec![entry(&removed)]);
	assert_refused(&vouchee, only, voucher.node(), "only the removed one").await;
	let both = vec![entry(&removed), entry(&added)];
	let both = completion(session_id, voucher.id(), both);
	vouchee.receive(both, voucher.node()).await;
	assert!(vouchee.keys_for(removed.device_id).await.is_none());
	assert!(vouchee.keys_for(added.device_id).await.is_some());
}

/// Hand the voucher's queued messages to a real event loop, and return what
/// reaches `remote` for the first one.
async fn written(voucher: &mut Node, remote: &Endpoint) -> Vec<u8> {
	let (events, _) = tokio::sync::broadcast::channel(8);
	let event_loop = NetworkingEventLoop::new(
		voucher.handler.endpoint.clone().unwrap(),
		Arc::new(RwLock::new(
			crate::service::network::protocol::ProtocolRegistry::new(),
		)),
		voucher.registry.clone(),
		events,
		voucher.identity.clone(),
		Default::default(),
		Default::default(),
		Arc::new(SilentLogger),
	);
	let commands = event_loop.command_sender();
	event_loop.start().await.unwrap();
	while let Ok(command) = voucher.commands.try_recv() {
		if matches!(
			command,
			EventLoopCommand::SendVouch { .. }
				| EventLoopCommand::SendCompletion { .. }
				| EventLoopCommand::SendMessageToNode { .. }
		) {
			commands.send(command).unwrap();
		}
	}
	let read = async {
		let conn = remote.accept().await.unwrap().await.unwrap();
		let (_, mut recv) = conn.accept_bi().await.unwrap();
		recv.read_to_end(MAX_MESSAGE_SIZE).await.unwrap()
	};
	let data = tokio::time::timeout(std::time::Duration::from_secs(30), read)
		.await
		.expect("the stream ends");
	commands.send(EventLoopCommand::Shutdown).unwrap();
	data
}

#[tokio::test]
async fn a_waiting_vouch_is_written_only_while_both_devices_are_paired() {
	for unpaired in [None, Some("target"), Some("vouchee")] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let target = Node::new("target").await;
		pair(&voucher, &target).await;
		let session_id = pair(&voucher, &vouchee).await;
		let (remote, _far) = reach(&mut voucher, &target).await;
		voucher
			.handler
			.start_proxy_vouching(session_id, vec![target.id()])
			.await
			.unwrap();
		for (name, id) in [("target", target.id()), ("vouchee", vouchee.id())] {
			if unpaired == Some(name) {
				assert!(voucher.revoke(id).await);
			}
		}
		let data = written(&mut voucher, &remote).await;
		assert_eq!(data.is_empty(), unpaired.is_some(), "{unpaired:?}");
	}
}

#[tokio::test]
async fn a_waiting_completion_is_written_only_while_its_devices_are_paired() {
	for unpaired in [None, Some("accepted"), Some("vouchee")] {
		let mut voucher = Node::new("voucher").await;
		let vouchee = Node::new("vouchee").await;
		let mut accepted = Node::new("accepted").await;
		pair(&voucher, &accepted).await;
		let session_id = pair(&voucher, &vouchee).await;
		voucher
			.handler
			.start_proxy_vouching(session_id, vec![accepted.id()])
			.await
			.unwrap();
		let request = queued_request(&voucher, accepted.id()).await;
		accepted.receive(request, voucher.node()).await;
		let (_, response) = accepted.sent().unwrap();
		voucher.receive(response, accepted.node()).await;

		let (remote, _far) = reach(&mut voucher, &vouchee).await;
		for (name, id) in [("accepted", accepted.id()), ("vouchee", vouchee.id())] {
			if unpaired == Some(name) {
				assert!(voucher.revoke(id).await);
			}
		}
		let data = written(&mut voucher, &remote).await;
		// Without the accepted device, the rest of the completion still goes.
		assert_eq!(data.is_empty(), unpaired == Some("vouchee"), "{unpaired:?}");
		if let Some(message) = data.get(4..) {
			let message = serde_json::from_slice(message).unwrap();
			vouchee.receive(message, voucher.node()).await;
		}
		let registered = vouchee.keys_for(accepted.id()).await.is_some();
		assert_eq!(registered, unpaired.is_none(), "{unpaired:?}");
	}
}
