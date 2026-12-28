//! Output types for network status

use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct NetworkStatus {
	pub running: bool,
	pub node_id: Option<String>,
	pub addresses: Vec<String>,
	pub paired_devices: usize,
	pub connected_devices: usize,
	pub version: String,
	pub relay_url: Option<String>,
	#[serde(default)]
	pub lan_route: Option<String>,
	#[serde(default)]
	pub lan_target: Option<LanTarget>,
}

/// The explicitly configured single LAN peer. No private key material is included.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct LanTarget {
	pub device_id: Option<uuid::Uuid>,
	pub device_slug: Option<String>,
	pub device_name: Option<String>,
	pub address: String,
}
