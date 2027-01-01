use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct PairConfirmProxyInput {
	pub session_id: Uuid,
	/// The device and node the prompt showed
	pub vouchee_device_id: Uuid,
	pub vouchee_node_id: String,
	pub accepted: bool,
}
