//! The space behind each entry.
//!
//! An entry inside an existing space reuses it, the innermost one, and
//! changes none of its settings or its visibility. Otherwise the entry gets
//! a new hidden space: in the source that already covers its folder, or in a
//! hidden source tracked for it when none does. A hidden space in a source
//! the owner tracked reads contents exactly as the source already did, so a
//! declare never changes what the owner's library indexes or finds.

use std::{path::Path, sync::Arc};

use chrono::Utc;
use uuid::Uuid;

use super::BindingError;
use crate::{
	context::CoreContext,
	domain::{SpaceKind, SpaceOrigin, SpaceVisibility},
	infra::action::LibraryAction,
	library::{config::AddOverrides, Library},
	ops::{
		sources::{track::action::track_and_index_as, DeleteSourceAction, DeleteSourceInput},
		spaces::{
			events::{inside, RETENTION_DAYS},
			store, SpaceDeleteAction, SpaceDeleteInput,
		},
	},
};

/// The space an entry stands on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backing {
	pub space_id: Uuid,
	pub source_id: Uuid,
	/// The entry's folder relative to the source root.
	pub relative: String,
	/// The space existed before this declare.
	pub reused: bool,
	/// This declare created the space.
	pub created_space: bool,
	/// This declare tracked the source.
	pub created_source: bool,
}

/// Find or make the space behind the folder `path`.
///
/// `origin` names the declaring client and binding on a new space.
pub async fn back(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	path: &Path,
	origin: SpaceOrigin,
) -> Result<Backing, BindingError> {
	let mut created_source = false;
	let located = match store::locate(library, context, path).await {
		Some(located) => located,
		None => {
			let name = path
				.file_name()
				.map(|name| name.to_string_lossy().into_owned());
			let overrides = AddOverrides {
				identify_content: Some(false),
				..AddOverrides::default()
			};
			track_and_index_as(library, context, path.to_path_buf(), name, &overrides, true)
				.await
				.map_err(|e| BindingError::Internal(format!("could not track the folder: {e}")))?;
			created_source = true;
			store::locate(library, context, path).await.ok_or_else(|| {
				BindingError::Internal("the folder was tracked but has no store here".to_string())
			})?
		}
	};

	let _one_create = store::CREATES.lock().await;
	let spaces = located
		.store
		.db()
		.spaces()
		.await
		.map_err(|e| BindingError::Internal(e.to_string()))?;
	let covering = spaces
		.iter()
		.filter(|space| inside(&space.root, &located.relative).is_some())
		.max_by_key(|space| space.root.len());
	if let Some(space) = covering {
		return Ok(Backing {
			space_id: space.uuid,
			source_id: located.source_id,
			relative: located.relative,
			reused: true,
			created_space: false,
			created_source,
		});
	}

	let reads_contents = context
		.volume_index()
		.source_config(located.source_id)
		.is_some_and(|config| config.identify_content && !config.hidden);
	let stamp = store::stamp(context).map_err(BindingError::Internal)?;
	let id = Uuid::now_v7();
	let name = path
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_else(|| "Binding".to_string());
	let row = sd_store::SpaceRow {
		uuid: id,
		name,
		kind: SpaceKind::Folder.as_str().to_string(),
		root: located.relative.clone(),
		content_indexing: reads_contents,
		versioning: false,
		protected: "[]".to_string(),
		authority_epoch: 0,
		retention_days: RETENTION_DAYS,
		origin: origin.to_store(),
		visibility: SpaceVisibility::Hidden.as_str().to_string(),
		created_at: Utc::now().to_rfc3339(),
		deleted: false,
		updated_hlc: stamp.hlc,
		origin_device: stamp.device_uuid,
	};
	located
		.store
		.db()
		.put_space(&row)
		.await
		.map_err(|e| BindingError::Internal(format!("could not save the space: {e}")))?;
	store::invalidate(located.source_id);
	Ok(Backing {
		space_id: id,
		source_id: located.source_id,
		relative: located.relative,
		reused: false,
		created_space: true,
		created_source,
	})
}

/// Undo what [`back`] made for a binding that no longer needs it: the
/// hidden space it created, while still hidden and still the binding's, and
/// the hidden source it tracked, once nothing else stands in it. Files are
/// never touched, and the source's catalog stays on disk, so its assertions
/// survive and a later declare of the folder reopens it.
pub async fn discard(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	space_id: Uuid,
	source_id: Option<Uuid>,
	binding: Uuid,
) {
	if let Ok(space) = store::find(library, context, space_id).await {
		let ours = matches!(space.origin, SpaceOrigin::Client { binding: b, .. } if b == binding);
		if ours && space.visibility == SpaceVisibility::Hidden {
			let deleted = match SpaceDeleteAction::from_input(SpaceDeleteInput { id: space_id }) {
				Ok(action) => action
					.execute(library.clone(), context.clone())
					.await
					.map_err(|e| e.to_string()),
				Err(error) => Err(error),
			};
			if let Err(error) = deleted {
				tracing::warn!(space = %space_id, %error, "could not remove a binding's hidden space");
			}
		}
	}
	let Some(source_id) = source_id else {
		return;
	};
	let index = context.volume_index();
	if !index
		.source_config(source_id)
		.is_some_and(|config| config.hidden)
	{
		return;
	}
	// The owner may have made a space in it since; then it stays.
	let holds_spaces = store::all(library, context)
		.await
		.map(|spaces| spaces.iter().any(|space| space.source_id == source_id))
		.unwrap_or(true);
	if holds_spaces {
		return;
	}
	let removed = match DeleteSourceAction::from_input(DeleteSourceInput {
		source_id: source_id.to_string(),
		delete_catalog: false,
	}) {
		Ok(action) => action
			.execute(library.clone(), context.clone())
			.await
			.map(|_| ())
			.map_err(|e| e.to_string()),
		Err(error) => Err(error),
	};
	if let Err(error) = removed {
		tracing::warn!(source = %source_id, %error, "could not remove a binding's hidden source");
	}
}
