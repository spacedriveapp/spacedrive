//! `spaces.provenance`: where the files copied into a space came from.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::spaces::store,
};

/// The most rows one answer carries.
pub const PROVENANCE_PAGE_MAX: u32 = 500;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceProvenanceInput {
	pub id: Uuid,
	/// Only copies now at this path or inside this folder, relative to the
	/// space root and `/`-separated.
	#[serde(default)]
	pub path: Option<String>,
	/// Only copies of these bytes, BLAKE3 hex.
	#[serde(default)]
	pub content_hash: Option<String>,
	/// Defaults to 100, at most 500.
	#[serde(default)]
	pub limit: Option<u32>,
}

/// One copy of an outside file into the space.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceProvenance {
	pub id: Uuid,
	/// Where the file is now, relative to the space root. A deleted or
	/// undone copy keeps the path it last had.
	pub path: String,
	/// BLAKE3 of the copied bytes, hex.
	pub content_hash: String,
	pub size: i64,
	/// `copy_in`.
	pub kind: String,
	/// The absolute path the bytes were read from, on `from_device`. Empty
	/// in an answer to a paired device: it is outside the space.
	pub from_path: String,
	pub from_device: Uuid,
	pub from_size: i64,
	/// The source's modification time when it was read, nanoseconds since
	/// the Unix epoch.
	pub from_modified_ns: Option<i64>,
	/// RFC 3339.
	pub copied_at: String,
	pub actor_id: Uuid,
	/// The label the caller gave, if any.
	pub actor_label: Option<String>,
	/// `user` when the space's owner asked for the copy.
	pub consent: String,
	/// The `spaces.changes` entry that recorded the copy, while it is kept.
	pub event_seq: Option<i64>,
	/// `kept`, `deleted` or `undone`.
	pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SpaceProvenanceOutput {
	/// How long a row is kept, the same as the space's changes.
	pub retention_days: u32,
	/// Newest first.
	pub copies: Vec<SpaceProvenance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpaceProvenanceQuery {
	input: SpaceProvenanceInput,
}

impl LibraryQuery for SpaceProvenanceQuery {
	type Input = SpaceProvenanceInput;
	type Output = SpaceProvenanceOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library selected".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(library_id))?;
		let space = store::find(&library, &context, self.input.id)
			.await
			.map_err(QueryError::InvalidInput)?;
		let mut output = SpaceProvenanceOutput {
			retention_days: space.retention_days,
			copies: Vec::new(),
		};
		let Some(db) = context.volume_index().read_store(space.source_id).await else {
			return Ok(output);
		};
		let rows = db
			.provenance(
				space.id,
				&sd_store::ProvenanceQuery {
					path: self.input.path,
					content_hash: self.input.content_hash,
					limit: self
						.input
						.limit
						.unwrap_or(100)
						.clamp(1, PROVENANCE_PAGE_MAX),
				},
			)
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		let peer = session.caller.peer().is_some();
		output.copies = rows
			.into_iter()
			.map(|row| SpaceProvenance {
				id: row.uuid,
				path: row.path,
				content_hash: row.content_hash,
				size: row.size,
				kind: row.kind,
				from_path: match peer {
					true => String::new(),
					false => row.from_path,
				},
				from_device: row.from_device,
				from_size: row.from_size,
				from_modified_ns: row.from_modified_ns.filter(|_| !peer),
				copied_at: row.copied_at,
				actor_id: row.actor_id,
				actor_label: row.actor_label,
				consent: row.consent,
				event_seq: row.event_seq,
				state: row.state,
			})
			.collect();
		Ok(output)
	}
}

crate::register_library_query!(SpaceProvenanceQuery, "spaces.provenance");
