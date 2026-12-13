use super::{input::DeleteGroupInput, output::DeleteGroupOutput};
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
pub struct DeleteGroupAction {
	input: DeleteGroupInput,
}

impl LibraryAction for DeleteGroupAction {
	type Input = DeleteGroupInput;
	type Output = DeleteGroupOutput;

	fn from_input(input: DeleteGroupInput) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: std::sync::Arc<crate::library::Library>,
		_context: std::sync::Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let db = library.db().conn();

		let group_model = crate::infra::db::entities::layout_group::Entity::find()
			.filter(crate::infra::db::entities::layout_group::Column::Uuid.eq(self.input.group_id))
			.one(db)
			.await
			.map_err(ActionError::SeaOrm)?
			.ok_or_else(|| {
				ActionError::Internal(format!("Group {} not found", self.input.group_id))
			})?;

		let group_id = group_model.uuid;

		// Sync child item deletions before cascading delete so FKs still resolve on peers.
		let child_items = crate::infra::db::entities::layout_item::Entity::find()
			.filter(crate::infra::db::entities::layout_item::Column::GroupId.eq(group_model.id))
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

		library
			.sync_model_with_db(&group_model, crate::infra::sync::ChangeType::Delete, db)
			.await
			.map_err(|e| ActionError::Internal(format!("Failed to sync group deletion: {}", e)))?;

		// Delete will cascade to items due to foreign key constraints
		group_model.delete(db).await.map_err(ActionError::SeaOrm)?;

		// Emit ResourceDeleted event for the group and cascaded items
		use crate::domain::{resource::EventEmitter, LayoutGroup, LayoutItem};
		for child_item in &child_items {
			LayoutItem::emit_deleted(child_item.uuid, library.event_bus());
		}
		LayoutGroup::emit_deleted(group_id, library.event_bus());

		// Emit virtual resource events (sidebar_layout) via ResourceManager
		let resource_manager = crate::domain::ResourceManager::new(
			std::sync::Arc::new(library.db().conn().clone()),
			library.event_bus().clone(),
		);
		resource_manager
			.emit_resource_events("layout_group", vec![group_id])
			.await
			.map_err(|e| ActionError::Internal(format!("Failed to emit resource events: {}", e)))?;

		Ok(DeleteGroupOutput { success: true })
	}

	fn action_kind(&self) -> &'static str {
		"layouts.delete_group"
	}
}

crate::register_library_action!(DeleteGroupAction, "layouts.delete_group");
