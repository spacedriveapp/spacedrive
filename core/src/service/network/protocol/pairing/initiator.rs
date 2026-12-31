//! Initiator-specific pairing logic

use super::{
	messages::{JoinerConfirmation, PairingMessage},
	security::{HandshakeTranscript, PairingSecurity},
	types::{PairingCode, PairingRole, PairingSession, PairingState},
	PairingProtocolHandler, UPDATE_BOTH_DEVICES,
};
use crate::service::network::{
	device::{DeviceInfo, SessionKeys},
	NetworkingError, Result,
};
use iroh::EndpointId;
use std::collections::HashMap;
use uuid::Uuid;

/// Nodes tracked per session. The least recent one is dropped for a new one.
pub(super) const MAX_REQUESTERS: usize = 1024;

/// Wrong proofs a node may send before its requests are refused.
pub(super) const MAX_WRONG_PROOFS: u32 = 5;

/// A node that asked to join a session. Requests are kept apart, so one node
/// cannot change another's, and none of them changes the session.
pub(super) struct Requester {
	node: EndpointId,
	/// Taken by the first response, so each challenge is answered once
	challenge: Option<Vec<u8>>,
	wrong_proofs: u32,
}

/// The unexpired code of a session that still waits for a joiner.
fn open_code<'a>(
	sessions: &HashMap<Uuid, PairingSession>,
	codes: &'a HashMap<Uuid, PairingCode>,
	session_id: Uuid,
) -> Result<&'a PairingCode> {
	let waiting = sessions
		.get(&session_id)
		.is_some_and(|session| matches!(session.state, PairingState::WaitingForConnection));
	codes
		.get(&session_id)
		.filter(|code| waiting && !code.is_expired())
		.ok_or_else(|| {
			NetworkingError::Protocol(format!("No pairing session {} is open", session_id))
		})
}

fn refusal(session_id: Uuid, reason: String) -> PairingMessage {
	PairingMessage::Complete {
		session_id,
		success: false,
		reason: Some(reason),
		confirmation: None,
	}
}

impl PairingProtocolHandler {
	/// Handle an incoming pairing request (Initiator receives this from Joiner)
	pub(crate) async fn handle_pairing_request(
		&self,
		session_id: Uuid,
		from_node: EndpointId,
	) -> Result<PairingMessage> {
		let challenge = self.generate_challenge()?;
		let device_info = self.get_device_info().await?;

		{
			let sessions = self.active_sessions.read().await;
			let codes = self.pairing_codes.read().await;
			open_code(&sessions, &codes, session_id)?;

			let mut requesters = self.requesters.write().await;
			let known = requesters.entry(session_id).or_default();
			let at = known.iter().position(|known| known.node == from_node);
			let wrong_proofs = at.map_or(0, |at| known[at].wrong_proofs);
			if wrong_proofs >= MAX_WRONG_PROOFS {
				return Err(NetworkingError::Protocol(format!(
					"Too many failed attempts for session {} from {}",
					session_id, from_node
				)));
			}
			if let Some(at) = at {
				known.remove(at);
			} else if known.len() >= MAX_REQUESTERS {
				known.remove(0);
			}
			known.push(Requester {
				node: from_node,
				challenge: Some(challenge.clone()),
				wrong_proofs,
			});
		}

		self.log_info(&format!(
			"Sending challenge for session {} to {}",
			session_id, from_node
		))
		.await;
		Ok(PairingMessage::Challenge {
			session_id,
			challenge,
			device_info,
			confirms_code: true,
		})
	}

	/// Handle a pairing response (Initiator receives this from Joiner)
	///
	/// The joiner is registered only after it proves that it holds the code.
	/// The first valid proof claims the session. Any other answer is refused
	/// and leaves the session open for the right device.
	pub(crate) async fn handle_pairing_response(
		&self,
		session_id: Uuid,
		from_node: EndpointId,
		signature: Vec<u8>,
		device_info: DeviceInfo,
		confirmation: Option<JoinerConfirmation>,
	) -> Result<PairingMessage> {
		let local_device_id = self.get_device_info().await?.device_id;

		let claim = {
			let mut sessions = self.active_sessions.write().await;
			let codes = self.pairing_codes.read().await;
			let secret = *open_code(&sessions, &codes, session_id)?.secret();

			let mut requesters = self.requesters.write().await;
			let requester = requesters
				.get_mut(&session_id)
				.and_then(|known| known.iter_mut().find(|known| known.node == from_node));
			let Some((requester, challenge)) = requester.and_then(|requester| {
				let challenge = requester.challenge.take()?;
				Some((requester, challenge))
			}) else {
				return Err(NetworkingError::Protocol(format!(
					"Session {} has no open challenge for {}",
					session_id, from_node
				)));
			};

			if let Some(confirmation) = confirmation {
				let transcript = HandshakeTranscript {
					session_id,
					initiator_node: self.identity.node_id(),
					initiator_device: local_device_id,
					joiner_node: from_node,
					joiner_device: device_info.device_id,
					challenge: &challenge,
					nonce: &confirmation.nonce,
					signature: &signature,
				};
				let signed = PairingSecurity::verify_challenge_response(
					from_node.as_bytes(),
					&challenge,
					&signature,
				)
				.unwrap_or(false);
				let proven = transcript.proof(&secret, PairingRole::Joiner)
					== blake3::Hash::from_bytes(confirmation.proof);

				match sessions.get_mut(&session_id) {
					Some(session) if signed && proven => {
						session.state = PairingState::EstablishingSession;
						session.remote_device_id = Some(device_info.device_id);
						session.remote_device_info = Some(device_info.clone());
						session.remote_public_key = Some(from_node.as_bytes().to_vec());
						session.shared_secret = Some(secret.to_vec());
						Ok((secret, transcript.proof(&secret, PairingRole::Initiator)))
					}
					_ => {
						requester.wrong_proofs += 1;
						Err("The pairing code could not be confirmed")
					}
				}
			} else {
				Err(UPDATE_BOTH_DEVICES)
			}
		};

		let (secret, proof) = match claim {
			Ok(claim) => claim,
			Err(reason) => {
				self.log_warn(&format!(
					"Refused {} for session {}: {}",
					from_node, session_id, reason
				))
				.await;
				return Ok(refusal(session_id, reason.to_string()));
			}
		};
		self.retire_code(session_id).await;

		let session_keys = SessionKeys::from_shared_secret(secret.to_vec());
		if let Err(e) = self
			.register_direct_device(&device_info, from_node, session_keys)
			.await
		{
			self.fail_session(session_id, &e.to_string()).await;
			return Ok(refusal(session_id, e.to_string()));
		}

		if let Some(session) = self.active_sessions.write().await.get_mut(&session_id) {
			session.state = PairingState::Completed;
		}
		self.log_info(&format!(
			"Session {} completed on Initiator's side for device {}",
			session_id, device_info.device_id
		))
		.await;

		// Initialize proxy pairing session for vouching UI (best-effort, don't break pairing if it fails)
		if let Err(e) = self.create_vouching_session(session_id, &device_info).await {
			self.log_warn(&format!(
				"Failed to create vouching session for {}: {} (continuing with pairing)",
				session_id, e
			))
			.await;
		}

		Ok(PairingMessage::Complete {
			session_id,
			success: true,
			reason: None,
			confirmation: Some(*proof.as_bytes()),
		})
	}
}
