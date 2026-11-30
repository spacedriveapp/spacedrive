//! Wait until every change in a worktree entry is durable at its store.

use std::{sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, CoreAction},
	ops::worktree_snapshot::record::Trigger,
	service::snapshotter::{FlushError, FlushOptions, FlushReceipt},
};

const DEFAULT_DEADLINE_SECS: u32 = 60;
const MAX_DEADLINE_SECS: u32 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct WorktreeSnapshotFlushInput {
	pub id: Uuid,
	/// Seconds to wait for durability. 60 when unset, at most 3600.
	pub deadline_secs: Option<u32>,
	/// Refuse a snapshot that leaves something out, as before a handoff.
	#[serde(default)]
	pub require_complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct WorktreeSnapshotFlushOutput {
	pub seq: u64,
	pub epoch: u64,
	/// The store's head token.
	pub head_version: String,
	pub record_id: String,
	pub taken_at: String,
	pub durable_at: String,
	pub complete: bool,
	pub unchanged: bool,
	pub uploaded_bytes: u64,
	pub warnings: Vec<String>,
}

impl From<FlushReceipt> for WorktreeSnapshotFlushOutput {
	fn from(receipt: FlushReceipt) -> Self {
		Self {
			seq: receipt.seq,
			epoch: receipt.epoch,
			head_version: receipt.head_version,
			record_id: receipt.record_id.to_hex(),
			taken_at: receipt.taken_at,
			durable_at: receipt.durable_at,
			complete: receipt.complete,
			unchanged: receipt.unchanged,
			uploaded_bytes: receipt.uploaded_bytes,
			warnings: receipt
				.warnings
				.iter()
				.map(|w| {
					serde_json::to_value(w)
						.ok()
						.and_then(|v| v.as_str().map(str::to_string))
						.unwrap_or_else(|| format!("{w:?}"))
				})
				.collect(),
		}
	}
}

pub struct WorktreeSnapshotFlushAction {
	input: WorktreeSnapshotFlushInput,
}

impl CoreAction for WorktreeSnapshotFlushAction {
	type Input = WorktreeSnapshotFlushInput;
	type Output = WorktreeSnapshotFlushOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input
			.deadline_secs
			.is_some_and(|s| s == 0 || s > MAX_DEADLINE_SECS)
		{
			return Err(format!(
				"deadline_secs must be between 1 and {MAX_DEADLINE_SECS}"
			));
		}
		Ok(Self { input })
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let opts = FlushOptions {
			deadline: Duration::from_secs(u64::from(
				self.input.deadline_secs.unwrap_or(DEFAULT_DEADLINE_SECS),
			)),
			require_complete: self.input.require_complete,
			trigger: Trigger::Flush,
		};
		match context.snapshotter.flush(self.input.id, opts).await {
			Ok(receipt) => Ok(receipt.into()),
			Err(FlushError::NotRegistered) => Err(ActionError::InvalidInput(format!(
				"no worktree entry {} is registered",
				self.input.id
			))),
			Err(FlushError::Timeout { .. }) => Err(ActionError::Timeout),
			Err(e) => Err(ActionError::Internal(e.to_string())),
		}
	}

	fn action_kind(&self) -> &'static str {
		"worktree.snapshot.flush"
	}
}

crate::register_core_action!(WorktreeSnapshotFlushAction, "worktree.snapshot.flush");
