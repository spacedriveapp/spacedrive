//! `backup.status`: whether a space has a drive on this device, and how
//! far its backup has got.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use sd_backup::upload::state::State;
use sd_backup_format::ids::Version;

use super::drives;
use crate::{
	context::CoreContext,
	infra::query::{LibraryQuery, QueryError, QueryResult},
	ops::spaces::store,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupStatusInput {
	pub space_id: Uuid,
	/// Also read and verify the drive's head in the store.
	#[serde(default)]
	pub check_head: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupStatusOutput {
	pub enabled: bool,
	pub configured: bool,
	pub target: Option<String>,
	pub device_id: Option<String>,
	/// The last root this device committed or verified.
	pub last_root_version: Option<u32>,
	/// The change-log position the next run starts after.
	pub last_event_seq: Option<i64>,
	/// The verified head in the store, with `check_head`.
	pub head_version: Option<u32>,
	/// Why the head could not be read, with `check_head`.
	pub head_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupStatusQuery {
	input: BackupStatusInput,
}

impl LibraryQuery for BackupStatusQuery {
	type Input = BackupStatusInput;
	type Output = BackupStatusOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library selected".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or(QueryError::LibraryNotFound(library_id))?;
		let space = store::find(&library, &context, self.input.space_id)
			.await
			.map_err(QueryError::InvalidInput)?;
		let mut out = BackupStatusOutput {
			enabled: drives::enabled(&context).await,
			configured: false,
			target: None,
			device_id: None,
			last_root_version: None,
			last_event_seq: None,
			head_version: None,
			head_error: None,
		};
		let Some(config) = drives::load_config(&context, &space)
			.await
			.map_err(QueryError::Internal)?
		else {
			return Ok(out);
		};
		out.configured = true;
		out.target = Some(config.target.clone());
		out.device_id = Some(config.device_id.clone());
		let open = drives::open(&library, &context, space.id).await;
		let keyring = match &open {
			Ok(open) => open.drive.keyring().await.map_err(|e| e.to_string()),
			Err(e) => Err(e.clone()),
		};
		let mut hint = Version(1);
		let mut checkpoint = None;
		if let (Ok(open), Ok(keyring)) = (&open, &keyring) {
			if open.state_path.exists() {
				if let Ok(state) = State::open(&open.state_path, keyring.clone()).await {
					if let Ok(cursor) = state.cursor().await {
						out.last_root_version = Some(cursor.last_root_version);
						out.last_event_seq = Some(cursor.last_event_seq);
						hint = Version(cursor.last_root_version.max(1));
					}
					checkpoint = state.list_checkpoint().await.ok().flatten();
				}
			}
		}
		if self.input.check_head {
			match (open, keyring) {
				(Ok(open), Ok(keyring)) => match open
					.drive
					.read_head(&keyring, hint, checkpoint.as_ref())
					.await
				{
					Ok(head) => out.head_version = head.map(|h| h.record.version.0),
					Err(e) => out.head_error = Some(e.to_string()),
				},
				(Err(e), _) | (_, Err(e)) => out.head_error = Some(e),
			}
		}
		Ok(out)
	}
}

crate::register_library_query!(BackupStatusQuery, "backup.status");
