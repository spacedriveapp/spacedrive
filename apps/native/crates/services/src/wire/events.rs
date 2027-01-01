//! Daemon events.

use serde::{Deserialize, Serialize};

/// The daemon events this app reacts to. Mirrors the resource variants, how a
/// job starts and ends, and `Refresh` of `sd_core::infra::event::Event`. A window's readers hear these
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
	/// A job began to run. Job events name no library.
	JobStarted {
		job_id: String,
		job_type: String,
	},
	/// A job ran to its end. This does not say that every file succeeded:
	/// skipped and failed counts are not in the event.
	JobCompleted {
		job_id: String,
		job_type: String,
	},
	JobFailed {
		job_id: String,
		job_type: String,
		error: String,
	},
	JobCancelled {
		job_id: String,
		job_type: String,
	},
	/// Every cache should be invalidated: the daemon's own bus lagged, or this
	/// app lost it and found it again.
	Refresh,
}
