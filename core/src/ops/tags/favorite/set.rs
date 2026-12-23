//! Set or clear the favorite on entries.
//!
//! Setting is `tags.apply` of the system Favorite tag and clearing is
//! `tags.unapply` of it, so the write path, the stamps, the outbox for
//! remote-owned sources and the change events are the tag path's own. This
//! action seeds the definition first, so the tag never fails as unknown.

use super::{ensure_definition, favorite_tag_id, validate_entries};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::tags::{ApplyTagsAction, ApplyTagsInput, TagTargets, UnapplyTagsAction, UnapplyTagsInput},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SetFavoriteInput {
	/// Entries by the uuid the volume index gave them.
	pub entry_ids: Vec<Uuid>,
	/// `true` to favorite, `false` to clear.
	pub favorite: bool,
}

impl SetFavoriteInput {
	pub fn validate(&self) -> Result<(), String> {
		validate_entries(&self.entry_ids)
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct SetFavoriteOutput {
	/// The state the named entries now carry.
	pub favorite: bool,
	/// Entries whose stores now durably carry the change.
	pub entries_updated: u32,
	/// Entries on remote-owned sources: authored durably here, delivered to
	/// the owner when it next answers.
	pub entries_pending: u32,
	/// Entries that could not be found, one line each.
	pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetFavoriteAction {
	input: SetFavoriteInput,
}

impl LibraryAction for SetFavoriteAction {
	type Input = SetFavoriteInput;
	type Output = SetFavoriteOutput;

	fn from_input(input: SetFavoriteInput) -> Result<Self, String> {
		input.validate()?;
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		ensure_definition(&library, &context.volume_index())
			.await
			.map_err(|e| ActionError::Internal(format!("could not seed the favorite tag: {e}")))?;

		let targets = TagTargets::File(self.input.entry_ids.clone());
		let tag_ids = vec![favorite_tag_id()];

		let (updated, pending, warnings) = if self.input.favorite {
			let output = ApplyTagsAction::from_input(ApplyTagsInput { targets, tag_ids })
				.map_err(ActionError::InvalidInput)?
				.execute(library, context)
				.await?;
			(
				output.targets_tagged,
				output.targets_pending,
				output.warnings,
			)
		} else {
			let output = UnapplyTagsAction::from_input(UnapplyTagsInput { targets, tag_ids })
				.map_err(ActionError::InvalidInput)?
				.execute(library, context)
				.await?;
			(
				output.targets_untagged,
				output.targets_pending,
				output.warnings,
			)
		};

		Ok(SetFavoriteOutput {
			favorite: self.input.favorite,
			entries_updated: updated,
			entries_pending: pending,
			warnings,
		})
	}

	fn action_kind(&self) -> &'static str {
		"tags.favorite.set"
	}
}

crate::register_library_action!(SetFavoriteAction, "tags.favorite.set");
