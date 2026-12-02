//! `backup.gc` and `backup.gc.configure`: collect a drive's garbage on a
//! plain bucket, and turn that on or off for one drive on this device.
//!
//! Collection is off for every drive until `backup.gc.configure` turns it
//! on, because it is the only backup op that deletes data. A drive in a
//! store that collects its own garbage, such as Spacedrive Cloud, is
//! refused by the engine whatever the setting says.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use sd_backup::{
	gc::{collect, GcOptions, GcOutcome, GcReport, RetentionPolicy},
	store::memory::SystemClock,
	upload::state::State,
};
use sd_backup_format::ids::Version;

use super::drives::{self, GcSettings};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
	ops::spaces::store,
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupGcInput {
	pub space_id: Uuid,
	/// Report what would be deleted and delete nothing.
	#[serde(default)]
	pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackupGcOutcome {
	Collected,
	DryRun,
	/// Another device was uploading, restoring or collecting, so nothing
	/// was deleted. Run it again later.
	Deferred,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupGcOutput {
	pub outcome: BackupGcOutcome,
	pub head_version: u32,
	pub oldest_retained: u32,
	pub retained_roots: u32,
	pub scanned: u64,
	pub kept: u64,
	pub candidates: u64,
	pub skipped_young: u64,
	/// Objects no root reaches, such as uploads that were never committed.
	/// They are kept.
	pub unclassified: u64,
	pub unclassified_bytes: u64,
	pub deleted: u64,
	pub bytes_freed: u64,
}

impl From<GcReport> for BackupGcOutput {
	fn from(r: GcReport) -> Self {
		Self {
			outcome: match r.outcome {
				GcOutcome::Collected => BackupGcOutcome::Collected,
				GcOutcome::DryRun => BackupGcOutcome::DryRun,
				GcOutcome::Deferred => BackupGcOutcome::Deferred,
			},
			head_version: r.head_version,
			oldest_retained: r.oldest_retained,
			retained_roots: r.retained_roots,
			scanned: r.scanned,
			kept: r.kept,
			candidates: r.candidates,
			skipped_young: r.skipped_young,
			unclassified: r.unclassified,
			unclassified_bytes: r.unclassified_bytes,
			deleted: r.deleted,
			bytes_freed: r.bytes_freed,
		}
	}
}

/// Collects the garbage of a space's drive once.
pub async fn collect_space(
	library: Arc<Library>,
	context: Arc<CoreContext>,
	space_id: Uuid,
	dry_run: bool,
) -> Result<GcReport, String> {
	drives::refuse_unless_enabled(&context).await?;
	let turn = super::run::turn(space_id);
	let _turn = turn.lock().await;
	let open = drives::open(&library, &context, space_id).await?;
	if !open.config.gc.enabled {
		return Err(
			"garbage collection is off for this drive; turn it on with backup.gc.configure".into(),
		);
	}
	// Collection needs every epoch the retained roots use, so a rotation
	// another device made is imported first.
	super::devices::sync_keys(&library, &context, space_id)
		.await
		.map_err(|e| format!("could not bring the drive keys up to date: {e}"))?;
	let keyring = open.drive.keyring().await.map_err(|e| e.to_string())?;
	let mut options = GcOptions {
		retain: RetentionPolicy {
			keep_last: open.config.gc.keep_last,
			keep_days: open.config.gc.keep_days,
		},
		dry_run,
		journal: Some(drives::backup_dir(&context, &open.space)?.join("gc-journal")),
		..GcOptions::default()
	};
	if open.state_path.exists() {
		let state = State::open(&open.state_path, keyring)
			.await
			.map_err(|e| e.to_string())?;
		let cursor = state.cursor().await.map_err(|e| e.to_string())?;
		options.hint = Version(cursor.last_root_version.max(1));
		options.seen = Version(cursor.last_root_version);
		options.checkpoint = state.list_checkpoint().await.map_err(|e| e.to_string())?;
	}
	collect(&open.drive, &options, Arc::new(SystemClock))
		.await
		.map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupGcAction {
	input: BackupGcInput,
}

impl LibraryAction for BackupGcAction {
	type Input = BackupGcInput;
	type Output = BackupGcOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		collect_space(library, context, self.input.space_id, self.input.dry_run)
			.await
			.map(Into::into)
			.map_err(ActionError::InvalidInput)
	}

	fn action_kind(&self) -> &'static str {
		"backup.gc"
	}
}

crate::register_library_action!(BackupGcAction, "backup.gc");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupGcConfigureInput {
	pub space_id: Uuid,
	pub enabled: bool,
	#[serde(default)]
	pub keep_last: Option<u32>,
	#[serde(default)]
	pub keep_days: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupGcConfigureAction {
	input: BackupGcConfigureInput,
}

impl LibraryAction for BackupGcConfigureAction {
	type Input = BackupGcConfigureInput;
	type Output = GcSettings;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.keep_last == Some(0) {
			return Err("keep_last must be at least 1, so the head is always kept".into());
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
		let turn = super::run::turn(space.id);
		let _turn = turn.lock().await;
		let mut config = drives::load_config(&context, &space)
			.await
			.map_err(ActionError::Internal)?
			.ok_or_else(|| {
				ActionError::InvalidInput(format!(
					"space {} has no backup drive on this device",
					space.id
				))
			})?;
		config.gc = GcSettings {
			enabled: self.input.enabled,
			keep_last: self.input.keep_last.unwrap_or(config.gc.keep_last),
			keep_days: self.input.keep_days.unwrap_or(config.gc.keep_days),
		};
		drives::save_config(&context, &space, &config)
			.await
			.map_err(ActionError::Internal)?;
		Ok(config.gc)
	}

	fn action_kind(&self) -> &'static str {
		"backup.gc.configure"
	}
}

crate::register_library_action!(BackupGcConfigureAction, "backup.gc.configure");
