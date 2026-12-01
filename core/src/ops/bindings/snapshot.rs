//! `bindings.snapshot`: a flush barrier over a binding.
//!
//! Returns only once every change made under the binding's snapshotted
//! entries before the call is in a durable snapshot, or fails. Entries are
//! snapshotted only when their space has a backup drive on this device and
//! their folder is a git worktree (`crate::ops::backup::bindings`); a
//! binding with none of them is refused rather than reported as durable.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{caller, entry_id, handle, parse_handle, store, BindingError};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::clients::ClientIdentity,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingSnapshotInput {
	pub binding: String,
	/// Fields this daemon does not know, named back in `ignored_fields`.
	#[serde(flatten, default)]
	#[specta(skip)]
	pub unknown: serde_json::Map<String, serde_json::Value>,
}

/// One entry's durable snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingSnapshotEntry {
	/// `ent_` and a uuid.
	pub entry: String,
	pub seq: u64,
	/// The store's head token for the snapshot, which changes whenever a
	/// new snapshot is committed.
	pub manifest_etag: String,
	/// The worktree matched the previous snapshot, so nothing new was taken.
	pub unchanged: bool,
	/// Whether the snapshot holds everything a restore needs.
	pub complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BindingSnapshotOutput {
	pub binding: String,
	pub epoch: u64,
	pub entries: Vec<BindingSnapshotEntry>,
	/// Active entries that are not snapshotted on this device.
	pub entries_skipped: Vec<String>,
	/// Request fields this daemon does not know and ignored.
	pub ignored_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingSnapshotAction {
	input: BindingSnapshotInput,
}

impl LibraryAction for BindingSnapshotAction {
	type Input = BindingSnapshotInput;
	type Output = BindingSnapshotOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let client = caller(&context, ClientIdentity::current()).await?;
		if library.id() != client.library_id {
			return Err(BindingError::invalid(
				"library",
				"a client works only in the library it registered in",
			)
			.into());
		}
		let id = parse_handle(&self.input.binding).ok_or(BindingError::NotFound)?;
		let db = library.db().conn();
		let binding = store::owned(db, client.id, id)
			.await
			.map_err(BindingError::from)?
			.ok_or(BindingError::NotFound)?;
		let ids: Vec<uuid::Uuid> = store::entries(db, id)
			.await
			.map_err(BindingError::from)?
			.iter()
			.map(|entry| entry.uuid)
			.collect();
		// Entries that became eligible since the last declare, such as after
		// a drive was created, are registered before the barrier.
		crate::ops::backup::bindings::sync(&context, &library).await;
		let flushed = crate::ops::backup::bindings::flush(&context, library.id(), &ids).await;
		if flushed.is_empty() {
			return Err(BindingError::invalid(
				"binding",
				"no entry of this binding is snapshotted on this device",
			)
			.into());
		}
		let mut entries = Vec::with_capacity(flushed.len());
		for (entry, result) in flushed {
			let receipt = result
				.map_err(|error| BindingError::Internal(format!("{}: {error}", entry_id(entry))))?;
			entries.push(BindingSnapshotEntry {
				entry: entry_id(entry),
				seq: receipt.seq,
				manifest_etag: receipt.head_version,
				unchanged: receipt.unchanged,
				complete: receipt.complete,
			});
		}
		let entries_skipped = ids
			.iter()
			.map(|id| entry_id(*id))
			.filter(|id| !entries.iter().any(|done| &done.entry == id))
			.collect();
		Ok(BindingSnapshotOutput {
			binding: handle(binding.uuid),
			epoch: u64::try_from(binding.epoch).unwrap_or_default(),
			entries,
			entries_skipped,
			ignored_fields: super::ignored_fields(&self.input.unknown),
		})
	}

	fn action_kind(&self) -> &'static str {
		"bindings.snapshot"
	}
}

crate::register_library_action!(BindingSnapshotAction, "bindings.snapshot");
