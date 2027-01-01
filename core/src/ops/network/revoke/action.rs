use super::{input::DeviceRevokeInput, output::DeviceRevokeOutput};
use crate::infra::action::{error::ActionError, CoreAction};
use std::sync::Arc;

pub struct DeviceRevokeAction {
	pub device_id: uuid::Uuid,
	pub remove_from_library: bool,
}

impl CoreAction for DeviceRevokeAction {
	type Output = DeviceRevokeOutput;
	type Input = DeviceRevokeInput;

	fn from_input(input: Self::Input) -> std::result::Result<Self, String> {
		Ok(Self {
			device_id: input.device_id,
			remove_from_library: input.remove_from_library,
		})
	}

	async fn execute(
		self,
		context: Arc<crate::context::CoreContext>,
	) -> std::result::Result<Self::Output, ActionError> {
		tracing::info!("Revoking device: {}", self.device_id);

		let net = context
			.get_networking()
			.await
			.ok_or_else(|| ActionError::Internal("Networking not initialized".to_string()))?;

		// Access ends here even when the saved pairing cannot be removed. The
		// rest of the cleanup still runs then, and the failure is reported at
		// the end, because the device could return with the next start.
		let (mut device_ids, unsaved) = match net.revoke_device(self.device_id).await {
			Ok(ids) => (ids, None),
			Err(e) => (e.device_ids.clone(), Some(e)),
		};
		if !device_ids.contains(&self.device_id) {
			tracing::warn!("Device {} was not paired", self.device_id);
			device_ids.push(self.device_id);
		}

		// Remove from all library databases (if requested)
		if self.remove_from_library {
			tracing::info!(
				"Removing device {} from library databases (remove_from_library=true)",
				self.device_id
			);
			let libraries = context.libraries().await;
			let mut removed_from_libraries = 0;

			for library in libraries.get_open_libraries().await {
				let db = library.db().conn();

				// Delete device from library database
				use crate::infra::db::entities::device;
				use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

				match device::Entity::delete_many()
					.filter(device::Column::Uuid.is_in(device_ids.iter().copied()))
					.exec(db)
					.await
				{
					Ok(result) => {
						if result.rows_affected > 0 {
							tracing::info!(
								"Device {} removed from library {} database",
								self.device_id,
								library.id()
							);
							removed_from_libraries += 1;
						}
					}
					Err(e) => {
						tracing::warn!(
							"Failed to remove device from library {} database: {}",
							library.id(),
							e
						);
					}
				}
			}

			if removed_from_libraries > 0 {
				tracing::info!(
					"Device {} removed from {} library database(s)",
					self.device_id,
					removed_from_libraries
				);
			} else {
				tracing::warn!(
					"Device {} not found in any library databases (may have been removed already)",
					self.device_id
				);
			}
		} else {
			tracing::info!(
				"Skipping library database removal for device {} (remove_from_library=false)",
				self.device_id
			);
		}

		for device_id in device_ids {
			// A revoked device's replicas stop being served and refreshed; their
			// artifacts move aside rather than being deleted.
			let dropped =
				crate::service::mounts::peer::drop_device_replicas(&context, device_id).await;
			if dropped > 0 {
				tracing::info!(
					"Unloaded {dropped} replica(s) belonging to revoked device {device_id}"
				);
			}

			if let Err(e) = context
				.device_manager
				.remove_paired_device_from_cache(device_id)
			{
				tracing::warn!("Failed to remove device from cache: {}", e);
			}

			use crate::domain::resource::EventEmitter;
			crate::domain::device::Device::emit_deleted(device_id, &context.events);
		}

		if let Some(e) = unsaved {
			tracing::error!("The revocation is incomplete: {}", e);
			return Err(ActionError::Internal(format!(
				"Access for this device ID has ended, but the revocation is incomplete. If a read or write failed, access has ended only for now: one disk error can be enough for the device to come back as paired after a restart. In that case, revoke it again, and if that fails, restart Spacedrive, including its daemon, and then revoke it again. Cause: {e}"
			)));
		}

		tracing::info!("Device {} successfully revoked", self.device_id);
		Ok(DeviceRevokeOutput { revoked: true })
	}

	fn action_kind(&self) -> &'static str {
		"network.device.revoke"
	}
}

crate::register_core_action!(DeviceRevokeAction, "network.device.revoke");
