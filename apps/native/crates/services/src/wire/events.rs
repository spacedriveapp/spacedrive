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
		/// Core's `JobOutput`, as sent. [`item_counts`] reads it.
		#[serde(default)]
		output: Option<serde_json::Value>,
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

/// What a finished file job reports about its items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemCounts {
	pub succeeded: u64,
	pub failed: u64,
	/// None when the output does not count what was skipped.
	pub skipped: Option<u64>,
	/// Why the first item failed, when the output says.
	pub reason: Option<String>,
}

/// Read core's `JobOutput` (`{"type": .., "data": ..}`) of a file job. None
/// when it is not the output that job sends, whole: unknown is not zero.
pub fn item_counts(job_type: &str, output: &serde_json::Value) -> Option<ItemCounts> {
	let data = output.get("data")?;
	let count = |field: &str| data.get(field)?.as_u64();
	let counted = |succeeded, failed, skipped| ItemCounts {
		succeeded,
		failed,
		skipped,
		reason: None,
	};
	match (job_type, output.get("type")?.as_str()?) {
		("file_copy", "FileCopy") => Some(counted(
			count("copied_count")?,
			count("failed_count")?,
			None,
		)),
		// A move made with `files.copy` runs as a `file_copy` job.
		("file_copy" | "move_files", "FileMove") => {
			Some(counted(count("moved_count")?, count("failed_count")?, None))
		}
		// Trash and permanent delete alike.
		("delete_files", "FileDelete") => Some(counted(
			count("deleted_count")?,
			count("failed_count")?,
			Some(count("skipped_count")?),
		)),
		// Core's `RenameOutput`, sent as custom data.
		("rename_files", "Custom") => {
			let refused = data.get("refused")?.as_array()?;
			let failed = data.get("failed")?.as_array()?;
			Some(ItemCounts {
				succeeded: count("renamed")?,
				failed: (refused.len() + failed.len()) as u64,
				skipped: Some(0),
				reason: refused
					.iter()
					.chain(failed)
					.find_map(|problem| problem.get("reason")?.as_str())
					.map(str::to_owned),
			})
		}
		_ => None,
	}
}

#[cfg(test)]
mod count_tests {
	use serde_json::{json, Value};

	use super::*;

	fn numbers(job_type: &str, output: Value) -> Option<(u64, u64, Option<u64>)> {
		item_counts(job_type, &output).map(|c| (c.succeeded, c.failed, c.skipped))
	}

	#[test]
	fn reads_each_file_jobs_output() {
		for (succeeded, failed) in [(0, 2), (1, 1), (2, 0)] {
			let copy = json!({"type": "FileCopy", "data":
				{"copied_count": succeeded, "total_bytes": 3, "failed_count": failed}});
			assert_eq!(numbers("file_copy", copy), Some((succeeded, failed, None)));
			let moved = json!({"type": "FileMove", "data":
				{"moved_count": succeeded, "failed_count": failed, "total_bytes": 3}});
			for job in ["file_copy", "move_files"] {
				assert_eq!(numbers(job, moved.clone()), Some((succeeded, failed, None)));
			}
			let delete = json!({"type": "FileDelete", "data": {"deleted_count": succeeded,
				"failed_count": failed, "skipped_count": 1, "total_bytes": 3}});
			assert_eq!(
				numbers("delete_files", delete),
				Some((succeeded, failed, Some(1)))
			);
			let problems: Vec<Value> = (0..failed)
				.map(|_| json!({"path": "/d/a", "reason": "Permission denied"}))
				.collect();
			let rename = json!({"type": "Custom", "data":
				{"renamed": succeeded, "unchanged": 0, "refused": [], "failed": problems}});
			assert_eq!(
				numbers("rename_files", rename),
				Some((succeeded, failed, Some(0)))
			);
		}
	}

	#[test]
	fn an_output_it_cannot_read_is_unknown() {
		for job in ["file_copy", "move_files", "delete_files", "rename_files"] {
			for output in [
				json!({"type": "Success"}),
				json!(null),
				json!({"type": "FileCopy", "data": {"copied_count": 1}}),
				json!({"type": "FileMove", "data": {"moved_count": "1", "failed_count": 0}}),
				json!({"type": "FileDelete", "data": {"deleted_count": 1}}),
				json!({"type": "Custom", "data": {"renamed": 1}}),
			] {
				assert_eq!(numbers(job, output.clone()), None, "{job} {output}");
			}
		}
	}
}
