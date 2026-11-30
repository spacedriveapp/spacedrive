//! Keeping a space's provenance in step with what happens to its files.

use std::{collections::HashMap, path::Path, sync::LazyLock};

use chrono::Utc;
use parking_lot::Mutex;
use tracing::warn;
use uuid::Uuid;

use crate::{
	context::CoreContext,
	ops::spaces::{
		events::{self, InSpace},
		store,
	},
};
use sd_store::{ProvenanceRow, SpaceEvent};

/// Whether each space has any provenance rows, so a change in a space that
/// never had a copy costs no store write.
static HAS_ROWS: LazyLock<Mutex<HashMap<Uuid, bool>>> = LazyLock::new(Default::default);

async fn has_rows(context: &CoreContext, source_id: Uuid, space_id: Uuid) -> bool {
	if let Some(known) = HAS_ROWS.lock().get(&space_id) {
		return *known;
	}
	let Some(db) = context.volume_index().read_store(source_id).await else {
		return false;
	};
	match db.has_provenance(space_id).await {
		Ok(has) => {
			HAS_ROWS.lock().insert(space_id, has);
			has
		}
		Err(error) => {
			warn!(space = %space_id, %error, "could not read a space's provenance");
			false
		}
	}
}

async fn writable(
	context: &CoreContext,
	source_id: Uuid,
) -> Option<std::sync::Arc<crate::ops::indexing::store::SourceStore>> {
	let index = context.volume_index();
	let root = index.source_root(source_id)?;
	index.store_for(&root).await
}

fn stamp(context: &CoreContext) -> Option<sd_store::Stamp> {
	store::stamp(context)
		.map_err(|error| warn!(%error, "could not stamp a provenance change"))
		.ok()
}

/// Record a copy. Called inside the write turn that made it.
pub(super) async fn record(
	context: &CoreContext,
	source_id: Uuid,
	row: &ProvenanceRow,
) -> Result<(), String> {
	let store = writable(context, source_id)
		.await
		.ok_or_else(|| "the source holding this space has no store on this device".to_string())?;
	store
		.db()
		.put_provenance(row)
		.await
		.map_err(|e| format!("could not record where the copy came from: {e}"))?;
	HAS_ROWS.lock().insert(row.space_uuid, true);
	Ok(())
}

/// Follow one recorded event: a move inside the space carries the rows at
/// its path along, and a delete marks them.
pub(crate) async fn follow(context: &CoreContext, at: &InSpace, event: &SpaceEvent) {
	let moved = match (event.op.as_str(), &event.to_path) {
		("move", Some(to)) => Some(to.as_str()),
		("delete", _) => None,
		_ => return,
	};
	if !has_rows(context, at.source_id, at.space_id).await {
		return;
	}
	let (Some(store), Some(stamp)) = (writable(context, at.source_id).await, stamp(context)) else {
		return;
	};
	let result = match moved {
		Some(to) => {
			store
				.db()
				.move_provenance(at.space_id, &at.path, to, &stamp)
				.await
		}
		None => {
			store
				.db()
				.delete_provenance(at.space_id, &at.path, &stamp)
				.await
		}
	};
	// Best-effort: the event is already logged, and a row left at the old
	// path still answers a lookup by content hash.
	if let Err(error) = result {
		warn!(space = %at.space_id, %error, "could not carry a space's provenance through a change");
	}
}

/// Mark the copy that `files.undo` job `job` reversed by trashing `path`.
pub(crate) async fn undone(context: &CoreContext, path: &Path, job: Uuid, library: Uuid) {
	let Some(at) = events::space_of(context, path, Some(library)).await else {
		return;
	};
	if !has_rows(context, at.source_id, at.space_id).await {
		return;
	}
	let (Some(store), Some(stamp)) = (writable(context, at.source_id).await, stamp(context)) else {
		return;
	};
	if let Err(error) = store.db().undo_provenance(job, &stamp).await {
		warn!(space = %at.space_id, %error, "could not mark an undone copy in a space's provenance");
	}
}

/// Drop the rows of a space older than its retention, beside its change log.
pub(crate) async fn prune(context: &CoreContext, source_id: Uuid, space_id: Uuid, days: i64) {
	if !has_rows(context, source_id, space_id).await {
		return;
	}
	let Some(store) = writable(context, source_id).await else {
		return;
	};
	let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
	if let Err(error) = store.db().prune_provenance(space_id, &cutoff).await {
		warn!(space = %space_id, %error, "could not prune a space's provenance");
	}
}

/// Drop every row of a deleted space. Nothing can reach them once the space
/// is gone, and they name paths outside it.
pub(crate) async fn discard(
	context: &CoreContext,
	source_id: Uuid,
	space_id: Uuid,
) -> Result<(), String> {
	HAS_ROWS.lock().insert(space_id, false);
	let Some(store) = writable(context, source_id).await else {
		return Ok(());
	};
	store
		.db()
		.discard_provenance(space_id)
		.await
		.map(drop)
		.map_err(|e| e.to_string())
}
