//! Joiner-specific pairing logic

use super::{
	messages::{JoinerConfirmation, PairingMessage},
	names_node, read_message,
	security::{HandshakeTranscript, PairingSecurity},
	types::{PairingRole, PairingState},
	write_message, PairingProtocolHandler, HANDSHAKE_STEP_TIMEOUT, UPDATE_BOTH_DEVICES,
};
use crate::service::network::{
	device::{DeviceInfo, SessionKeys},
	utils, NetworkingError, Result,
};
use iroh::EndpointId;
use std::collections::HashSet;
use uuid::Uuid;

/// What the joiner checks the initiator's completion against.
pub(crate) struct ExpectedCompletion {
	session_id: Uuid,
	initiator: DeviceInfo,
	initiator_node: EndpointId,
	secret: [u8; 32],
	proof: blake3::Hash,
}

impl PairingProtocolHandler {
	/// Pair with the first node from `find` that confirms the code. The
	/// session ID is public, so a node that advertises it may still be the
	/// wrong one: skip a node that fails and keep looking. `find` gets the
	/// nodes skipped so far.
	pub(crate) async fn pair_with_first<F, Fut>(&self, session_id: Uuid, mut find: F) -> Result<()>
	where
		F: FnMut(HashSet<EndpointId>) -> Fut,
		Fut: std::future::Future<Output = Result<EndpointId>>,
	{
		let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
		let mut skipped = HashSet::new();
		let mut last_error = None;
		while tokio::time::Instant::now() < deadline && self.is_scanning(session_id).await {
			let node_id = match tokio::time::timeout_at(deadline, find(skipped.clone())).await {
				Ok(Ok(node_id)) => node_id,
				Ok(Err(e)) => return Err(last_error.unwrap_or(e)),
				Err(_) => {
					return Err(last_error.unwrap_or_else(|| {
						NetworkingError::Timeout("Could not find the other device".to_string())
					}))
				}
			};
			match self.pair_with_node(session_id, node_id).await {
				Ok(()) => return Ok(()),
				Err(e) => {
					self.log_warn(&format!("Could not pair with {}: {}", node_id, e))
						.await;
					skipped.insert(node_id);
					last_error = Some(e);
				}
			}
		}
		Err(last_error.unwrap_or_else(|| {
			NetworkingError::Protocol("The pairing session has ended".to_string())
		}))
	}

	/// Run the handshake with one node, again if the connection drops. A
	/// timeout is not retried.
	pub(crate) async fn pair_with_node(&self, session_id: Uuid, node_id: EndpointId) -> Result<()> {
		const ATTEMPTS: u32 = 3;
		let mut attempt = 1;
		loop {
			match self.request_pairing(session_id, node_id).await {
				Err(NetworkingError::Transport(_) | NetworkingError::ConnectionFailed(_))
					if attempt < ATTEMPTS =>
				{
					attempt += 1;
					tokio::time::sleep(std::time::Duration::from_millis(500)).await;
				}
				result => return result,
			}
		}
	}

	/// Ask `node` to pair for a session this device has joined, and run the
	/// handshake. An error leaves the session open for another node, unless
	/// the session itself has ended.
	pub async fn request_pairing(&self, session_id: Uuid, node: EndpointId) -> Result<()> {
		let endpoint = self
			.endpoint
			.as_ref()
			.ok_or_else(|| NetworkingError::ConnectionFailed("Networking not started".into()))?;
		let connect = utils::get_or_create_connection(
			self.connections.clone(),
			endpoint,
			node,
			crate::service::network::core::PAIRING_ALPN,
			None,
			&self.logger,
		);
		let conn = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, connect)
			.await
			.map_err(|_| {
				NetworkingError::Timeout("Could not reach the other device".to_string())
			})??;
		// This waits for as long as the other device allows no new stream.
		let (send, recv) = tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, conn.open_bi())
			.await
			.map_err(|_| NetworkingError::Timeout("The other device did not answer".to_string()))?
			.map_err(|e| {
				NetworkingError::ConnectionFailed(format!("Failed to open stream: {}", e))
			})?;
		self.join_over_stream(session_id, send, recv, node).await
	}

	/// Run the joiner's handshake on a stream to `node`.
	pub(crate) async fn join_over_stream(
		&self,
		session_id: Uuid,
		send: impl tokio::io::AsyncWrite + Unpin,
		recv: impl tokio::io::AsyncRead + Unpin,
		node: EndpointId,
	) -> Result<()> {
		let result = self.run_joiner(session_id, send, recv, node).await;
		if result.is_err() {
			let mut sessions = self.active_sessions.write().await;
			if let Some(session) = sessions.get_mut(&session_id) {
				let answered_node = session
					.remote_device_info
					.as_ref()
					.is_some_and(|info| names_node(info, node));
				if matches!(session.state, PairingState::ResponseSent) && answered_node {
					session.state = PairingState::Scanning;
					session.remote_device_id = None;
					session.remote_device_info = None;
				}
			}
		}
		result
	}

	async fn run_joiner(
		&self,
		session_id: Uuid,
		mut send: impl tokio::io::AsyncWrite + Unpin,
		mut recv: impl tokio::io::AsyncRead + Unpin,
		node: EndpointId,
	) -> Result<()> {
		let request = PairingMessage::PairingRequest {
			session_id,
			device_info: self.get_device_info().await?,
			public_key: self.identity.public_key_bytes(),
		};
		write_message(&mut send, &request).await?;

		let PairingMessage::Challenge {
			session_id: challenge_session,
			challenge,
			device_info,
			confirms_code,
		} = read_message(&mut recv).await?
		else {
			return Err(NetworkingError::Protocol(
				"Expected Challenge message".to_string(),
			));
		};
		if challenge_session != session_id {
			return Err(NetworkingError::Protocol(
				"Challenge names another session".to_string(),
			));
		}
		let (response, expected) = self
			.handle_pairing_challenge(session_id, challenge, device_info, confirms_code, node)
			.await?;
		write_message(&mut send, &response).await?;

		let completion = read_message(&mut recv).await?;
		self.handle_completion(expected, completion).await
	}

	/// Handle a pairing challenge (Joiner receives this from Initiator)
	///
	/// Nothing is registered here. That waits for the initiator's own proof.
	pub(crate) async fn handle_pairing_challenge(
		&self,
		session_id: Uuid,
		challenge: Vec<u8>,
		initiator: DeviceInfo,
		confirms_code: bool,
		from_node: EndpointId,
	) -> Result<(PairingMessage, ExpectedCompletion)> {
		PairingSecurity::validate_challenge(&challenge)?;
		if !names_node(&initiator, from_node) {
			return Err(NetworkingError::Protocol(
				"Challenge device info does not match its sender".to_string(),
			));
		}
		if !confirms_code {
			return Err(NetworkingError::Protocol(UPDATE_BOTH_DEVICES.to_string()));
		}
		// Checked again when the device is registered. Refusing now keeps the
		// initiator from registering a device that would refuse it.
		{
			let registry = self.device_registry.read().await;
			if let Some(reason) = self
				.direct_refusal(&registry, &initiator, from_node)
				.await?
			{
				return Err(NetworkingError::Protocol(reason));
			}
		}

		let device_info = self.get_device_info().await?;
		let signature = self.identity.sign(&challenge)?;
		let nonce: [u8; 32] = rand::random();

		let mut sessions = self.active_sessions.write().await;
		let codes = self.pairing_codes.read().await;
		let session = sessions
			.get_mut(&session_id)
			.filter(|session| matches!(session.state, PairingState::Scanning));
		let code = codes.get(&session_id).filter(|code| !code.is_expired());
		let (Some(session), Some(code)) = (session, code) else {
			return Err(NetworkingError::Protocol(format!(
				"Session {} is not waiting for a challenge",
				session_id
			)));
		};
		if code.node_id().is_some_and(|node| node != from_node) {
			return Err(NetworkingError::Protocol(
				"The pairing code belongs to another device".to_string(),
			));
		}

		let secret = *code.secret();
		let transcript = HandshakeTranscript {
			session_id,
			initiator_node: from_node,
			initiator_device: initiator.device_id,
			joiner_node: self.identity.node_id(),
			joiner_device: device_info.device_id,
			challenge: &challenge,
			nonce: &nonce,
			signature: &signature,
		};
		let confirmation = JoinerConfirmation {
			nonce,
			proof: *transcript.proof(&secret, PairingRole::Joiner).as_bytes(),
		};
		let proof = transcript.proof(&secret, PairingRole::Initiator);

		session.state = PairingState::ResponseSent;
		session.remote_device_id = Some(initiator.device_id);
		session.remote_device_info = Some(initiator.clone());

		Ok((
			PairingMessage::Response {
				session_id,
				response: signature,
				device_info,
				confirmation: Some(confirmation),
			},
			ExpectedCompletion {
				session_id,
				initiator,
				initiator_node: from_node,
				secret,
				proof,
			},
		))
	}

	/// Handle completion message (Joiner receives this from Initiator)
	///
	/// This is the only place the joiner registers the initiator, and only
	/// after the initiator proves that it holds the code.
	pub(crate) async fn handle_completion(
		&self,
		expected: ExpectedCompletion,
		message: PairingMessage,
	) -> Result<()> {
		let ExpectedCompletion {
			session_id,
			initiator,
			initiator_node,
			secret,
			proof,
		} = expected;
		let PairingMessage::Complete {
			session_id: completed_session,
			success,
			reason,
			confirmation,
		} = message
		else {
			return Err(NetworkingError::Protocol(
				"Expected Complete message".to_string(),
			));
		};
		if completed_session != session_id {
			return Err(NetworkingError::Protocol(
				"Complete message names another session".to_string(),
			));
		}
		if !success {
			// The text comes from the other device, so keep it short.
			let reason: String = reason
				.unwrap_or_else(|| "The other device refused to pair".to_string())
				.chars()
				.take(200)
				.collect();
			return Err(NetworkingError::Protocol(reason));
		}
		let Some(confirmation) = confirmation else {
			return Err(NetworkingError::Protocol(UPDATE_BOTH_DEVICES.to_string()));
		};
		if proof != blake3::Hash::from_bytes(confirmation) {
			return Err(NetworkingError::Protocol(
				"The other device could not confirm the pairing code".to_string(),
			));
		}

		{
			let mut sessions = self.active_sessions.write().await;
			let session = sessions
				.get_mut(&session_id)
				.filter(|session| {
					matches!(session.state, PairingState::ResponseSent)
						&& session
							.remote_device_info
							.as_ref()
							.is_some_and(|info| names_node(info, initiator_node))
				})
				.ok_or_else(|| {
					NetworkingError::Protocol(format!(
						"Session {} is not waiting for completion",
						session_id
					))
				})?;
			session.state = PairingState::EstablishingSession;
			session.shared_secret = Some(secret.to_vec());
		}
		self.retire_code(session_id).await;

		// Joiner swaps keys so that initiator's send_key = joiner's receive_key
		let session_keys = SessionKeys::from_shared_secret(secret.to_vec()).swap_keys();
		if let Err(e) = self
			.register_direct_device(&initiator, initiator_node, session_keys)
			.await
		{
			self.fail_session(session_id, &e.to_string()).await;
			return Err(e);
		}

		// The initiator may now vouch for this device. Recorded before the
		// session completes, which is what an early completion waits for.
		self.expect_proxy_completion(session_id, initiator.device_id)
			.await;

		if let Some(session) = self.active_sessions.write().await.get_mut(&session_id) {
			session.state = PairingState::Completed;
		}
		self.log_info(&format!(
			"Session {} completed on Joiner's side for device {}",
			session_id, initiator.device_id
		))
		.await;
		Ok(())
	}
}
