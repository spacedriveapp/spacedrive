use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DeviceAgentWritesInput {
	/// The paired device.
	pub device_id: Uuid,
	/// Whether it may call the agent write ops over remote ops.
	pub allow: bool,
}
