//! The prompt about a vouch: what it shows, what an answer applies to, and how
//! long both sides wait for one.

use super::*;
use crate::infra::event::{Event, EventBus};

/// A request from `voucher` for `info` in the session `session_id`, signed at
/// `signed_at`.
fn request_for(
	voucher: &Node,
	info: &DeviceInfo,
	session_id: Uuid,
	signed_at: chrono::DateTime<chrono::Utc>,
) -> PairingMessage {
	let public_key = vec![1; 32];
	let payload = voucher
		.handler
		.build_vouch_payload(session_id, info, &public_key, signed_at);
	PairingMessage::ProxyPairingRequest {
		session_id,
		vouchee_device_info: info.clone(),
		vouchee_public_key: public_key,
		voucher_device_id: voucher.id(),
		voucher_signature: voucher.handler.sign_vouch_payload(&payload).unwrap(),
		timestamp: signed_at,
		proxied_session_keys: keys(3),
	}
}

/// A voucher, and a target paired with it that asks about every vouch
async fn asking_target() -> (Node, Node) {
	let voucher = Node::new("voucher").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;
	ask(&target).await;
	(voucher, target)
}

async fn ask(target: &Node) {
	target
		.handler
		.set_proxy_config(ProxyPairingConfig {
			auto_accept_vouched: false,
			..Default::default()
		})
		.await;
}

fn node_of(info: &DeviceInfo) -> EndpointId {
	info.network_fingerprint.node_id.parse().unwrap()
}

async fn asks_about(target: &Node, session_id: Uuid) -> Option<Uuid> {
	let pending = target.handler.pending_proxy_confirmations.read().await;
	pending
		.get(&session_id)
		.map(|open| open.vouchee_device_info.device_id)
}

#[tokio::test]
async fn a_second_request_cannot_replace_an_open_prompt() {
	let (voucher, mut target) = asking_target().await;
	let shown = other_device("shown").await;
	let other = other_device("other").await;
	let session_id = Uuid::new_v4();
	for info in [&shown, &other] {
		let request = request_for(&voucher, info, session_id, chrono::Utc::now());
		target.receive(request, voucher.node()).await;
	}
	assert_eq!(asks_about(&target, session_id).await, Some(shown.device_id));
	// An answer to the voucher would stand for the prompt still open.
	assert!(target.sent().is_none());

	for (device, node) in [
		(other.device_id, node_of(&other)),
		(shown.device_id, node_of(&other)),
		(other.device_id, node_of(&shown)),
	] {
		let answered = target
			.handler
			.confirm_proxy_pairing(session_id, device, node, true)
			.await;
		assert!(answered.is_err());
	}
	assert!(target.keys_for(other.device_id).await.is_none());
	assert!(target.keys_for(shown.device_id).await.is_none());

	confirm(&target, session_id, true).await.unwrap();
	assert!(target.keys_for(shown.device_id).await.is_some());
	assert!(target.keys_for(other.device_id).await.is_none());
}

#[tokio::test]
async fn another_voucher_is_turned_away_while_a_prompt_is_open() {
	let (voucher, mut target) = asking_target().await;
	let second = Node::new("second").await;
	pair(&second, &target).await;
	let shown = other_device("shown").await;
	let other = other_device("other").await;
	let session_id = Uuid::new_v4();
	let request = request_for(&voucher, &shown, session_id, chrono::Utc::now());
	target.receive(request, voucher.node()).await;
	let request = request_for(&second, &other, session_id, chrono::Utc::now());
	target.receive(request, second.node()).await;

	assert_eq!(asks_about(&target, session_id).await, Some(shown.device_id));
	assert_eq!(
		rejection(&mut target, second.node()),
		"This session is already waiting for confirmation"
	);
}

#[tokio::test]
async fn automatic_acceptance_waits_for_the_open_prompt() {
	let voucher = Node::new("voucher").await;
	let (mut target, removed) = target_without(&voucher).await;
	let session_id = Uuid::new_v4();
	let fresh = other_device("fresh").await;
	for info in [&removed, &fresh] {
		let request = request_for(&voucher, info, session_id, chrono::Utc::now());
		target.receive(request, voucher.node()).await;
	}
	assert!(target.keys_for(fresh.device_id).await.is_none());
	assert!(target.sent().is_none());
}

#[tokio::test]
async fn the_timer_of_an_answered_prompt_leaves_a_later_one_open() {
	let (voucher, mut target) = asking_target().await;
	let session_id = Uuid::new_v4();
	let first = other_device("first").await;
	let second = other_device("second").await;
	let prompt_id = |target: &Node| {
		let pending = target.handler.pending_proxy_confirmations.clone();
		async move { pending.read().await[&session_id].prompt_id }
	};

	let request = request_for(&voucher, &first, session_id, chrono::Utc::now());
	target.receive(request, voucher.node()).await;
	let answered = prompt_id(&target).await;
	confirm(&target, session_id, false).await.unwrap();
	rejection(&mut target, voucher.node());
	let request = request_for(&voucher, &second, session_id, chrono::Utc::now());
	target.receive(request, voucher.node()).await;
	let open = prompt_id(&target).await;

	for (prompt, stays) in [(answered, true), (open, false)] {
		let (commands, mut sent) = unbounded_channel();
		expire_prompt(
			&target.handler.pending_proxy_confirmations,
			&target.registry,
			&commands,
			session_id,
			prompt,
			target.id(),
		)
		.await;
		assert_eq!(asks_about(&target, session_id).await.is_some(), stays);
		assert_eq!(sent.try_recv().is_err(), stays, "only its own is reported");
	}
}

#[tokio::test]
async fn the_prompt_names_the_device_and_why_it_asks() {
	let voucher = Node::new("voucher").await;
	let (target, removed) = target_without(&voucher).await;
	ask(&target).await;
	let events = Arc::new(EventBus::new(16));
	let mut received = events.subscribe();
	target.handler.set_event_bus(events).await;
	let fresh = other_device("fresh").await;
	let unreadable = other_device("unreadable").await;
	let key = format!("revoked_device_{}", unreadable.device_id);
	target.keys.set_fault(Access::Read, &key, true);

	for (info, expected) in [
		(&fresh, VouchPromptReason::ConfirmationRequired),
		(&removed, VouchPromptReason::UnpairedHere),
		(&unreadable, VouchPromptReason::UnpairingUnknown),
	] {
		let request = request_for(&voucher, info, Uuid::new_v4(), chrono::Utc::now());
		target.receive(request, voucher.node()).await;
		let Ok(Event::ProxyPairingConfirmationRequired {
			vouchee_device_id,
			vouchee_node_id,
			reason,
			..
		}) = received.try_recv()
		else {
			panic!("expected a prompt");
		};
		assert_eq!(vouchee_device_id, info.device_id);
		assert_eq!(vouchee_node_id, node_of(info).to_string());
		assert_eq!(reason, expected);
	}
}

#[tokio::test]
async fn a_late_answer_pairs_nothing_and_tells_the_voucher() {
	let (voucher, mut target) = asking_target().await;
	let info = other_device("vouchee").await;
	let session_id = Uuid::new_v4();
	let request = request_for(&voucher, &info, session_id, chrono::Utc::now());
	target.receive(request, voucher.node()).await;
	// As when the time is up and the timer has not run yet.
	target
		.handler
		.pending_proxy_confirmations
		.write()
		.await
		.get_mut(&session_id)
		.unwrap()
		.deadline = tokio::time::Instant::now();

	assert!(confirm(&target, session_id, true).await.is_err());
	assert!(target.keys_for(info.device_id).await.is_none());
	assert_eq!(asks_about(&target, session_id).await, None);
	assert_eq!(rejection(&mut target, voucher.node()), PROMPT_TIMED_OUT);
}

#[tokio::test]
async fn a_request_that_arrived_too_late_opens_no_prompt() {
	let (voucher, mut target) = asking_target().await;
	let info = other_device("vouchee").await;
	let session_id = Uuid::new_v4();
	// Within the signature's age limit, but the voucher has stopped waiting.
	let signed_at = chrono::Utc::now() - chrono::Duration::seconds(100);
	let request = request_for(&voucher, &info, session_id, signed_at);
	target.receive(request, voucher.node()).await;

	assert_eq!(asks_about(&target, session_id).await, None);
	assert_eq!(rejection(&mut target, voucher.node()), PROMPT_TIMED_OUT);
}

#[test]
fn no_setting_lets_a_prompt_outlast_the_voucher() {
	let settings = [1, 60, 300, 301, 3600, u64::MAX];
	for target in settings {
		for voucher in settings {
			let open = prompt_window(target, chrono::Utc::now()).unwrap();
			let waits = vouch_answer_wait(voucher).to_std().unwrap();
			assert!(
				open + Duration::from_secs(VOUCH_ANSWER_GRACE) <= waits,
				"target {target}, voucher {voucher}"
			);
		}
	}
}

/// A voucher whose vouch was sent to `target` `ago` seconds ago, on its last
/// attempt.
async fn waiting_voucher(ago: i64) -> (Node, Node, Uuid) {
	let voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let target = Node::new("target").await;
	pair(&voucher, &target).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![target.id()])
		.await
		.unwrap();
	let queue = voucher.handler.vouching_queue.read().await.clone().unwrap();
	let attempts = ProxyPairingConfig::default().vouch_queue_retry_limit;
	queue
		.update_status(
			session_id,
			target.id(),
			VouchQueueStatus::Waiting,
			attempts,
			Some(chrono::Utc::now() - chrono::Duration::seconds(ago)),
		)
		.await
		.unwrap();
	voucher.handler.process_vouching_queue().await.unwrap();
	(voucher, target, session_id)
}

#[tokio::test]
async fn a_voucher_waits_longer_than_any_prompt_stays_open() {
	let (voucher, target, session_id) = waiting_voucher(320).await;
	let status = vouch_status(&voucher, session_id, target.id()).await;
	assert!(!matches!(status, VouchStatus::Unreachable), "{status:?}");

	let (voucher, target, session_id) = waiting_voucher(331).await;
	let status = vouch_status(&voucher, session_id, target.id()).await;
	assert!(matches!(status, VouchStatus::Unreachable), "{status:?}");
}

#[tokio::test]
async fn a_vouch_sent_on_the_last_attempt_still_waits_for_its_answer() {
	let (voucher, target, session_id) = waiting_voucher(1).await;
	let status = vouch_status(&voucher, session_id, target.id()).await;
	assert!(!matches!(status, VouchStatus::Unreachable), "{status:?}");
}

#[tokio::test]
async fn unpairing_one_accepted_device_keeps_the_others_in_the_completion() {
	let mut voucher = Node::new("voucher").await;
	let vouchee = Node::new("vouchee").await;
	let mut kept = Node::new("kept").await;
	let mut removed = Node::new("removed").await;
	pair(&voucher, &kept).await;
	pair(&voucher, &removed).await;
	let session_id = pair(&voucher, &vouchee).await;
	voucher
		.handler
		.start_proxy_vouching(session_id, vec![kept.id(), removed.id()])
		.await
		.unwrap();
	for target in [&mut kept, &mut removed] {
		let request = queued_request(&voucher, target.id()).await;
		target.receive(request, voucher.node()).await;
		let (_, response) = target.sent().unwrap();
		voucher.receive(response, target.node()).await;
	}

	// The completion is waiting to be written.
	assert!(voucher.revoke(removed.id()).await);
	let (to, message) = voucher.sent().expect("the completion is still sent");
	assert_eq!(to, vouchee.node());
	vouchee.receive(message, voucher.node()).await;
	assert!(vouchee.keys_for(kept.id()).await.is_some());
	assert!(vouchee.keys_for(removed.id()).await.is_none());
}
