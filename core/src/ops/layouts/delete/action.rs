use super::{input::LayoutDeleteInput, output::LayoutDeleteOutput};
use crate::{
	context::CoreContext,
	infra::action::{
		error::{ActionError, ActionResult},
		LibraryAction,
	},
};
use sea_orm::{ColumnTrait, EntityTrait, ModelTrait, QueryFilter};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutDeleteAction {
	input: LayoutDeleteInput,
}

impl LibraryAction for LayoutDeleteAction {
	type Input = LayoutDeleteInput;
	type Output = LayoutDeleteOutput;

	fn from_input(input: LayoutDeleteInput) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: std::sync::Arc<crate::library::Library>,
		_context: std::sync::Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let db = library.db().conn();

		let layout_model = crate::infra::db::entities::layout::Entity::find()
			.filter(crate::infra::db::entities::layout::Column::Uuid.eq(self.input.layout_id))
			.one(db)
			.await
			.map_err(ActionError::SeaOrm)?
			.ok_or_else(|| {
				ActionError::Internal(format!("Layout {} not found", self.input.layout_id))
			})?;

		let layout_id = layout_model.uuid;

		// Sync child items and groups before cascading delete so FKs resolve cleanly.
		let child_items = crate::infra::db::entities::layout_item::Entity::find()
			.filter(crate::infra::db::entities::layout_item::Column::LayoutId.eq(layout_model.id))
			.all(db)
			.await
			.map_err(ActionError::SeaOrm)?;

		let child_groups = crate::infra::db::entities::layout_group::Entity::find()
			.filter(crate::infra::db::entities::layout_group::Column::LayoutId.eq(layout_model.id))
			.all(db)
			.await
			.map_err(ActionError::SeaOrm)?;

		for child_item in &child_items {
			library
				.sync_model_with_db(child_item, crate::infra::sync::ChangeType::Delete, db)
				.await
				.map_err(|e| {
					ActionError::Internal(format!("Failed to sync child item deletion: {}", e))
				})?;
		}

		for child_group in &child_groups {
			library
				.sync_model_with_db(child_group, crate::infra::sync::ChangeType::Delete, db)
				.await
				.map_err(|e| {
					ActionError::Internal(format!("Failed to sync child group deletion: {}", e))
				})?;
		}

		library
			.sync_model(&layout_model, crate::infra::sync::ChangeType::Delete)
			.await
			.map_err(|e| ActionError::Internal(format!("Failed to sync layout deletion: {}", e)))?;

		// Delete will cascade to groups and items due to foreign key constraints
		layout_model.delete(db).await.map_err(ActionError::SeaOrm)?;

		// Emit ResourceDeleted events for real-time UI updates using EventEmitter
		use crate::domain::{resource::EventEmitter, Layout, LayoutGroup, LayoutItem};
		for child_item in &child_items {
			LayoutItem::emit_deleted(child_item.uuid, library.event_bus());
		}
		for child_group in &child_groups {
			LayoutGroup::emit_deleted(child_group.uuid, library.event_bus());
		}
		Layout::emit_deleted(layout_id, library.event_bus());

		Ok(LayoutDeleteOutput { success: true })
	}

	fn action_kind(&self) -> &'static str {
		"layouts.delete"
	}
}

crate::register_library_action!(LayoutDeleteAction, "layouts.delete");
