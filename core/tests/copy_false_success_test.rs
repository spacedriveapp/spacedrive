//! Deterministic regression tests for peer-copy and restart-recovery job lifecycle.
//!
//! Covers:
//! 1. Interrupted remote pull recovery across daemon restart (`.sdpart` swept, no false completion).
//! 2. Individual copy/pull/strategy failures transition to `Failed`, never `Completed`.
//! 3. Partial batch failures and folder-merge conflicts preserve clean items while failing the job.
//! 4. Intentional conflict skips complete at `1.0` without overwriting destination data.
//! 5. Overwrite pull failures restore prior destination data and report `Failed`.
//! 6. Restart reconciliation never overwrites terminal status or final progress with stale updates.

mod helpers;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use chrono::Utc;
use helpers::{wait_until, TestConfigBuilder};
use sd_core::{
	domain::SdPath,
	infra::{
		api::SessionContext,
		job::{
			database::{init_database, jobs, JobDb},
			output::JobOutput,
			progress::Progress,
			types::{JobId, JobStatus},
		},
		query::LibraryQuery,
	},
	library::Library,
	ops::{
		files::copy::{action::FileConflictResolution, CopyOptions, FileCopyJob},
		jobs::{
			info::{JobInfoOutput, JobInfoQuery, JobInfoQueryInput},
			list::{JobListInput, JobListOutput, JobListQuery},
		},
	},
	Core,
};
use sea_orm::{ActiveModelTrait, Set};
use tempfile::TempDir;
use uuid::Uuid;

async fn boot_networked(data_dir: &Path) -> anyhow::Result<Arc<Core>> {
	if !data_dir.join("config.json").exists() {
		let mut config = TestConfigBuilder::new(data_dir.to_path_buf()).build()?;
		config.services.networking_enabled = true;
		config.save()?;
	}
	let core = Arc::new(
		Core::new(data_dir.to_path_buf())
			.await
			.map_err(anyhow::Error::from_boxed)?,
	);
	core.context.startup_indexing.skip_default_sources();
	Ok(core)
}

fn session(library: &Library) -> SessionContext {
	let mut session = SessionContext::device_session(
		sd_core::device::get_current_device_id(),
		sd_core::device::get_current_device_slug(),
	);
	session.current_library_id = Some(library.id());
	session
}

async fn query_job_info(
	core: &Arc<Core>,
	library: &Arc<Library>,
	job_id: Uuid,
) -> anyhow::Result<Option<JobInfoOutput>> {
	Ok(JobInfoQuery::from_input(JobInfoQueryInput { job_id })
		.map_err(anyhow::Error::msg)?
		.execute(core.context.clone(), session(library))
		.await?)
}

async fn query_job_list(core: &Arc<Core>, library: &Arc<Library>) -> anyhow::Result<JobListOutput> {
	Ok(JobListQuery::from_input(JobListInput {
		status: None,
		limit: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(core.context.clone(), session(library))
	.await?)
}

async fn seed_interrupted_copy_row(
	lib_path: &Path,
	job_id: Uuid,
	copy_job: &FileCopyJob,
	status: JobStatus,
	progress: Option<f32>,
) -> anyhow::Result<()> {
	let state_bytes = rmp_serde::to_vec(copy_job)?;
	let progress_data = progress
		.map(|pct| rmp_serde::to_vec(&Progress::percentage(pct)))
		.transpose()?;

	let job_db = init_database(&lib_path.join("jobs.db")).await?;
	let now = Utc::now();
	jobs::ActiveModel {
		id: Set(job_id.to_string()),
		name: Set("file_copy".to_string()),
		state: Set(state_bytes),
		status: Set(status.to_string()),
		priority: Set(0),
		progress_type: Set(None),
		progress_data: Set(progress_data),
		parent_job_id: Set(None),
		created_at: Set(now),
		started_at: Set(Some(now)),
		completed_at: Set(None),
		paused_at: Set((status == JobStatus::Paused).then_some(now)),
		error_message: Set(None),
		warnings: Set(None),
		non_critical_errors: Set(None),
		metrics: Set(None),
		action_context: Set(None),
		action_type: Set(None),
	}
	.insert(&job_db)
	.await?;
	job_db.close().await?;
	Ok(())
}

#[tokio::test]
async fn interrupted_remote_pull_restart_never_reports_false_success() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&dest_dir).await?;
	let dest_path = dest_dir.join("large_128m.bin");

	// Boot once to initialize library schemas cleanly, then shut down before seeding pre-crash state.
	let core1 = boot_networked(&data_dir).await?;
	let lib1 = core1
		.libraries
		.create_library_no_sync("Phase01 Repro", None, core1.context.clone())
		.await?;
	let lib_id = lib1.id();
	let lib_path = lib1.path().to_path_buf();
	drop(lib1);
	core1.shutdown().await.map_err(anyhow::Error::from_boxed)?;

	// Simulate an interrupted 128 MiB remote pull left by a killed receiver:
	// 1.25 MiB in `.sd-<id>.sdpart`, matching entry in `receiving/`, no final destination,
	// and a `running` `file_copy` row in `jobs.db`.
	let partial_id = Uuid::new_v4();
	let partial_path = dest_dir.join(format!(".sd-{}.sdpart", partial_id.simple()));
	let partial_bytes = vec![0x5Au8; 1_310_720];
	tokio::fs::write(&partial_path, &partial_bytes).await?;

	let receiving_dir = data_dir.join("receiving");
	tokio::fs::create_dir_all(&receiving_dir).await?;
	let journal_entry = receiving_dir.join(partial_id.simple().to_string());
	tokio::fs::write(&journal_entry, partial_path.to_string_lossy().as_bytes()).await?;

	let job_id = Uuid::new_v4();
	let copy_job = FileCopyJob::from_paths(
		vec![SdPath::Physical {
			device_slug: "demo-node-a".to_string(),
			path: PathBuf::from("/remote/large_128m.bin"),
		}],
		SdPath::local(&dest_path),
	);
	seed_interrupted_copy_row(&lib_path, job_id, &copy_job, JobStatus::Running, Some(0.01)).await?;

	let core2 = boot_networked(&data_dir).await?;
	let lib2 = core2
		.libraries
		.get_library(lib_id)
		.await
		.expect("library reloaded on restart");

	// Startup sweep must still remove abandoned non-resumable partials.
	wait_until(
		"abandoned partial sweep",
		Duration::from_secs(10),
		|| async { (!partial_path.exists() && !journal_entry.exists()).then_some(()) },
	)
	.await?;

	let info = wait_until(
		"resumed job terminal state",
		Duration::from_secs(10),
		|| async {
			let info = query_job_info(&core2, &lib2, job_id).await.ok()??;
			info.status.is_terminal().then_some(info)
		},
	)
	.await?;

	let list = query_job_list(&core2, &lib2).await?;
	let list_item = list
		.jobs
		.iter()
		.find(|j| j.id == job_id)
		.expect("restarted job present in jobs list");

	assert!(
		!dest_path.exists(),
		"destination must not exist when remote transfer did not complete"
	);
	assert_ne!(
		info.status,
		JobStatus::Completed,
		"false success: interrupted pull reported Completed (progress={}, error={:?})",
		info.progress,
		info.error_message
	);
	assert_eq!(info.status, JobStatus::Failed);
	assert!(
		info.error_message.is_some(),
		"failed job must expose an error message"
	);
	assert_eq!(list_item.status, JobStatus::Failed);

	drop(lib2);
	core2.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn single_file_copy_failure_never_reports_completed() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&dest_dir).await?;
	let missing_src = temp.path().join("missing_source.bin");
	let dest_path = dest_dir.join("out.bin");

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Failure Repro", None, core.context.clone())
		.await?;

	let copy_job =
		FileCopyJob::from_paths(vec![SdPath::local(&missing_src)], SdPath::local(&dest_path));
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until("failed job info", Duration::from_secs(5), || async {
		let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	assert!(!dest_path.exists(), "missing source must create no file");
	assert!(
		wait_res.is_err(),
		"dispatch handle wait() must error when copy fails, got: {:?}",
		wait_res
	);
	assert_eq!(
		info.status,
		JobStatus::Failed,
		"failed copy reported {:?} with progress={} and error={:?}",
		info.status,
		info.progress,
		info.error_message
	);
	assert!(info.error_message.is_some());

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn direct_remote_pull_failure_never_reports_completed() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&dest_dir).await?;
	let dest_path = dest_dir.join("remote_missing.bin");

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Remote Failure", None, core.context.clone())
		.await?;

	let copy_job = FileCopyJob::from_paths(
		vec![SdPath::Physical {
			device_slug: "unreachable-peer".to_string(),
			path: PathBuf::from("/remote/file.bin"),
		}],
		SdPath::local(&dest_path),
	);
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until(
		"failed remote pull info",
		Duration::from_secs(5),
		|| async {
			let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
			info.status.is_terminal().then_some(info)
		},
	)
	.await?;

	assert!(!dest_path.exists());
	assert!(
		wait_res.is_err(),
		"remote failure must return Err: {wait_res:?}"
	);
	assert_eq!(info.status, JobStatus::Failed);
	assert!(info.error_message.is_some());

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn batch_partial_failure_keeps_committed_file_and_fails_job() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let src_dir = temp.path().join("src");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&src_dir).await?;
	tokio::fs::create_dir_all(dest_dir.join("collide.txt")).await?;

	let good_src = src_dir.join("good.txt");
	let bad_src = src_dir.join("collide.txt");
	tokio::fs::write(&good_src, b"good payload").await?;
	tokio::fs::write(&bad_src, b"blocked by existing dir").await?;

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Batch Partial Failure", None, core.context.clone())
		.await?;

	let copy_job = FileCopyJob::from_paths(
		vec![SdPath::local(&good_src), SdPath::local(&bad_src)],
		SdPath::local(&dest_dir),
	);
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until("batch failed info", Duration::from_secs(5), || async {
		let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	assert_eq!(
		tokio::fs::read(dest_dir.join("good.txt")).await?,
		b"good payload"
	);
	assert!(dest_dir.join("collide.txt").is_dir());
	assert!(wait_res.is_err());
	assert_eq!(info.status, JobStatus::Failed);
	assert!(info.error_message.is_some());

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn merge_conflict_failure_keeps_siblings_and_fails_job() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let src_folder = temp.path().join("src").join("bundle");
	let dest_parent = temp.path().join("dest");
	let dest_folder = dest_parent.join("bundle");
	tokio::fs::create_dir_all(&src_folder).await?;
	tokio::fs::create_dir_all(dest_folder.join("clash")).await?;

	tokio::fs::write(src_folder.join("good.txt"), b"merged leaf").await?;
	tokio::fs::write(src_folder.join("clash"), b"file vs dir conflict").await?;

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Merge Conflict Failure", None, core.context.clone())
		.await?;

	let copy_job = FileCopyJob::from_paths(
		vec![SdPath::local(&src_folder)],
		SdPath::local(&dest_parent),
	);
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until("merge failed info", Duration::from_secs(5), || async {
		let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	assert_eq!(
		tokio::fs::read(dest_folder.join("good.txt")).await?,
		b"merged leaf"
	);
	assert!(dest_folder.join("clash").is_dir());
	assert!(wait_res.is_err());
	assert_eq!(info.status, JobStatus::Failed);
	assert!(info.error_message.is_some());

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn intentional_skip_on_conflict_completes_without_overwriting() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let src_dir = temp.path().join("src");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&src_dir).await?;
	tokio::fs::create_dir_all(&dest_dir).await?;

	let src_file = src_dir.join("item.txt");
	let dest_file = dest_dir.join("item.txt");
	tokio::fs::write(&src_file, b"incoming").await?;
	tokio::fs::write(&dest_file, b"existing").await?;

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Conflict Skip", None, core.context.clone())
		.await?;

	let options = CopyOptions {
		overwrite: false,
		conflict_resolution: Some(FileConflictResolution::Skip),
		..Default::default()
	};
	let copy_job =
		FileCopyJob::from_paths(vec![SdPath::local(&src_file)], SdPath::local(&dest_dir))
			.with_options(options);
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let output = handle.wait().await?;

	let info = wait_until("skipped job info", Duration::from_secs(5), || async {
		let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	assert_eq!(tokio::fs::read(&dest_file).await?, b"existing");
	assert!(matches!(
		output,
		JobOutput::FileCopy {
			copied_count: 0,
			total_bytes: 0
		}
	));
	assert_eq!(info.status, JobStatus::Completed);
	assert!((info.progress - 1.0).abs() < f32::EPSILON);

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn strategy_execution_failure_never_reports_completed() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let src_path = temp.path().join("source.bin");
	tokio::fs::write(&src_path, b"payload").await?;

	// Parent path is a regular file so Phase 1 passes and strategy execution fails.
	let blocking_file = temp.path().join("not_a_dir");
	tokio::fs::write(&blocking_file, b"occupant").await?;
	let dest_path = blocking_file.join("out.bin");

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Strategy Failure", None, core.context.clone())
		.await?;

	let copy_job =
		FileCopyJob::from_paths(vec![SdPath::local(&src_path)], SdPath::local(&dest_path));
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until(
		"strategy failure job info",
		Duration::from_secs(5),
		|| async {
			let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
			info.status.is_terminal().then_some(info)
		},
	)
	.await?;

	assert!(wait_res.is_err());
	assert_eq!(info.status, JobStatus::Failed);
	assert!(info.error_message.is_some());
	assert_eq!(tokio::fs::read(&blocking_file).await?, b"occupant");

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn existing_destination_preserved_when_overwrite_pull_fails() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&dest_dir).await?;
	let dest_path = dest_dir.join("keep.bin");
	tokio::fs::write(&dest_path, b"precious existing bytes").await?;

	let core = boot_networked(&data_dir).await?;
	let lib = core
		.libraries
		.create_library_no_sync("Preserve On Overwrite Fail", None, core.context.clone())
		.await?;

	let copy_job = FileCopyJob::from_paths(
		vec![SdPath::Physical {
			device_slug: "unreachable-peer".to_string(),
			path: PathBuf::from("/remote/keep.bin"),
		}],
		SdPath::local(&dest_path),
	)
	.with_options(CopyOptions {
		overwrite: true,
		conflict_resolution: Some(FileConflictResolution::Overwrite),
		..Default::default()
	});
	let handle = lib.jobs().dispatch(copy_job).await?;
	let job_id = handle.id();
	let wait_res = handle.wait().await;

	let info = wait_until("failed overwrite pull", Duration::from_secs(5), || async {
		let info = query_job_info(&core, &lib, job_id.0).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	assert!(wait_res.is_err());
	assert_eq!(info.status, JobStatus::Failed);
	assert_eq!(
		tokio::fs::read(&dest_path).await?,
		b"precious existing bytes"
	);

	drop(lib);
	core.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn terminal_state_not_overwritten_by_stale_progress_or_running_update() -> anyhow::Result<()>
{
	let temp = TempDir::new()?;
	let data_dir = temp.path().join("core_data");
	let src_dir = temp.path().join("src");
	let dest_dir = temp.path().join("dest");
	tokio::fs::create_dir_all(&src_dir).await?;
	tokio::fs::create_dir_all(&dest_dir).await?;

	let skip_src = src_dir.join("skip.bin");
	let skip_dest = dest_dir.join("skip.bin");
	tokio::fs::write(&skip_src, b"new").await?;
	tokio::fs::write(&skip_dest, b"existing").await?;

	let core1 = boot_networked(&data_dir).await?;
	let lib1 = core1
		.libraries
		.create_library_no_sync("Terminal Overwrite Check", None, core1.context.clone())
		.await?;
	let lib_id = lib1.id();
	let lib_path = lib1.path().to_path_buf();
	drop(lib1);
	core1.shutdown().await.map_err(anyhow::Error::from_boxed)?;

	// Seed both a fast-failing job and a fast-completing skip job as non-terminal
	// rows with stale non-terminal progress before restart.
	let fail_job_id = Uuid::new_v4();
	let fail_job = FileCopyJob::from_paths(
		vec![SdPath::Physical {
			device_slug: "unreachable-peer".to_string(),
			path: PathBuf::from("/remote/fast_fail.bin"),
		}],
		SdPath::local(dest_dir.join("fast_fail.bin")),
	);
	seed_interrupted_copy_row(
		&lib_path,
		fail_job_id,
		&fail_job,
		JobStatus::Running,
		Some(0.42),
	)
	.await?;

	let complete_job_id = Uuid::new_v4();
	let complete_job =
		FileCopyJob::from_paths(vec![SdPath::local(&skip_src)], SdPath::local(&dest_dir))
			.with_options(CopyOptions {
				overwrite: false,
				conflict_resolution: Some(FileConflictResolution::Skip),
				..Default::default()
			});
	seed_interrupted_copy_row(
		&lib_path,
		complete_job_id,
		&complete_job,
		JobStatus::Paused,
		Some(0.15),
	)
	.await?;

	let core2 = boot_networked(&data_dir).await?;
	let lib2 = core2
		.libraries
		.get_library(lib_id)
		.await
		.expect("library reloaded on restart");

	// Yield until background progress-close and monitor tasks drain completely.
	let fail_info = wait_until("failed job settled", Duration::from_secs(10), || async {
		let info = query_job_info(&core2, &lib2, fail_job_id).await.ok()??;
		info.status.is_terminal().then_some(info)
	})
	.await?;

	let complete_info = wait_until(
		"completed skip job settled",
		Duration::from_secs(10),
		|| async {
			let info = query_job_info(&core2, &lib2, complete_job_id)
				.await
				.ok()??;
			info.status.is_terminal().then_some(info)
		},
	)
	.await?;

	// Reboot a third time to read purely persisted DB state after all tasks finished.
	drop(lib2);
	core2.shutdown().await.map_err(anyhow::Error::from_boxed)?;

	let core3 = boot_networked(&data_dir).await?;
	let lib3 = core3
		.libraries
		.get_library(lib_id)
		.await
		.expect("library reloaded on second restart");

	let fail_persisted = query_job_info(&core3, &lib3, fail_job_id)
		.await?
		.expect("failed job persisted");
	let complete_persisted = query_job_info(&core3, &lib3, complete_job_id)
		.await?
		.expect("completed job persisted");

	assert_eq!(fail_info.status, JobStatus::Failed);
	assert_eq!(fail_persisted.status, JobStatus::Failed);
	assert!(fail_persisted.error_message.is_some());

	assert_eq!(complete_info.status, JobStatus::Completed);
	assert_eq!(complete_persisted.status, JobStatus::Completed);
	assert!(
		(complete_persisted.progress - 1.0).abs() < f32::EPSILON,
		"final completed progress must remain 1.0, got {}",
		complete_persisted.progress
	);

	drop(lib3);
	core3.shutdown().await.map_err(anyhow::Error::from_boxed)?;
	Ok(())
}

#[tokio::test]
async fn terminal_progress_protected_at_db_persistence_boundary() -> anyhow::Result<()> {
	let temp = TempDir::new()?;
	let conn = init_database(&temp.path().join("jobs.db")).await?;
	let job_db = JobDb::new(conn);

	let dummy_job = FileCopyJob::from_paths(
		vec![SdPath::local(temp.path().join("src.bin"))],
		SdPath::local(temp.path().join("dst.bin")),
	);
	let state_bytes = rmp_serde::to_vec(&dummy_job)?;

	for (terminal_status, terminal_pct, stale_pct) in [
		(JobStatus::Completed, 1.0f32, 0.25f32),
		(JobStatus::Failed, 0.6f32, 0.1f32),
		(JobStatus::Cancelled, 0.4f32, 0.05f32),
	] {
		let id = Uuid::new_v4();
		let now = Utc::now();
		jobs::ActiveModel {
			id: Set(id.to_string()),
			name: Set("file_copy".to_string()),
			state: Set(state_bytes.clone()),
			status: Set(JobStatus::Running.to_string()),
			priority: Set(0),
			progress_type: Set(None),
			progress_data: Set(None),
			parent_job_id: Set(None),
			created_at: Set(now),
			started_at: Set(Some(now)),
			completed_at: Set(None),
			paused_at: Set(None),
			error_message: Set(None),
			warnings: Set(None),
			non_critical_errors: Set(None),
			metrics: Set(None),
			action_context: Set(None),
			action_type: Set(None),
		}
		.insert(job_db.conn())
		.await?;

		job_db
			.update_status_and_progress(
				JobId(id),
				terminal_status,
				Some(&Progress::percentage(terminal_pct)),
				None,
			)
			.await?;

		// Simulate an in-flight progress write that passed the watch check before completion.
		job_db
			.update_progress(JobId(id), &Progress::percentage(stale_pct))
			.await?;

		let row = job_db
			.get_job(JobId(id))
			.await?
			.expect("terminal job row remains present");
		assert_eq!(row.status, terminal_status.to_string());
		let persisted = rmp_serde::from_slice::<Progress>(
			row.progress_data
				.as_deref()
				.expect("terminal progress persisted"),
		)?;
		assert!(
			(persisted.as_percentage().unwrap_or(-1.0) - terminal_pct).abs() < f32::EPSILON,
			"terminal {:?} progress overwritten: expected {}, got {:?}",
			terminal_status,
			terminal_pct,
			persisted.as_percentage()
		);
	}

	// Verify concurrent progress and terminal writes never lose final 1.0 progress.
	for _ in 0..20 {
		let id = Uuid::new_v4();
		let now = Utc::now();
		jobs::ActiveModel {
			id: Set(id.to_string()),
			name: Set("file_copy".to_string()),
			state: Set(state_bytes.clone()),
			status: Set(JobStatus::Running.to_string()),
			priority: Set(0),
			progress_type: Set(None),
			progress_data: Set(None),
			parent_job_id: Set(None),
			created_at: Set(now),
			started_at: Set(Some(now)),
			completed_at: Set(None),
			paused_at: Set(None),
			error_message: Set(None),
			warnings: Set(None),
			non_critical_errors: Set(None),
			metrics: Set(None),
			action_context: Set(None),
			action_type: Set(None),
		}
		.insert(job_db.conn())
		.await?;

		let stale_progress = Progress::percentage(0.1);
		let final_progress = Progress::percentage(1.0);
		let (prog_res, term_res) = tokio::join!(
			job_db.update_progress(JobId(id), &stale_progress),
			job_db.update_status_and_progress(
				JobId(id),
				JobStatus::Completed,
				Some(&final_progress),
				None,
			)
		);
		prog_res?;
		term_res?;

		let row = job_db
			.get_job(JobId(id))
			.await?
			.expect("completed job row present");
		assert_eq!(row.status, JobStatus::Completed.to_string());
		let persisted = rmp_serde::from_slice::<Progress>(
			row.progress_data
				.as_deref()
				.expect("completed progress persisted"),
		)?;
		assert!(
			(persisted.as_percentage().unwrap_or(-1.0) - 1.0).abs() < f32::EPSILON,
			"concurrent update_progress overwrote final 1.0 progress with {:?}",
			persisted.as_percentage()
		);
	}

	Ok(())
}
