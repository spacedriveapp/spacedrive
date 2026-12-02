//! `backup.run`: back a space up into its drive now.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock, Mutex},
};

use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use sd_backup::upload::{state::State, RunMode, RunReport, Uploader};

use super::{drives, source::CoreSpaceSource};
use crate::{
	context::CoreContext,
	infra::action::{error::ActionError, LibraryAction},
	library::Library,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackupRunMode {
	/// Follow the change log, walking the space only when the log cannot
	/// be trusted.
	#[default]
	Incremental,
	/// Walk the whole space.
	Reconcile,
	/// Fail rather than return while any change seen at the call is not in
	/// a committed root.
	Flush,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRunInput {
	pub space_id: Uuid,
	#[serde(default)]
	pub mode: Option<BackupRunMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRunOutput {
	pub committed: bool,
	/// The drive's root version after the run.
	pub root_version: u32,
	/// Why the run walked the whole space: `asked`, `first_run`, `no_log`,
	/// `gap` or `weekly`.
	pub reconcile: Option<String>,
	pub objects_uploaded: u64,
	pub bytes_uploaded: u64,
	pub chunks_reused: u64,
	pub files_uploaded: u64,
	pub files_deleted: u64,
	/// Paths written as conflict copies.
	pub conflicts: Vec<String>,
	/// Paths left for the next run because they kept changing.
	pub skipped: Vec<String>,
}

impl From<RunReport> for BackupRunOutput {
	fn from(r: RunReport) -> Self {
		Self {
			committed: r.committed,
			root_version: r.root_version,
			reconcile: r.reconcile.map(|why| {
				use sd_backup::upload::detect::Why;
				match why {
					Why::Asked => "asked",
					Why::FirstRun => "first_run",
					Why::NoLog => "no_log",
					Why::Gap => "gap",
					Why::Weekly => "weekly",
				}
				.to_string()
			}),
			objects_uploaded: r.counters.objects_put,
			bytes_uploaded: r.counters.bytes_put,
			chunks_reused: r.counters.chunks_reused,
			files_uploaded: r.counters.files_uploaded + r.counters.files_by_reference,
			files_deleted: r.files_deleted,
			conflicts: r.conflicts,
			skipped: r.skipped_unstable,
		}
	}
}

static RUNNING: LazyLock<Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>> =
	LazyLock::new(Default::default);

/// The lock runs and collections of one space on this device take turns
/// on.
pub(super) fn turn(space_id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
	RUNNING
		.lock()
		.expect("backup run lock")
		.entry(space_id)
		.or_default()
		.clone()
}

/// Backs a space up once. Runs of one space on this device take turns,
/// since they share the drive's upload state.
pub async fn run_space(
	library: Arc<Library>,
	context: Arc<CoreContext>,
	space_id: Uuid,
	mode: RunMode,
) -> Result<RunReport, String> {
	drives::refuse_unless_enabled(&context).await?;
	let turn = turn(space_id);
	let _turn = turn.lock().await;
	// A rotation must reach this device before it writes again, or it would
	// keep sealing new bytes under a key a revoked device still holds.
	let imported = super::devices::sync_keys(&library, &context, space_id)
		.await
		.map_err(|e| format!("could not bring the drive keys up to date: {e}"))?;
	if imported > 0 {
		tracing::info!(space = %space_id, epochs = imported, "imported drive key epochs before backing up");
	}
	let open = drives::open(&library, &context, space_id).await?;
	let root = open
		.space
		.path
		.clone()
		.ok_or("the space's folder is not on this device")?;
	let keyring = open.drive.keyring().await.map_err(|e| e.to_string())?;
	let state = State::open(&open.state_path, keyring)
		.await
		.map_err(|e| e.to_string())?;
	let source = Arc::new(CoreSpaceSource {
		library,
		context,
		source_id: open.space.source_id,
		space_id,
		root,
		excludes: open.config.excludes.clone(),
	});
	let mut uploader = Uploader::new(open.drive, source, state);
	uploader.run(mode).await.map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRunAction {
	input: BackupRunInput,
}

impl LibraryAction for BackupRunAction {
	type Input = BackupRunInput;
	type Output = BackupRunOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let mode = match self.input.mode.unwrap_or_default() {
			BackupRunMode::Incremental => RunMode::Incremental,
			BackupRunMode::Reconcile => RunMode::Reconcile,
			BackupRunMode::Flush => RunMode::FlushBarrier,
		};
		run_space(library, context, self.input.space_id, mode)
			.await
			.map(Into::into)
			.map_err(ActionError::Internal)
	}

	fn action_kind(&self) -> &'static str {
		"backup.run"
	}
}

crate::register_library_action!(BackupRunAction, "backup.run");
