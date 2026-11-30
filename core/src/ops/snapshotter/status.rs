//! Where one worktree entry is in its snapshot cycle.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	infra::query::{CoreQuery, QueryResult},
	service::snapshotter::EntryStatus,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct WorktreeSnapshotStatusInput {
	pub id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct WorktreeSnapshotStatusOutput {
	/// None when no entry with this id is registered.
	pub status: Option<EntryStatus>,
}

pub struct WorktreeSnapshotStatusQuery {
	id: Uuid,
}

impl CoreQuery for WorktreeSnapshotStatusQuery {
	type Input = WorktreeSnapshotStatusInput;
	type Output = WorktreeSnapshotStatusOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { id: input.id })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		_session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		Ok(WorktreeSnapshotStatusOutput {
			status: context.snapshotter.status(self.id),
		})
	}
}

crate::register_core_query!(WorktreeSnapshotStatusQuery, "worktree.snapshot.status");
