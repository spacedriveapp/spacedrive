//! Pairing protocol message definitions

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::proxy::{AcceptedDevice, RejectedDevice};
use crate::service::network::device::{DeviceInfo, SessionKeys};

/// The joiner's proof that it holds the pairing code
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinerConfirmation {
	/// Random value chosen by the joiner for this handshake
	pub nonce: [u8; 32],
	pub proof: [u8; 32],
}

/// Messages exchanged during the pairing protocol
///
/// Older versions leave out the fields marked `default`. A handshake without
/// them parses, so it can be refused with a message, but never completes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PairingMessage {
	// Pairing request with device info
	PairingRequest {
		session_id: Uuid,
		device_info: DeviceInfo,
		public_key: Vec<u8>,
	},
	// Pairing challenge
	Challenge {
		session_id: Uuid,
		challenge: Vec<u8>,
		device_info: DeviceInfo, // Initiator's device info
		/// Whether the initiator confirms the pairing code
		#[serde(default)]
		confirms_code: bool,
	},
	// Pairing response with signed challenge
	Response {
		session_id: Uuid,
		response: Vec<u8>,
		device_info: DeviceInfo,
		#[serde(default)]
		confirmation: Option<JoinerConfirmation>,
	},
	// Pairing completion
	Complete {
		session_id: Uuid,
		success: bool,
		reason: Option<String>,
		/// The initiator's proof that it holds the pairing code
		#[serde(default)]
		confirmation: Option<[u8; 32]>,
	},
	// Voucher -> Other device: "Trust this new device"
	ProxyPairingRequest {
		session_id: Uuid,
		vouchee_device_info: DeviceInfo,
		vouchee_public_key: Vec<u8>,
		voucher_device_id: Uuid,
		voucher_signature: Vec<u8>,
		timestamp: chrono::DateTime<chrono::Utc>,
		proxied_session_keys: SessionKeys,
	},
	// Other device -> Voucher: "I accept or reject this vouch"
	ProxyPairingResponse {
		session_id: Uuid,
		accepting_device_id: Uuid,
		accepted: bool,
		reason: Option<String>,
	},
	// Voucher -> Vouchee: "These devices accepted you"
	ProxyPairingComplete {
		session_id: Uuid,
		voucher_device_id: Uuid,
		accepted_by: Vec<AcceptedDevice>,
		rejected_by: Vec<RejectedDevice>,
	},
}
