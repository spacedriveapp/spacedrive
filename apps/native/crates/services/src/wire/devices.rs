//! Devices.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Op;

/// Mirrors `sd_core::ops::devices::list::ListLibraryDevicesInput`. Answers
/// `Vec<Device>`.
#[derive(Debug, Clone, Serialize)]
pub struct ListLibraryDevicesInput {
	pub include_offline: bool,
	pub include_details: bool,
	pub show_paired: bool,
}

impl ListLibraryDevicesInput {
	/// What the sidebar asks for: every device, paired ones too.
	pub fn sidebar() -> Self {
		ListLibraryDevicesInput {
			include_offline: true,
			include_details: false,
			show_paired: true,
		}
	}
}

impl Op for ListLibraryDevicesInput {
	const METHOD: &'static str = "query:devices.list";
}

/// Mirrors `sd_core::domain::Device`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
	pub id: Uuid,
	pub name: String,
	pub slug: String,
	pub os: OperatingSystem,
	pub hardware_model: Option<String>,
	pub is_online: bool,
	#[serde(default)]
	pub is_current: bool,
	#[serde(default)]
	pub is_paired: bool,
	#[serde(default)]
	pub is_connected: bool,
}

impl Device {
	/// The resource type device rows are announced under.
	pub const RESOURCE_TYPE: &'static str = "device";
}

/// Mirrors `sd_core::domain::device::OperatingSystem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperatingSystem {
	MacOS,
	Windows,
	Linux,
	IOs,
	Android,
	Other,
}
