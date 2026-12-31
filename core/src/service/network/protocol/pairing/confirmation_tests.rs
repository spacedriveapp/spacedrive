//! Direct pairing completes only between two devices that hold the code.
//! Uses in-process handlers, as `message_tests` does.

use super::initiator::{MAX_REQUESTERS, MAX_WRONG_PROOFS};
use super::message_tests::*;
use super::messages::JoinerConfirmation;
use super::security::HandshakeTranscript;
use super::*;
use tokio::io::AsyncWriteExt;

/// A response to `challenge` with a valid signature and a proof made with
/// `secret` as `role`. `change` may alter what the proof covers.
fn response_with(
	initiator: &Node,
	joiner: &Node,
	session_id: Uuid,
	challenge: &[u8],
	secret: &[u8; 32],
	role: PairingRole,
	change: impl FnOnce(&mut HandshakeTranscript<'_>),
) -> PairingMessage {
	let signature = joiner.identity.sign(challenge).unwrap();
	let nonce = [7; 32];
	let mut transcript = HandshakeTranscript {
		session_id,
		initiator_node: initiator.node(),
		initiator_device: initiator.id(),
		joiner_node: joiner.node(),
		joiner_device: joiner.id(),
		challenge,
		nonce: &nonce,
		signature: &signature,
	};
	change(&mut transcript);
	let proof = *transcript.proof(secret, role).as_bytes();
	PairingMessage::Response {
		session_id,
		response: signature.clone(),
		device_info: joiner.info.clone(),
		confirmation: Some(JoinerConfirmation { nonce, proof }),
	}
}

async fn open_code(initiator: &Node) -> (Uuid, [u8; 32]) {
	let code = PairingCode::generate().unwrap();
	let (session_id, secret) = (code.session_id(), *code.secret());
	initiator
		.handler
		.start_pairing_session_with_id(session_id, code)
		.await
		.unwrap();
	(session_id, secret)
}

fn failure_reason(message: Option<PairingMessage>) -> String {
	match message {
		Some(PairingMessage::Complete {
			success: false,
			reason: Some(reason),
			confirmation: None,
			..
		}) => reason,
		_ => panic!("expected a refusal"),
	}
}

fn without(message: &PairingMessage, variant: &str, field: &str) -> PairingMessage {
	let mut value = serde_json::to_value(message).unwrap();
	let fields = value[variant].as_object_mut().unwrap();
	fields.remove(field).expect("the field exists");
	serde_json::from_value(value).unwrap()
}

#[tokio::test]
async fn the_code_pairs_both_devices() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = pair(&initiator, &joiner).await;

	let near = initiator.keys_for(joiner.id()).await.unwrap();
	let far = joiner.keys_for(initiator.id()).await.unwrap();
	assert!(near.send_key == far.receive_key && near.receive_key == far.send_key);
	for node in [&initiator, &joiner] {
		assert!(matches!(
			state(node, session_id).await,
			PairingState::Completed
		));
		assert!(node.handler.pairing_codes.read().await.is_empty());
	}
}

#[tokio::test]
async fn initiator_requires_the_pairing_code() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;
	let (session_id, secret) = open_code(&initiator).await;
	let wrong_secret = *PairingCode::generate().unwrap().secret();
	let before = initiator.paired().await;

	type Change = fn(&mut HandshakeTranscript<'_>);
	let other_node = second.node();
	let cases: [(&str, [u8; 32], PairingRole, Change); 8] = [
		("another code", wrong_secret, PairingRole::Joiner, |_| {}),
		("other role", secret, PairingRole::Initiator, |_| {}),
		("other session", secret, PairingRole::Joiner, |t| {
			t.session_id = Uuid::nil()
		}),
		("other device", secret, PairingRole::Joiner, |t| {
			t.joiner_device = Uuid::nil()
		}),
		("other challenge", secret, PairingRole::Joiner, |t| {
			t.challenge = &[1; 32]
		}),
		("other initiator device", secret, PairingRole::Joiner, |t| {
			t.initiator_device = Uuid::nil()
		}),
		("other signature", secret, PairingRole::Joiner, |t| {
			t.signature = &[1; 64]
		}),
		("other nonce", secret, PairingRole::Joiner, |t| {
			t.nonce = &[1; 32]
		}),
	];
	for (index, (case, secret, role, change)) in cases.into_iter().enumerate() {
		// Stay below the limit for one node.
		let node = if index % 2 == 0 { &joiner } else { &second };
		let (challenge, _) = challenge(&initiator, node, session_id).await;
		let response = response_with(
			&initiator, node, session_id, &challenge, &secret, role, change,
		);
		failure_reason(answer(&initiator, response, node.node()).await);
		assert!(before == initiator.paired().await, "{case}");
	}

	// A proof made for another node or another initiator.
	let (from_joiner, _) = challenge(&initiator, &joiner, session_id).await;
	let response = response_with(
		&initiator,
		&joiner,
		session_id,
		&from_joiner,
		&secret,
		PairingRole::Joiner,
		|t| t.joiner_node = other_node,
	);
	failure_reason(answer(&initiator, response, joiner.node()).await);
	let (from_second, _) = challenge(&initiator, &second, session_id).await;
	let response = response_with(
		&initiator,
		&second,
		session_id,
		&from_second,
		&secret,
		PairingRole::Joiner,
		|t| t.initiator_node = other_node,
	);
	failure_reason(answer(&initiator, response, second.node()).await);

	assert!(before == initiator.paired().await);
	assert!(matches!(
		state(&initiator, session_id).await,
		PairingState::WaitingForConnection
	));

	// A valid proof over a signature that is not the joiner's.
	let third = Node::new("third").await;
	let (bytes, _) = challenge(&initiator, &third, session_id).await;
	let mut response = response_with(
		&initiator,
		&third,
		session_id,
		&bytes,
		&secret,
		PairingRole::Joiner,
		|t| t.signature = &[1; 64],
	);
	if let PairingMessage::Response { response, .. } = &mut response {
		*response = vec![1; 64];
	}
	failure_reason(answer(&initiator, response, third.node()).await);
	assert!(before == initiator.paired().await);

	// The same response without a change is accepted.
	let (from_third, _) = challenge(&initiator, &third, session_id).await;
	let role = PairingRole::Joiner;
	let response = response_with(
		&initiator,
		&third,
		session_id,
		&from_third,
		&secret,
		role,
		|_| {},
	);
	initiator.receive(response, third.node()).await;
	assert!(initiator.keys_for(third.id()).await.is_some());
}

#[tokio::test]
async fn joiner_requires_the_pairing_code() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let before = joiner.paired().await;

	let secret = *joiner.handler.pairing_codes.read().await[&session_id].secret();
	let other_node = NetworkIdentity::new().await.unwrap().node_id();

	// The last case is the right answer, so each other one fails only for
	// what it changes.
	for case in [
		"missing",
		"another code",
		"reflected",
		"other session",
		"other node",
		"other nonce",
		"valid",
	] {
		let (near, far) = tokio::io::duplex(64 * 1024);
		let (recv, send) = tokio::io::split(far);
		let other = async {
			let (mut recv, mut send) = tokio::io::split(near);
			read_message(&mut recv).await.unwrap();
			let challenge = [5; 32];
			let message = PairingMessage::Challenge {
				session_id,
				challenge: challenge.to_vec(),
				device_info: initiator.info.clone(),
				confirms_code: true,
			};
			write_message(&mut send, &message).await.unwrap();
			let Ok(PairingMessage::Response {
				response,
				confirmation: Some(confirmation),
				..
			}) = read_message(&mut recv).await
			else {
				panic!("expected a response");
			};
			let mut transcript = HandshakeTranscript {
				session_id,
				initiator_node: initiator.node(),
				initiator_device: initiator.id(),
				joiner_node: joiner.node(),
				joiner_device: joiner.id(),
				challenge: &challenge,
				nonce: &confirmation.nonce,
				signature: &response,
			};
			let mut key = secret;
			let mut named = session_id;
			match case {
				"another code" => key = [9; 32],
				"other session" => named = Uuid::nil(),
				"other node" => transcript.joiner_node = other_node,
				"other nonce" => transcript.nonce = &[1; 32],
				_ => {}
			}
			let proof = *transcript.proof(&key, PairingRole::Initiator).as_bytes();
			let complete = PairingMessage::Complete {
				session_id: named,
				success: true,
				reason: None,
				confirmation: match case {
					"missing" => None,
					"reflected" => Some(confirmation.proof),
					_ => Some(proof),
				},
			};
			write_message(&mut send, &complete).await.unwrap();
		};
		let (result, _) = tokio::join!(
			joiner
				.handler
				.join_over_stream(session_id, send, recv, initiator.node()),
			other
		);
		if case == "valid" {
			result.unwrap();
			assert!(joiner.keys_for(initiator.id()).await.is_some());
			continue;
		}
		assert!(result.is_err(), "{case}");
		assert!(before == joiner.paired().await, "{case}");
		// Another node may still answer.
		assert!(joiner.handler.is_scanning(session_id).await, "{case}");
	}
}

#[tokio::test]
async fn a_response_is_used_once() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let before = initiator.paired().await;

	// Answers a challenge that a newer one replaced.
	let (response, _) = respond(&initiator, &joiner, session_id).await;
	challenge(&initiator, &joiner, session_id).await;
	failure_reason(answer(&initiator, response.clone(), joiner.node()).await);
	// The refused answer used up the new challenge.
	assert!(answer(&initiator, response, joiner.node()).await.is_none());
	assert!(before == initiator.paired().await);

	// A completed handshake does not repeat, in this session or another.
	let first = Node::new("first").await;
	let session_id = open_session(&first, &joiner).await;
	let (response, _) = respond(&first, &joiner, session_id).await;
	let completed = answer(&first, response.clone(), joiner.node()).await;
	assert!(matches!(
		completed,
		Some(PairingMessage::Complete { success: true, .. })
	));
	assert!(answer(&first, response, joiner.node()).await.is_none());
}

#[tokio::test]
async fn older_versions_are_asked_to_update() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let before = (initiator.paired().await, joiner.paired().await);

	// An older initiator does not say that it confirms the code.
	let request = pairing_request(session_id, &joiner);
	let offered = answer(&initiator, request, joiner.node()).await.unwrap();
	let PairingMessage::Challenge {
		challenge: bytes,
		device_info,
		confirms_code,
		..
	} = without(&offered, "Challenge", "confirms_code")
	else {
		panic!("expected a challenge");
	};
	let refused = joiner
		.handler
		.handle_pairing_challenge(
			session_id,
			bytes,
			device_info,
			confirms_code,
			initiator.node(),
		)
		.await;
	let Err(error) = refused else {
		panic!("the joiner answered an older initiator");
	};
	assert!(error.to_string().contains("Update both devices"));

	// An older joiner sends no proof.
	let (response, _) = respond(&initiator, &joiner, session_id).await;
	let older = without(&response, "Response", "confirmation");
	let reason = failure_reason(answer(&initiator, older, joiner.node()).await);
	assert!(reason.contains("Update both devices"));

	assert!(before == (initiator.paired().await, joiner.paired().await));
}

#[tokio::test]
async fn requests_from_two_devices_are_kept_apart() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;
	let session_id = open_session(&initiator, &joiner).await;

	let (response, _) = respond(&initiator, &joiner, session_id).await;
	challenge(&initiator, &second, session_id).await;
	initiator.receive(response, joiner.node()).await;
	assert!(initiator.keys_for(joiner.id()).await.is_some());
	assert!(initiator.keys_for(second.id()).await.is_none());
}

#[tokio::test]
async fn a_request_while_the_joiner_is_saved_changes_nothing() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;
	let session_id = open_session(&initiator, &joiner).await;
	let (response, _) = respond(&initiator, &joiner, session_id).await;

	// Stop the initiator between accepting the proof and saving the device.
	let held = initiator.registry.clone().write_owned().await;
	let mut saving = Box::pin(answer(&initiator, response, joiner.node()));
	assert!(futures::poll!(saving.as_mut()).is_pending());
	let mut next = Box::pin(initiator.registry.clone().write_owned());
	assert!(futures::poll!(next.as_mut()).is_pending());
	drop(held);
	assert!(futures::poll!(saving.as_mut()).is_pending());
	let held = next.await;
	assert!(matches!(
		state(&initiator, session_id).await,
		PairingState::EstablishingSession
	));

	let request = pairing_request(session_id, &second);
	let mut requested = Box::pin(answer(&initiator, request, second.node()));
	assert!(futures::poll!(requested.as_mut()).is_pending());
	drop(held);
	let (saved, requested) = tokio::join!(saving, requested);
	assert!(matches!(
		saved,
		Some(PairingMessage::Complete { success: true, .. })
	));
	assert!(requested.is_none());

	let sessions = initiator.handler.active_sessions.read().await;
	let session = &sessions[&session_id];
	assert!(matches!(session.state, PairingState::Completed));
	assert_eq!(session.remote_device_id, Some(joiner.id()));
	let info = session.remote_device_info.as_ref().unwrap();
	assert_eq!(info.device_id, joiner.id());
	assert_eq!(
		session.remote_public_key,
		Some(joiner.identity.public_key_bytes())
	);
}

#[tokio::test]
async fn failed_attempts_are_limited_and_leave_the_session_open() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;
	let session_id = open_session(&initiator, &joiner).await;

	for _ in 0..MAX_WRONG_PROOFS {
		let (challenge, _) = challenge(&initiator, &second, session_id).await;
		let role = PairingRole::Joiner;
		let response = response_with(
			&initiator,
			&second,
			session_id,
			&challenge,
			&[0; 32],
			role,
			|_| {},
		);
		failure_reason(answer(&initiator, response, second.node()).await);
	}
	let request = pairing_request(session_id, &second);
	assert!(answer(&initiator, request, second.node()).await.is_none());

	for _ in 0..MAX_REQUESTERS + 5 {
		let node = NetworkIdentity::new().await.unwrap().node_id();
		initiator
			.handler
			.handle_pairing_request(session_id, node)
			.await
			.unwrap();
	}
	let tracked = initiator.handler.requesters.read().await[&session_id].len();
	assert_eq!(tracked, MAX_REQUESTERS);

	let (response, expected) = respond(&initiator, &joiner, session_id).await;
	let completed = answer(&initiator, response, joiner.node()).await.unwrap();
	joiner
		.handler
		.handle_completion(expected, completed)
		.await
		.unwrap();
	assert!(initiator.keys_for(joiner.id()).await.is_some());
	assert!(initiator.keys_for(second.id()).await.is_none());
}

#[tokio::test]
async fn an_expired_code_is_refused() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let (response, _) = respond(&initiator, &joiner, session_id).await;
	let before = initiator.paired().await;

	let expire = |node: &Node| {
		let codes = node.handler.pairing_codes.clone();
		async move { codes.write().await.get_mut(&session_id).unwrap().expire() }
	};
	expire(&initiator).await;
	assert!(answer(&initiator, response, joiner.node()).await.is_none());
	let request = pairing_request(session_id, &joiner);
	assert!(answer(&initiator, request, joiner.node()).await.is_none());
	assert!(before == initiator.paired().await);

	initiator.handler.process_state_transitions().await.unwrap();
	assert!(matches!(
		state(&initiator, session_id).await,
		PairingState::Failed { .. }
	));
	assert!(initiator.handler.pairing_codes.read().await.is_empty());

	let session_id = open_session(&initiator, &joiner).await;
	let (challenge, info) = challenge(&initiator, &joiner, session_id).await;
	let codes = joiner.handler.pairing_codes.clone();
	codes.write().await.get_mut(&session_id).unwrap().expire();
	let refused = joiner
		.handler
		.handle_pairing_challenge(session_id, challenge, info, true, initiator.node())
		.await;
	assert!(refused.is_err());
}

#[tokio::test]
async fn joiner_requires_the_session_and_node_it_asked_for() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let second = Node::new("second").await;

	// The code names another node, as a QR code does.
	let code = PairingCode::generate().unwrap().with_node_id(second.node());
	let named = code.session_id();
	joiner
		.handler
		.join_pairing_session(named, code)
		.await
		.unwrap();
	let refused = joiner
		.handler
		.handle_pairing_challenge(
			named,
			vec![5; 32],
			initiator.info.clone(),
			true,
			initiator.node(),
		)
		.await;
	assert!(refused.is_err());

	// The challenge names a session other than the requested one.
	let session_id = open_session(&initiator, &joiner).await;
	let (mut near, far) = tokio::io::duplex(64 * 1024);
	let challenge = PairingMessage::Challenge {
		session_id,
		challenge: vec![5; 32],
		device_info: second.info.clone(),
		confirms_code: true,
	};
	write_message(&mut near, &challenge).await.unwrap();
	near.shutdown().await.unwrap();
	let (recv, send) = tokio::io::split(far);
	let result = joiner
		.handler
		.join_over_stream(named, send, recv, second.node())
		.await;
	assert!(matches!(result, Err(NetworkingError::Protocol(_))));
	assert!(joiner.handler.is_scanning(session_id).await);
}

#[tokio::test]
async fn pairing_keeps_the_devices_already_known() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let mut second = Node::new("second").await;
	pair(&initiator, &joiner).await;
	let before = initiator.paired().await;

	for (case, id) in [
		("paired device", joiner.id()),
		("this device", initiator.id()),
		("this node's device", initiator.identity.device_id()),
	] {
		let (session_id, secret) = open_code(&initiator).await;
		let (challenge, _) = challenge(&initiator, &second, session_id).await;
		second.info.device_id = id;
		let role = PairingRole::Joiner;
		let response = response_with(
			&initiator,
			&second,
			session_id,
			&challenge,
			&secret,
			role,
			|_| {},
		);
		failure_reason(answer(&initiator, response, second.node()).await);
		assert!(before == initiator.paired().await, "{case}");

		// The joiner refuses before it answers.
		let session_id = open_session(&initiator, &joiner).await;
		let mut info = second.info.clone();
		if id == joiner.id() {
			info.device_id = initiator.id();
		} else {
			info.device_id = joiner.id();
		}
		let refused = joiner
			.handler
			.handle_pairing_challenge(session_id, vec![5; 32], info, true, second.node())
			.await;
		assert!(refused.is_err(), "{case}");
	}

	// The same device may pair again and gets new keys.
	let old = initiator.keys_for(joiner.id()).await.unwrap();
	pair(&initiator, &joiner).await;
	let new = initiator.keys_for(joiner.id()).await.unwrap();
	assert!(old.send_key != new.send_key);
}

#[tokio::test]
async fn existing_pairings_load_and_stay() {
	let node = Node::new("node").await;
	let peer = other_device("peer").await;
	node.register(&peer, PairingType::Direct).await;
	let saved = node.keys_for(peer.device_id).await.unwrap();

	let mut registry = node.registry.write().await;
	registry.remove_device(peer.device_id).unwrap();
	assert!(registry.get_session_keys(peer.device_id).is_none());
	let loaded = registry.load_paired_devices().await.unwrap();
	assert_eq!(loaded, [peer.device_id]);
	let keys = registry.get_session_keys(peer.device_id).unwrap();
	assert!(keys.send_key == saved.send_key);
}

#[tokio::test]
async fn a_shared_slug_stays_with_the_first_device() {
	let dir = tempfile::TempDir::new().unwrap();
	let path = dir.path().to_path_buf();
	let keys = Arc::new(
		crate::crypto::key_manager::KeyManager::new_with_fallback(
			path.clone(),
			Some(path.join("device_key")),
		)
		.unwrap(),
	);
	let devices = crate::device::DeviceManager::init(&path, keys, Some("node".into())).unwrap();
	let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
	devices.cache_paired_device("laptop".into(), first).unwrap();
	devices
		.cache_paired_device("laptop".into(), second)
		.unwrap();
	assert_eq!(devices.resolve_by_slug("laptop"), Some(first));

	devices.remove_paired_device_from_cache(first).unwrap();
	devices
		.cache_paired_device("laptop".into(), second)
		.unwrap();
	assert_eq!(devices.resolve_by_slug("laptop"), Some(second));
}

#[tokio::test]
async fn pairing_messages_need_a_stream() {
	let initiator = Node::new("initiator").await;
	let joiner = Node::new("joiner").await;
	let session_id = open_session(&initiator, &joiner).await;
	let request = serde_json::to_vec(&pairing_request(session_id, &joiner)).unwrap();
	let handler = &initiator.handler;
	assert!(handler
		.handle_request(joiner.id(), request.clone())
		.await
		.is_err());
	assert!(handler
		.handle_response(joiner.id(), joiner.node(), request)
		.await
		.is_err());
	assert!(matches!(
		state(&initiator, session_id).await,
		PairingState::WaitingForConnection
	));
}

/// Records what the endpoint publishes. Publishes nothing itself.
#[derive(Debug, Clone)]
struct Recorder(tokio::sync::watch::Sender<Option<iroh::discovery::EndpointData>>);

impl iroh::discovery::Discovery for Recorder {
	fn publish(&self, data: &iroh::discovery::EndpointData) {
		self.0.send_replace(Some(data.clone()));
	}
}

#[tokio::test]
async fn advertising_stops_with_the_session() {
	let (published, mut seen) = tokio::sync::watch::channel(None);
	let endpoint = Endpoint::empty_builder(iroh::RelayMode::Disabled)
		.discovery(Recorder(published))
		.bind_addr_v4(std::net::SocketAddrV4::new(
			std::net::Ipv4Addr::LOCALHOST,
			0,
		))
		.bind()
		.await
		.unwrap();
	// Without an address there is nothing to publish.
	seen.wait_for(|data| data.as_ref().is_some_and(|data| data.has_addrs()))
		.await
		.unwrap();
	let advertised = || {
		let data = seen.borrow();
		let data = data.as_ref().unwrap().user_data();
		data.map(|data| data.to_string())
	};

	let mut initiator = Node::new("initiator").await;
	initiator.handler.endpoint = Some(endpoint.clone());
	let joiner = Node::new("joiner").await;
	let handler = &initiator.handler;

	for end in ["pair", "cancel", "expire", "fail"] {
		let session_id = open_session(&initiator, &joiner).await;
		handler.advertise_session(session_id).await.unwrap();
		assert_eq!(advertised(), Some(session_id.to_string()), "{end}");
		match end {
			"pair" => {
				let (response, _) = respond(&initiator, &joiner, session_id).await;
				initiator.receive(response, joiner.node()).await;
			}
			"cancel" => handler.cancel_session(session_id).await.unwrap(),
			"expire" => {
				let mut codes = handler.pairing_codes.write().await;
				codes.get_mut(&session_id).unwrap().expire();
				drop(codes);
				handler.process_state_transitions().await.unwrap();
			}
			_ => handler.fail_session(session_id, "failed").await,
		}
		assert_eq!(advertised(), None, "{end}");
	}

	// Ending an older session leaves the newer one advertised.
	let (older, _) = open_code(&initiator).await;
	handler.advertise_session(older).await.unwrap();
	let (newer, _) = open_code(&initiator).await;
	handler.advertise_session(newer).await.unwrap();
	handler.cancel_session(older).await.unwrap();
	assert_eq!(advertised(), Some(newer.to_string()));
	assert!(handler.advertise_session(older).await.is_err());
	assert_eq!(advertised(), Some(newer.to_string()));
	endpoint.close().await;
}

/// An endpoint on loopback, without discovery or a relay.
pub(super) async fn loopback_endpoint(node: &Node, bidi_streams: u32) -> Endpoint {
	use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, SocketAddrV6};
	let mut transport = iroh::endpoint::TransportConfig::default();
	transport.max_concurrent_bidi_streams(bidi_streams.into());
	Endpoint::empty_builder(iroh::RelayMode::Disabled)
		.secret_key(node.identity.to_iroh_secret_key().unwrap())
		.alpns(vec![crate::service::network::core::PAIRING_ALPN.to_vec()])
		.transport_config(transport)
		.bind_addr_v4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
		.bind_addr_v6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
		.bind()
		.await
		.unwrap()
}

/// Connect `joiner` to `endpoint`, as discovery does, and return the
/// accepted side.
pub(super) async fn connect(joiner: &Node, endpoint: &Endpoint) -> Connection {
	let alpn = crate::service::network::core::PAIRING_ALPN;
	let sockets = endpoint.bound_sockets();
	let socket = sockets.into_iter().find(|s| s.is_ipv4()).unwrap();
	let address = EndpointAddr::new(endpoint.id()).with_ip_addr(socket);
	let local = joiner.handler.endpoint.as_ref().unwrap();
	let (near, far) = tokio::join!(local.connect(address, alpn), async {
		endpoint.accept().await.unwrap().await.unwrap()
	});
	let mut connections = joiner.handler.connections.write().await;
	connections.insert((endpoint.id(), alpn.to_vec()), near.unwrap());
	far
}

#[tokio::test]
async fn a_node_that_allows_no_stream_is_skipped() {
	let silent = Node::new("silent").await;
	let initiator = Node::new("initiator").await;
	let mut joiner = Node::new("joiner").await;
	let silent_endpoint = loopback_endpoint(&silent, 0).await;
	let initiator_endpoint = loopback_endpoint(&initiator, 8).await;
	joiner.handler.endpoint = Some(loopback_endpoint(&joiner, 8).await);
	let session_id = open_session(&initiator, &joiner).await;
	let _silent_side = connect(&joiner, &silent_endpoint).await;

	let (joiner, endpoint) = (&joiner, &initiator_endpoint);
	let (silent_node, initiator_node) = (silent.node(), initiator.node());
	let (accepted, accepting) = tokio::sync::oneshot::channel();
	let mut accepted = Some(accepted);
	let mut asked = false;

	// The clock is paused only while the joiner waits for the silent node, so
	// that wait takes no real time and the handshake runs on a normal clock.
	tokio::time::pause();
	let start = tokio::time::Instant::now();
	let join = joiner.handler.pair_with_first(session_id, |skipped| {
		let first = !std::mem::replace(&mut asked, true);
		let accepted = if first { None } else { accepted.take() };
		async move {
			if first {
				assert!(skipped.is_empty());
				return Ok(silent_node);
			}
			tokio::time::resume();
			// One timeout: the silent node was not asked again.
			let waited = start.elapsed();
			assert!(waited >= HANDSHAKE_STEP_TIMEOUT && waited < 2 * HANDSHAKE_STEP_TIMEOUT);
			assert_eq!(skipped, HashSet::from([silent_node]));
			let far = connect(joiner, endpoint).await;
			assert!(accepted.unwrap().send(far).is_ok());
			Ok(initiator_node)
		}
	});
	let serve = async {
		let connection: Connection = accepting.await.unwrap();
		let (send, recv) = connection.accept_bi().await.unwrap();
		initiator
			.handler
			.handle_stream(Box::new(send), Box::new(recv), joiner.node())
			.await;
	};
	let both = async { tokio::join!(join, serve) };
	let (joined, ()) = tokio::time::timeout(std::time::Duration::from_secs(120), both)
		.await
		.expect("the joiner moves on");
	joined.unwrap();

	assert!(joiner.keys_for(initiator.id()).await.is_some());
	assert!(initiator.keys_for(joiner.id()).await.is_some());
	assert!(joiner.keys_for(silent.id()).await.is_none());
	assert!(matches!(
		state(joiner, session_id).await,
		PairingState::Completed
	));
}

#[test]
fn debug_output_leaves_out_the_code() {
	let code = PairingCode::generate().unwrap();
	let debug = format!("{code:?}");
	assert!(!debug.contains("secret") && !debug.contains("words"));
	assert!(!debug.contains(&code.as_display()));
}
