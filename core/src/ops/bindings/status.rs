//! `bindings.status`: where a binding stands.
//!
//! Authority and Cloud backup do not exist yet, so a binding's epoch stays
//! 0, authority is this device and handoff is never ready. Entries the
//! snapshot scheduler holds add a `drive` backend and report their last
//! durable snapshot and pending bytes. Without them `dirty` says whether
//! anything changed under the binding since it was declared.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{caller, handle, parse_handle, store, BindingError, BindingState, EntryInfo};
use crate::{
	context::CoreContext,
	infra::{
		api::SessionContext,
		query::{LibraryQuery, QueryError, QueryResult},
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingStatusInput {
	pub binding: String,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// Which device holds authority over a binding.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingAuthority {
	pub device: Uuid,
}

/// The last snapshot of a binding.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingSnapshot {
	pub at: chrono::DateTime<chrono::Utc>,
	pub seq: u64,
}

/// A place a binding is backed up to.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingBackend {
	/// `local`, and `drive` when entries are snapshotted into a backup drive.
	pub kind: String,
	pub reachable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingStatusOutput {
	pub binding: String,
	pub state: BindingState,
	pub epoch: u64,
	pub authority: BindingAuthority,
	pub dirty: bool,
	pub last_snapshot: Option<BindingSnapshot>,
	pub pending_bytes: u64,
	pub backends: Vec<BindingBackend>,
	pub handoff_ready: bool,
	/// Why handoff is not ready: `cloud_backup_off` until Cloud backup
	/// exists.
	pub handoff_blocker: Option<String>,
	pub entries: Vec<EntryInfo>,
	/// Request fields this daemon does not know and ignored.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingStatusQuery {
	input: BindingStatusInput,
}

impl LibraryQuery for BindingStatusQuery {
	type Input = BindingStatusInput;
	type Output = BindingStatusOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		let client = caller(&context, session.client.clone()).await?;
		let library = context
			.libraries()
			.await
			.get_library(client.library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(client.library_id))?;
		let db = library.db().conn();
		let id = parse_handle(&self.input.binding).ok_or(BindingError::NotFound)?;
		let binding = store::owned(db, client.id, id)
			.await
			.map_err(BindingError::from)?
			.ok_or(BindingError::NotFound)?;
		let rows = store::entries(db, id).await.map_err(BindingError::from)?;
		let mut entries = Vec::new();
		for entry in &rows {
			entries.push(store::info(&context, entry).await);
		}
		let ids: Vec<Uuid> = rows.iter().map(|entry| entry.uuid).collect();
		let snapshots = crate::ops::backup::bindings::summary(&context, &ids);
		let mut backends = vec![BindingBackend {
			kind: "local".to_string(),
			reachable: true,
		}];
		if snapshots.entries > 0 {
			backends.push(BindingBackend {
				kind: "drive".to_string(),
				reachable: snapshots.reachable,
			});
		}
		// With every entry snapshotted the scheduler knows what is durable;
		// otherwise any change since declare still counts.
		let dirty = if !rows.is_empty() && snapshots.entries == rows.len() {
			snapshots.dirty
		} else {
			binding.event_seq > 0 || snapshots.dirty
		};
		let last_snapshot = snapshots.last_snapshot.and_then(|(at, seq)| {
			Some(BindingSnapshot {
				at: chrono::DateTime::parse_from_rfc3339(&at)
					.ok()?
					.with_timezone(&chrono::Utc),
				seq,
			})
		});
		let device = context
			.device_manager
			.device_id()
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		Ok(BindingStatusOutput {
			binding: handle(binding.uuid),
			state: BindingState::parse(&binding.state),
			epoch: u64::try_from(binding.epoch).unwrap_or_default(),
			authority: BindingAuthority { device },
			dirty,
			last_snapshot,
			pending_bytes: snapshots.pending_bytes,
			backends,
			handoff_ready: false,
			handoff_blocker: Some("cloud_backup_off".to_string()),
			entries,
			ignored_fields: super::ignored_fields(&self.input.unknown),
		})
	}
}

crate::register_library_query!(BindingStatusQuery, "bindings.status");
