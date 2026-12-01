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
			let before = context.volume_index().source_id_for(path);
			let tracked =
				track_and_index_as(library, context, path.to_path_buf(), name, &overrides, true)
					.await
					.map_err(|e| format!("could not track the folder: {e}"));
			let located = match tracked {
				Ok(_) => store::locate(library, context, path)
					.await
					.ok_or_else(|| "the folder was tracked but has no store here".to_string()),
				Err(error) => Err(error),
			};
			match located {
				Ok(located) => {
					created_source = true;
					located
				}
				Err(error) => {
					// Tracking can register the source and then fail, so a
					// hidden source this attempt left at the folder goes again.
					let after = context.volume_index().source_id_for(path);
					if let Some(source_id) = after.filter(|after| Some(*after) != before) {
						let in_use =
							super::store::source_in_use(library.db().conn(), source_id, &[])
								.await
								.unwrap_or(true);
						if !in_use {
							discard_source(library, context, source_id).await;
						}
					}
					return Err(BindingError::Internal(error));
				}
			}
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

	// The new space marks its folder exactly as the source reads it now, so
	// the source's content scope neither grows nor shrinks.
	let source_reads = context
		.volume_index()
		.source_config(located.source_id)
		.is_some_and(|config| config.identify_content && !config.hidden);
	let reads_contents = source_reads
		&& crate::ops::indexing::deep_scope::deep_scope(located.store.db(), &located.root)
			.await
			.map(|scope| reads(&scope, &located.relative))
			.map_err(|e| BindingError::Internal(e.to_string()))?;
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

/// Whether `scope` reads the folder `relative`: the deepest subtree it
/// marks around the folder decides.
fn reads(scope: &sd_store::DeepScope, relative: &str) -> bool {
	let depth = |subtrees: &[String]| {
		subtrees
			.iter()
			.filter(|subtree| inside(subtree.trim_matches('/'), relative).is_some())
			.map(|subtree| subtree.trim_matches('/').len() as i64)
			.max()
			.unwrap_or(-1)
	};
	let read = depth(&scope.read);
	read >= 0 && read >= depth(&scope.skip)
}

/// Remove a hidden space a client declared, and say whether it was removed.
/// A space the owner made, or one the owner has since made visible, stays.
pub async fn discard_space(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	space_id: Uuid,
) -> bool {
	let Ok(space) = store::find(library, context, space_id).await else {
		return false;
	};
	let declared = matches!(space.origin, SpaceOrigin::Client { .. });
	if !declared || space.visibility != SpaceVisibility::Hidden {
		return false;
	}
	let deleted = match SpaceDeleteAction::from_input(SpaceDeleteInput { id: space_id }) {
		Ok(action) => action
			.execute(library.clone(), context.clone())
			.await
			.map(|_| ())
			.map_err(|e| e.to_string()),
		Err(error) => Err(error),
	};
	match deleted {
		Ok(()) => true,
		Err(error) => {
			tracing::warn!(space = %space_id, %error, "could not remove a binding's hidden space");
			false
		}
	}
}

/// Remove a hidden source from the library once it holds no live space.
/// Files are never touched, and the catalog stays on disk, so its
/// assertions survive and a later declare of the folder reopens it. A
/// source the owner tracked, or has since made visible, stays.
pub async fn discard_source(library: &Arc<Library>, context: &Arc<CoreContext>, source_id: Uuid) {
	// The volume index answers for every library; only this library's own
	// registration is this library's to remove.
	if crate::ops::sources::registry::get(library.db().conn(), source_id)
		.await
		.is_err()
	{
		return;
	}
	if !context
		.volume_index()
		.source_config(source_id)
		.is_some_and(|config| config.hidden)
	{
		return;
	}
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

#[cfg(test)]
mod tests {
	use super::*;

	fn scope(read: &[&str], skip: &[&str]) -> sd_store::DeepScope {
		sd_store::DeepScope {
			read: read.iter().map(|s| s.to_string()).collect(),
			skip: skip.iter().map(|s| s.to_string()).collect(),
		}
	}

	#[test]
	fn the_deepest_marked_folder_decides() {
		let home = scope(&["Documents", "Documents/repo/docs"], &["Documents/repo"]);
		assert!(reads(&home, "Documents/notes"));
		assert!(!reads(&home, "Documents/repo/src"));
		assert!(reads(&home, "Documents/repo/docs/a"));
		assert!(!reads(&home, "code/project"));
		assert!(reads(&scope(&[""], &[]), "code/project"));
		assert!(!reads(&scope(&[], &[]), "code"));
	}
}
