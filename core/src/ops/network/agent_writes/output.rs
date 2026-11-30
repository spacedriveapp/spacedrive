use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DeviceAgentWritesOutput {
	pub device_id: Uuid,
	/// The setting now in force.
	pub allow: bool,
}
