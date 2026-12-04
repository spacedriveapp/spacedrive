//! Daemon events.

use serde::{Deserialize, Serialize};

/// The daemon events this app reacts to. Mirrors the resource variants of
/// `sd_core::infra::event::Event`; the subscription broker skips any other
/// variant, since it does not decode as this type.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all_fields = "snake_case")]
pub enum Event {
	ResourceChanged {
		resource_type: String,
		resource: serde_json::Value,
		#[serde(default)]
		metadata: Option<serde_json::Value>,
	},
	ResourceChangedBatch {
		resource_type: String,
		resources: serde_json::Value,
		#[serde(default)]
		metadata: Option<serde_json::Value>,
	},
}
