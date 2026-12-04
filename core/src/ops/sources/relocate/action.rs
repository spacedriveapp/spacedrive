//! Point a filesystem source at a new root.
//!
//! A source is anchored to the volume it was tracked on and a path inside
//! that volume. Moving the folder, restoring a library on another machine, or
//! unpacking a copied library leaves that anchor naming a drive and path this
//! machine does not have, and every listing under the folder's new location
//! comes back with no source. Relocation re-anchors the source where its files
//! are now and keeps everything the library knows about it: the id, the store
//! with its records and assertions, the settings, the derived media.
//!
//! Nothing is walked. The store's records are relative to the root, so they
//! refill the map under the new root as they are. A folder whose contents
//! changed while it moved catches up on its next walk, which tracking the
//! same folder again starts under the same id.

use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::indexing::{
		sources::{on_source_stores_dir, StorePlacement},
		VolumeAnchor,
	},
	ops::sources::registry,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RelocateSourceInput {
	pub source_id: String,
	/// Where the source's files are now: an absolute path to a directory on
	/// this device.
	pub root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct RelocateSourceOutput {
	pub id: Uuid,
	/// The root the source resolved to before, when it resolved to one.
	pub previous_root: Option<PathBuf>,
	/// The new root, as the index spells it.
	pub root: PathBuf,
	/// The volume the source is now anchored to, when Spacedrive tracks one
	/// under the new root.
	pub volume_uuid: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelocateSourceAction {
	input: RelocateSourceInput,
}

impl LibraryAction for RelocateSourceAction {
	type Input = RelocateSourceInput;
	type Output = RelocateSourceOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.source_id.trim().is_empty() {
			return Err("Source ID cannot be empty".to_string());
		}
		if !input.root.is_absolute() {
			return Err("The new root must be an absolute path".to_string());
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let id = Uuid::parse_str(self.input.source_id.trim())
			.map_err(|e| ActionError::InvalidInput(format!("Invalid source ID: {e}")))?;
		let index = context.volume_index();

		let row = registry::get(library.db().conn(), id).await.map_err(|_| {
			ActionError::InvalidInput(format!("source {id} is not in this library"))
		})?;
		if row.data_type != crate::infra::db::entities::source::FILESYSTEM_DATA_TYPE {
			return Err(ActionError::InvalidInput(format!(
				"source {id} is a {} source; only filesystem sources have a root to move",
				row.data_type
			)));
		}
		if !index
			.sources_of(library.id())
			.iter()
			.any(|source| source.id == id)
		{
			return Err(ActionError::InvalidInput(format!(
				"source {id} is not registered on this device"
			)));
		}

		let requested = &self.input.root;
		if !tokio::fs::metadata(requested)
			.await
			.is_ok_and(|metadata| metadata.is_dir())
		{
			return Err(ActionError::InvalidInput(format!(
				"{} is not a directory",
				requested.display()
			)));
		}

		// The volume decides how the root is written, as it does when a
		// source is tracked, so the source anchors to the drive it is on.
		let located = context.volume_manager.locate_path(requested).await;
		let root = match &located {
			Some((_, spelled)) => spelled.clone(),
			None => crate::volume::spelling::index_spelling_owned(
				crate::common::utils::strip_windows_extended_prefix(
					tokio::fs::canonicalize(requested)
						.await
						.unwrap_or_else(|_| requested.clone()),
				),
			),
		};
		let volume = located.map(|(volume, _)| volume);

		if let Some(other) = index.overlapping_source_of_another_library(library.id(), &root) {
			return Err(ActionError::InvalidInput(format!(
				"{} overlaps {}, a source of library {}; a path is kept by one library on this device",
				root.display(),
				other.root.display(),
				other.library.unwrap_or_default()
			)));
		}

		// A store placed on the source travels with its folder. A root
		// without its database would open an empty catalog in its place and
		// leave the assertions behind.
		let config = index.source_config(id).unwrap_or_default();
		if config.placement == StorePlacement::OnSource {
			let store = on_source_stores_dir(&root)
				.join(id.simple().to_string())
				.join("data.db");
			// The catalog is read the way the refill after the move reads it,
			// every page, before anything changes: that refill has no
			// original to fall back to.
			let readable = match sd_store::SourceManager::open_file_read_only(&store).await {
				Ok(db) => {
					let readable = catalog_reads(db.pool()).await;
					db.pool().close().await;
					readable
				}
				Err(_) => false,
			};
			if !readable {
				return Err(ActionError::InvalidInput(format!(
					"the source keeps its catalog on the drive, and {} has no readable one at {}",
					root.display(),
					store.display()
				)));
			}
		}

		if let Some(volume) = &volume {
			context
				.volume_manager
				.ensure_volume_in_db(volume, &library)
				.await
				.map_err(|e| {
					ActionError::Internal(format!(
						"could not track volume {} for {}: {e}",
						volume.name,
						root.display()
					))
				})?;
			index.track_detected_volume(volume);
		}
		let anchor = volume.as_ref().map(|volume| VolumeAnchor {
			uuid: volume.id,
			mount_point: volume.mount_point.clone(),
		});

		let (before, after) = index
			.relocate_source(id, &root, anchor)
			.await
			.map_err(|e| ActionError::InvalidInput(e.to_string()))?;
		index
			.write_descriptor(id, library.id())
			.await
			.map_err(|e| ActionError::Internal(e.to_string()))?;

		tracing::info!(
			source = %id,
			from = %before.root.display(),
			to = %after.root.display(),
			"relocated source"
		);

		Ok(RelocateSourceOutput {
			id,
			previous_root: before.is_locatable().then_some(before.root),
			root: after.root,
			volume_uuid: after.volume_uuid,
		})
	}

	fn action_kind(&self) -> &'static str {
		"sources.relocate"
	}
}

crate::register_library_action!(RelocateSourceAction, "sources.relocate");

/// Whether a catalog passes SQLite's page check and every record decodes
/// through the query that refills a map from it.
async fn catalog_reads(pool: &sqlx::SqlitePool) -> bool {
	let check: Result<String, _> = sqlx::query_scalar("PRAGMA quick_check")
		.fetch_one(pool)
		.await;
	if !check.is_ok_and(|result| result == "ok") {
		return false;
	}
	let mut after = 0i64;
	loop {
		match sd_store::read::rebuild_entries_page(pool, after, 2_000).await {
			Ok((rows, _)) if rows.len() < 2_000 => return true,
			Ok((_, last)) => after = last,
			Err(_) => return false,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_new_root_must_be_absolute() {
		let input = |root: &str| RelocateSourceInput {
			source_id: Uuid::nil().to_string(),
			root: PathBuf::from(root),
		};
		assert!(RelocateSourceAction::from_input(input("relative/corpus")).is_err());
		assert!(RelocateSourceAction::from_input(RelocateSourceInput {
			source_id: " ".to_string(),
			root: PathBuf::from("/srv"),
		})
		.is_err());
		#[cfg(unix)]
		assert!(RelocateSourceAction::from_input(input("/srv/corpus")).is_ok());
	}
}
