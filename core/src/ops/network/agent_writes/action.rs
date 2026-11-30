use std::sync::Arc;

use super::{input::DeviceAgentWritesInput, output::DeviceAgentWritesOutput};
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, CoreAction},
		api::Caller,
	},
};

pub struct DeviceAgentWritesAction {
	input: DeviceAgentWritesInput,
}

impl CoreAction for DeviceAgentWritesAction {
	type Input = DeviceAgentWritesInput;
	type Output = DeviceAgentWritesOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		// Remote ops refuses this op from peers; this holds even if that list
		// is ever edited, since a peer able to set it could opt itself in.
		if let Some(peer) = Caller::current().peer() {
			return Err(ActionError::PermissionDenied {
				action: self.action_kind().to_string(),
				reason: format!("device {peer} cannot change remote agent writes"),
			});
		}
		let DeviceAgentWritesInput { device_id, allow } = self.input;
		let networking = context
			.get_networking()
			.await
			.ok_or_else(|| ActionError::Internal("Networking not initialized".to_string()))?;
		let persistence = networking.device_registry().read().await.persistence();
		let paired = persistence
			.set_remote_agent_writes(device_id, allow)
			.await
			.map_err(|e| ActionError::Internal(format!("Failed to save the setting: {e}")))?;
		if !paired {
			return Err(ActionError::InvalidInput(format!(
				"device {device_id} is not paired"
			)));
		}
		tracing::info!(%device_id, allow, "Remote agent writes changed for a paired device");
		Ok(DeviceAgentWritesOutput { device_id, allow })
	}

	fn action_kind(&self) -> &'static str {
		"network.device.agent_writes"
	}
}

crate::register_core_action!(DeviceAgentWritesAction, "network.device.agent_writes");
