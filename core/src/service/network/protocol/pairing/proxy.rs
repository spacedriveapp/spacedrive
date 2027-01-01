use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::messages::PairingMessage;
use crate::service::network::device::{DeviceInfo, PairingLease, SessionKeys};

/// Why this device asks the user about a vouch
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum VouchPromptReason {
	/// Vouched devices are not accepted automatically here
	ConfirmationRequired,
	/// The device, or its node, was unpaired here and has not paired since
	UnpairedHere,
	/// Whether it was unpaired here could not be read
	UnpairingUnknown,
}

/// A vouch completion waiting to be written. The message is built at that
/// moment, so that it lists the accepted devices that are still paired then.
#[derive(Debug)]
pub struct PendingCompletion {
	pub session_id: Uuid,
	pub voucher_device_id: Uuid,
	/// Each accepted device with the lease on its pairing
	pub accepted_by: Vec<(AcceptedDevice, PairingLease)>,
	pub rejected_by: Vec<RejectedDevice>,
}

impl PendingCompletion {
	pub fn encode(self) -> serde_json::Result<Vec<u8>> {
		serde_json::to_vec(&PairingMessage::ProxyPairingComplete {
			session_id: self.session_id,
			voucher_device_id: self.voucher_device_id,
			accepted_by: self
				.accepted_by
				.into_iter()
				.filter(|(_, lease)| lease.is_active())
				.map(|(device, _)| device)
				.collect(),
			rejected_by: self.rejected_by,
		})
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VouchPayload {
	pub vouchee_device_id: Uuid,
	pub vouchee_public_key: Vec<u8>,
	pub vouchee_device_info: DeviceInfo,
	pub timestamp: DateTime<Utc>,
	pub session_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcceptedDevice {
	pub device_info: DeviceInfo,
	pub session_keys: SessionKeys,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RejectedDevice {
	pub device_id: Uuid,
	pub device_name: String,
	pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct VouchingSession {
	pub id: Uuid,
	pub vouchee_device_id: Uuid,
	pub vouchee_device_name: String,
	pub voucher_device_id: Uuid,
	pub created_at: DateTime<Utc>,
	pub state: VouchingSessionState,
	pub vouches: Vec<VouchState>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum VouchingSessionState {
	Pending,
	InProgress,
	Completed,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct VouchState {
	pub device_id: Uuid,
	pub device_name: String,
	pub status: VouchStatus,
	pub updated_at: DateTime<Utc>,
	pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub enum VouchStatus {
	Selected,
	Queued,
	Waiting,
	Accepted,
	Rejected,
	Unreachable,
}
