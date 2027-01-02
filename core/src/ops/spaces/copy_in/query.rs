//! `spaces.provenance`: where the files copied into a space came from.

use crate::service::network::protocol::peer_paths::Shown;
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
	/// The absolute path the bytes were read from, on `from_device`.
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
		let shown = Shown::for_caller(&context, session.caller).await;
		let space = store::find_shown(&library, &context, self.input.id, shown.as_ref())
			.await
			.map_err(QueryError::InvalidInput)?;
		let mut output = SpaceProvenanceOutput {
			retention_days: space.retention_days,
			copies: Vec::new(),
		};
		let Some(db) = context.volume_index().read_store(space.source_id).await else {
			return Ok(output);
		};
		let limit = self
			.input
			.limit
			.unwrap_or(100)
			.clamp(1, PROVENANCE_PAGE_MAX);
		let mut query = sd_store::ProvenanceQuery {
			path: self.input.path,
			content_hash: self.input.content_hash,
			limit,
		};
		// Where rows are left out, more are read until the page is full or
		// there are no more.
		let rows = loop {
			let mut rows = db
				.provenance(space.id, &query)
				.await
				.map_err(|e| QueryError::Internal(e.to_string()))?;
			let Some(shown) = &shown else {
				break rows;
			};
			let more = rows.len() >= query.limit as usize;
			let (judge, base) = (shown.clone(), space.path.clone());
			let this_device = context.device_manager.device_id().ok();
			rows = tokio::task::spawn_blocking(move || {
				rows.retain(|row| {
					let from = std::path::Path::new(&row.from_path);
					let closed_from = if Some(row.from_device) == this_device {
						judge.hides(from, from.is_dir())
					} else {
						Shown::hides_elsewhere(from)
					};
					!closed_from && !judge.hides_in(base.as_deref(), &row.path)
				});
				rows
			})
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
			if !more || rows.len() >= limit as usize {
				rows.truncate(limit as usize);
				break rows;
			}
			query.limit = query.limit.saturating_mul(2);
		};
		output.copies = rows
			.into_iter()
			.map(|row| SpaceProvenance {
				id: row.uuid,
				path: row.path,
				content_hash: row.content_hash,
				size: row.size,
				kind: row.kind,
				from_path: row.from_path,
				from_device: row.from_device,
				from_size: row.from_size,
				from_modified_ns: row.from_modified_ns,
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
