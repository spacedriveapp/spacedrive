//! Daemon events.

use serde::{Deserialize, Serialize};

/// The daemon events this app reacts to. Mirrors the resource variants and
/// `Refresh` of `sd_core::infra::event::Event`. A window's readers hear these
/// through `WindowCx::events`, which `Signal::wire_event` feeds.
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
	/// A resource was deleted.
	ResourceDeleted {
		resource_type: String,
		resource_id: uuid::Uuid,
	},
	/// Every cache should be invalidated: the daemon's own bus lagged, or this
	/// app lost it and found it again.
	Refresh,
}
