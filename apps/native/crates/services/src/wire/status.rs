//! `core.status`.

use serde::{Deserialize, Serialize};

use super::Op;

/// The `core.status` query, whose input is empty.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CoreStatusQuery;

impl Op for CoreStatusQuery {
	const METHOD: &'static str = "query:core.status";
}

/// Mirrors `sd_core::ops::core::status::output::CoreStatus`.
#[derive(Debug, Clone, Deserialize)]
pub struct CoreStatus {
	pub device_info: DeviceInfo,
}

/// Mirrors `sd_core::ops::core::status::output::DeviceInfo`.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceInfo {
	pub slug: String,
}
