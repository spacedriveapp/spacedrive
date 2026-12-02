//! `backup.create`: set up an encrypted backup drive for a space in a
//! bucket this device can reach.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use sd_backup::{drive::CreateOptions, upload::source::default_excludes, BackupError};
use sd_backup_format::ids::Version;

use super::drives::{self, DriveConfig};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::spaces::store,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupCreateInput {
	pub space_id: Uuid,
	/// Where the drive goes, as a bucket URL such as
	/// `s3://bucket/backups/notes`. The bucket must already be a cloud
	/// volume on this device.
	pub target: String,
	/// Paths the backup skips on this device. Defaults to OS and editor
	/// litter.
	#[serde(default)]
	pub excludes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupCreateOutput {
	/// The drive id, which is the space id.
	pub drive_id: Uuid,
	pub device_id: String,
	pub root_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupCreateAction {
	input: BackupCreateInput,
}

impl LibraryAction for BackupCreateAction {
	type Input = BackupCreateInput;
	type Output = BackupCreateOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.target.trim().is_empty() {
			return Err("a target bucket URL is required".into());
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		drives::refuse_unless_enabled(&context)
			.await
			.map_err(ActionError::InvalidInput)?;
		let space = store::find(&library, &context, self.input.space_id)
			.await
			.map_err(ActionError::InvalidInput)?;
		if let Some(existing) = drives::load_config(&context, &space)
			.await
			.map_err(ActionError::Internal)?
		{
			if existing.target != self.input.target {
				return Err(ActionError::InvalidInput(format!(
					"space already backs up to {}",
					existing.target
				)));
			}
		}
		let config = DriveConfig {
			space_id: space.id,
			target: self.input.target.clone(),
			device_id: drives::this_device(&context).map_err(ActionError::Internal)?,
			incarnation: 1,
			excludes: self.input.excludes.unwrap_or_else(default_excludes),
			gc: Default::default(),
		};
		let store = drives::store_for(&context, &config.target)
			.await
			.map_err(ActionError::InvalidInput)?;
		let chain = drives::chain_store(&context, &space).map_err(ActionError::Internal)?;
		let drive = drives::drive_for(store, &config, chain).map_err(ActionError::InvalidInput)?;
		let internal = |e: BackupError| ActionError::Internal(e.to_string());
		let root_version = match drive
			.create(CreateOptions {
				authority_epoch: space.authority_epoch,
			})
			.await
		{
			Ok(summary) => summary.root_version.0,
			// A retry after the first root committed but the config was not
			// saved adopts the drive, as long as this device verifies its head.
			Err(BackupError::DriveExists) => {
				let keyring = drive.keyring().await.map_err(internal)?;
				drive
					.read_head(&keyring, Version(1), None)
					.await
					.map_err(internal)?
					.ok_or_else(|| internal(BackupError::NoDrive))?
					.record
					.version
					.0
			}
			Err(e) => return Err(internal(e)),
		};
		drives::save_config(&context, &space, &config)
			.await
			.map_err(ActionError::Internal)?;
		super::bindings::sync_in_background(&context, &library);
		Ok(BackupCreateOutput {
			drive_id: space.id,
			device_id: config.device_id,
			root_version,
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.create"
	}
}

crate::register_library_action!(BackupCreateAction, "backup.create");
