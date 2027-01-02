//! Job manager for scheduling and executing jobs
//! The job manager has its own database in the library directory, not the global library database.

use super::{
	context::CheckpointHandler,
	database::{self, JobDb},
	error::{JobError, JobResult},
	executor::JobExecutor,
	handle::JobHandle,
	output::JobOutput,
	progress::Progress,
	registry::REGISTRY,
	traits::{DynJob, Job, JobHandler},
	types::{ActionContextInfo, ErasedJob, JobId, JobInfo, JobPriority, JobStatus},
};
use crate::infra::action::context::ActionContext;
use crate::{
	context::CoreContext,
	infra::event::{Event, EventBus},
	library::Library,
};
use async_trait::async_trait;
use chrono::Utc;
use sd_task_system::{TaskDispatcher, TaskHandle, TaskSystem};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, DatabaseConnection, EntityTrait, QuerySelect};
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{broadcast, mpsc, watch, Mutex, RwLock};
use tracing::{debug, error, info, warn};

/// Lets a test fix how many workers the libraries under one directory get, so
/// an ordering that needs every worker taken happens on any machine.
#[cfg(test)]
pub(crate) mod test_workers {
	use super::{JobError, TaskSystem};
	use std::{
		num::NonZeroUsize,
		path::{Path, PathBuf},
	};

	static FIXED: std::sync::Mutex<Vec<(PathBuf, NonZeroUsize)>> =
		std::sync::Mutex::new(Vec::new());

	pub(crate) fn fix(under: &Path, count: NonZeroUsize) {
		FIXED
			.lock()
			.expect("worker counts")
			.push((under.to_path_buf(), count));
	}

	pub(super) fn task_system(data_dir: &Path) -> TaskSystem<JobError> {
		FIXED
			.lock()
			.expect("worker counts")
			.iter()
			.find(|(under, _)| data_dir.starts_with(under))
			.map_or_else(TaskSystem::new, |(_, count)| {
				TaskSystem::with_workers_count(*count)
			})
	}
}

/// Manages job execution for a library
pub struct JobManager {
	db: Arc<JobDb>,
	dispatcher: Arc<TaskSystem<JobError>>,
	running_jobs: Arc<RwLock<HashMap<JobId, RunningJob>>>,
	shutdown_tx: watch::Sender<bool>,
	context: Arc<CoreContext>,
	library_id: uuid::Uuid,
}

type Run = Arc<Mutex<Option<TaskHandle<JobError>>>>;

/// How long shutdown waits for a job that has taken a pause to return.
const SHUTDOWN_STOP_LIMIT: Duration = Duration::from_secs(10);

/// Pause a job's task and wait until its run has ended, or for `limit` if one
/// is given. A run that pauses leaves the task system, so the next one starts
/// from the saved state. Returns whether the run ended.
async fn stop_run(task: &mut TaskHandle<JobError>, limit: Option<Duration>) -> bool {
	if let Err(e) = task.pause().await {
		debug!("Task {} could not be paused: {e}", task.task_id());
	}
	// A task still waiting for a worker would otherwise be parked for good.
	if let Err(e) = task.cancel().await {
		debug!("Task {} could not be removed: {e}", task.task_id());
	}
	let id = task.task_id();
	let ended = match limit {
		Some(limit) => tokio::time::timeout(limit, &mut *task).await.ok(),
		None => Some((&mut *task).await),
	};
	match ended {
		Some(Ok(_)) => true,
		Some(Err(e)) => {
			warn!("Task {id} ended without a result: {e}");
			true
		}
		None => {
			warn!("Task {id} is still stopping, not waiting for it");
			false
		}
	}
}

/// Move `status` on only if it still reads `from`, so a late change never
/// replaces what the job has reported since.
fn advance(status: &watch::Sender<JobStatus>, from: JobStatus, to: JobStatus) -> bool {
	status.send_if_modified(|current| {
		let matches = *current == from;
		if matches {
			*current = to;
		}
		matches
	})
}

struct RunningJob {
	handle: JobHandle,
	/// (name, dedup_key) identifies live work; a second dispatch of the same
	/// pair reuses this job instead of duplicating it.
	dedup_key: Option<String>,
	/// The task running the job, `None` once a pause has seen it end.
	/// Pause, resume and cancel hold this lock, so one of them acts on a job
	/// at a time.
	run: Run,
	status_tx: watch::Sender<JobStatus>,
	latest_progress: Arc<Mutex<Option<Progress>>>,
	/// Held here so that a resumed run reports to the same subscribers.
	progress_tx: mpsc::UnboundedSender<Progress>,
	broadcast_tx: broadcast::Sender<Progress>,
	persistence_complete_rx: Option<tokio::sync::oneshot::Receiver<()>>,
	job_name: String,
	action_context: Option<crate::infra::action::context::ActionContext>,
	should_emit_events: bool,
}

impl JobManager {
	/// Create a new job manager
	pub async fn new(
		data_dir: PathBuf,
		context: Arc<CoreContext>,
		library_id: uuid::Uuid,
	) -> JobResult<Self> {
		// Initialize job database at library root
		let job_db_path = data_dir.join("jobs.db");
		let db = database::init_database(&job_db_path).await?;

		// Create task system
		#[cfg(not(test))]
		let dispatcher = TaskSystem::new();
		#[cfg(test)]
		let dispatcher = test_workers::task_system(&data_dir);

		let (shutdown_tx, _) = watch::channel(false);

		let manager = Self {
			db: Arc::new(JobDb::new(db)),
			dispatcher: Arc::new(dispatcher),
			running_jobs: Arc::new(RwLock::new(HashMap::new())),
			shutdown_tx,
			context,
			library_id,
		};

		Ok(manager)
	}

	/// Initialize job manager (without resuming jobs)
	pub async fn initialize(&self) -> JobResult<()> {
		info!("Job manager initialized for library {}", self.library_id);
		Ok(())
	}

	/// Resume interrupted jobs - should be called after library is fully loaded
	pub async fn resume_interrupted_jobs_after_load(&self) -> JobResult<()> {
		info!("Resuming interrupted jobs for library {}", self.library_id);
		if let Err(e) = self.resume_interrupted_jobs().await {
			error!("Failed to resume interrupted jobs: {}", e);
		}
		Ok(())
	}

	/// Dispatch a job for execution
	pub async fn dispatch<J>(&self, job: J) -> JobResult<JobHandle>
	where
		J: Job + JobHandler + DynJob,
	{
		self.dispatch_with_priority(job, JobPriority::NORMAL, None)
			.await
	}

	/// Dispatch a job by name and parameters (useful for APIs)
	pub async fn dispatch_by_name(
		&self,
		job_name: &str,
		params: serde_json::Value,
	) -> JobResult<JobHandle> {
		self.dispatch_by_name_with_priority(job_name, params, JobPriority::NORMAL)
			.await
	}

	/// Dispatch a job by name with specific priority
	pub async fn dispatch_by_name_with_priority(
		&self,
		job_name: &str,
		params: serde_json::Value,
		priority: JobPriority,
	) -> JobResult<JobHandle> {
		// Try core job registry first
		if REGISTRY.has_job(job_name) {
			// Create job instance from core registry
			let erased_job = REGISTRY.create_job(job_name, params)?;
			return self
				.dispatch_erased_job(job_name, erased_job, priority, None)
				.await;
		}

		// Check if it's an extension job (contains colon)
		#[cfg(feature = "wasm")]
		if job_name.contains(':') {
			// Try extension job registry
			if let Some(plugin_manager) = self.context.get_plugin_manager().await {
				let job_registry = plugin_manager.read().await.job_registry();

				if job_registry.has_job(job_name) {
					// Extract state JSON from params
					let state_json = serde_json::to_string(&params).map_err(|e| {
						JobError::serialization(format!("Failed to serialize params: {}", e))
					})?;

					// Create WasmJob from registry
					let wasm_job = job_registry
						.create_wasm_job(job_name, state_json)
						.map_err(|e| JobError::NotFound(e))?;

					// Box as ErasedJob and dispatch with the extension job name
					let erased_job = Box::new(wasm_job) as Box<dyn ErasedJob>;
					return self
						.dispatch_erased_job(job_name, erased_job, priority, None)
						.await;
				}
			}
		}

		// Job not found in either registry
		Err(JobError::NotFound(format!(
			"Job type '{}' not registered",
			job_name
		)))
	}

	/// Helper method to dispatch an erased job (extracted from dispatch_by_name)
	async fn dispatch_erased_job(
		&self,
		job_name: &str,
		erased_job: Box<dyn ErasedJob>,
		priority: JobPriority,
		action_context: Option<ActionContext>,
	) -> JobResult<JobHandle> {
		let job_id = JobId::new();
		let should_persist = erased_job.should_persist();
		let should_emit_events = erased_job.should_emit_events();

		info!(
			"Dispatching job {} ({}): {} [persist: {}, emit_events: {}]",
			job_id, job_name, job_name, should_persist, should_emit_events
		);

		// Only persist to database if the job should be persisted
		if should_persist {
			// Serialize job state for database
			let state = erased_job.serialize_state()?;

			// Create database record
			let job_model = database::jobs::ActiveModel {
				id: Set(job_id.to_string()),
				name: Set(job_name.to_string()),
				state: Set(state),
				status: Set(JobStatus::Queued.to_string()),
				priority: Set(priority.0),
				progress_type: Set(None),
				progress_data: Set(None),
				parent_job_id: Set(None),
				created_at: Set(Utc::now()),
				started_at: Set(None),
				completed_at: Set(None),
				paused_at: Set(None),
				error_message: Set(None),
				warnings: Set(None),
				non_critical_errors: Set(None),
				metrics: Set(None),
				action_context: Set(None),
				action_type: Set(None),
			};

			job_model.insert(self.db.conn()).await?;
		}

		// Create channels
		let (status_tx, status_rx) = watch::channel(JobStatus::Queued);
		let (progress_tx, progress_rx) = mpsc::unbounded_channel::<Progress>();
		let (broadcast_tx, broadcast_rx) = broadcast::channel::<Progress>(100);

		// Create storage for latest progress
		let latest_progress = Arc::new(Mutex::new(None));

		// Create progress forwarding task
		let broadcast_tx_clone = broadcast_tx.clone();
		let latest_progress_clone = latest_progress.clone();
		let event_bus = self.context.events.clone();
		let job_id_clone = job_id.clone();
		let job_type_str = job_name.to_string();
		let should_emit_events_clone = should_emit_events;
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());
		tokio::spawn(async move {
			let mut progress_rx: mpsc::UnboundedReceiver<Progress> = progress_rx;
			let mut last_emit = std::time::Instant::now();
			let throttle_duration = std::time::Duration::from_millis(100);

			while let Some(progress) = progress_rx.recv().await {
				*latest_progress_clone.lock().await = Some(progress.clone());
				let _ = broadcast_tx_clone.send(progress.clone());

				// Skip event emission for background jobs
				if !should_emit_events_clone {
					continue;
				}

				// Throttle JobProgress events to prevent flooding the event bus
				let now = std::time::Instant::now();
				if now.duration_since(last_emit) < throttle_duration {
					continue;
				}
				last_emit = now;

				// Emit enhanced progress event
				use crate::infra::event::Event;

				// Extract generic progress data if available
				let generic_progress = match &progress {
					Progress::Structured(value) => {
						// Try to deserialize CopyProgress and convert to GenericProgress
						if let Ok(copy_progress) = serde_json::from_value::<
							crate::ops::files::copy::CopyProgress,
						>(value.clone())
						{
							use crate::infra::job::generic_progress::ToGenericProgress;
							Some(copy_progress.to_generic_progress())
						} else {
							None
						}
					}
					Progress::Generic(gp) => Some(gp.clone()),
					_ => None,
				};

				event_bus.emit(Event::JobProgress {
					job_id: job_id_clone.to_string(),
					job_type: job_type_str.to_string(),
					device_id,
					progress: progress.as_percentage().unwrap_or(0.0) as f64,
					message: Some(progress.to_string()),
					generic_progress,
				});
			}
		});

		// Get library from context using stored library_id
		let library = self
			.context
			.libraries()
			.await
			.get_library(self.library_id)
			.await
			.ok_or_else(|| {
				JobError::invalid_state(&format!("Library {} not found", self.library_id))
			})?;

		// Get services from context
		let networking = self.context.get_networking().await;
		let volume_manager = Some(self.context.volume_manager.clone());

		// Clone status_rx for cleanup task
		let status_rx_cleanup = status_rx.clone();

		// Create handle
		let handle = JobHandle {
			id: job_id,
			job_name: job_name.to_string(),
			task_handle: Arc::new(Mutex::new(None)),
			status_rx,
			progress_rx: broadcast_rx,
			output: Arc::new(Mutex::new(None)),
		};

		// Create persistence completion channel
		let (persistence_complete_tx, persistence_complete_rx) = tokio::sync::oneshot::channel();

		// Only enable job file logging for persistent jobs (or if explicitly configured)
		let job_logging_config = if should_persist
			|| self
				.context
				.job_logging_config
				.as_ref()
				.map(|c| c.log_ephemeral_jobs)
				.unwrap_or(false)
		{
			self.context.job_logging_config.clone()
		} else {
			None
		};

		// Create executor using the erased job
		let executor = erased_job.create_executor(
			job_id,
			job_name.to_string(),
			library.clone(),
			self.db.clone(),
			status_tx.clone(),
			progress_tx.clone(),
			broadcast_tx.clone(),
			Arc::new(DbCheckpointHandler {
				db: self.db.clone(),
			}),
			handle.output.clone(),
			networking,
			volume_manager,
			job_logging_config,
			Some(library.job_logs_dir()),
			Some(persistence_complete_tx),
			should_persist,
		);

		// Dispatch to task system
		let task_handle = self
			.dispatcher
			.get_dispatcher()
			.dispatch_boxed(executor)
			.await;

		match task_handle {
			Ok(handle_result) => {
				// Track running job
				// Clone latest_progress for monitoring task before moving into RunningJob
				let latest_progress_for_monitor = latest_progress.clone();

				self.running_jobs.write().await.insert(
					job_id,
					RunningJob {
						handle: handle.clone(),
						run: Arc::new(Mutex::new(Some(handle_result))),
						status_tx: status_tx.clone(),
						latest_progress,
						progress_tx,
						broadcast_tx,
						persistence_complete_rx: Some(persistence_complete_rx),
						job_name: job_name.to_string(),
						dedup_key: None,
						action_context: action_context.clone(),
						should_emit_events,
					},
				);

				// Spawn a task to monitor job completion and clean up
				let running_jobs = self.running_jobs.clone();
				let job_id_clone = job_id.clone();
				let event_bus = self.context.events.clone();
				let job_type_str = job_name.to_string();
				let library_id_clone = self.library_id;
				let context = self.context.clone();
				let device_id = self
					.context
					.device_manager
					.device_id()
					.unwrap_or_else(|_| uuid::Uuid::nil());
				tokio::spawn(async move {
					info!("Started cleanup monitor for job {}", job_id_clone);
					let mut status_monitor = status_rx_cleanup;
					while status_monitor.changed().await.is_ok() {
						let status = *status_monitor.borrow();
						info!("Job {} status changed to: {:?}", job_id_clone, status);
						match status {
							JobStatus::Running => {
								// Gated like every terminal event below. A job
								// that announces a start it will never announce
								// an end for leaves a row in the client that
								// nothing can clear.
								if should_emit_events {
									event_bus.emit(Event::JobStarted {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
									});
									info!("Emitted JobStarted event for job {}", job_id_clone);
								}
							}
							JobStatus::Completed => {
								// Read the output, then stop being a running job,
								// *then* announce it. Clients refetch the job list
								// when they see the completion, so a job still in
								// the map at that moment comes back in the answer
								// and nothing further arrives to clear it.
								let output = {
									let jobs = running_jobs.read().await;
									if let Some(job) = jobs.get(&job_id_clone) {
										job.handle
											.output
											.lock()
											.await
											.clone()
											.unwrap_or(Ok(JobOutput::Success))
									} else {
										Ok(JobOutput::Success)
									}
								};
								running_jobs.write().await.remove(&job_id_clone);

								if should_emit_events {
									// Emit final progress event if one exists (may have been throttled)
									if let Some(final_progress) =
										latest_progress_for_monitor.lock().await.as_ref()
									{
										let generic_progress = match final_progress {
											Progress::Structured(value) => {
												// Try to deserialize CopyProgress and convert to GenericProgress
												if let Ok(copy_progress) =
													serde_json::from_value::<
														crate::ops::files::copy::CopyProgress,
													>(value.clone())
												{
													use crate::infra::job::generic_progress::ToGenericProgress;
													Some(copy_progress.to_generic_progress())
												} else {
													None
												}
											}
											Progress::Generic(gp) => Some(gp.clone()),
											_ => None,
										};

										event_bus.emit(Event::JobProgress {
											job_id: job_id_clone.to_string(),
											job_type: job_type_str.to_string(),
											device_id,
											progress: final_progress.as_percentage().unwrap_or(0.0)
												as f64,
											message: Some(final_progress.to_string()),
											generic_progress,
										});
									}

									// Emit completion event with the job's output
									event_bus.emit(Event::JobCompleted {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
										output: output.unwrap_or(JobOutput::Success),
									});

									if should_persist {
										// Trigger library statistics recalculation after job completion
										let library_id_for_stats = library_id_clone;
										let context_for_stats = context.clone();
										tokio::spawn(async move {
											if let Some(library) = context_for_stats
												.libraries()
												.await
												.get_library(library_id_for_stats)
												.await
											{
												if let Err(e) =
													library.recalculate_statistics().await
												{
													warn!(
														library_id = %library_id_for_stats,
														job_id = %job_id_clone,
														error = %e,
														"Failed to trigger library statistics recalculation after job completion"
													);
												} else {
													debug!(
														library_id = %library_id_for_stats,
														job_id = %job_id_clone,
														"Triggered library statistics recalculation after job completion"
													);
												}
											}
										});
									}
								}

								info!(
									"Job {} completed and removed from running jobs",
									job_id_clone
								);
								break;
							}
							JobStatus::Failed => {
								// Emit event for all jobs
								if should_emit_events {
									event_bus.emit(Event::JobFailed {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
										error: "Job failed".to_string(),
									});
								}
								// Remove from running jobs
								running_jobs.write().await.remove(&job_id_clone);
								info!("Job {} failed and removed from running jobs", job_id_clone);
								break;
							}
							JobStatus::Cancelled => {
								// Emit event for all jobs
								if should_emit_events {
									event_bus.emit(Event::JobCancelled {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
									});
								}
								// Remove from running jobs
								running_jobs.write().await.remove(&job_id_clone);
								info!(
									"Job {} cancelled and removed from running jobs",
									job_id_clone
								);
								break;
							}
							_ => {} // Continue monitoring for other status changes
						}
					}
				});

				Ok(handle)
			}
			Err(e) => Err(JobError::task_system(format!("{:?}", e))),
		}
	}

	/// Whether dispatching `job` now would join a live job instead of
	/// starting one.
	pub async fn has_live<J: Job + DynJob>(&self, job: &J) -> bool {
		let Some(key) = job.dedup_key() else {
			return false;
		};
		self.running_jobs.read().await.values().any(|existing| {
			existing.job_name == J::NAME
				&& existing.dedup_key.as_deref() == Some(key.as_str())
				&& !existing.handle.status().is_terminal()
		})
	}

	/// Dispatch a job with specific priority and optional action context
	pub async fn dispatch_with_priority<J>(
		&self,
		job: J,
		priority: JobPriority,
		action_context: Option<ActionContext>,
	) -> JobResult<JobHandle>
	where
		J: Job + JobHandler + DynJob,
	{
		// The same work dispatched twice is one job. Checked against live
		// jobs before anything is persisted, so a re-track cannot stack a
		// second indexer over a walk already running.
		let dedup_key = job.dedup_key();
		if let Some(key) = dedup_key.as_deref() {
			let running = self.running_jobs.read().await;
			for existing in running.values() {
				if existing.job_name == J::NAME
					&& existing.dedup_key.as_deref() == Some(key)
					&& !existing.handle.status().is_terminal()
				{
					info!(
						job = %existing.handle.id,
						name = J::NAME,
						key,
						"dispatch deduplicated onto the live job"
					);
					return Ok(existing.handle.resubscribe(&existing.status_tx));
				}
			}
		}

		let job_id = JobId::new();
		let should_persist = job.should_persist();
		let should_emit_events = job.should_emit_events();

		if let Some(ref ctx) = action_context {
			info!(
				"Dispatching job {}: {} (from action: {}) [persist: {}]",
				job_id,
				J::NAME,
				ctx.action_type,
				should_persist
			);
		} else {
			info!(
				"Dispatching job {}: {} [persist: {}]",
				job_id,
				J::NAME,
				should_persist
			);
		}

		// Only persist to database if the job should be persisted
		if should_persist {
			// Serialize job state
			let state =
				rmp_serde::to_vec(&job).map_err(|e| JobError::serialization(format!("{}", e)))?;

			// Serialize action context if provided
			let serialized_action_context = if let Some(ref ctx) = action_context {
				Some(
					rmp_serde::to_vec(ctx)
						.map_err(|e| JobError::serialization(format!("{}", e)))?,
				)
			} else {
				None
			};

			// Create database record
			let job_model = database::jobs::ActiveModel {
				id: Set(job_id.to_string()),
				name: Set(J::NAME.to_string()),
				state: Set(state),
				status: Set(JobStatus::Queued.to_string()),
				priority: Set(priority.0),
				progress_type: Set(None),
				progress_data: Set(None),
				parent_job_id: Set(None),
				created_at: Set(Utc::now()),
				started_at: Set(None),
				completed_at: Set(None),
				paused_at: Set(None),
				error_message: Set(None),
				warnings: Set(None),
				non_critical_errors: Set(None),
				metrics: Set(None),
				action_context: Set(serialized_action_context),
				action_type: Set(action_context.as_ref().map(|ctx| ctx.action_type.clone())),
			};

			job_model.insert(self.db.conn()).await?;
		}

		// Create channels
		let (status_tx, status_rx) = watch::channel(JobStatus::Queued);
		let (progress_tx, progress_rx) = mpsc::unbounded_channel::<Progress>();
		let (broadcast_tx, broadcast_rx) = broadcast::channel::<Progress>(100);

		// Create storage for latest progress
		let latest_progress = Arc::new(Mutex::new(None));

		// Create progress forwarding task with batching and throttling
		let broadcast_tx_clone = broadcast_tx.clone();
		let latest_progress_clone = latest_progress.clone();
		let event_bus = self.context.events.clone();
		let job_id_clone = job_id.clone();
		let job_type_str = J::NAME;
		let job_db_clone = self.db.clone();
		let should_emit_events_clone = should_emit_events;
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());

		tokio::spawn(async move {
			let mut progress_rx: mpsc::UnboundedReceiver<Progress> = progress_rx;
			let mut last_db_update = std::time::Instant::now();
			let mut last_event_emit = std::time::Instant::now();
			const DB_UPDATE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
			const EVENT_EMIT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

			while let Some(progress) = progress_rx.recv().await {
				// Store latest progress
				*latest_progress_clone.lock().await = Some(progress.clone());

				// Forward progress from mpsc to broadcast
				// Ignore errors if no one is listening
				let _ = broadcast_tx_clone.send(progress.clone());

				// Database persistence (only for non-ephemeral jobs)
				if should_persist {
					if last_db_update.elapsed() >= DB_UPDATE_INTERVAL {
						if let Err(e) = job_db_clone.update_progress(job_id_clone, &progress).await
						{
							debug!("Failed to persist job progress to database: {}", e);
						}
						last_db_update = std::time::Instant::now();
					}
				}

				// Event emission (for both persistent and volume indexing jobs)
				if !should_emit_events_clone {
					continue;
				}

				// Throttle event emission to prevent flooding
				if last_event_emit.elapsed() < EVENT_EMIT_INTERVAL {
					continue;
				}
				last_event_emit = std::time::Instant::now();

				// Emit enhanced progress event
				use crate::infra::event::Event;

				// Extract generic progress data if available
				let generic_progress = match &progress {
					Progress::Structured(value) => {
						// Try to deserialize CopyProgress and convert to GenericProgress
						if let Ok(copy_progress) = serde_json::from_value::<
							crate::ops::files::copy::CopyProgress,
						>(value.clone())
						{
							use crate::infra::job::generic_progress::ToGenericProgress;
							Some(copy_progress.to_generic_progress())
						} else {
							None
						}
					}
					Progress::Generic(gp) => Some(gp.clone()),
					_ => None,
				};

				event_bus.emit(Event::JobProgress {
					job_id: job_id_clone.to_string(),
					job_type: job_type_str.to_string(),
					device_id,
					progress: progress.as_percentage().unwrap_or(0.0) as f64,
					message: Some(progress.to_string()),
					generic_progress,
				});
			}

			// Final progress update when channel closes
			if should_persist {
				if let Some(final_progress) = &*latest_progress_clone.lock().await {
					if let Err(e) = job_db_clone
						.update_progress(job_id_clone, final_progress)
						.await
					{
						debug!("Failed to persist final job progress to database: {}", e);
					}
				}
			}
		});

		// Get library from context using stored library_id
		let library = self
			.context
			.libraries()
			.await
			.get_library(self.library_id)
			.await
			.ok_or_else(|| {
				JobError::invalid_state(&format!("Library {} not found", self.library_id))
			})?;

		// Get services from context
		let networking = self.context.get_networking().await;
		let volume_manager = Some(self.context.volume_manager.clone());

		// Clone status_rx for cleanup task
		let status_rx_cleanup = status_rx.clone();

		// Create handle
		let handle = JobHandle {
			id: job_id,
			job_name: J::NAME.to_string(),
			task_handle: Arc::new(Mutex::new(None)),
			status_rx,
			progress_rx: broadcast_rx,
			output: Arc::new(Mutex::new(None)),
		};

		// Create persistence completion channel
		let (persistence_complete_tx, persistence_complete_rx) = tokio::sync::oneshot::channel();

		// Only enable job file logging for persistent jobs (or if explicitly configured)
		let job_logging_config = if should_persist
			|| self
				.context
				.job_logging_config
				.as_ref()
				.map(|c| c.log_ephemeral_jobs)
				.unwrap_or(false)
		{
			self.context.job_logging_config.clone()
		} else {
			None
		};

		// Create executor
		let executor = JobExecutor::new(
			job,
			job_id,
			J::NAME.to_string(),
			library.clone(),
			self.db.clone(),
			status_tx.clone(),
			progress_tx.clone(),
			broadcast_tx.clone(),
			Arc::new(DbCheckpointHandler {
				db: self.db.clone(),
			}),
			handle.output.clone(),
			networking,
			volume_manager,
			job_logging_config,
			Some(library.job_logs_dir()),
			Some(persistence_complete_tx),
			should_persist,
		);

		// Dispatch to task system
		let task_handle = self.dispatcher.dispatch(executor).await;

		match task_handle {
			Ok(handle_result) => {
				// We don't store the task handle in JobHandle anymore
				// since it's already stored in RunningJob

				// Track running job
				self.running_jobs.write().await.insert(
					job_id,
					RunningJob {
						handle: handle.clone(),
						run: Arc::new(Mutex::new(Some(handle_result))),
						status_tx: status_tx.clone(),
						latest_progress: latest_progress.clone(),
						progress_tx,
						broadcast_tx,
						persistence_complete_rx: Some(persistence_complete_rx),
						job_name: J::NAME.to_string(),
						dedup_key: dedup_key.clone(),
						action_context: action_context.clone(),
						should_emit_events,
					},
				);

				// Spawn a task to monitor job completion and clean up
				let running_jobs = self.running_jobs.clone();
				let job_id_clone = job_id.clone();
				let event_bus = self.context.events.clone();
				let job_type_str = J::NAME;
				let library_id_clone = self.library_id;
				let context = self.context.clone();
				let latest_progress_for_monitor = latest_progress.clone();
				let device_id = self
					.context
					.device_manager
					.device_id()
					.unwrap_or_else(|_| uuid::Uuid::nil());
				tokio::spawn(async move {
					info!("Started cleanup monitor for job {}", job_id_clone);
					let mut status_monitor = status_rx_cleanup;
					while status_monitor.changed().await.is_ok() {
						let status = *status_monitor.borrow();
						info!("Job {} status changed to: {:?}", job_id_clone, status);
						match status {
							JobStatus::Running => {
								// Gated like every terminal event below. A job
								// that announces a start it will never announce
								// an end for leaves a row in the client that
								// nothing can clear.
								if should_emit_events {
									event_bus.emit(Event::JobStarted {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
									});
									info!("Emitted JobStarted event for job {}", job_id_clone);
								}
							}
							JobStatus::Completed => {
								// Read the output, then stop being a running job,
								// *then* announce it. Clients refetch the job list
								// when they see the completion, so a job still in
								// the map at that moment comes back in the answer
								// and nothing further arrives to clear it.
								let output = {
									let jobs = running_jobs.read().await;
									if let Some(job) = jobs.get(&job_id_clone) {
										job.handle
											.output
											.lock()
											.await
											.clone()
											.unwrap_or(Ok(JobOutput::Success))
									} else {
										Ok(JobOutput::Success)
									}
								};
								running_jobs.write().await.remove(&job_id_clone);

								if should_emit_events {
									// Emit final progress event if one exists (may have been throttled)
									if let Some(final_progress) =
										latest_progress_for_monitor.lock().await.as_ref()
									{
										let generic_progress = match final_progress {
											Progress::Structured(value) => {
												// Try to deserialize CopyProgress and convert to GenericProgress
												if let Ok(copy_progress) =
													serde_json::from_value::<
														crate::ops::files::copy::CopyProgress,
													>(value.clone())
												{
													use crate::infra::job::generic_progress::ToGenericProgress;
													Some(copy_progress.to_generic_progress())
												} else {
													None
												}
											}
											Progress::Generic(gp) => Some(gp.clone()),
											_ => None,
										};

										event_bus.emit(Event::JobProgress {
											job_id: job_id_clone.to_string(),
											job_type: job_type_str.to_string(),
											device_id,
											progress: final_progress.as_percentage().unwrap_or(0.0)
												as f64,
											message: Some(final_progress.to_string()),
											generic_progress,
										});
									}

									// Emit completion event with the job's output
									event_bus.emit(Event::JobCompleted {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
										output: output.unwrap_or(JobOutput::Success),
									});
									if should_persist {
										// Trigger library statistics recalculation after job completion
										let library_id_for_stats = library_id_clone;
										let context_for_stats = context.clone();
										tokio::spawn(async move {
											if let Some(library) = context_for_stats
												.libraries()
												.await
												.get_library(library_id_for_stats)
												.await
											{
												if let Err(e) =
													library.recalculate_statistics().await
												{
													warn!(
														library_id = %library_id_for_stats,
														job_id = %job_id_clone,
														error = %e,
														"Failed to trigger library statistics recalculation after job completion"
													);
												} else {
													debug!(
														library_id = %library_id_for_stats,
														job_id = %job_id_clone,
														"Triggered library statistics recalculation after job completion"
													);
												}
											}
										});
									}
								}

								info!(
									"Job {} completed and removed from running jobs",
									job_id_clone
								);
								break;
							}
							JobStatus::Failed => {
								// Emit event for all jobs
								if should_emit_events {
									event_bus.emit(Event::JobFailed {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
										error: "Job failed".to_string(),
									});
								}
								// Remove from running jobs
								running_jobs.write().await.remove(&job_id_clone);
								info!("Job {} failed and removed from running jobs", job_id_clone);
								break;
							}
							JobStatus::Cancelled => {
								// Emit event for all jobs
								if should_emit_events {
									event_bus.emit(Event::JobCancelled {
										job_id: job_id_clone.to_string(),
										job_type: job_type_str.to_string(),
										device_id,
									});
								}
								// Remove from running jobs
								running_jobs.write().await.remove(&job_id_clone);
								info!(
									"Job {} cancelled and removed from running jobs",
									job_id_clone
								);
								break;
							}
							_ => {} // Continue monitoring for other status changes
						}
					}
				});

				Ok(handle)
			}
			Err(e) => Err(JobError::task_system(format!("{:?}", e))),
		}
	}

	/// Get a handle to a running job
	pub async fn get_job(&self, id: JobId) -> Option<JobHandle> {
		self.running_jobs
			.read()
			.await
			.get(&id)
			.map(|j| j.handle.clone())
	}

	/// List all available job types
	pub fn list_job_types(&self) -> Vec<&'static str> {
		REGISTRY.job_names()
	}

	/// Get schema for a job type
	pub fn get_job_schema(&self, job_name: &str) -> Option<super::types::JobSchema> {
		REGISTRY.get_schema(job_name)
	}

	/// Get read-only access to the job database for queries
	pub fn database(&self) -> &super::database::JobDb {
		&self.db
	}

	/// List currently running jobs from memory (for live monitoring)
	pub async fn list_running_jobs(&self) -> Vec<JobInfo> {
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());
		let running_jobs = self.running_jobs.read().await;
		let mut job_infos = Vec::new();

		for (job_id, running_job) in running_jobs.iter() {
			let handle = &running_job.handle;
			let status = handle.status();

			// Only include active jobs (running or paused) that should emit events
			// Background jobs (run_in_background=true) have should_emit_events=false
			if status.is_active() && running_job.should_emit_events {
				// Get latest progress
				let progress_percentage =
					if let Some(progress) = running_job.latest_progress.lock().await.as_ref() {
						progress.as_percentage().unwrap_or(0.0)
					} else {
						0.0
					};

				// Create JobInfo from in-memory state
				let job_info = JobInfo {
					id: job_id.0,
					name: format!("Job {}", job_id), // Use job ID as name for now
					device_id,
					status,
					progress: progress_percentage,
					created_at: chrono::Utc::now(), // Running jobs use current time as fallback
					started_at: Some(chrono::Utc::now()), // Running jobs have started
					completed_at: None,
					error_message: None,
					parent_job_id: None,
					action_type: None,
					action_context: None,
				};

				job_infos.push(job_info);
			}
		}

		job_infos
	}

	/// List all jobs with a specific status (unified query)
	pub async fn list_jobs(&self, status: Option<JobStatus>) -> JobResult<Vec<JobInfo>> {
		self.list_recent_jobs(status, None).await
	}

	/// List jobs with a specific status, keeping only the `finished_limit`
	/// newest finished jobs.
	///
	/// Background passes leave a finished row each, so a long-lived library
	/// collects tens of thousands of them. Unfinished jobs are always listed,
	/// so a cap never hides one that can still be paused or cancelled.
	pub async fn list_recent_jobs(
		&self,
		status: Option<JobStatus>,
		finished_limit: Option<u64>,
	) -> JobResult<Vec<JobInfo>> {
		use sea_orm::{ColumnTrait, QueryFilter, QueryOrder};

		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());

		// First, get running jobs from memory for accurate real-time status
		let mut all_jobs = Vec::new();
		let running_jobs_map = self.running_jobs.read().await;

		// Collect job IDs that are in memory
		let mut in_memory_ids = std::collections::HashSet::new();

		for (job_id, running_job) in running_jobs_map.iter() {
			let handle = &running_job.handle;
			let current_status = handle.status();

			in_memory_ids.insert(job_id.0.to_string());

			// Check if status matches filter
			if let Some(filter_status) = status {
				if current_status != filter_status {
					continue;
				}
			}

			// Get latest progress from memory
			let progress_percentage =
				if let Some(progress) = running_job.latest_progress.lock().await.as_ref() {
					progress.as_percentage().unwrap_or(0.0)
				} else {
					0.0
				};

			// Get job data from in-memory struct (for non-persisted jobs) or database
			let (job_name, action_type, action_context) = if let Some(ctx) =
				&running_job.action_context
			{
				// Use in-memory action_context (for ephemeral volume jobs)
				let action_context_info = ActionContextInfo {
					action_type: ctx.action_type.clone(),
					initiated_at: ctx.initiated_at,
					initiated_by: ctx.initiated_by.clone(),
					action_input: ctx.action_input.clone().into(),
					context: ctx.context.clone().into(),
				};
				(
					running_job.job_name.clone(),
					Some(ctx.action_type.clone()),
					Some(action_context_info),
				)
			} else {
				// Fall back to database query for persisted jobs
				match database::jobs::Entity::find_by_id(job_id.0.to_string())
					.into_partial_model::<database::jobs::ListRow>()
					.one(self.db.conn())
					.await?
				{
					Some(db_job) => {
						let action_context = if let Some(context_data) = &db_job.action_context {
							match rmp_serde::from_slice::<
								crate::infra::action::context::ActionContext,
							>(context_data)
							{
								Ok(ctx) => Some(ActionContextInfo {
									action_type: ctx.action_type.clone(),
									initiated_at: ctx.initiated_at,
									initiated_by: ctx.initiated_by.clone(),
									action_input: ctx.action_input.into(),
									context: ctx.context.into(),
								}),
								Err(_) => None,
							}
						} else {
							None
						};
						(db_job.name, db_job.action_type, action_context)
					}
					None => (running_job.job_name.clone(), None, None),
				}
			};

			all_jobs.push(JobInfo {
				id: job_id.0,
				name: job_name,
				device_id,
				status: current_status,
				progress: progress_percentage,
				created_at: chrono::Utc::now(), // Running jobs use current time as fallback
				started_at: Some(chrono::Utc::now()), // Running jobs have started
				completed_at: None,
				error_message: None,
				parent_job_id: None,
				action_type,
				action_context,
			});
		}
		drop(running_jobs_map);

		// Now query database for jobs not in memory. A finished job whose row
		// could not be written reads its outcome from memory, so the filter
		// runs here rather than in SQL while any are waiting.
		let filter = status;
		let mut query = database::jobs::Entity::find();

		if let Some(status) = filter.filter(|_| !self.db.has_unsettled()) {
			query = query.filter(database::jobs::Column::Status.eq(status.to_string()));
		}

		let db_jobs = match finished_limit {
			None => {
				query
					.into_partial_model::<database::jobs::ListRow>()
					.all(self.db.conn())
					.await?
			}
			Some(limit) => {
				let finished = ["completed", "failed", "cancelled"];
				let mut rows = query
					.clone()
					.filter(database::jobs::Column::Status.is_not_in(finished))
					.into_partial_model::<database::jobs::ListRow>()
					.all(self.db.conn())
					.await?;
				rows.extend(
					query
						.filter(database::jobs::Column::Status.is_in(finished))
						.order_by_desc(database::jobs::Column::CreatedAt)
						.limit(limit)
						.into_partial_model::<database::jobs::ListRow>()
						.all(self.db.conn())
						.await?,
				);
				rows
			}
		};

		// Add database jobs that aren't in memory
		for j in db_jobs {
			// Skip if already in memory (memory takes precedence)
			if in_memory_ids.contains(&j.id) {
				continue;
			}

			let id = match j.id.parse::<Uuid>() {
				Ok(id) => id,
				Err(_) => continue,
			};

			let status = match j.status.as_str() {
				"queued" => JobStatus::Queued,
				"running" => JobStatus::Running,
				"paused" => JobStatus::Paused,
				"completed" => JobStatus::Completed,
				"failed" => JobStatus::Failed,
				"cancelled" => JobStatus::Cancelled,
				_ => continue,
			};
			let unsettled = self.db.unsettled(&j.id);
			let status = unsettled.as_ref().map_or(status, |outcome| outcome.status);
			if filter.is_some_and(|wanted| wanted != status) {
				continue;
			}

			// Parse progress from database
			let progress = if let Some(progress_data) = &j.progress_data {
				rmp_serde::from_slice::<Progress>(progress_data)
					.ok()
					.and_then(|p| p.as_percentage())
					.unwrap_or(0.0)
			} else {
				0.0
			};

			// Parse action context from database
			let action_context = if let Some(context_data) = &j.action_context {
				match rmp_serde::from_slice::<crate::infra::action::context::ActionContext>(
					context_data,
				) {
					Ok(ctx) => Some(ActionContextInfo {
						action_type: ctx.action_type.clone(),
						initiated_at: ctx.initiated_at,
						initiated_by: ctx.initiated_by.clone(),
						action_input: ctx.action_input.into(),
						context: ctx.context.into(),
					}),
					Err(_) => None,
				}
			} else {
				None
			};

			let (completed_at, error_message) = match unsettled {
				Some(outcome) => (Some(outcome.completed_at), outcome.error_message),
				None => (j.completed_at, j.error_message),
			};

			all_jobs.push(JobInfo {
				id,
				name: j.name,
				device_id,
				status,
				progress,
				created_at: j.created_at,
				started_at: j.started_at,
				completed_at,
				error_message,
				parent_job_id: j.parent_job_id.and_then(|s| s.parse::<Uuid>().ok()),
				action_type: j.action_type,
				action_context,
			});
		}

		Ok(all_jobs)
	}

	/// Get detailed information about a specific job
	pub async fn get_job_info(&self, id: Uuid) -> JobResult<Option<JobInfo>> {
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());
		let job_id = JobId(id);

		if let Some(running_job) = self.running_jobs.read().await.get(&job_id) {
			let handle = &running_job.handle;
			let status = handle.status();

			// Get latest progress from memory
			let progress = if let Some(progress) = running_job.latest_progress.lock().await.as_ref()
			{
				progress.as_percentage().unwrap_or(0.0)
			} else {
				0.0
			};

			// For running jobs, we also need the job name from database. A job
			// that has just failed is still listed as running until its
			// monitor removes it, so its error comes from the row too.
			let (job_name, error_message) = match database::jobs::Entity::find_by_id(id.to_string())
				.one(self.db.conn())
				.await?
			{
				Some(db_job) => (db_job.name, db_job.error_message),
				None => (format!("Job {}", id), None), // Fallback if not in DB
			};

			return Ok(Some(JobInfo {
				id,
				name: job_name,
				device_id,
				status,
				progress,
				created_at: chrono::Utc::now(), // Running jobs use current time as fallback
				started_at: Some(chrono::Utc::now()), // Running jobs have started
				completed_at: None,             // Running jobs aren't completed yet
				error_message,
				parent_job_id: None, // TODO: Get from DB if needed
				action_type: None,
				action_context: None,
			}));
		}

		let job = database::jobs::Entity::find_by_id(id.to_string())
			.one(self.db.conn())
			.await?;

		Ok(job.and_then(|j| {
			let id = j.id.parse::<Uuid>().ok()?;
			let status = match j.status.as_str() {
				"queued" => JobStatus::Queued,
				"running" => JobStatus::Running,
				"paused" => JobStatus::Paused,
				"completed" => JobStatus::Completed,
				"failed" => JobStatus::Failed,
				"cancelled" => JobStatus::Cancelled,
				_ => return None,
			};
			let unsettled = self.db.unsettled(&j.id);
			let status = unsettled.as_ref().map_or(status, |outcome| outcome.status);
			let (completed_at, error_message) = match unsettled {
				Some(outcome) => (Some(outcome.completed_at), outcome.error_message),
				None => (j.completed_at, j.error_message),
			};

			let progress = if let Some(progress_data) = &j.progress_data {
				rmp_serde::from_slice::<Progress>(progress_data)
					.ok()
					.and_then(|p| p.as_percentage())
					.unwrap_or(0.0)
			} else {
				0.0
			};

			Some(JobInfo {
				id,
				name: j.name,
				device_id,
				status,
				progress,
				created_at: j.created_at,
				started_at: j.started_at,
				completed_at,
				error_message,
				parent_job_id: j.parent_job_id.and_then(|s| s.parse::<Uuid>().ok()),
				action_type: j.action_type,
				action_context: None, // TODO: Parse action context from j.action_context
			})
		}))
	}

	/// Resume interrupted jobs from the last run
	/// Reconcile every job row left over from the previous process.
	///
	/// The contract: after this returns, a row that says Running has a live
	/// task behind it, and everything else says what actually happened to it.
	/// A resumable job resumes; anything that cannot (unknown type, not
	/// resumable, corrupt state, failed dispatch) is marked failed with the
	/// reason, never left claiming to run. Queued rows are included, since a
	/// queue does not survive the process that held it.
	async fn resume_interrupted_jobs(&self) -> JobResult<()> {
		info!(
			library = %self.library_id,
			"Reconciling job rows left over from the previous process"
		);

		use sea_orm::{ColumnTrait, QueryFilter};
		let interrupted = database::jobs::Entity::find()
			.filter(database::jobs::Column::Status.is_in([
				JobStatus::Running.to_string(),
				JobStatus::Paused.to_string(),
				JobStatus::Queued.to_string(),
			]))
			.all(self.db.conn())
			.await?;

		if !interrupted.is_empty() {
			info!("{} interrupted job rows to reconcile", interrupted.len());
		}
		for job_record in interrupted {
			if let Ok(job_id) = job_record.id.parse::<Uuid>().map(JobId) {
				match REGISTRY.resumable(&job_record.name) {
					None => {
						self.mark_unresumed(
							job_id,
							&format!("job type '{}' unknown to this build", job_record.name),
						)
						.await;
						continue;
					}
					Some(false) => {
						self.mark_unresumed(job_id, "interrupted by restart; not resumable")
							.await;
						continue;
					}
					Some(true) => {}
				}

				info!("Resuming job {}: {}", job_id, job_record.name);
				match REGISTRY.deserialize_job(&job_record.name, &job_record.state) {
					Ok(erased_job) => {
						warn!("DEBUG: Successfully deserialized job {}", job_id);
						info!(
							"RESUME_STATE_LOAD: Job {} successfully deserialized {} bytes of state",
							job_id,
							job_record.state.len()
						);
						// Create channels for the resumed job
						let (status_tx, status_rx) = watch::channel(JobStatus::Queued);
						// Taken before the dispatch, so that the monitor sees
						// every change the run makes.
						let mut status_monitor = status_rx.clone();
						let (progress_tx, progress_rx) = mpsc::unbounded_channel::<Progress>();
						let (broadcast_tx, broadcast_rx) = broadcast::channel::<Progress>(100);

						let latest_progress = Arc::new(Mutex::new(None));

						// Create progress forwarding task with event bus emission
						let broadcast_tx_clone = broadcast_tx.clone();
						let latest_progress_clone = latest_progress.clone();
						let event_bus = self.context.events.clone();
						let job_id_clone = job_id;
						let job_type_str = job_record.name.clone();
						let job_db_clone = self.db.clone();
						let device_id = self
							.context
							.device_manager
							.device_id()
							.unwrap_or_else(|_| uuid::Uuid::nil());
						tokio::spawn(async move {
							let mut progress_rx: mpsc::UnboundedReceiver<Progress> = progress_rx;
							let mut last_db_update = std::time::Instant::now();
							let mut last_event_emit = std::time::Instant::now();
							const DB_UPDATE_INTERVAL: std::time::Duration =
								std::time::Duration::from_secs(2);
							const EVENT_EMIT_INTERVAL: std::time::Duration =
								std::time::Duration::from_millis(100);

							while let Some(progress) = progress_rx.recv().await {
								// Store latest progress
								*latest_progress_clone.lock().await = Some(progress.clone());

								// Forward progress from mpsc to broadcast
								let _ = broadcast_tx_clone.send(progress.clone());

								// Persist progress to database with throttling
								if last_db_update.elapsed() >= DB_UPDATE_INTERVAL {
									if let Err(e) =
										job_db_clone.update_progress(job_id_clone, &progress).await
									{
										debug!("Failed to persist job progress to database: {}", e);
									}
									last_db_update = std::time::Instant::now();
								}

								// Throttle event emission to prevent flooding
								if last_event_emit.elapsed() < EVENT_EMIT_INTERVAL {
									continue;
								}
								last_event_emit = std::time::Instant::now();

								// Emit enhanced progress event
								use crate::infra::event::Event;

								// Extract generic progress data if available
								let generic_progress = match &progress {
									Progress::Structured(value) => {
										// Try to deserialize CopyProgress and convert to GenericProgress
										if let Ok(copy_progress) = serde_json::from_value::<
											crate::ops::files::copy::CopyProgress,
										>(value.clone())
										{
											use crate::infra::job::generic_progress::ToGenericProgress;
											Some(copy_progress.to_generic_progress())
										} else {
											None
										}
									}
									Progress::Generic(gp) => Some(gp.clone()),
									_ => None,
								};

								event_bus.emit(Event::JobProgress {
									job_id: job_id_clone.to_string(),
									job_type: job_type_str.to_string(),
									device_id,
									progress: progress.as_percentage().unwrap_or(0.0) as f64,
									message: Some(progress.to_string()),
									generic_progress,
								});
							}

							// Final progress update when channel closes
							if let Some(final_progress) = &*latest_progress_clone.lock().await {
								if let Err(e) = job_db_clone
									.update_progress(job_id_clone, final_progress)
									.await
								{
									debug!(
										"Failed to persist final job progress to database: {}",
										e
									);
								}
							}
						});

						// Get library from context using stored library_id
						let library = self
							.context
							.libraries()
							.await
							.get_library(self.library_id)
							.await
							.ok_or_else(|| {
								JobError::invalid_state(&format!(
									"Library {} not found",
									self.library_id
								))
							})?;

						// Get services from context
						let networking = self.context.get_networking().await;
						let volume_manager = Some(self.context.volume_manager.clone());

						// Create handle
						let job_name = job_record.name.clone();
						let handle = JobHandle {
							id: job_id,
							job_name: job_name.clone(),
							task_handle: Arc::new(Mutex::new(None)),
							status_rx,
							progress_rx: broadcast_rx,
							output: Arc::new(Mutex::new(None)),
						};

						// Create persistence completion channel
						let (persistence_complete_tx, persistence_complete_rx) =
							tokio::sync::oneshot::channel();

						// Create executor using the erased job
						// Resumed jobs are always persistent (loaded from database)
						let executor = erased_job.create_executor(
							job_id,
							job_name,
							library,
							self.db.clone(),
							status_tx.clone(),
							progress_tx.clone(),
							broadcast_tx.clone(),
							Arc::new(DbCheckpointHandler {
								db: self.db.clone(),
							}),
							handle.output.clone(),
							networking,
							volume_manager,
							self.context.job_logging_config.clone(),
							self.context.job_logs_dir.clone(),
							Some(persistence_complete_tx),
							true,
						);

						// Dispatch to task system
						match self
							.dispatcher
							.get_dispatcher()
							.dispatch_boxed(executor)
							.await
						{
							Ok(task_handle) => {
								// Track running job
								// Clone latest_progress for monitoring task before moving into RunningJob
								let latest_progress_for_monitor = latest_progress.clone();

								// Deserialize action context from database if available
								let action_context =
									if let Some(context_data) = &job_record.action_context {
										rmp_serde::from_slice::<
											crate::infra::action::context::ActionContext,
										>(context_data)
										.ok()
									} else {
										None
									};

								self.running_jobs.write().await.insert(
									job_id,
									RunningJob {
										handle: handle.clone(),
										run: Arc::new(Mutex::new(Some(task_handle))),
										status_tx: status_tx.clone(),
										latest_progress,
										progress_tx,
										broadcast_tx,
										persistence_complete_rx: Some(persistence_complete_rx),
										job_name: job_record.name.clone(),
										dedup_key: None,
										action_context,
										should_emit_events: true, // Resumed jobs were persisted, so they should emit events
									},
								);

								let status_tx_resumed = status_tx.clone();
								// Spawn a task to monitor resumed job completion and clean up
								let running_jobs = self.running_jobs.clone();
								let job_id_clone = job_id.clone();
								let event_bus = self.context.events.clone();
								let job_type_str = job_record.name.to_string();
								let library_id_clone = self.library_id;
								let context = self.context.clone();
								let device_id = self
									.context
									.device_manager
									.device_id()
									.unwrap_or_else(|_| uuid::Uuid::nil());
								tokio::spawn(async move {
									while status_monitor.changed().await.is_ok() {
										let status = *status_monitor.borrow();
										match status {
											JobStatus::Running => {
												// Emit JobStarted event for resumed jobs
												event_bus.emit(Event::JobStarted {
													job_id: job_id_clone.to_string(),
													job_type: job_type_str.to_string(),
													device_id,
												});
												info!(
													"Emitted JobStarted event for resumed job {}",
													job_id_clone
												);
											}
											JobStatus::Completed => {
												// Get the final output from the handle
												let output = {
													let jobs = running_jobs.read().await;
													if let Some(job) = jobs.get(&job_id_clone) {
														job.handle
															.output
															.lock()
															.await
															.clone()
															.unwrap_or(Ok(JobOutput::Success))
													} else {
														Ok(JobOutput::Success)
													}
												};

												// Emit completion event
												event_bus.emit(Event::JobCompleted {
													job_id: job_id_clone.to_string(),
													job_type: job_type_str.clone(),
													device_id,
													output: output.unwrap_or(JobOutput::Success),
												});

												// Trigger library statistics recalculation after job completion
												let library_id_for_stats = library_id_clone;
												let context_for_stats = context.clone();
												tokio::spawn(async move {
													if let Some(library) = context_for_stats
														.libraries()
														.await
														.get_library(library_id_for_stats)
														.await
													{
														if let Err(e) =
															library.recalculate_statistics().await
														{
															warn!(
																library_id = %library_id_for_stats,
																job_id = %job_id_clone,
																error = %e,
																"Failed to trigger library statistics recalculation after resumed job completion"
															);
														} else {
															debug!(
																library_id = %library_id_for_stats,
																job_id = %job_id_clone,
																"Triggered library statistics recalculation after resumed job completion"
															);
														}
													}
												});

												// Remove from running jobs
												running_jobs.write().await.remove(&job_id_clone);
												info!("Resumed job {} completed and removed from running jobs", job_id_clone);
												break;
											}
											JobStatus::Failed => {
												// Emit failure event
												event_bus.emit(Event::JobFailed {
													job_id: job_id_clone.to_string(),
													job_type: job_type_str.clone(),
													device_id,
													error: "Job failed".to_string(),
												});
												// Remove from running jobs
												running_jobs.write().await.remove(&job_id_clone);
												info!("Resumed job {} failed and removed from running jobs", job_id_clone);
												break;
											}
											JobStatus::Cancelled => {
												// Emit cancellation event
												event_bus.emit(Event::JobCancelled {
													job_id: job_id_clone.to_string(),
													job_type: job_type_str.clone(),
													device_id,
												});
												// Remove from running jobs
												running_jobs.write().await.remove(&job_id_clone);
												info!("Resumed job {} cancelled and removed from running jobs", job_id_clone);
												break;
											}
											_ => {} // Continue monitoring for other status changes
										}
									}
								});

								advance(&status_tx_resumed, JobStatus::Queued, JobStatus::Running);
								if let Err(e) = self
									.set_row_status(
										job_id,
										&[JobStatus::Paused, JobStatus::Queued, JobStatus::Running],
										JobStatus::Running,
									)
									.await
								{
									warn!("Failed to update resumed job status in database: {}", e);
								}

								info!("Successfully resumed job {}: {}", job_id, job_record.name);
							}
							Err(e) => {
								error!("Failed to dispatch resumed job {}: {:?}", job_id, e);
								self.mark_unresumed(
									job_id,
									&format!("interrupted by restart; dispatch failed: {e:?}"),
								)
								.await;
							}
						}
					}
					Err(e) => {
						error!("Failed to deserialize job {} for resumption: {}", job_id, e);
						self.mark_unresumed(
							job_id,
							&format!("interrupted by restart; state unreadable: {e}"),
						)
						.await;
					}
				}
			}
		}

		Ok(())
	}

	/// Close the book on a row the process cannot continue. Failed with a
	/// reason is the honest state: the work did not finish, nothing is doing
	/// it, and re-dispatching it is the caller's decision to make.
	async fn mark_unresumed(&self, job_id: JobId, reason: &str) {
		warn!(job = %job_id, reason, "job could not be resumed");
		if let Err(e) = self.db.mark_failed(job_id, reason).await {
			error!(job = %job_id, %e, "could not record the failure, row left stale");
		}
	}

	/// Pause a running job. Returns once its run has ended, with an error if
	/// the job finished instead of pausing.
	pub async fn pause_job(&self, job_id: JobId) -> JobResult<()> {
		self.pause_job_within(job_id, None).await
	}

	async fn pause_job_within(&self, job_id: JobId, limit: Option<Duration>) -> JobResult<()> {
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());
		let (run, status_tx) = {
			let running_jobs = self.running_jobs.read().await;
			let Some(running_job) = running_jobs.get(&job_id) else {
				return Err(JobError::NotFound(format!("Job {} not found", job_id)));
			};
			(running_job.run.clone(), running_job.status_tx.clone())
		};

		// The running-jobs lock is not held past this point: a job that
		// dispatches another on its way to an interrupt check needs it.
		let mut run = run.lock().await;

		// Marked before the interrupt, which is how the run tells a pause
		// from a cancel.
		if !advance(&status_tx, JobStatus::Running, JobStatus::Paused) {
			return Err(JobError::invalid_state(&format!(
				"Cannot pause job in {:?} state",
				*status_tx.borrow()
			)));
		}
		if let Some(task) = run.as_mut() {
			if stop_run(task, limit).await {
				*run = None;
			}
		}
		let status = *status_tx.borrow();
		if status != JobStatus::Paused {
			return Err(JobError::invalid_state(&format!(
				"Job ended as {status:?} before it could be paused"
			)));
		}

		self.set_row_status(
			job_id,
			&[JobStatus::Queued, JobStatus::Running],
			JobStatus::Paused,
		)
		.await?;

		// Emit pause event
		self.context.events.emit(Event::JobPaused {
			job_id: job_id.to_string(),
			device_id,
		});

		info!("Job {} paused successfully", job_id);
		Ok(())
	}

	/// The task running a job, for tests that watch a pause reach it.
	#[cfg(test)]
	pub(super) async fn run_controller(
		&self,
		job_id: JobId,
	) -> Option<sd_task_system::TaskRemoteController> {
		let run = self.running_jobs.read().await.get(&job_id)?.run.clone();
		let run = run.lock().await;
		run.as_ref().map(TaskHandle::remote_controller)
	}

	/// Write `to` on a job's row if the row still holds one of `from`. A job
	/// that has recorded how it ended is left as it is.
	async fn set_row_status(
		&self,
		job_id: JobId,
		from: &[JobStatus],
		to: JobStatus,
	) -> JobResult<()> {
		use sea_orm::{sea_query::Expr, ColumnTrait, QueryFilter};

		let paused_at = (to == JobStatus::Paused).then(Utc::now);
		database::jobs::Entity::update_many()
			.filter(database::jobs::Column::Id.eq(job_id.to_string()))
			.filter(database::jobs::Column::Status.is_in(from.iter().map(ToString::to_string)))
			.col_expr(database::jobs::Column::Status, Expr::value(to.to_string()))
			.col_expr(database::jobs::Column::PausedAt, Expr::value(paused_at))
			.exec(self.db.conn())
			.await?;
		Ok(())
	}

	/// Cancel a running job and remove it from the database
	/// Works on both in-memory jobs and stale database entries
	pub async fn cancel_job(&self, job_id: JobId) -> JobResult<()> {
		use database::jobs;

		// Check if job is in running_jobs memory map
		let is_in_memory = {
			let running_jobs = self.running_jobs.read().await;
			running_jobs.contains_key(&job_id)
		};

		// Cancel if in memory
		if is_in_memory {
			let run = {
				let running_jobs = self.running_jobs.read().await;
				match running_jobs.get(&job_id) {
					// Check if job is in a cancellable state
					Some(running_job) if running_job.handle.status().is_terminal() => {
						return Err(JobError::invalid_state(&format!(
							"Cannot cancel job in {:?} state",
							running_job.handle.status()
						)));
					}
					Some(running_job) => Some(running_job.run.clone()),
					None => None,
				}
			};

			// Not under the map's lock, for the same reason as a pause. The
			// run's own lock keeps a resume from starting a job being removed.
			let mut guard = None;
			if let Some(run) = &run {
				guard = Some(run.lock().await);
			}
			if let Some(task) = guard.as_ref().and_then(|run| run.as_ref()) {
				if let Err(e) = task.cancel().await {
					warn!("Failed to send cancel signal to job {}: {}", job_id, e);
				}
			}

			// Remove from running jobs map
			self.running_jobs.write().await.remove(&job_id);

			// Wait for cancellation to complete
			tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
		}

		// Check if job exists in database
		let db_job = jobs::Entity::find_by_id(job_id.to_string())
			.one(self.db.conn())
			.await?;

		// Delete from database if it exists
		if db_job.is_some() {
			let result = jobs::Entity::delete_by_id(job_id.to_string())
				.exec(self.db.conn())
				.await?;

			if result.rows_affected == 0 {
				return Err(JobError::NotFound(format!(
					"Job {} not found in database",
					job_id
				)));
			}
		}

		// If job wasn't in memory OR database, it doesn't exist
		if !is_in_memory && db_job.is_none() {
			return Err(JobError::NotFound(format!("Job {} not found", job_id)));
		}

		info!(
			"Job {} cancelled (in memory: {}, in db: {})",
			job_id,
			is_in_memory,
			db_job.is_some()
		);
		Ok(())
	}

	/// Resume a paused job from the state its pause saved.
	///
	/// `Ok` means a run has been dispatched. On an error the job stays paused.
	pub async fn resume_job(&self, job_id: JobId) -> JobResult<()> {
		let known = self
			.running_jobs
			.read()
			.await
			.get(&job_id)
			.map(|job| job.run.clone());
		let run_lock = match known {
			Some(run) => run,
			None => self.load_paused_job(job_id).await?,
		};
		let mut run = run_lock.lock().await;

		// Another resume or a cancel may have got here first.
		let (status_tx, progress_tx, broadcast_tx, output) = {
			let running_jobs = self.running_jobs.read().await;
			let Some(job) = running_jobs
				.get(&job_id)
				.filter(|job| Arc::ptr_eq(&job.run, &run_lock))
			else {
				return Err(JobError::NotFound(format!("Job {} not found", job_id)));
			};
			(
				job.status_tx.clone(),
				job.progress_tx.clone(),
				job.broadcast_tx.clone(),
				job.handle.output.clone(),
			)
		};
		let check_paused = || match *status_tx.borrow() {
			JobStatus::Paused => Ok(()),
			status => Err(JobError::invalid_state(&format!(
				"Cannot resume job in {status:?} state"
			))),
		};
		check_paused()?;
		// A pause whose caller went away leaves its run to be waited for.
		if let Some(task) = run.as_mut() {
			stop_run(task, None).await;
			*run = None;
			check_paused()?;
		}

		let row = self.db.get_job(job_id).await?.ok_or_else(|| {
			JobError::invalid_state("Job has no saved state and cannot be resumed")
		})?;
		if REGISTRY.resumable(&row.name) == Some(false) {
			return Err(JobError::invalid_state(&format!(
				"Jobs of type '{}' cannot be resumed, cancel it and start it again",
				row.name
			)));
		}
		info!(
			"RESUME_STATE_LOAD: Job {} loading {} bytes of state",
			job_id,
			row.state.len()
		);
		let erased_job = REGISTRY.deserialize_job(&row.name, &row.state)?;
		let library = self
			.context
			.libraries()
			.await
			.get_library(self.library_id)
			.await
			.ok_or_else(|| {
				JobError::invalid_state(&format!("Library {} not found", self.library_id))
			})?;
		let job_logs_dir = library.job_logs_dir();

		// What the paused run left behind is not this run's result.
		*output.lock().await = None;
		let executor = erased_job.create_executor(
			job_id,
			row.name,
			library,
			self.db.clone(),
			status_tx.clone(),
			progress_tx,
			broadcast_tx,
			Arc::new(DbCheckpointHandler {
				db: self.db.clone(),
			}),
			output,
			self.context.get_networking().await,
			Some(self.context.volume_manager.clone()),
			self.context.job_logging_config.clone(),
			Some(job_logs_dir),
			None,
			true,
		);

		advance(&status_tx, JobStatus::Paused, JobStatus::Queued);
		match self
			.dispatcher
			.get_dispatcher()
			.dispatch_boxed(executor)
			.await
		{
			Ok(task) => *run = Some(task),
			Err(e) => {
				advance(&status_tx, JobStatus::Queued, JobStatus::Paused);
				return Err(JobError::task_system(format!("Failed to dispatch: {e:?}")));
			}
		}
		advance(&status_tx, JobStatus::Queued, JobStatus::Running);
		// The run is under way whether or not this write lands, and the run
		// records its own status too.
		if let Err(e) = self
			.set_row_status(
				job_id,
				&[JobStatus::Paused, JobStatus::Running],
				JobStatus::Running,
			)
			.await
		{
			warn!("Failed to mark job {} as running: {}", job_id, e);
		}

		self.context.events.emit(Event::JobResumed {
			job_id: job_id.to_string(),
			device_id: self
				.context
				.device_manager
				.device_id()
				.unwrap_or_else(|_| uuid::Uuid::nil()),
		});
		info!("Job {} resumed", job_id);
		Ok(())
	}

	/// Take a paused job that only its row knows about into memory, still
	/// paused. Callers racing to load one job all get the same entry.
	async fn load_paused_job(&self, job_id: JobId) -> JobResult<Run> {
		let job_record = self
			.db
			.get_job(job_id)
			.await?
			.ok_or_else(|| JobError::NotFound(format!("Job {} not found", job_id)))?;
		if job_record.status != JobStatus::Paused.to_string() {
			return Err(JobError::invalid_state(&format!(
				"Cannot resume job in {} state",
				job_record.status
			)));
		}
		let job_name = job_record.name;
		let action_context = job_record.action_context.as_ref().and_then(|data| {
			rmp_serde::from_slice::<crate::infra::action::context::ActionContext>(data).ok()
		});

		let mut jobs = self.running_jobs.write().await;
		if let Some(job) = jobs.get(&job_id) {
			return Ok(job.run.clone());
		}

		let (status_tx, status_rx) = watch::channel(JobStatus::Paused);
		let (progress_tx, mut progress_rx) = mpsc::unbounded_channel::<Progress>();
		let (broadcast_tx, broadcast_rx) = broadcast::channel::<Progress>(100);
		let latest_progress = Arc::new(Mutex::new(None));
		let device_id = self
			.context
			.device_manager
			.device_id()
			.unwrap_or_else(|_| uuid::Uuid::nil());
		let mut status_monitor = status_rx.clone();
		let handle = JobHandle {
			id: job_id,
			job_name: job_name.clone(),
			task_handle: Arc::new(Mutex::new(None)),
			status_rx,
			progress_rx: broadcast_rx,
			output: Arc::new(Mutex::new(None)),
		};
		let run: Run = Arc::new(Mutex::new(None));
		jobs.insert(
			job_id,
			RunningJob {
				handle,
				run: run.clone(),
				status_tx,
				latest_progress: latest_progress.clone(),
				progress_tx,
				broadcast_tx: broadcast_tx.clone(),
				persistence_complete_rx: None,
				job_name: job_name.clone(),
				dedup_key: None,
				action_context,
				should_emit_events: true, // Persisted jobs emit events
			},
		);
		drop(jobs);

		// Create progress forwarding task
		let broadcast_tx_clone = broadcast_tx;
		let latest_progress_clone = latest_progress;
		let event_bus = self.context.events.clone();
		let job_id_clone = job_id;
		let job_type_str = job_name.clone();
		tokio::spawn(async move {
			let mut last_emit = std::time::Instant::now();
			let throttle_duration = std::time::Duration::from_millis(100);

			while let Some(progress) = progress_rx.recv().await {
				*latest_progress_clone.lock().await = Some(progress.clone());
				let _ = broadcast_tx_clone.send(progress.clone());

				// Throttle JobProgress events to prevent flooding the event bus
				let now = std::time::Instant::now();
				if now.duration_since(last_emit) < throttle_duration {
					continue;
				}
				last_emit = now;

				// Emit progress event
				event_bus.emit(Event::JobProgress {
					job_id: job_id_clone.to_string(),
					job_type: job_type_str.to_string(),
					device_id,
					progress: progress.as_percentage().unwrap_or(0.0) as f64,
					message: Some(progress.to_string()),
					generic_progress: None,
				});
			}
		});

		// Spawn cleanup monitor
		let running_jobs = self.running_jobs.clone();
		let job_id_clone = job_id;
		let event_bus = self.context.events.clone();
		let job_type_str = job_name;
		let library_id_clone = self.library_id;
		let context = self.context.clone();
		tokio::spawn(async move {
			while status_monitor.changed().await.is_ok() {
				let status = *status_monitor.borrow();
				match status {
					JobStatus::Completed => {
						let output = {
							let jobs = running_jobs.read().await;
							if let Some(job) = jobs.get(&job_id_clone) {
								job.handle
									.output
									.lock()
									.await
									.clone()
									.unwrap_or(Ok(JobOutput::Success))
							} else {
								Ok(JobOutput::Success)
							}
						};
						event_bus.emit(Event::JobCompleted {
							job_id: job_id_clone.to_string(),
							job_type: job_type_str.clone(),
							device_id,
							output: output.unwrap_or(JobOutput::Success),
						});

						// Trigger library statistics recalculation after job completion
						let library_id_for_stats = library_id_clone;
						let context_for_stats = context.clone();
						tokio::spawn(async move {
							if let Some(library) = context_for_stats
								.libraries()
								.await
								.get_library(library_id_for_stats)
								.await
							{
								if let Err(e) = library.recalculate_statistics().await {
									warn!(
										library_id = %library_id_for_stats,
										job_id = %job_id_clone,
										error = %e,
										"Failed to trigger library statistics recalculation after resumed job completion"
									);
								} else {
									debug!(
										library_id = %library_id_for_stats,
										job_id = %job_id_clone,
										"Triggered library statistics recalculation after resumed job completion"
									);
								}
							}
						});

						running_jobs.write().await.remove(&job_id_clone);
						info!("Resumed job {} completed", job_id_clone);
						break;
					}
					JobStatus::Failed => {
						event_bus.emit(Event::JobFailed {
							job_id: job_id_clone.to_string(),
							job_type: job_type_str.clone(),
							device_id,
							error: "Job failed".to_string(),
						});
						running_jobs.write().await.remove(&job_id_clone);
						info!("Resumed job {} failed", job_id_clone);
						break;
					}
					JobStatus::Cancelled => {
						event_bus.emit(Event::JobCancelled {
							job_id: job_id_clone.to_string(),
							job_type: job_type_str.clone(),
							device_id,
						});
						running_jobs.write().await.remove(&job_id_clone);
						info!("Resumed job {} cancelled", job_id_clone);
						break;
					}
					_ => {}
				}
			}
		});

		Ok(run)
	}

	/// Shutdown the job manager
	pub async fn shutdown(&self) -> JobResult<()> {
		info!("Shutting down job manager");

		// First, pause all running jobs
		let job_ids: Vec<JobId> = self.running_jobs.read().await.keys().copied().collect();

		info!("Pausing {} running jobs before shutdown", job_ids.len());
		for job_id in &job_ids {
			// The guard ends with this statement: an `if let` on it would hold
			// the map's read lock across the pause.
			let running = self
				.running_jobs
				.read()
				.await
				.get(job_id)
				.is_some_and(|running_job| running_job.handle.status() == JobStatus::Running);
			if running {
				info!("Pausing job {} for shutdown", job_id);
				let paused = self.pause_job_within(*job_id, Some(SHUTDOWN_STOP_LIMIT));
				if let Err(e) = paused.await {
					warn!("Failed to pause job {} during shutdown: {}", job_id, e);
					// Continue with shutdown even if pause fails
				}
			}
		}

		// Signal shutdown
		let _ = self.shutdown_tx.send(true);

		// Wait for all jobs to finish pausing
		let start_time = tokio::time::Instant::now();
		let timeout = std::time::Duration::from_secs(30); // Increased timeout for large jobs
		let mut last_logged_count = 0;

		loop {
			let running_jobs = self.running_jobs.read().await;
			let total_count = running_jobs.len();

			// Count jobs that are actually still running (not paused)
			let still_running_count = running_jobs
				.values()
				.filter(|job| {
					let status = job.handle.status();
					status == JobStatus::Running
				})
				.count();

			if still_running_count == 0 {
				info!(
					"All jobs have been paused or stopped (total jobs: {}, still running: {})",
					total_count, still_running_count
				);
				break;
			}

			// Log progress every 5 seconds or when count changes
			if still_running_count != last_logged_count || start_time.elapsed().as_secs() % 5 == 0 {
				info!("Waiting for {} jobs to pause... ({:.1}s elapsed) (total jobs: {}, still running: {})",
					still_running_count, start_time.elapsed().as_secs_f32(), total_count, still_running_count);
				last_logged_count = still_running_count;
			}

			if start_time.elapsed() > timeout {
				warn!(
					"Timeout waiting for {} jobs to stop after {}s - forcing shutdown",
					still_running_count,
					timeout.as_secs()
				);

				// Log which jobs are still running
				for (job_id, running_job) in running_jobs.iter() {
					let status = running_job.handle.status();
					if status == JobStatus::Running {
						warn!("Job {} still running with status: {:?}", job_id, status);
					} else {
						info!(
							"Job {} has status: {:?} (not blocking shutdown)",
							job_id, status
						);
					}
				}
				break;
			}

			drop(running_jobs); // Release the lock before sleeping
			tokio::time::sleep(std::time::Duration::from_millis(500)).await;
		}

		// Wait for all paused jobs to complete state persistence
		info!("Waiting for job state persistence to complete...");
		let persistence_start_time = tokio::time::Instant::now();
		let persistence_timeout = std::time::Duration::from_secs(10); // Shorter timeout for persistence

		// Collect all persistence receivers
		let mut persistence_receivers = Vec::new();
		{
			let mut running_jobs = self.running_jobs.write().await;
			for (job_id, running_job) in running_jobs.iter_mut() {
				if let Some(rx) = running_job.persistence_complete_rx.take() {
					persistence_receivers.push((*job_id, rx));
				}
			}
		}

		info!(
			"Waiting for {} jobs to complete state persistence",
			persistence_receivers.len()
		);

		// Wait for all persistence operations to complete
		for (job_id, rx) in persistence_receivers {
			tokio::select! {
				result = rx => {
					match result {
						Ok(()) => {
							info!("Job {} completed state persistence", job_id);
						}
						Err(_) => {
							warn!("Job {} persistence channel closed without signal", job_id);
						}
					}
				}
				_ = tokio::time::sleep(persistence_timeout) => {
					warn!("Timeout waiting for job {} state persistence after {}s",
						job_id, persistence_timeout.as_secs());
					break;
				}
			}
		}

		let persistence_elapsed = persistence_start_time.elapsed();
		info!(
			"State persistence completed in {:.2}s",
			persistence_elapsed.as_secs_f32()
		);

		// Close database connection properly
		info!("Closing job database connection");

		// First, checkpoint the WAL file to merge it back into the main database
		use sea_orm::{ConnectionTrait, Statement};
		if let Err(e) = self
			.db
			.conn()
			.execute(Statement::from_string(
				sea_orm::DatabaseBackend::Sqlite,
				"PRAGMA wal_checkpoint(TRUNCATE)",
			))
			.await
		{
			warn!("Failed to checkpoint job database WAL file: {}", e);
		} else {
			info!("Job database WAL file checkpointed successfully");
		}

		if !crate::infra::db::close_pool(self.db.conn().get_sqlite_connection_pool()).await {
			warn!("The job database still has open connections after its close");
		} else {
			info!("Job database connection closed successfully");
		}

		Ok(())
	}
}

/// Checkpoint handler that uses the job database
struct DbCheckpointHandler {
	db: Arc<JobDb>,
}

#[async_trait]
impl CheckpointHandler for DbCheckpointHandler {
	async fn save_checkpoint(&self, job_id: JobId, data: Option<Vec<u8>>) -> JobResult<()> {
		use database::checkpoint;

		let checkpoint = checkpoint::ActiveModel {
			job_id: Set(job_id.to_string()),
			checkpoint_data: Set(data.unwrap_or_default()),
			created_at: Set(Utc::now()),
		};

		// Insert or update
		match checkpoint.clone().insert(self.db.conn()).await {
			Ok(model) => model,
			Err(_) => checkpoint.update(self.db.conn()).await?,
		};

		Ok(())
	}

	async fn load_checkpoint(&self, job_id: JobId) -> JobResult<Option<Vec<u8>>> {
		use database::checkpoint;

		let checkpoint = checkpoint::Entity::find_by_id(job_id.to_string())
			.one(self.db.conn())
			.await?;

		Ok(checkpoint.map(|c| c.checkpoint_data))
	}

	async fn delete_checkpoint(&self, job_id: JobId) -> JobResult<()> {
		use database::checkpoint;

		checkpoint::Entity::delete_by_id(job_id.to_string())
			.exec(self.db.conn())
			.await?;

		Ok(())
	}
}

use uuid::Uuid;

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use serde::{Deserialize, Serialize};
	use tokio::sync::Notify;

	use super::*;
	use crate::infra::job::prelude::*;

	static STARTED: Notify = Notify::const_new();
	static RELEASE: Notify = Notify::const_new();

	/// Runs until the test releases it, then dispatches a follow-up job before
	/// reaching an interrupt check, as content identification dispatches the
	/// text index pass on its way out.
	#[derive(Debug, Serialize, Deserialize, Job)]
	struct DispatchesOnItsWayOut;

	impl Job for DispatchesOnItsWayOut {
		const NAME: &'static str = "test_dispatches_on_its_way_out";
		const RESUMABLE: bool = false;
	}

	impl DynJob for DispatchesOnItsWayOut {
		fn job_name(&self) -> &'static str {
			Self::NAME
		}
	}

	#[async_trait]
	impl JobHandler for DispatchesOnItsWayOut {
		type Output = JobOutput;

		async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
			STARTED.notify_one();
			RELEASE.notified().await;
			ctx.library()
				.jobs()
				.dispatch_with_priority(FollowUp, JobPriority::LOW, None)
				.await?;
			Ok(JobOutput::Success)
		}
	}

	#[derive(Debug, Serialize, Deserialize, Job)]
	struct FollowUp;

	impl Job for FollowUp {
		const NAME: &'static str = "test_follow_up";
		const RESUMABLE: bool = false;
	}

	impl DynJob for FollowUp {
		fn job_name(&self) -> &'static str {
			Self::NAME
		}
	}

	#[async_trait]
	impl JobHandler for FollowUp {
		type Output = JobOutput;

		async fn run(&mut self, _ctx: JobContext<'_>) -> JobResult<Self::Output> {
			Ok(JobOutput::Success)
		}
	}

	/// Shutdown pauses a job that dispatches another before it reaches an
	/// interrupt check, as content identification dispatches the text index
	/// pass on its way out. The pause used to hold the running-jobs lock while
	/// it waited for the job, and the dispatch waited on the same lock, so
	/// neither finished. The job manager is shut down on its own here because
	/// closing the library first would refuse the dispatch before it reached
	/// the lock.
	#[tokio::test(flavor = "multi_thread")]
	async fn shutdown_finishes_when_a_paused_job_dispatches_another() {
		let data = tempfile::tempdir().expect("data dir");
		let core = crate::Core::new(data.path().to_path_buf())
			.await
			.expect("core");
		let library = core
			.libraries
			.create_library("Shutdown", None, core.context.clone())
			.await
			.expect("library");
		let job = library
			.jobs()
			.dispatch(DispatchesOnItsWayOut)
			.await
			.expect("dispatch");
		STARTED.notified().await;

		let shutdown = tokio::spawn({
			let library = library.clone();
			async move { library.jobs().shutdown().await }
		});
		// The pause marks the job paused before it waits on the job.
		let mut status = job.status_rx.clone();
		tokio::time::timeout(
			Duration::from_secs(60),
			status.wait_for(|status| *status == JobStatus::Paused),
		)
		.await
		.expect("shutdown began pausing the job")
		.expect("status channel");
		RELEASE.notify_one();

		tokio::time::timeout(Duration::from_secs(60), shutdown)
			.await
			.expect("job manager shutdown finished")
			.expect("shutdown task")
			.expect("shutdown");
		drop(library);
		tokio::time::timeout(Duration::from_secs(60), core.shutdown())
			.await
			.expect("core shutdown finished")
			.expect("core shutdown");
	}

	/// A background pass stand-in: keeps its row only when it did work, and
	/// keeps three finished rows of its kind.
	#[derive(Debug, Serialize, Deserialize, Job)]
	struct Upkeep {
		did_work: bool,
	}

	impl Job for Upkeep {
		const NAME: &'static str = "test_upkeep";
		const RESUMABLE: bool = false;
	}

	impl DynJob for Upkeep {
		fn job_name(&self) -> &'static str {
			Self::NAME
		}
	}

	#[async_trait]
	impl JobHandler for Upkeep {
		type Output = JobOutput;

		async fn run(&mut self, _ctx: JobContext<'_>) -> JobResult<Self::Output> {
			Ok(JobOutput::Success)
		}

		fn keep_record(&self, _output: &Self::Output) -> bool {
			self.did_work
		}

		fn finished_rows_kept(&self) -> Option<u64> {
			Some(3)
		}
	}

	static DRAIN_STARTED: Notify = Notify::const_new();
	static DRAIN_RELEASE: Notify = Notify::const_new();

	/// A pass over one source that runs until the test releases it.
	#[derive(Debug, Serialize, Deserialize, Job)]
	struct Drain {
		root: String,
	}

	impl Job for Drain {
		const NAME: &'static str = "test_drain";
		const RESUMABLE: bool = false;
	}

	impl DynJob for Drain {
		fn job_name(&self) -> &'static str {
			Self::NAME
		}

		fn dedup_key(&self) -> Option<String> {
			Some(self.root.clone())
		}
	}

	#[async_trait]
	impl JobHandler for Drain {
		type Output = JobOutput;

		async fn run(&mut self, _ctx: JobContext<'_>) -> JobResult<Self::Output> {
			DRAIN_STARTED.notify_one();
			DRAIN_RELEASE.notified().await;
			Ok(JobOutput::Success)
		}
	}

	async fn rows_named(manager: &JobManager, name: &str) -> usize {
		use sea_orm::{ColumnTrait, QueryFilter};
		database::jobs::Entity::find()
			.filter(database::jobs::Column::Name.eq(name))
			.all(manager.db.conn())
			.await
			.expect("rows")
			.len()
	}

	/// A job announces completion before its row is settled, so the row
	/// count is read until it reaches `expected` or a deadline passes.
	async fn settled_rows_named(manager: &JobManager, name: &str, expected: usize) -> usize {
		let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
		loop {
			let rows = rows_named(manager, name).await;
			if rows == expected || tokio::time::Instant::now() > deadline {
				return rows;
			}
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
	}

	#[tokio::test(flavor = "multi_thread")]
	async fn a_background_pass_that_did_nothing_leaves_no_row() {
		let data = tempfile::tempdir().expect("data dir");
		let core = crate::Core::new(data.path().to_path_buf())
			.await
			.expect("core");
		let library = core
			.libraries
			.create_library("Upkeep", None, core.context.clone())
			.await
			.expect("library");

		let idle = library
			.jobs()
			.dispatch(Upkeep { did_work: false })
			.await
			.expect("dispatch");
		idle.wait().await.expect("idle pass");
		assert_eq!(settled_rows_named(library.jobs(), Upkeep::NAME, 0).await, 0);

		for _ in 0..5 {
			library
				.jobs()
				.dispatch(Upkeep { did_work: true })
				.await
				.expect("dispatch")
				.wait()
				.await
				.expect("pass");
		}
		assert_eq!(settled_rows_named(library.jobs(), Upkeep::NAME, 3).await, 3);

		// A backlog left by an older build is trimmed by the next pass, even
		// one that found nothing to do.
		for _ in 0..4 {
			database::jobs::ActiveModel {
				id: Set(JobId::new().to_string()),
				name: Set(Upkeep::NAME.to_string()),
				state: Set(Vec::new()),
				status: Set(JobStatus::Completed.to_string()),
				priority: Set(0),
				progress_type: Set(None),
				progress_data: Set(None),
				parent_job_id: Set(None),
				created_at: Set(Utc::now()),
				started_at: Set(None),
				completed_at: Set(Some(Utc::now() - chrono::Duration::days(1))),
				paused_at: Set(None),
				error_message: Set(None),
				warnings: Set(None),
				non_critical_errors: Set(None),
				metrics: Set(None),
				action_context: Set(None),
				action_type: Set(None),
			}
			.insert(library.jobs().db.conn())
			.await
			.expect("backlog row");
		}
		library
			.jobs()
			.dispatch(Upkeep { did_work: false })
			.await
			.expect("dispatch")
			.wait()
			.await
			.expect("idle pass");
		assert_eq!(settled_rows_named(library.jobs(), Upkeep::NAME, 3).await, 3);

		drop(library);
		core.shutdown().await.expect("core shutdown");
	}

	#[tokio::test(flavor = "multi_thread")]
	async fn a_dispatch_while_a_pass_runs_joins_it() {
		let data = tempfile::tempdir().expect("data dir");
		let core = crate::Core::new(data.path().to_path_buf())
			.await
			.expect("core");
		let library = core
			.libraries
			.create_library("Drain", None, core.context.clone())
			.await
			.expect("library");
		let pass = || Drain {
			root: "/home/someone".into(),
		};

		assert!(!library.jobs().has_live(&pass()).await);
		let first = library.jobs().dispatch(pass()).await.expect("dispatch");
		DRAIN_STARTED.notified().await;
		assert!(library.jobs().has_live(&pass()).await);
		for _ in 0..3 {
			let joined = library.jobs().dispatch(pass()).await.expect("dispatch");
			assert_eq!(joined.id, first.id);
		}
		assert_eq!(rows_named(library.jobs(), Drain::NAME).await, 1);

		DRAIN_RELEASE.notify_one();
		first.wait().await.expect("pass");
		assert!(!library.jobs().has_live(&pass()).await);

		drop(library);
		core.shutdown().await.expect("core shutdown");
	}
}
