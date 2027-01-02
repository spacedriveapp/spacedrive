//! # File Copy Job
//!
//! Implements file copy and move operations using the Strategy Pattern with real-time
//! progress tracking and transfer speed calculation. Supports resume on interruption.

use super::{
	action::FileConflictResolution,
	carry,
	database::CopyDatabaseQuery,
	input::CopyMethod,
	itself::{refuse_folder_in_itself, refuse_replacing_own_target},
	link,
	merged::{Earlier, MergedFolder},
	own::{taken_by_own, OwnItems},
	paths,
	place::{before_unlinking, Placing, WhenTaken},
	routing::CopyStrategyRouter,
	strategy::{measure, partial_path, was_interrupted, CopiedInPart},
};
use crate::{
	domain::addressing::{SdPath, SdPathBatch},
	infra::job::generic_progress::{GenericProgress, ToGenericProgress},
	infra::job::journal::Effect,
	infra::job::prelude::*,
	ops::files::{
		merge::{
			job::{identical, Merge},
			MergeConflictPolicy,
		},
		trash,
	},
	service::network::protocol::staged_receive::identity,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
	collections::{HashMap, HashSet},
	path::{Path, PathBuf},
	sync::{Arc, Mutex},
	time::{Duration, Instant},
};
use tracing::info;
use uuid::Uuid;

/// Why a move across devices is refused: the transfer copies, and the
/// source on the other end is never removed.
pub(crate) const CROSS_DEVICE_MOVE: &str =
	"a move to or from another device is not supported; copy it, then remove the source";

/// Tracks transfer speed with exponential moving average for stable ETA calculation.
#[derive(Debug)]
pub struct SpeedTracker {
	start_time: Instant,
	last_update: Instant,
	last_bytes: u64,
	current_rate: f32,
	avg_rate: f32,
	/// Exponential smoothing factor (0.3 balances responsiveness and stability)
	alpha: f32,
}

impl SpeedTracker {
	pub fn new() -> Self {
		let now = Instant::now();
		Self {
			start_time: now,
			last_update: now,
			last_bytes: 0,
			current_rate: 0.0,
			avg_rate: 0.0,
			alpha: 0.3,
		}
	}

	/// Update speed tracker with current bytes copied. Returns current rate in bytes/sec.
	pub fn update(&mut self, bytes_copied: u64) -> f32 {
		let now = Instant::now();
		let elapsed = now.duration_since(self.last_update).as_secs_f32();

		// Throttle updates to at least 50ms intervals
		if elapsed < 0.05 {
			return self.current_rate;
		}

		let delta_bytes = bytes_copied.saturating_sub(self.last_bytes);
		let rate = delta_bytes as f32 / elapsed;

		// Exponential moving average for smoother ETA
		self.avg_rate = if self.avg_rate == 0.0 {
			rate
		} else {
			self.alpha * rate + (1.0 - self.alpha) * self.avg_rate
		};

		self.current_rate = rate;
		self.last_update = now;
		self.last_bytes = bytes_copied;

		rate
	}

	/// Calculate estimated time remaining based on average rate.
	pub fn calculate_eta(&self, bytes_remaining: u64) -> Option<Duration> {
		// Require minimum rate to avoid division issues
		if self.avg_rate < 1.0 {
			return None;
		}
		Some(Duration::from_secs_f32(
			bytes_remaining as f32 / self.avg_rate,
		))
	}

	/// Get elapsed time since tracker was created.
	pub fn elapsed(&self) -> Duration {
		Instant::now().duration_since(self.start_time)
	}

	/// Get current instantaneous rate in bytes/sec.
	pub fn current_rate(&self) -> f32 {
		self.current_rate
	}

	/// Get smoothed average rate in bytes/sec (better for ETA calculation).
	pub fn avg_rate(&self) -> f32 {
		self.avg_rate
	}
}

impl Default for SpeedTracker {
	fn default() -> Self {
		Self::new()
	}
}

/// Move operation modes for UI context
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum MoveMode {
	/// Standard move operation
	Move,
	/// Rename a single file/directory
	Rename,
	/// Cut and paste operation (same as move but different UX context)
	Cut,
}

/// Options for file copy operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyOptions {
	pub overwrite: bool,
	pub verify_checksum: bool,
	pub preserve_timestamps: bool,
	pub delete_after_copy: bool,
	pub move_mode: Option<MoveMode>,
	pub copy_method: CopyMethod,
	pub conflict_resolution: Option<super::action::FileConflictResolution>,
}

impl Default for CopyOptions {
	fn default() -> Self {
		Self {
			overwrite: false,
			verify_checksum: false,
			preserve_timestamps: true,
			delete_after_copy: false,
			move_mode: None,
			copy_method: CopyMethod::Auto,
			conflict_resolution: None,
		}
	}
}

/// File copy job using the Strategy Pattern
#[derive(Debug, Serialize, Deserialize, Job)]
pub struct FileCopyJob {
	pub sources: SdPathBatch,
	pub destination: SdPath,
	#[serde(default)]
	pub options: CopyOptions,

	// Internal state for resumption
	#[serde(default)]
	pub completed_indices: Vec<usize>,
	#[serde(skip, default = "Instant::now")]
	started_at: Instant,

	/// Queryable metadata about this copy operation (collected during preparation)
	#[serde(default)]
	pub job_metadata: super::metadata::CopyJobMetadata,

	/// The completed sources that were left alone because something was
	/// already at their destination, so a resumed job still reports them
	/// as skipped rather than copied. Last, because saved state is encoded
	/// by position and a job saved before this field must still decode.
	#[serde(default)]
	pub skipped_indices: Vec<usize>,

	/// What each source tried so far came to, so a resumed job reports the
	/// same numbers once a moved source is no longer there to count. After
	/// `skipped_indices` for the same reason that one is after the rest.
	#[serde(default)]
	pub tallies: Vec<SourceTally>,

	/// Something landed at the destination that the counts do not show: the
	/// part of a folder that a move copied before it stopped, or what a
	/// move copied but could not remove the source of. A job that did
	/// nothing else is still not one where every item failed. Last, for the
	/// same reason as the fields before it.
	#[serde(default)]
	pub landed: bool,
}

/// What one source came to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceTally {
	/// Its position in the job's sources.
	pub index: usize,
	pub copied: usize,
	pub skipped: usize,
	pub failed: usize,
	pub bytes: u64,
	/// This job made this source's folder at the destination, so what a
	/// resumed job finds in there is its own.
	pub made_folder: bool,
}

impl SourceTally {
	/// What was added since this one was taken from the job's totals.
	fn until(&self, copied: usize, skipped: usize, failed: usize, bytes: u64) -> Self {
		Self {
			index: self.index,
			copied: copied - self.copied,
			skipped: skipped - self.skipped,
			failed: failed - self.failed,
			bytes: bytes - self.bytes,
			made_folder: self.made_folder,
		}
	}

	/// Keep this in place of what was there for the same source.
	fn save(self, tallies: &mut Vec<SourceTally>) {
		tallies.retain(|tally| tally.index != self.index);
		tallies.push(self);
	}
}

impl Job for FileCopyJob {
	const NAME: &'static str = "file_copy";
	const RESUMABLE: bool = true;
	const DESCRIPTION: Option<&'static str> = Some("Copy or move files to a destination");
}

impl crate::infra::job::traits::DynJob for FileCopyJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}
}

#[async_trait::async_trait]
impl JobHandler for FileCopyJob {
	type Output = FileCopyOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		ctx.log(format!(
			"Starting copy operation on {} files",
			self.sources.paths.len()
		));

		// Phase 1: Initializing
		let progress = CopyProgress {
			phase: CopyPhase::Initializing,
			current_file: String::new(),
			current_source_path: None,
			files_copied: 0,
			total_files: 0,
			bytes_copied: 0,
			total_bytes: 0,
			current_operation: "Initializing copy operation".to_string(),
			estimated_remaining: None,
			preparation_complete: false,
			error_count: 0,
			transfer_rate: 0.0,
			elapsed: None,
			strategy_metadata: None,
		};
		ctx.progress(Progress::generic(progress.to_generic_progress()));

		// Group by device for efficient processing
		let by_device: HashMap<String, Vec<SdPath>> = self
			.sources
			.by_device()
			.into_iter()
			.map(|(device_slug, paths)| (device_slug, paths.into_iter().cloned().collect()))
			.collect();

		let mut copied_count = 0;
		let mut skipped_count = 0;
		let mut total_bytes = 0u64;
		let mut failed_copies = Vec::new();
		let is_move = self.options.delete_after_copy;
		let volume_manager = ctx.volume_manager();

		// Phase 2: Database Query - Try to get instant estimates
		let progress = CopyProgress {
			phase: CopyPhase::DatabaseQuery,
			current_file: String::new(),
			current_source_path: None,
			files_copied: 0,
			total_files: 0,
			bytes_copied: 0,
			total_bytes: 0,
			current_operation: "Querying database for file information...".to_string(),
			estimated_remaining: None,
			preparation_complete: false,
			error_count: 0,
			transfer_rate: 0.0,
			elapsed: None,
			strategy_metadata: None,
		};
		ctx.progress(Progress::generic(progress.to_generic_progress()));

		// Try to get estimates from database
		let db_estimates = {
			let db_query = CopyDatabaseQuery::new(ctx.library().core_context().volume_index());
			match db_query.get_estimates_for_paths(&self.sources.paths).await {
				Ok(estimates) => {
					ctx.log(format!(
						"Database estimates: {} files, {} bytes ({:.0}% coverage)",
						estimates.file_count,
						estimates.total_size,
						estimates.confidence() * 100.0
					));
					Some(estimates)
				}
				Err(e) => {
					ctx.log(format!(
						"Database query failed, will calculate from filesystem: {}",
						e
					));
					None
				}
			}
		};

		// Use database estimates if available, otherwise use source path count for initial display
		let (estimated_files, estimated_bytes) = if let Some(ref estimates) = db_estimates {
			if estimates.is_complete() {
				// We have complete information from database
				(estimates.file_count as usize, estimates.total_size)
			} else {
				// Partial information - still useful for initial display
				(
					self.sources.paths.len().max(estimates.file_count as usize),
					estimates.total_size,
				)
			}
		} else {
			(self.sources.paths.len(), 0)
		};

		// Phase 3: Preparation - Calculate actual total size
		let progress = CopyProgress {
			phase: CopyPhase::Preparation,
			current_file: String::new(),
			current_source_path: None,
			files_copied: 0,
			total_files: estimated_files,
			bytes_copied: 0,
			total_bytes: estimated_bytes,
			current_operation: if db_estimates.is_some() {
				"Verifying file sizes...".to_string()
			} else {
				"Calculating total size...".to_string()
			},
			estimated_remaining: None,
			preparation_complete: false,
			error_count: 0,
			transfer_rate: 0.0,
			elapsed: None,
			strategy_metadata: None,
		};
		ctx.progress(Progress::generic(progress.to_generic_progress()));

		// A move killed before it saved has sources that are gone.
		self.settle_missing_moves(&ctx).await?;

		// Calculate actual file count and total size, and collect file metadata
		let actual_file_count = self.count_total_files().await?;
		let estimated_total_bytes = self.calculate_total_size(&ctx).await?;

		// Collect file metadata for queryable list
		let failed_earlier = self.collect_file_metadata(&ctx).await?;

		// Persist job metadata to database for querying
		self.persist_job_state_to_db(&ctx).await?;

		ctx.log(format!(
			"Preparing to copy {} files ({}) from {} source paths",
			actual_file_count,
			format_bytes(estimated_total_bytes),
			self.sources.paths.len()
		));

		// Update progress with calculated size and file count
		let progress = CopyProgress {
			phase: CopyPhase::Preparation,
			current_file: String::new(),
			current_source_path: None,
			files_copied: 0,
			total_files: actual_file_count,
			bytes_copied: 0,
			total_bytes: estimated_total_bytes,
			current_operation: "Preparation complete".to_string(),
			estimated_remaining: None,
			preparation_complete: true,
			error_count: 0,
			transfer_rate: 0.0,
			elapsed: None,
			strategy_metadata: None,
		};
		ctx.progress(Progress::generic(progress.to_generic_progress()));

		// Create progress aggregator for tracking overall progress
		let mut progress_aggregator =
			ProgressAggregator::new(&ctx, actual_file_count, estimated_total_bytes);

		// Resolve destination path first if it's content-based
		let resolved_destination = self.destination.resolve_in_job(&ctx).await.map_err(|e| {
			JobError::execution(format!("Failed to resolve destination path: {}", e))
		})?;

		// Update destination to the resolved physical path
		self.destination = resolved_destination;

		// What this job has put in place, which a later source never replaces.
		let own = OwnItems::default();
		self.recall_own(&ctx, &own, &failed_earlier).await?;

		// Known before anything changes, so that neither of two such items
		// replaces the file that is there.
		let contested = contested(&self.sources.paths, &self.destination).await;

		// Process each source using the appropriate strategy
		for (index, source) in self.sources.paths.iter().enumerate() {
			ctx.check_interrupt().await?;

			// Resolve source path if it's content-based
			let resolved_source = source.resolve_in_job(&ctx).await.map_err(|e| {
				JobError::execution(format!("Failed to resolve source path: {}", e))
			})?;

			let saved = self
				.tallies
				.iter()
				.find(|tally| tally.index == index)
				.cloned();

			// Skip files that have already been completed (resume logic).
			// Their entries keep the status they ended with.
			if self.completed_indices.contains(&index) {
				ctx.log(format!(
					"Skipping already completed file: {}",
					resolved_source.display()
				));
				if let Some(saved) = &saved {
					progress_aggregator
						.skip_completed_file(saved.bytes, saved.copied + saved.skipped);
					copied_count += saved.copied;
					skipped_count += saved.skipped;
					total_bytes += saved.bytes;
					continue;
				}

				// Saved before there were tallies, so count what is still there.
				let files_in_source = if let Some(local_path) = resolved_source.as_local_path() {
					let (file_count, file_size) =
						measure(local_path, is_move).await.unwrap_or((1, 0));
					progress_aggregator.skip_completed_file(file_size, file_count);
					total_bytes += file_size;
					file_count
				} else {
					1
				};

				// Count actual files for progress tracking, as they were
				// counted when they were done.
				if self.skipped_indices.contains(&index) {
					skipped_count += files_in_source;
				} else {
					copied_count += files_in_source;
				}
				continue;
			}

			// A source that failed before the job was interrupted is reported
			// again, not tried again.
			if failed_earlier.contains(&index) {
				let saved = saved.unwrap_or_default();
				let entry = self
					.job_metadata
					.files
					.iter()
					.find(|entry| entry.source_path == resolved_source);
				let failure = CopyError {
					source: resolved_source.path().cloned().unwrap_or_default(),
					destination: entry
						.and_then(|entry| entry.dest_path.path().cloned())
						.unwrap_or_default(),
					error: entry
						.and_then(|entry| entry.error.clone())
						.unwrap_or_else(|| "failed before the job was interrupted".to_string()),
				};
				ctx.add_non_critical_error(format!(
					"Failed before the job was interrupted: {}: {}",
					resolved_source.display(),
					failure.error
				));
				progress_aggregator.skip_completed_file(saved.bytes, saved.copied);
				copied_count += saved.copied;
				skipped_count += saved.skipped;
				total_bytes += saved.bytes;
				// Only the number of a folder's failed items was saved. The
				// error names them.
				failed_copies.extend(vec![failure; saved.failed.max(1)]);
				continue;
			}

			let since = SourceTally {
				index,
				copied: copied_count,
				skipped: skipped_count,
				failed: failed_copies.len(),
				bytes: total_bytes,
				made_folder: saved.as_ref().is_some_and(|saved| saved.made_folder),
			};
			// What a merge had done when it was interrupted.
			if let Some(saved) = &saved {
				progress_aggregator.skip_completed_file(saved.bytes, saved.copied);
				copied_count += saved.copied;
				total_bytes += saved.bytes;
			}

			let entry = (self.job_metadata.files.iter_mut())
				.find(|entry| entry.source_path == resolved_source);
			// Whether a run that did not get to stop was on this source.
			let in_flight = entry
				.as_ref()
				.is_some_and(|entry| entry.status == super::metadata::CopyFileStatus::Copying);

			// Determine the final destination path for this source. A resumed
			// job keeps the one it started with: by now a folder it made for a
			// new name is there, and would be landed inside.
			let final_destination = match entry
				.as_ref()
				.filter(|entry| entry.dest_path.as_local_path().is_some())
			{
				Some(entry) => entry.dest_path.clone(),
				None => {
					landing(
						&self.destination,
						resolved_source.file_name().unwrap_or_default(),
						self.sources.paths.len(),
					)
					.await
				}
			};
			if let Some(entry) = entry {
				entry.dest_path = final_destination.clone();
			}

			ctx.log(format!(
				"Final destination calculated: {} -> {}",
				resolved_source.display(),
				final_destination.display()
			));

			// A move takes a link itself, never what it points at.
			let moving_link = match resolved_source.as_local_path() {
				Some(source_path) if is_move => tokio::fs::symlink_metadata(source_path)
					.await
					.is_ok_and(|meta| meta.is_symlink()),
				_ => false,
			};

			// Count files in this source path for accurate progress tracking
			let files_in_source = match resolved_source.as_local_path() {
				Some(local_path) => measure(local_path, is_move)
					.await
					.map_or(1, |(count, _)| count),
				None => 1,
			};

			// Mark file as currently copying in metadata
			self.job_metadata
				.update_status(&resolved_source, super::metadata::CopyFileStatus::Copying);

			// Persist immediately so UI can show "copying" status in real-time
			self.persist_job_state_to_db(&ctx).await?;

			// Update aggregator with current file info
			let operation_description = CopyStrategyRouter::describe_strategy(
				&resolved_source,
				&final_destination,
				is_move,
				&self.options.copy_method,
				volume_manager.as_deref(),
			)
			.await;

			progress_aggregator.start_file(
				resolved_source.display(),
				resolved_source.clone(),
				operation_description,
			);
			progress_aggregator.set_error_count(failed_copies.len());

			// Update progress - show files already completed
			let files_completed_count = *progress_aggregator.files_completed.lock().unwrap();
			let bytes_completed_snapshot = *progress_aggregator
				.bytes_completed_before_current
				.lock()
				.unwrap();
			let (current_rate, current_elapsed) = {
				let tracker = progress_aggregator.speed_tracker.lock().unwrap();
				(tracker.current_rate(), Some(tracker.elapsed()))
			}; // MutexGuard dropped here before any await
			let current_strategy_metadata = progress_aggregator
				.strategy_metadata
				.lock()
				.unwrap()
				.clone();
			let progress = CopyProgress {
				phase: CopyPhase::Copying,
				current_file: resolved_source.display(),
				current_source_path: Some(resolved_source.clone()),
				files_copied: files_completed_count,
				total_files: actual_file_count,
				bytes_copied: bytes_completed_snapshot,
				total_bytes: estimated_total_bytes,
				current_operation: progress_aggregator.current_operation.clone(),
				estimated_remaining: None,
				preparation_complete: true,
				error_count: failed_copies.len(),
				transfer_rate: current_rate,
				elapsed: current_elapsed,
				strategy_metadata: current_strategy_metadata,
			};
			ctx.progress(Progress::generic(progress.to_generic_progress()));

			// 1. Select the strategy with metadata
			let (strategy, strategy_metadata) = CopyStrategyRouter::select_strategy_with_metadata(
				&resolved_source,
				&final_destination,
				is_move,
				&self.options.copy_method,
				volume_manager.as_deref(),
			)
			.await;

			// Store strategy metadata for progress updates
			let renames = strategy_metadata.strategy_name == "LocalMove";
			let crosses_devices = strategy_metadata.is_cross_device;
			progress_aggregator.set_strategy_metadata(strategy_metadata);

			info!(
				"[JOB] About to execute strategy for {} -> {}",
				resolved_source.display(),
				final_destination.display()
			);

			// The policy for what is already at the destination: what the
			// caller chose, else overwrite or skip as the option says.
			let resolution =
				self.options
					.conflict_resolution
					.unwrap_or(if self.options.overwrite {
						FileConflictResolution::Overwrite
					} else {
						FileConflictResolution::Skip
					});
			if resolution == FileConflictResolution::Abort {
				return Err(JobError::execution("Operation aborted by user"));
			}
			let source_path = resolved_source.as_local_path().map(Path::to_path_buf);
			let dest_path = final_destination.as_local_path().map(Path::to_path_buf);
			let existing = match &dest_path {
				Some(dest_path) => tokio::fs::symlink_metadata(dest_path).await.ok(),
				None => None,
			};
			let source_is_dir = match &source_path {
				// A copy follows a link, as the cycle guard does: a link to
				// a folder is a folder source. A move takes the link itself,
				// so a link is never a folder and never merges its target's
				// files into the destination.
				Some(source_path) if is_move => tokio::fs::symlink_metadata(source_path)
					.await
					.is_ok_and(|meta| meta.is_dir()),
				Some(source_path) => tokio::fs::metadata(source_path)
					.await
					.is_ok_and(|meta| meta.is_dir()),
				None => false,
			};

			// Nothing may land on or inside itself. A folder is checked at the
			// name it will take; a file matters only where it would be set
			// aside to make room for itself.
			let refused = match (&source_path, &dest_path) {
				// A transfer to or from another device never removes its
				// source, so it would be a copy reported as a move.
				_ if is_move && crosses_devices => Err(CROSS_DEVICE_MOVE.to_string()),
				(Some(source_path), Some(dest_path)) if source_is_dir => {
					let numbered = match resolution {
						FileConflictResolution::AutoModifyName if existing.is_some() => {
							Some(self.generate_unique_name(dest_path).await?)
						}
						_ => None,
					};
					let landing = numbered.as_ref().unwrap_or(dest_path);
					refuse_folder_in_itself(source_path, landing).await
				}
				(Some(source_path), Some(dest_path))
					if existing.is_some() && resolution == FileConflictResolution::Overwrite =>
				{
					match existing.as_ref() {
						Some(there) if !there.is_dir() && contested.contains(dest_path) => {
							Err(format!(
								"another item of this job has the same name, so neither replaces {}",
								dest_path.display()
							))
						}
						_ => refuse_replacing_own_target(source_path, dest_path).await,
					}
				}
				_ => Ok(()),
			};
			if let Err(error) = refused {
				failed_copies.push(CopyError {
					source: source_path.unwrap_or_default(),
					destination: dest_path.unwrap_or_default(),
					error: error.clone(),
				});
				ctx.add_non_critical_error(error.clone());
				self.job_metadata.set_error(&resolved_source, error);
				since
					.until(
						copied_count,
						skipped_count,
						failed_copies.len(),
						total_bytes,
					)
					.save(&mut self.tallies);
				self.persist_job_state_to_db(&ctx).await?;
				continue;
			}

			// Held until this source is done, so the watcher sees this copy as
			// the person's own even when it outlasts a claim's few seconds. A
			// copy only reads its source, so only a move holds it, and a folder
			// already at the destination holds files this copy may not touch,
			// so a merge into it holds each entry instead.
			let dest_is_new_or_file = existing.as_ref().is_none_or(|there| !there.is_dir());
			let _held = crate::ops::spaces::events::hold(
				&source_path
					.iter()
					.filter(|_| is_move)
					.chain(dest_path.iter().filter(|_| dest_is_new_or_file))
					.map(PathBuf::as_path)
					.collect::<Vec<_>>(),
			);

			if let (Some(there), Some(source_path), Some(dest_path)) =
				(existing.as_ref(), &source_path, &dest_path)
			{
				// A folder onto a folder already there merges leaf by leaf,
				// as the plan said it would, unless both are to be kept. A
				// folder this job made is its own half-done work, not a second
				// item to keep beside it.
				if source_is_dir
					&& there.is_dir()
					&& (resolution != FileConflictResolution::AutoModifyName || since.made_folder)
				{
					let policy = match resolution {
						FileConflictResolution::Overwrite => MergeConflictPolicy::Overwrite,
						_ => MergeConflictPolicy::Skip,
					};
					let method = &self.options.copy_method;
					let moving = is_move
						&& *method != CopyMethod::Streaming
						&& match volume_manager.as_deref() {
							Some(vm) => vm.same_volume(source_path, dest_path).await,
							None => false,
						};
					// A copy reads again what an earlier run copied.
					let earlier = if !is_move && (saved.is_some() || in_flight) {
						self.copied_earlier(
							&ctx,
							dest_path,
							saved.as_ref().map_or(0, |saved| saved.copied),
						)
						.await?
					} else {
						Earlier::default()
					};
					let mut merge = Merge::new(&ctx, policy, is_move, moving, HashMap::new())
						.copying(method.clone(), self.options.verify_checksum)
						.sparing(&own);
					let walked = match merge.folder(index, source_path, dest_path).await {
						Ok(()) => ctx.check_interrupt().await,
						stopped => stopped,
					};
					let interrupted = match walked {
						Err(error) if !error.is_interrupted() => {
							merge.journal().await;
							return Err(error);
						}
						walked => walked.is_err(),
					};
					// Not `finish`: a second request would end the run
					// before its tally is saved.
					let run = merge.settle().await?;
					if is_move && !interrupted && tokio::fs::remove_dir(source_path).await.is_ok() {
						ctx.record(vec![Effect::removed(source_path.clone())]).await;
					}
					let merged = MergedFolder::of(
						&run.outcomes,
						source_path,
						dest_path,
						is_move,
						since.made_folder,
						earlier,
					)
					.await;
					self.landed |= merged.landed;
					if interrupted {
						// A resumed copy into a folder it made finds these
						// again and counts them then. Anything else would not.
						if is_move || !since.made_folder {
							copied_count += merged.copied;
							total_bytes += merged.bytes;
						}
						since
							.until(copied_count, since.skipped, since.failed, total_bytes)
							.save(&mut self.tallies);
						self.job_metadata.update_status(
							&resolved_source,
							super::metadata::CopyFileStatus::Pending,
						);
						return Err(JobError::Interrupted);
					}
					// What an interrupted run put in there was not journaled.
					if since.made_folder {
						own.add(dest_path).await;
					}
					copied_count += merged.copied;
					skipped_count += merged.skipped;
					total_bytes += merged.bytes;
					let done = if is_move { "moved" } else { "copied" };
					for failure in &merged.failed {
						ctx.add_non_critical_error(format!(
							"Not {done}: {}: {}",
							failure.source.display(),
							failure.error
						));
					}
					progress_aggregator.complete_source();
					if let Some(first) = merged.failed.first() {
						let error = format!(
							"{} of its items could not be {done}, first {}: {}",
							merged.failed.len(),
							first.source.display(),
							first.error
						);
						self.job_metadata.set_error(&resolved_source, error);
						failed_copies.extend(merged.failed);
					} else {
						self.completed_indices.push(index);
						if let Some(first) = merged.kept.first() {
							let note = format!(
								"{} of its items stayed at the source because the destination has something else with the same name, first {first}",
								merged.kept.len()
							);
							ctx.log(format!("{}: {note}", resolved_source.display()));
							self.job_metadata.set_skipped(&resolved_source, note);
						} else {
							self.job_metadata.update_status(
								&resolved_source,
								super::metadata::CopyFileStatus::Completed,
							);
						}
					}
					since
						.until(
							copied_count,
							skipped_count,
							failed_copies.len(),
							total_bytes,
						)
						.save(&mut self.tallies);
					self.persist_job_state_to_db(&ctx).await?;
					continue;
				}
				// A file where a folder goes, or a folder where a file goes,
				// is a conflict nothing resolves.
				if source_is_dir != there.is_dir() {
					let error = if source_is_dir {
						"a file is in the way of the folder"
					} else {
						"a folder is in the way of the file"
					};
					failed_copies.push(CopyError {
						source: source_path.clone(),
						destination: dest_path.clone(),
						error: error.to_string(),
					});
					ctx.add_non_critical_error(format!("{}: {error}", dest_path.display()));
					self.job_metadata
						.set_error(&resolved_source, error.to_string());
					since
						.until(
							copied_count,
							skipped_count,
							failed_copies.len(),
							total_bytes,
						)
						.save(&mut self.tallies);
					self.persist_job_state_to_db(&ctx).await?;
					continue;
				}
			}

			// A file already at the destination: skipped, written beside
			// under a numbered name, or replaced with its previous bytes
			// kept in the trash so the replacement can be undone.
			let mut previous: Option<PathBuf> = None;
			let final_destination = match (existing.as_ref(), &dest_path, resolution) {
				(Some(_), Some(dest_path), FileConflictResolution::Skip) => {
					ctx.log(format!("Skipping existing file: {}", dest_path.display()));
					self.job_metadata
						.update_status(&resolved_source, super::metadata::CopyFileStatus::Skipped);
					progress_aggregator.complete_source();
					skipped_count += files_in_source;
					self.completed_indices.push(index);
					self.skipped_indices.push(index);
					since
						.until(
							copied_count,
							skipped_count,
							failed_copies.len(),
							total_bytes,
						)
						.save(&mut self.tallies);
					self.persist_job_state_to_db(&ctx).await?;
					continue;
				}
				(Some(_), Some(dest_path), FileConflictResolution::AutoModifyName) => {
					let unique_dest = self.generate_unique_name(dest_path).await?;
					SdPath::Physical {
						device_slug: final_destination
							.device_slug()
							.unwrap_or_default()
							.to_string(),
						path: unique_dest,
					}
				}
				(Some(_), Some(dest_path), FileConflictResolution::Overwrite) => {
					let ours = own.has(dest_path).await;
					// A copy killed after it was journaled and before it was
					// saved finds its own file. A move's source is never taken
					// as copied on this: it is still there to lose.
					let done = match &source_path {
						Some(source_path) if ours && in_flight && !is_move => {
							same_file(source_path, dest_path).await
						}
						_ => None,
					};
					if let Some(bytes) = done {
						self.job_metadata.update_status(
							&resolved_source,
							super::metadata::CopyFileStatus::Completed,
						);
						progress_aggregator.complete_source();
						copied_count += files_in_source;
						total_bytes += bytes;
						self.completed_indices.push(index);
						since
							.until(
								copied_count,
								skipped_count,
								failed_copies.len(),
								total_bytes,
							)
							.save(&mut self.tallies);
						self.persist_job_state_to_db(&ctx).await?;
						continue;
					}
					let set_aside = if ours {
						Err(taken_by_own(dest_path).to_string())
					} else {
						trash::trash(dest_path, volume_manager.as_deref(), ctx.id())
							.await
							.map_err(|error| {
								format!("could not set the previous file aside: {error}")
							})
					};
					match set_aside {
						Ok(location) => previous = location,
						Err(error) => {
							failed_copies.push(CopyError {
								source: source_path.clone().unwrap_or_default(),
								destination: dest_path.clone(),
								error: error.clone(),
							});
							ctx.add_non_critical_error(format!("{}: {error}", dest_path.display()));
							self.job_metadata.set_error(&resolved_source, error);
							since
								.until(
									copied_count,
									skipped_count,
									failed_copies.len(),
									total_bytes,
								)
								.save(&mut self.tallies);
							self.persist_job_state_to_db(&ctx).await?;
							continue;
						}
					}
					final_destination
				}
				_ => final_destination,
			};

			// A numbered name beside the existing file is not under the held
			// destination.
			let _held_landing = final_destination
				.as_local_path()
				.map(|landing| crate::ops::spaces::events::hold(&[landing]));

			// 2. Execute the strategy with progress callback. A move that
			// copies rather than renames would copy what a link points at
			// and then delete the link, so a link is recreated at the
			// destination instead: the same end state as a rename.
			let link_move = match (
				resolved_source.as_local_path(),
				final_destination.as_local_path(),
			) {
				(Some(source_path), Some(dest_path)) if moving_link && !renames => {
					Some((source_path.to_path_buf(), dest_path.to_path_buf()))
				}
				_ => None,
			};
			let mut placing = Placing::new(
				match resolution {
					FileConflictResolution::Overwrite => WhenTaken::Trash,
					FileConflictResolution::AutoModifyName => WhenTaken::Number,
					_ => WhenTaken::Refuse,
				},
				dest_path.as_deref().unwrap_or(Path::new("")),
			);
			if resolution == FileConflictResolution::Overwrite {
				placing = placing.sparing(&own);
			}
			if is_move {
				placing = placing.for_move();
			}
			// Whether the folder now at the destination is one made for
			// this source.
			let made_folder = |placing: &Placing| {
				source_is_dir && dest_path.is_some() && placing.landed() == dest_path.as_deref()
			};
			let result = match link_move {
				Some((source_path, dest_path)) => {
					move_link(&ctx, &mut placing, &source_path, &dest_path)
						.await
						.map(|()| 0)
						.map_err(anyhow::Error::from)
				}
				None => {
					strategy
						.execute(
							&ctx,
							&resolved_source,
							&final_destination,
							self.options.verify_checksum,
							&mut placing,
							Some(&progress_aggregator.create_callback()),
						)
						.await
				}
			};
			let final_destination = match (placing.landed(), final_destination) {
				(Some(landed), SdPath::Physical { device_slug, .. }) => SdPath::Physical {
					device_slug,
					path: landed.to_path_buf(),
				},
				(_, asked) => asked,
			};
			match result {
				Err(error)
					if resolution == FileConflictResolution::Skip
						&& dest_path.as_deref().is_some_and(|to| placing.refused(to)) =>
				{
					ctx.log(format!("Skipping: {error}"));
					self.job_metadata
						.update_status(&resolved_source, super::metadata::CopyFileStatus::Skipped);
					progress_aggregator.complete_source();
					skipped_count += files_in_source;
					self.completed_indices.push(index);
					self.skipped_indices.push(index);
				}
				Ok(bytes) => {
					// Mark source as complete (bytes/files already updated by callback)
					progress_aggregator.complete_source();

					// Update totals
					copied_count += files_in_source;
					total_bytes += bytes;

					// Track successful completion for resume
					self.completed_indices.push(index);

					// Mark as completed in metadata
					self.job_metadata.update_status(
						&resolved_source,
						super::metadata::CopyFileStatus::Completed,
					);

					// A move whose strategy copied rather than renamed still has
					// its source. What the strategy did decides this, not volume
					// knowledge: the volume index can know less than the router
					// did (it did on Windows, where a same-volume guess here
					// skipped the delete after a streaming copy and left the
					// file in both places). After a rename or a link's own move,
					// anything at the source's name is someone else's.
					if is_move && !renames && !moving_link {
						if let (Some(source_path), Some(dest_path)) = (
							resolved_source.as_local_path(),
							final_destination.as_local_path(),
						) {
							let still_there =
								tokio::fs::symlink_metadata(source_path).await.is_ok();
							if still_there && source_path != dest_path {
								if let Err(carry::Kept { error: e, in_part }) =
									carry::remove_source(source_path, placing.take_manifest()).await
								{
									copied_count -= files_in_source;
									total_bytes -= bytes;
									self.completed_indices.retain(|done| *done != index);
									// The data is at the destination.
									self.landed = true;
									let error = format!(
										"copied, but the source was not {}removed: {e}",
										if in_part { "fully " } else { "" }
									);
									failed_copies.push(CopyError {
										source: resolved_source.path().cloned().unwrap_or_default(),
										destination: final_destination
											.path()
											.cloned()
											.unwrap_or_default(),
										error: error.clone(),
									});
									ctx.add_non_critical_error(format!(
										"Failed to delete source after move {}: {}",
										resolved_source.display(),
										e
									));
									self.job_metadata.set_error(&resolved_source, error);
								}
							}
						}
					}

					// The journal: what now sits at the destination, and
					// where it came from. A move that kept its source records
					// nothing that would trash the destination: once the
					// source is gone, by a retry or by hand, that is the only
					// copy.
					if let (Some(source_path), Some(landed)) = (
						resolved_source.as_local_path(),
						final_destination.as_local_path(),
					) {
						let subject = tokio::fs::symlink_metadata(landed).await.ok();
						let source_gone = tokio::fs::symlink_metadata(source_path).await.is_err();
						let mut effects = Vec::new();
						if let Some(previous) = previous.take() {
							effects.push(if is_move && !source_gone {
								// Goes back only once its name is free.
								Effect::trashed(landed.to_path_buf(), Some(previous), None)
							} else {
								Effect::replaced(
									landed.to_path_buf(),
									Some(previous),
									subject.as_ref(),
								)
							});
						}
						if is_move && source_gone {
							effects.push(Effect::moved(
								source_path.to_path_buf(),
								landed.to_path_buf(),
								subject.as_ref(),
							));
						} else if effects.is_empty() && !is_move {
							effects.push(Effect::created(landed.to_path_buf(), subject.as_ref()));
						}
						ctx.record(effects).await;
					}
				}
				Err(e) => {
					let interrupted = was_interrupted(&e);
					let source = resolved_source.path().cloned().unwrap_or_default();
					let destination = final_destination.path().cloned().unwrap_or_default();
					if interrupted {
						// Not done and not failed: a resumed job takes this
						// source up again.
						self.job_metadata.update_status(
							&resolved_source,
							super::metadata::CopyFileStatus::Pending,
						);
					} else {
						if let Some(part) = CopiedInPart::of(&e) {
							// What could be copied is in the destination. The
							// source of a move stays whole, so nothing in it
							// counts as moved, but the job did land files.
							self.landed |= part.copied > 0;
							if !is_move {
								copied_count += part.copied;
								total_bytes += part.bytes;
							}
							failed_copies.extend(part.left.iter().map(|(path, error)| CopyError {
								source: path.clone(),
								destination: match path.strip_prefix(&source) {
									Ok(name) if !name.as_os_str().is_empty() => {
										destination.join(name)
									}
									_ => destination.clone(),
								},
								error: error.to_string(),
							}));
						} else {
							// A link move that failed as it removed the source
							// can still have left the only link at the
							// destination, the source gone.
							if moving_link && !renames {
								if let (Some(from), Some(to)) = (
									resolved_source.as_local_path(),
									final_destination.as_local_path(),
								) {
									if tokio::fs::symlink_metadata(from).await.is_err()
										&& tokio::fs::symlink_metadata(to).await.is_ok()
									{
										self.landed = true;
									}
								}
							}
							failed_copies.push(CopyError {
								source,
								destination,
								error: e.to_string(),
							});
						}
						ctx.add_non_critical_error(format!(
							"Failed to {} {}: {}",
							if is_move { "move" } else { "copy" },
							resolved_source.display(),
							e
						));

						// Mark as failed in metadata
						self.job_metadata.set_error(&resolved_source, e.to_string());
					}

					// The previous file comes back where it was.
					if let (Some(previous), Some(dest_path)) = (previous.take(), &dest_path) {
						if let Err(error) = trash::restore(&previous, dest_path).await {
							ctx.add_non_critical_error(format!(
								"Could not put {} back after the copy failed: {error}",
								dest_path.display()
							));
							// Journaled, so it can still be put back from the trash.
							ctx.record(vec![Effect::trashed(
								dest_path.clone(),
								Some(previous),
								None,
							)])
							.await;
						}
					}

					// The executor saves the state for a pause.
					if interrupted {
						let mut tally = since.until(
							copied_count,
							skipped_count,
							failed_copies.len(),
							total_bytes,
						);
						tally.made_folder |= made_folder(&placing);
						tally.save(&mut self.tallies);
						return Err(JobError::Interrupted);
					}
				}
			}

			let mut tally = since.until(
				copied_count,
				skipped_count,
				failed_copies.len(),
				total_bytes,
			);
			tally.made_folder |= made_folder(&placing);
			tally.save(&mut self.tallies);

			// Persist after every file so UI can show real-time checkbox updates
			self.persist_job_state_to_db(&ctx).await?;

			// Checkpoint every 20 files to save job state to disk
			if copied_count % 20 == 0 {
				ctx.checkpoint().await?;
			}
		}

		// Phase 4: Complete
		let final_elapsed = progress_aggregator.speed_tracker.lock().unwrap().elapsed();
		let final_strategy_metadata = progress_aggregator
			.strategy_metadata
			.lock()
			.unwrap()
			.clone();
		let progress = CopyProgress {
			phase: CopyPhase::Complete,
			current_file: String::new(),
			current_source_path: None,
			files_copied: copied_count,
			total_files: actual_file_count,
			bytes_copied: total_bytes,
			total_bytes: estimated_total_bytes,
			current_operation: "Copy operation complete".to_string(),
			estimated_remaining: Some(Duration::ZERO),
			preparation_complete: true,
			error_count: failed_copies.len(),
			transfer_rate: 0.0,
			elapsed: Some(final_elapsed),
			strategy_metadata: final_strategy_metadata,
		};
		ctx.progress(Progress::generic(progress.to_generic_progress()));

		// Persist final job state with all file statuses
		self.persist_job_state_to_db(&ctx).await?;

		ctx.log(format!(
			"Copy operation completed: {} copied, {} skipped, {} failed",
			copied_count,
			skipped_count,
			failed_copies.len()
		));

		// Nothing landed, and no source was moved or skipped: the job did not
		// do what it was asked to. It ends Failed, not Completed, so nothing
		// that watches the job reads a refused transfer as done. The state is
		// already saved above, so the per-file errors stay readable. A job
		// that landed anything stays Completed and reports its failures in the
		// output. Counts of files are not enough to tell: a source with no
		// files in it (an empty folder) is done without adding to them, and
		// a folder moved in part landed files that a move does not count.
		// `completed_indices` holds every source that was copied, moved or
		// skipped.
		if copied_count == 0
			&& skipped_count == 0
			&& !self.landed
			&& self.completed_indices.is_empty()
		{
			if let Some(first) = failed_copies.first() {
				let count = failed_copies.len();
				return Err(JobError::execution(format!(
					"All {} {} failed: {}",
					count,
					if count == 1 { "item" } else { "items" },
					first.error
				)));
			}
		}

		Ok(FileCopyOutput {
			copied_count,
			skipped_count,
			failed_count: failed_copies.len(),
			total_bytes,
			duration: self.started_at.elapsed(),
			failed_copies,
			is_move_operation: self.options.delete_after_copy,
		})
	}
}

/// Copy operation phases
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Type)]
pub enum CopyPhase {
	Initializing,
	DatabaseQuery,
	Preparation,
	Copying,
	Complete,
}

impl CopyPhase {
	fn as_str(&self) -> &'static str {
		match self {
			CopyPhase::Initializing => "Initializing",
			CopyPhase::DatabaseQuery => "Database Query",
			CopyPhase::Preparation => "Preparation",
			CopyPhase::Copying => "Copying",
			CopyPhase::Complete => "Complete",
		}
	}
}

/// Copy progress information with real-time transfer metrics.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct CopyProgress {
	pub phase: CopyPhase,
	pub current_file: String,
	/// Current source path being processed (for GenericProgress.current_path)
	#[serde(default)]
	pub current_source_path: Option<SdPath>,
	pub files_copied: usize,
	pub total_files: usize,
	pub bytes_copied: u64,
	pub total_bytes: u64,
	pub current_operation: String,
	pub estimated_remaining: Option<Duration>,
	pub preparation_complete: bool,
	pub error_count: usize,
	/// Current transfer rate in bytes per second
	#[serde(default)]
	pub transfer_rate: f32,
	/// Time elapsed since copy started
	#[serde(default)]
	pub elapsed: Option<Duration>,
	/// Strategy metadata for UI display
	#[serde(default)]
	pub strategy_metadata: Option<super::routing::CopyStrategyMetadata>,
}

impl JobProgress for CopyProgress {}

/// Progress aggregator that tracks overall copy job progress with real-time speed calculation.
struct ProgressAggregator<'a> {
	ctx: &'a JobContext<'a>,
	current_file_index: usize,
	total_files: usize,
	bytes_completed_before_current: Arc<Mutex<u64>>,
	total_bytes: u64,
	current_file_path: String,
	current_source_path: Arc<Mutex<Option<SdPath>>>,
	current_operation: String,
	error_count: usize,
	files_completed: Arc<Mutex<usize>>,
	speed_tracker: Arc<Mutex<SpeedTracker>>,
	strategy_metadata: Arc<Mutex<Option<super::routing::CopyStrategyMetadata>>>,
}

impl<'a> ProgressAggregator<'a> {
	fn new(ctx: &'a JobContext<'a>, total_files: usize, total_bytes: u64) -> Self {
		Self {
			ctx,
			current_file_index: 0,
			total_files,
			bytes_completed_before_current: Arc::new(Mutex::new(0)),
			total_bytes,
			current_file_path: String::new(),
			current_source_path: Arc::new(Mutex::new(None)),
			current_operation: String::new(),
			error_count: 0,
			files_completed: Arc::new(Mutex::new(0)),
			speed_tracker: Arc::new(Mutex::new(SpeedTracker::new())),
			strategy_metadata: Arc::new(Mutex::new(None)),
		}
	}

	/// Start processing a new file with strategy metadata
	fn start_file(&mut self, file_path: String, source_path: SdPath, current_operation: String) {
		self.current_file_path = file_path;
		*self.current_source_path.lock().unwrap() = Some(source_path);
		self.current_operation = current_operation;
	}

	/// Set the current strategy metadata
	fn set_strategy_metadata(&mut self, metadata: super::routing::CopyStrategyMetadata) {
		*self.strategy_metadata.lock().unwrap() = Some(metadata);
	}

	/// Complete the current source item and update index
	fn complete_source(&mut self) {
		self.current_file_index += 1;
		// Note: bytes and file counts are already updated by the callback
	}

	/// Account for files that were already completed (for resume)
	fn skip_completed_file(&mut self, bytes_copied: u64, files_in_operation: usize) {
		*self.bytes_completed_before_current.lock().unwrap() += bytes_copied;
		*self.files_completed.lock().unwrap() += files_in_operation;
	}

	/// Create a progress callback for strategy implementations with speed tracking.
	fn create_callback(&self) -> Box<dyn Fn(u64, u64) + Send + Sync + 'a> {
		let ctx = self.ctx;
		let files_completed = self.files_completed.clone();
		let total_files = self.total_files;
		let bytes_before = self.bytes_completed_before_current.clone();
		let total_bytes = self.total_bytes;
		let current_file = self.current_file_path.clone();
		let current_source_path = self.current_source_path.clone();
		let current_operation = self.current_operation.clone();
		let error_count = self.error_count;
		let speed_tracker = self.speed_tracker.clone();
		let strategy_metadata = self.strategy_metadata.clone();

		Box::new(move |bytes_value: u64, signal_value: u64| {
			// Signal: u64::MAX means a file has finished, bytes_value is its size
			if signal_value == u64::MAX {
				// Update backend state
				let mut files = files_completed.lock().unwrap();
				*files += 1;
				drop(files);
				let mut bytes = bytes_before.lock().unwrap();
				*bytes += bytes_value;
				drop(bytes);
			}

			// Read current backend state for progress event (AFTER mutations above)
			let files_completed_count = *files_completed.lock().unwrap();
			let bytes_before_snapshot = *bytes_before.lock().unwrap();

			// Calculate total bytes for this progress event
			let total_bytes_copied = if signal_value == u64::MAX {
				// File just completed - bytes were already added to bytes_before above
				bytes_before_snapshot
			} else {
				// Byte-level progress - bytes_value is current file progress within current file
				bytes_before_snapshot + bytes_value
			};

			// Update speed tracker and get current rate
			let mut tracker = speed_tracker.lock().unwrap();
			let rate = tracker.update(total_bytes_copied);
			let bytes_remaining = total_bytes.saturating_sub(total_bytes_copied);
			let estimated_remaining = tracker.calculate_eta(bytes_remaining);
			let elapsed = tracker.elapsed();
			drop(tracker);

			let current_strategy_metadata = strategy_metadata.lock().unwrap().clone();
			let current_src_path = current_source_path.lock().unwrap().clone();

			let copy_progress = CopyProgress {
				phase: CopyPhase::Copying,
				current_file: current_file.clone(),
				current_source_path: current_src_path,
				files_copied: files_completed_count,
				total_files,
				bytes_copied: total_bytes_copied,
				total_bytes,
				current_operation: current_operation.clone(),
				estimated_remaining,
				preparation_complete: true,
				error_count,
				transfer_rate: rate,
				elapsed: Some(elapsed),
				strategy_metadata: current_strategy_metadata,
			};

			// Log progress details every 100MB or on file completion
			if signal_value == u64::MAX {
				ctx.log(format!(
					"File completed. Total files: {}/{}, Total bytes: {}",
					files_completed_count, total_files, total_bytes_copied
				));
			} else if total_bytes_copied % (100 * 1024 * 1024) < bytes_value {
				ctx.log(format!(
					"Progress: {} / {} bytes ({:.1}%), {}/s, ETA: {}",
					total_bytes_copied,
					total_bytes,
					(total_bytes_copied as f64 / total_bytes as f64) * 100.0,
					format_bytes(rate as u64),
					estimated_remaining
						.map(|d| format!("{:.0}s", d.as_secs_f32()))
						.unwrap_or_else(|| "calculating...".to_string())
				));
			}

			ctx.progress(Progress::generic(copy_progress.to_generic_progress()));
		})
	}

	fn set_error_count(&mut self, count: usize) {
		self.error_count = count;
	}
}

impl ToGenericProgress for CopyProgress {
	fn to_generic_progress(&self) -> GenericProgress {
		// Calculate percentage based on bytes if available, otherwise use file count
		let percentage = if self.total_bytes > 0 {
			(self.bytes_copied as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
		} else if self.total_files > 0 {
			(self.files_copied as f32 / self.total_files as f32).clamp(0.0, 1.0)
		} else {
			0.0
		};

		// Create appropriate message based on phase
		let message = match self.phase {
			CopyPhase::Initializing => "Initializing copy operation...".to_string(),
			CopyPhase::DatabaseQuery => "Querying database for file information...".to_string(),
			CopyPhase::Preparation => {
				if self.total_files > 0 {
					format!("Preparing to copy {} files...", self.total_files)
				} else {
					"Preparing copy operation...".to_string()
				}
			}
			CopyPhase::Copying => {
				if !self.current_file.is_empty() {
					format!("Copying: {}", self.current_file)
				} else {
					self.current_operation.clone()
				}
			}
			CopyPhase::Complete => format!("Copy complete: {} files", self.files_copied),
		};

		// Build generic progress
		let mut progress = GenericProgress::new(percentage, self.phase.as_str(), message);

		// Only set completion if we're not using byte-based progress
		// (to avoid overriding the percentage)
		if self.total_bytes == 0 {
			progress = progress.with_completion(self.files_copied as u64, self.total_files as u64);
		} else {
			// For byte-based progress, just set the completion counts without recalculating percentage
			progress.completion.completed = self.files_copied as u64;
			progress.completion.total = self.total_files as u64;
		}

		progress = progress.with_bytes(self.bytes_copied, self.total_bytes);

		// Add performance metrics with real transfer rate
		if self.phase == CopyPhase::Copying && self.bytes_copied > 0 {
			progress = progress.with_performance(
				self.transfer_rate,
				self.estimated_remaining,
				self.elapsed,
			);
		}

		// Add error count if any
		if self.error_count > 0 {
			progress = progress.with_errors(self.error_count as u64, 0);
		}

		// Add current path if available
		if let Some(ref path) = self.current_source_path {
			progress = progress.with_current_path(path.clone());
		}

		// Add strategy metadata for UI display
		if let Some(ref strategy_metadata) = self.strategy_metadata {
			progress = progress.with_metadata(serde_json::json!({
				"strategy": strategy_metadata
			}));
		}

		progress
	}
}

/// Error information for failed copies
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyError {
	pub source: PathBuf,
	pub destination: PathBuf,
	pub error: String,
}

impl FileCopyJob {
	/// Create a new file copy job with sources and destination
	pub fn new(sources: SdPathBatch, destination: SdPath) -> Self {
		Self {
			sources,
			destination,
			options: Default::default(),
			completed_indices: Vec::new(),
			skipped_indices: Vec::new(),
			tallies: Vec::new(),
			landed: false,
			started_at: Instant::now(),
			job_metadata: super::metadata::CopyJobMetadata::default(),
		}
	}

	/// Create an empty job (used by derive macro)
	pub fn empty() -> Self {
		Self {
			sources: SdPathBatch::new(Vec::new()),
			destination: SdPath::local(PathBuf::new()),
			options: Default::default(),
			completed_indices: Vec::new(),
			skipped_indices: Vec::new(),
			tallies: Vec::new(),
			landed: false,
			started_at: Instant::now(),
			job_metadata: super::metadata::CopyJobMetadata::default(),
		}
	}

	/// Create from individual paths
	pub fn from_paths(sources: Vec<SdPath>, destination: SdPath) -> Self {
		Self::new(SdPathBatch::new(sources), destination)
	}

	/// Set copy options
	pub fn with_options(mut self, options: CopyOptions) -> Self {
		self.options = options;
		self
	}

	/// Create a move job using the copy job with delete_after_copy
	pub fn new_move(sources: SdPathBatch, destination: SdPath, move_mode: MoveMode) -> Self {
		let mut options = CopyOptions::default();
		options.delete_after_copy = true;
		options.move_mode = Some(move_mode);
		Self {
			sources,
			destination,
			options,
			completed_indices: Vec::new(),
			skipped_indices: Vec::new(),
			tallies: Vec::new(),
			landed: false,
			started_at: Instant::now(),
			job_metadata: super::metadata::CopyJobMetadata::new(true),
		}
	}

	/// Create a rename operation
	pub fn new_rename(source: SdPath, new_name: String) -> Self {
		let destination = match &source {
			SdPath::Physical { device_slug, path } => SdPath::Physical {
				device_slug: device_slug.clone(),
				path: path.with_file_name(&new_name),
			},
			SdPath::Cloud { .. } => panic!("Cloud storage operations are not yet implemented"),
			SdPath::Content { .. } => panic!("Cannot rename a content-addressed path"),
			SdPath::Sidecar { .. } => panic!("Cannot rename a sidecar path"),
		};

		Self::new_move(
			SdPathBatch::new(vec![source]),
			destination,
			MoveMode::Rename,
		)
	}

	/// Calculate total size for progress reporting
	async fn calculate_total_size(&self, ctx: &JobContext<'_>) -> JobResult<u64> {
		let mut total = 0u64;

		for (index, source) in self.sources.paths.iter().enumerate() {
			// A path this machine cannot open has no size to report. It used to
			// be answered from synced entry rows; when sync returns on top of
			// sources the remote's store is what answers.
			let Some(local_path) = source.as_local_path() else {
				ctx.log(format!(
					"Remote source '{}': size unknown",
					source.display()
				));
				continue;
			};

			total += self.measure_source(index, local_path).await.1;
		}

		Ok(total)
	}

	/// The files and bytes of a source, with those a move took before it was
	/// interrupted, which are no longer there.
	async fn measure_source(&self, index: usize, path: &Path) -> (usize, u64) {
		let moving = self.options.delete_after_copy;
		let saved = self.tallies.iter().find(|tally| tally.index == index);
		if let Some(saved) = saved.filter(|_| self.completed_indices.contains(&index)) {
			return (saved.copied + saved.skipped, saved.bytes);
		}
		let (count, bytes) = measure(path, moving).await.unwrap_or((0, 0));
		match saved {
			Some(saved) if moving => (count + saved.copied, bytes + saved.bytes),
			_ => (count, bytes),
		}
	}

	/// Note in `own` what earlier runs of this job put in place. Without it a
	/// resumed job would replace its own work, which after a move can be the
	/// only copy.
	async fn recall_own(
		&self,
		ctx: &JobContext<'_>,
		own: &OwnItems,
		failed_earlier: &[usize],
	) -> JobResult<()> {
		for (index, source) in self.sources.paths.iter().enumerate() {
			let completed = self.completed_indices.contains(&index);
			if !completed && !failed_earlier.contains(&index) {
				continue;
			}
			let resolved = source.resolve_in_job(ctx).await.map_err(|e| {
				JobError::execution(format!("Failed to resolve source path: {}", e))
			})?;
			let entry =
				(self.job_metadata.files.iter()).find(|entry| entry.source_path == resolved);
			let Some(landed) = entry.and_then(|entry| entry.dest_path.as_local_path()) else {
				continue;
			};
			// A folder may have been there before, with files of its own,
			// unless the job made it.
			let made = (self.tallies.iter()).any(|tally| tally.index == index && tally.made_folder);
			let there = tokio::fs::symlink_metadata(landed).await;
			if made || (completed && there.is_ok_and(|there| !there.is_dir())) {
				own.add(landed).await;
			}
		}

		// The journal has each item a merge put in place, and each folder
		// placed whole, which a job saved by an older build does not say.
		let landings: HashSet<&Path> = (self.job_metadata.files.iter())
			.filter_map(|entry| entry.dest_path.as_local_path())
			.collect();
		for recorded in ctx.library.jobs().database().journal(ctx.id).await? {
			// A large journal takes a while to read against the disk.
			ctx.check_interrupt().await?;
			match &recorded.effect {
				Effect::Moved { to, .. } => own.add(to).await,
				Effect::Replaced { path, .. } => own.add(path).await,
				// A merge also journals folders it made inside a folder,
				// which do not stand for everything in them.
				Effect::Created { path, subject }
					if !subject.as_ref().is_some_and(|subject| subject.is_dir)
						|| landings.contains(path.as_path()) =>
				{
					own.add(path).await
				}
				_ => {}
			}
		}
		Ok(())
	}

	/// What the journal says earlier runs copied into `destination`, a folder
	/// that was there before the job, for one source. `copied` is how many of
	/// those its tally already counts.
	async fn copied_earlier(
		&self,
		ctx: &JobContext<'_>,
		destination: &Path,
		copied: usize,
	) -> JobResult<Earlier> {
		let name = paths::folded(destination.as_os_str());
		let landing_here = (self.job_metadata.files.iter())
			.filter_map(|entry| entry.dest_path.as_local_path())
			.filter(|path| paths::folded(path.as_os_str()) == name)
			.count();
		let mut placed = HashSet::new();
		for recorded in ctx.library.jobs().database().journal(ctx.id).await? {
			let path = match recorded.effect {
				Effect::Created { path, subject }
					if !subject.as_ref().is_some_and(|subject| subject.is_dir) =>
				{
					path
				}
				Effect::Replaced { path, .. } => path,
				_ => continue,
			};
			if path.starts_with(destination) {
				placed.insert(path);
			}
		}
		Ok(Earlier {
			placed,
			counted: copied,
			// The journal does not say which source a file came from.
			only_source: landing_here == 1,
		})
	}

	/// Settle the sources of a resumed move that are no longer there, as after
	/// a run that was killed before it saved. One the journal shows this job
	/// moved, and that is still where it put it, is done. Any other fails with
	/// what is known: a source being gone does not say that it was moved.
	async fn settle_missing_moves(&mut self, ctx: &JobContext<'_>) -> JobResult<()> {
		use super::metadata::CopyFileStatus;

		if !self.options.delete_after_copy {
			return Ok(());
		}
		let mut journal = None;
		for (index, source) in self.sources.paths.iter().enumerate() {
			// A source listed twice was moved once.
			let listed_before = (self.completed_indices.iter())
				.any(|&done| self.sources.paths.get(done) == Some(source));
			if self.completed_indices.contains(&index) || listed_before {
				continue;
			}
			let resolved = source.resolve_in_job(ctx).await.map_err(|e| {
				JobError::execution(format!("Failed to resolve source path: {}", e))
			})?;
			// Only a run before this one leaves an entry.
			let Some(entry) =
				(self.job_metadata.files.iter_mut()).find(|entry| entry.source_path == resolved)
			else {
				continue;
			};
			let Some(path) = resolved.as_local_path() else {
				continue;
			};
			let gone = tokio::fs::symlink_metadata(path)
				.await
				.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
			if entry.status == CopyFileStatus::Failed || !gone {
				continue;
			}
			if journal.is_none() {
				journal = Some(ctx.library.jobs().database().journal(ctx.id).await?);
			}
			let journal = journal.as_deref().unwrap_or_default();
			let mut tally = SourceTally {
				index,
				..Default::default()
			};
			if let Some((landed, count, bytes)) = moved_by_journal(journal, path).await {
				ctx.log(format!(
					"Already moved before the job was interrupted: {}",
					path.display()
				));
				if let (Some(landed), SdPath::Physical { path, .. }) =
					(landed, &mut entry.dest_path)
				{
					*path = landed;
				}
				entry.status = CopyFileStatus::Completed;
				tally.copied = count;
				tally.bytes = bytes;
				self.completed_indices.push(index);
			} else {
				entry.status = CopyFileStatus::Failed;
				entry.error = Some(format!(
					"the source is no longer there, and nothing shows that this job moved it; look for it at {}",
					entry.dest_path.display()
				));
				tally.failed = 1;
			}
			tally.save(&mut self.tallies);
		}
		Ok(())
	}

	/// Persist the job state to the database so metadata can be queried
	async fn persist_job_state_to_db(&self, ctx: &JobContext<'_>) -> JobResult<()> {
		use sea_orm::{ActiveModelTrait, ActiveValue::Set};

		// Serialize current job state
		let job_state = rmp_serde::to_vec(self).map_err(|e| {
			JobError::serialization(format!("Failed to serialize job state: {}", e))
		})?;

		// Update the jobs.state field in the database
		let job_db = ctx.library.jobs().database();
		let mut job_model = crate::infra::job::database::jobs::ActiveModel {
			id: Set(ctx.id.to_string()),
			state: Set(job_state.clone()),
			..Default::default()
		};

		job_model
			.update(job_db.conn())
			.await
			.map_err(|e| JobError::execution(format!("Failed to persist job state: {}", e)))?;

		ctx.log(format!(
			"Persisted job metadata to database ({} files in queue)",
			self.job_metadata.files.len()
		));

		Ok(())
	}

	/// Collect file metadata for the queryable file list.
	/// Directories are represented as a single entry (not flattened).
	/// Answers with the sources that had failed when a resumed job was
	/// interrupted.
	async fn collect_file_metadata(&mut self, ctx: &JobContext<'_>) -> JobResult<Vec<usize>> {
		use super::metadata::{CopyFileEntry, CopyFileStatus};

		let before = std::mem::replace(
			&mut self.job_metadata,
			super::metadata::CopyJobMetadata::new(self.options.delete_after_copy),
		);
		let mut failed_earlier = Vec::new();

		for (index, source) in self.sources.paths.iter().enumerate() {
			let resolved_source = source.resolve_in_job(ctx).await.map_err(|e| {
				JobError::execution(format!("Failed to resolve source path: {}", e))
			})?;

			// A resumed move no longer has the sources it finished, so they
			// keep the entry they had. So do those that failed, with the error.
			let entry = before
				.files
				.iter()
				.find(|entry| entry.source_path == resolved_source);
			let completed = self.completed_indices.contains(&index);
			let failed =
				!completed && entry.is_some_and(|entry| entry.status == CopyFileStatus::Failed);
			if failed {
				failed_earlier.push(index);
			}
			if completed || failed {
				if let Some(entry) = entry {
					self.job_metadata.add_file(entry.clone());
				}
				continue;
			}

			// A resumed job keeps the destination it started with, and what a
			// killed run was on.
			let dest_path = match entry.filter(|entry| entry.dest_path.as_local_path().is_some()) {
				Some(entry) => entry.dest_path.clone(),
				None => {
					landing(
						&self.destination,
						resolved_source.file_name().unwrap_or_default(),
						self.sources.paths.len(),
					)
					.await
				}
			};
			let status = match entry {
				Some(entry) if entry.status == CopyFileStatus::Copying => CopyFileStatus::Copying,
				_ => CopyFileStatus::Pending,
			};

			// A path this machine cannot open is listed, so that a failure
			// has somewhere to be kept, but it cannot be measured.
			let mut is_directory = false;
			let mut size_bytes = 0;
			let mut entry_id = None;
			if let Some(local_path) = resolved_source.as_local_path() {
				// A move takes a link itself. A copy follows it, and one whose
				// target is missing fails on its own turn, not the whole job.
				let moving = self.options.delete_after_copy;
				let mut metadata = tokio::fs::symlink_metadata(local_path)
					.await
					.map_err(|e| JobError::execution(format!("Failed to read metadata: {}", e)))?;
				if metadata.is_symlink() && !moving {
					if let Ok(target) = tokio::fs::metadata(local_path).await {
						metadata = target;
					}
				}

				is_directory = metadata.is_dir();
				size_bytes = measure(local_path, moving)
					.await
					.map_or(0, |(_, bytes)| bytes);

				let owned = local_path.to_path_buf();
				let cache = ctx.library.core_context().volume_index();
				entry_id = match cache.get_for_search(&owned) {
					Some(index) => index.read().await.get_entry_uuid(&owned),
					None => None,
				};
			} else {
				ctx.log(format!(
					"Warning: source is not on this machine: {}",
					resolved_source.display()
				));
			}

			let entry = CopyFileEntry {
				source_path: resolved_source.clone(),
				dest_path,
				size_bytes,
				is_directory,
				status,
				error: None,
				entry_id,
			};

			self.job_metadata.add_file(entry);
		}

		ctx.log(format!(
			"Collected metadata for {} source items ({} total bytes)",
			self.job_metadata.files.len(),
			self.job_metadata.total_bytes
		));

		Ok(failed_earlier)
	}

	/// Count total number of files to be copied (including files within directories)
	async fn count_total_files(&self) -> JobResult<usize> {
		let mut total_count = 0;

		for (index, source) in self.sources.paths.iter().enumerate() {
			if let Some(local_path) = source.as_local_path() {
				// Local path - count directly from filesystem
				total_count += self.measure_source(index, local_path).await.0;
			} else {
				// Non-local path - use database estimate
				// For now, count as 1 item (will be refined during actual transfer)
				total_count += 1;
			}
		}

		Ok(total_count)
	}

	/// List all files in a directory (recursive)
	async fn list_files_in_directory(&self, path: &std::path::Path) -> JobResult<Vec<PathBuf>> {
		let mut files = Vec::new();
		let mut stack = vec![path.to_path_buf()];

		while let Some(current_path) = stack.pop() {
			let metadata = tokio::fs::metadata(&current_path)
				.await
				.map_err(|e| JobError::execution(format!("Failed to read metadata: {}", e)))?;

			if metadata.is_file() {
				files.push(current_path);
			} else if metadata.is_dir() {
				let mut dir = tokio::fs::read_dir(&current_path)
					.await
					.map_err(|e| JobError::execution(format!("Failed to read directory: {}", e)))?;
				while let Some(entry) = dir.next_entry().await.map_err(|e| {
					JobError::execution(format!("Failed to read directory entry: {}", e))
				})? {
					stack.push(entry.path());
				}
			}
		}

		Ok(files)
	}

	/// Generate a unique filename by appending (1), (2), etc.
	async fn generate_unique_name(&self, dest_path: &std::path::Path) -> JobResult<PathBuf> {
		let mut counter = 1;
		let mut new_path = dest_path.to_path_buf();

		while tokio::fs::symlink_metadata(&new_path).await.is_ok() {
			if let Some(parent) = dest_path.parent() {
				if let Some(file_name) = dest_path.file_name() {
					let file_name_str = file_name.to_string_lossy();

					// Split filename and extension
					if let Some(dot_pos) = file_name_str.rfind('.') {
						let name = &file_name_str[..dot_pos];
						let ext = &file_name_str[dot_pos..];
						new_path = parent.join(format!("{} ({}){}", name, counter, ext));
					} else {
						// No extension
						new_path = parent.join(format!("{} ({})", file_name_str, counter));
					}
				} else {
					return Err(JobError::execution("Could not get filename"));
				}
			} else {
				return Err(JobError::execution("Could not get parent directory"));
			}

			counter += 1;

			if counter > 1000 {
				return Err(JobError::execution(
					"Could not generate unique filename after 1000 attempts",
				));
			}
		}

		Ok(new_path)
	}
}

/// Move a link as a link where a rename cannot: write a link with the same
/// target at the destination, then remove the source link. The target is
/// never read or touched.
///
/// If the source link cannot be removed, the new one is taken back only while
/// it is still the link made here and the source still points where it does.
/// Otherwise it stays, because it may be the only link or another program's
/// file. The check and the removal are two calls, so a change in the short
/// window between them is missed.
async fn move_link(
	ctx: &JobContext<'_>,
	placing: &mut Placing,
	source: &Path,
	destination: &Path,
) -> Result<(), std::io::Error> {
	if let Some(parent) = destination.parent() {
		tokio::fs::create_dir_all(parent).await?;
	}
	// Beside the destination, so a relative target means the same there.
	let partial = partial_path(destination);
	link::recreate(source, &partial).await?;
	let ours = link_at(&partial).await;
	if let Err(error) = placing.put(ctx, &partial, destination, Some(source)).await {
		let _ = link::remove(&partial).await;
		return Err(error);
	}
	let removed = match before_unlinking(source) {
		Ok(()) => link::remove(source).await,
		Err(error) => Err(error),
	};
	match removed {
		// Something else removed it, and the new link is in place.
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
		Err(error) => {
			let landed = placing.landed().unwrap_or(destination);
			let source_target = link_at(source).await.map(|(_, target)| target);
			let same_target =
				ours.is_some() && source_target.as_ref() == ours.as_ref().map(|(_, target)| target);
			if same_target && link_at(landed).await == ours {
				let _ = link::remove(landed).await;
			} else {
				ctx.log(format!(
					"Left {} in place after the move failed",
					landed.display()
				));
			}
			Err(error)
		}
		Ok(()) => Ok(()),
	}
}

/// Which link is at `path` and where it points, if one is there. The number
/// alone is not enough, since a filesystem can reuse it.
async fn link_at(path: &Path) -> Option<((u64, u64), PathBuf)> {
	let path = path.to_path_buf();
	tokio::task::spawn_blocking(move || {
		let target = std::fs::read_link(&path).ok()?;
		Some((identity(&path)?, target))
	})
	.await
	.ok()?
}

/// Output from file copy job
#[derive(Debug, Serialize, Deserialize)]
pub struct FileCopyOutput {
	pub copied_count: usize,
	/// Items left alone because something was already at the destination.
	#[serde(default)]
	pub skipped_count: usize,
	pub failed_count: usize,
	pub total_bytes: u64,
	pub duration: Duration,
	pub failed_copies: Vec<CopyError>,
	pub is_move_operation: bool,
}

impl From<FileCopyOutput> for JobOutput {
	fn from(output: FileCopyOutput) -> Self {
		if output.is_move_operation {
			JobOutput::FileMove {
				moved_count: output.copied_count,
				failed_count: output.failed_count,
				total_bytes: output.total_bytes,
			}
		} else {
			JobOutput::FileCopy {
				copied_count: output.copied_count,
				total_bytes: output.total_bytes,
				failed_count: output.failed_count,
			}
		}
	}
}

/// The size of the file at `to`, when it holds exactly what `from` does.
async fn same_file(from: &Path, to: &Path) -> Option<u64> {
	let there = tokio::fs::symlink_metadata(to).await.ok()?;
	let here = tokio::fs::metadata(from).await.ok()?;
	let alike = there.is_file() && here.is_file() && there.len() == here.len();
	(alike && identical(from, to).await == Ok(true)).then_some(there.len())
}

/// What the journal shows was moved from `source`: where to, when it landed
/// as one item, and how many files and bytes. `None` unless the journal proves
/// that this job finished the move.
async fn moved_by_journal(
	journal: &[crate::infra::job::journal::Recorded],
	source: &Path,
) -> Option<(Option<PathBuf>, usize, u64)> {
	let moved = journal
		.iter()
		.rev()
		.find_map(|recorded| match &recorded.effect {
			Effect::Moved { from, to, subject } if from == source => Some((to, subject.as_ref()?)),
			_ => None,
		});
	if let Some((to, subject)) = moved {
		// A folder is only known again by when it was made.
		if (subject.is_dir && subject.created_ms.is_none()) || !subject.still_holds(to).await {
			return None;
		}
		let (count, bytes) = measure(to, true).await.ok()?;
		return Some((Some(to.clone()), count, bytes));
	}
	// A merging move records its items one by one, and the source folder only
	// once it was empty and this job removed it.
	let removed = (journal.iter())
		.any(|recorded| matches!(&recorded.effect, Effect::Removed { path } if path == source));
	if !removed {
		return None;
	}
	let (mut count, mut bytes) = (0, 0);
	for recorded in journal {
		if let Effect::Moved { from, subject, .. } = &recorded.effect {
			if from.starts_with(source) {
				count += 1;
				bytes += subject.as_ref().map_or(0, |subject| subject.size);
			}
		}
	}
	Some((None, count, bytes))
}

/// The files already at the destination that more than one source is named
/// for. Names that differ by case are only known to clash once one has landed.
async fn contested(sources: &[SdPath], destination: &SdPath) -> HashSet<PathBuf> {
	let mut named = HashMap::new();
	let mut found = HashSet::new();
	for source in sources {
		let Some(name) = source.file_name() else {
			continue;
		};
		// The same source listed twice is not two items.
		if named
			.insert(name, source)
			.is_none_or(|first| first == source)
		{
			continue;
		}
		let at = landing(destination, name, sources.len()).await;
		let Some(at) = at.as_local_path() else {
			continue;
		};
		let there = tokio::fs::symlink_metadata(at).await;
		if there.is_ok_and(|there| !there.is_dir()) {
			found.insert(at.to_path_buf());
		}
	}
	found
}

/// Where one source lands. A local destination is normalized before the
/// filesystem sees it, so on Windows `\\?\C:\dst/` names the folder `dst`
/// rather than an entry called `dst/`. The separator as written still says
/// the client means a folder, so the source takes its own name inside it even
/// when the folder does not exist yet; the pull strategy relied on that
/// separator before the path was normalized. Any other destination keeps its
/// spelling and always takes the source's name, because only its own device
/// knows what is there.
pub(super) async fn landing(
	destination: &SdPath,
	name: impl AsRef<Path>,
	sources: usize,
) -> SdPath {
	let name = name.as_ref();
	let Some(written) = destination.as_local_path() else {
		return destination.join(name);
	};
	let into_folder = paths::names_a_folder(written);
	let local = paths::local_destination(destination);
	let Some(path) = local.as_local_path() else {
		return local.join(name);
	};
	let meta = tokio::fs::metadata(path).await.ok();
	if meta.as_ref().is_some_and(|meta| meta.is_file()) {
		// Dropped onto a file: the source lands beside it.
		return match path.parent() {
			Some(parent) => SdPath::local(parent.join(name)),
			None => local,
		};
	}
	if into_folder || sources > 1 || meta.is_some_and(|meta| meta.is_dir()) {
		local.join(name)
	} else {
		// One source and no folder there: the destination is its new name.
		local
	}
}

/// Backward compatibility wrapper for move operations
#[derive(Debug, Serialize, Deserialize, Job)]
pub struct MoveJob {
	pub sources: SdPathBatch,
	pub destination: SdPath,
	pub mode: MoveMode,
	pub overwrite: bool,
	pub preserve_timestamps: bool,
}

impl Job for MoveJob {
	const NAME: &'static str = "move_files";
	const RESUMABLE: bool = true;
	const DESCRIPTION: Option<&'static str> = Some("Move or rename files and directories");
}

impl crate::infra::job::traits::DynJob for MoveJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}
}

#[async_trait::async_trait]
impl JobHandler for MoveJob {
	type Output = MoveOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		// Convert to FileCopyJob with move options
		let mut copy_options = CopyOptions::default();
		copy_options.delete_after_copy = true;
		copy_options.move_mode = Some(self.mode.clone());
		copy_options.overwrite = self.overwrite;
		copy_options.preserve_timestamps = self.preserve_timestamps;

		let mut copy_job = FileCopyJob {
			sources: self.sources.clone(),
			destination: self.destination.clone(),
			options: copy_options,
			completed_indices: Vec::new(),
			skipped_indices: Vec::new(),
			tallies: Vec::new(),
			landed: false,
			started_at: Instant::now(),
			job_metadata: super::metadata::CopyJobMetadata::new(true),
		};

		// Run the copy job
		let copy_output = copy_job.run(ctx).await?;

		// Convert output to move format
		Ok(MoveOutput {
			moved_count: copy_output.copied_count,
			skipped_count: copy_output.skipped_count,
			failed_count: copy_output.failed_count,
			total_bytes: copy_output.total_bytes,
			duration: copy_output.duration,
			failed_moves: copy_output
				.failed_copies
				.into_iter()
				.map(|e| MoveError {
					source: e.source,
					destination: e.destination,
					error: e.error,
				})
				.collect(),
		})
	}
}

impl MoveJob {
	/// Create a new move job
	pub fn new(sources: SdPathBatch, destination: SdPath, mode: MoveMode) -> Self {
		Self {
			sources,
			destination,
			mode,
			overwrite: false,
			preserve_timestamps: true,
		}
	}

	/// Create an empty job (used by derive macro)
	pub fn empty() -> Self {
		Self {
			sources: SdPathBatch::new(Vec::new()),
			destination: SdPath::local(PathBuf::new()),
			mode: MoveMode::Move,
			overwrite: false,
			preserve_timestamps: true,
		}
	}

	/// Create a rename operation
	pub fn rename(source: SdPath, new_name: String) -> Self {
		let destination = match &source {
			SdPath::Physical { device_slug, path } => SdPath::Physical {
				device_slug: device_slug.clone(),
				path: path.with_file_name(&new_name),
			},
			SdPath::Cloud { .. } => panic!("Cloud storage operations are not yet implemented"),
			SdPath::Content { .. } => panic!("Cannot rename a content-addressed path"),
			SdPath::Sidecar { .. } => panic!("Cannot rename a sidecar path"),
		};

		Self::new(
			SdPathBatch::new(vec![source]),
			destination,
			MoveMode::Rename,
		)
	}
}

/// Error information for failed moves
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveError {
	pub source: PathBuf,
	pub destination: PathBuf,
	pub error: String,
}

/// Output from move operations
#[derive(Debug, Serialize, Deserialize)]
pub struct MoveOutput {
	pub moved_count: usize,
	/// Items left alone because something was already at the destination.
	#[serde(default)]
	pub skipped_count: usize,
	pub failed_count: usize,
	pub total_bytes: u64,
	pub duration: Duration,
	pub failed_moves: Vec<MoveError>,
}

impl From<MoveOutput> for JobOutput {
	fn from(output: MoveOutput) -> Self {
		JobOutput::FileMove {
			moved_count: output.moved_count,
			failed_count: output.failed_count,
			total_bytes: output.total_bytes,
		}
	}
}

// Helper function to format bytes in human-readable format
fn format_bytes(bytes: u64) -> String {
	const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
	let mut size = bytes as f64;
	let mut unit_idx = 0;

	while size >= 1024.0 && unit_idx < UNITS.len() - 1 {
		size /= 1024.0;
		unit_idx += 1;
	}

	if unit_idx == 0 {
		format!("{} {}", size as u64, UNITS[unit_idx])
	} else {
		format!("{:.2} {}", size, UNITS[unit_idx])
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ops::files::fixture::Ended;
	use std::thread;

	/// A link to a folder is a folder source to the job as it is to the cycle
	/// guard: onto a folder already there it merges, instead of failing
	/// with "a folder is in the way of the file".
	#[cfg(unix)]
	#[tokio::test]
	async fn a_symlinked_folder_source_merges_into_the_folder_already_there() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = fixture.other.join("real");
		std::fs::create_dir_all(&real).expect("real");
		std::fs::write(real.join("from-link.txt"), b"link").expect("file");
		let link = fixture.source.join("shared");
		std::os::unix::fs::symlink(&real, &link).expect("symlink");

		let there = fixture.destination.join("shared");
		std::fs::create_dir_all(&there).expect("existing folder");
		std::fs::write(there.join("kept.txt"), b"kept").expect("kept");

		let job = FileCopyJob::new(
			SdPathBatch::new(vec![SdPath::local(&link)]),
			SdPath::local(&fixture.destination),
		);
		let handle = fixture
			.library
			.jobs()
			.dispatch(job)
			.await
			.expect("dispatched");
		tokio::time::timeout(std::time::Duration::from_secs(60), handle.wait())
			.await
			.expect("in time")
			.expect("completed");

		assert_eq!(
			std::fs::read(there.join("from-link.txt")).expect("merged in"),
			b"link"
		);
		assert_eq!(
			std::fs::read(there.join("kept.txt")).expect("kept"),
			b"kept"
		);
	}

	/// A move takes the link itself, never the folder it points at. Onto a
	/// folder already there it is refused, as it was before links followed
	/// through, and the link's target keeps every file.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_moved_link_to_a_folder_does_not_merge_its_target() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = fixture.other.join("real");
		std::fs::create_dir_all(&real).expect("real");
		std::fs::write(real.join("from-link.txt"), b"link").expect("file");
		let link = fixture.source.join("shared");
		std::os::unix::fs::symlink(&real, &link).expect("symlink");

		let there = fixture.destination.join("shared");
		std::fs::create_dir_all(&there).expect("existing folder");
		std::fs::write(there.join("kept.txt"), b"kept").expect("kept");

		let job = FileCopyJob::new_move(
			SdPathBatch::new(vec![SdPath::local(&link)]),
			SdPath::local(&fixture.destination),
			MoveMode::Move,
		);
		let handle = fixture
			.library
			.jobs()
			.dispatch(job)
			.await
			.expect("dispatched");
		let _ = tokio::time::timeout(std::time::Duration::from_secs(60), handle.wait())
			.await
			.expect("in time");

		assert_eq!(
			std::fs::read(real.join("from-link.txt")).expect("target file stays"),
			b"link",
			"the link's target was emptied"
		);
		assert!(
			std::fs::symlink_metadata(&link)
				.expect("link stays")
				.is_symlink(),
			"the link was not left in place"
		);
		assert!(
			!there.join("from-link.txt").exists(),
			"the target's contents were merged"
		);
		assert_eq!(
			std::fs::read(there.join("kept.txt")).expect("kept"),
			b"kept"
		);
	}

	/// Runs the job, and checks that it ended the way `expected` says.
	async fn run_job(
		fixture: &crate::ops::files::fixture::Fixture,
		job: FileCopyJob,
		expected: crate::ops::files::fixture::Ended,
	) -> JobOutput {
		let handle = fixture
			.library
			.jobs()
			.dispatch(job)
			.await
			.expect("dispatched");
		let id = handle.id();
		let waited = tokio::time::timeout(std::time::Duration::from_secs(60), handle.wait())
			.await
			.expect("in time");
		fixture.copy_output(id, waited, expected).await
	}

	/// A file left alone because one is already at the destination is not
	/// reported as copied or moved.
	#[tokio::test]
	async fn a_skipped_file_is_not_counted_as_copied_or_moved() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let from = fixture.source.join("a.txt");
		std::fs::write(&from, b"new").expect("source");
		let there = fixture.destination.join("a.txt");
		std::fs::write(&there, b"old").expect("existing");

		let copy = FileCopyJob::new(
			SdPathBatch::new(vec![SdPath::local(&from)]),
			SdPath::local(&fixture.destination),
		);
		let output = run_job(&fixture, copy, Ended::Completed).await;
		assert!(
			matches!(
				output,
				JobOutput::FileCopy {
					copied_count: 0,
					..
				}
			),
			"a skip was counted: {output:?}"
		);

		let moving = FileCopyJob::new_move(
			SdPathBatch::new(vec![SdPath::local(&from)]),
			SdPath::local(&fixture.destination),
			MoveMode::Move,
		);
		let output = run_job(&fixture, moving, Ended::Completed).await;
		assert!(
			matches!(output, JobOutput::FileMove { moved_count: 0, .. }),
			"a skip was counted: {output:?}"
		);
		assert_eq!(std::fs::read(&there).expect("kept"), b"old");
		assert_eq!(std::fs::read(&from).expect("source stays"), b"new");
	}

	/// A move that copies and deletes, as one across volumes does, takes a
	/// link as a link, the way a rename on one volume does: the link lands
	/// at the destination and its target is untouched. Streaming forces the
	/// copy-and-delete path on a single test volume.
	#[cfg(unix)]
	#[tokio::test]
	async fn a_streamed_move_of_a_link_to_a_folder_moves_the_link() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = fixture.other.join("real");
		std::fs::create_dir_all(&real).expect("real");
		std::fs::write(real.join("from-link.txt"), b"link").expect("file");
		let link = fixture.source.join("shared");
		std::os::unix::fs::symlink(&real, &link).expect("symlink");

		let mut job = FileCopyJob::new_move(
			SdPathBatch::new(vec![SdPath::local(&link)]),
			SdPath::local(&fixture.destination),
			MoveMode::Move,
		);
		job.options.copy_method = CopyMethod::Streaming;
		run_job(&fixture, job, Ended::Completed).await;

		let landed = fixture.destination.join("shared");
		assert!(
			std::fs::symlink_metadata(&landed)
				.expect("something landed")
				.is_symlink(),
			"the link's target was copied instead of the link"
		);
		assert_eq!(std::fs::read_link(&landed).expect("link"), real);
		assert!(
			std::fs::symlink_metadata(&link).is_err(),
			"the source link stays"
		);
		assert_eq!(
			std::fs::read(real.join("from-link.txt")).expect("target untouched"),
			b"link"
		);
	}

	// The reparse tags `FindFirstFileW` reports, named here rather than taken
	// from the code under test.
	#[cfg(windows)]
	const TAG_JUNCTION: u32 = 0xA000_0003;
	#[cfg(windows)]
	const TAG_SYMLINK: u32 = 0xA000_000C;

	/// What kind of link is at a path. `FindFirstFileW` reports the reparse
	/// tag without opening the link or anything it points at.
	#[cfg(windows)]
	fn reparse_tag(path: &Path) -> u32 {
		use std::os::windows::ffi::OsStrExt;
		use windows_sys::Win32::{
			Foundation::INVALID_HANDLE_VALUE,
			Storage::FileSystem::{
				FindClose, FindFirstFileW, FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
			},
		};

		let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
		let mut found: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
		let handle = unsafe { FindFirstFileW(wide.as_ptr(), &mut found) };
		assert_ne!(
			handle,
			INVALID_HANDLE_VALUE,
			"nothing at {}: {}",
			path.display(),
			std::io::Error::last_os_error()
		);
		unsafe { FindClose(handle) };
		assert!(
			found.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
			"{} is not a link",
			path.display()
		);
		found.dwReserved0
	}

	/// A junction made by `mklink /J`, which needs no privilege, so a
	/// junction test never has a reason to skip.
	#[cfg(windows)]
	fn junction(target: &Path, at: &Path) {
		use std::os::windows::process::CommandExt;

		let plain = |path: &Path| {
			let path = path.to_string_lossy();
			path.strip_prefix(r"\\?\").unwrap_or(&path).to_string()
		};
		let output = std::process::Command::new("cmd")
			.arg("/C")
			.raw_arg(format!("mklink /J \"{}\" \"{}\"", plain(at), plain(target)))
			.output()
			.expect("cmd runs");
		assert!(
			output.status.success(),
			"mklink /J failed: {}{}",
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		);
		assert_eq!(reparse_tag(at), TAG_JUNCTION, "mklink /J made no junction");
	}

	/// A directory symlink, or `false` with the reason written to the log
	/// when this runner lacks the symlink privilege. The reason goes
	/// straight to stderr: the harness swallows `eprintln!` from a test that
	/// passes, and a skip must not pass silently.
	#[cfg(windows)]
	fn directory_symlink_or_skip(target: &Path, at: &Path, test: &str) -> bool {
		use std::io::Write;

		match std::os::windows::fs::symlink_dir(target, at) {
			Ok(()) => true,
			// ERROR_PRIVILEGE_NOT_HELD
			Err(error) if error.raw_os_error() == Some(1314) => {
				let _ = writeln!(
					std::io::stderr(),
					"SKIPPED {test}: this runner lacks the privilege to create symbolic links ({error})"
				);
				false
			}
			Err(error) => panic!("symlink_dir: {error}"),
		}
	}

	/// The source link, opened as itself and without delete sharing, so
	/// nothing can remove it while the handle is held.
	#[cfg(windows)]
	fn hold_link(link: &Path) -> std::fs::File {
		use std::os::windows::fs::OpenOptionsExt;
		use windows_sys::Win32::Storage::FileSystem::{
			FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
			FILE_SHARE_WRITE,
		};

		std::fs::OpenOptions::new()
			.read(true)
			.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
			.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
			.open(link)
			.expect("link held")
	}

	/// A folder with one file in it, for a link to point at.
	#[cfg(windows)]
	fn link_target(fixture: &crate::ops::files::fixture::Fixture) -> PathBuf {
		let real = fixture.other.join("real");
		std::fs::create_dir_all(&real).expect("real");
		std::fs::write(real.join("from-link.txt"), b"link").expect("file");
		real
	}

	/// The link's target still holds exactly what it held.
	#[cfg(windows)]
	fn assert_target_untouched(real: &Path) {
		let names: Vec<_> = std::fs::read_dir(real)
			.expect("target stays")
			.map(|entry| entry.expect("entry").file_name())
			.collect();
		assert_eq!(names, ["from-link.txt"], "the target's contents changed");
		assert_eq!(
			std::fs::read(real.join("from-link.txt")).expect("target file stays"),
			b"link"
		);
	}

	/// Moves `link` with the copy-and-delete path a move across volumes
	/// takes: streaming forces it on a single test volume.
	#[cfg(windows)]
	async fn streamed_move(
		fixture: &crate::ops::files::fixture::Fixture,
		link: &Path,
		expected: Ended,
	) -> JobOutput {
		let mut job = FileCopyJob::new_move(
			SdPathBatch::new(vec![SdPath::local(link)]),
			SdPath::local(&fixture.destination),
			MoveMode::Move,
		);
		job.options.copy_method = CopyMethod::Streaming;
		run_job(fixture, job, expected).await
	}

	/// A junction moved across volumes lands as a junction, not as a
	/// directory symlink, which would need a privilege a junction does not.
	#[cfg(windows)]
	#[tokio::test]
	async fn a_streamed_move_of_a_junction_keeps_it_a_junction() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = link_target(&fixture);
		let link = fixture.source.join("shared");
		junction(&real, &link);
		let target = std::fs::read_link(&link).expect("junction target");

		streamed_move(&fixture, &link, Ended::Completed).await;

		let landed = fixture.destination.join("shared");
		assert_eq!(
			reparse_tag(&landed),
			TAG_JUNCTION,
			"the junction landed as another kind of link"
		);
		assert_eq!(std::fs::read_link(&landed).expect("link"), target);
		assert!(
			std::fs::symlink_metadata(&link).is_err(),
			"the source junction stays"
		);
		assert_target_untouched(&real);
	}

	/// A directory symlink moved across volumes lands as a directory symlink.
	#[cfg(windows)]
	#[tokio::test]
	async fn a_streamed_move_of_a_directory_symlink_keeps_it_a_directory_symlink() {
		use crate::ops::files::fixture::Fixture;
		use std::os::windows::fs::FileTypeExt;

		let fixture = Fixture::new().await;
		let real = link_target(&fixture);
		let link = fixture.source.join("shared");
		if !directory_symlink_or_skip(
			&real,
			&link,
			"a_streamed_move_of_a_directory_symlink_keeps_it_a_directory_symlink",
		) {
			return;
		}
		let target = std::fs::read_link(&link).expect("symlink target");

		streamed_move(&fixture, &link, Ended::Completed).await;

		let landed = fixture.destination.join("shared");
		assert_eq!(
			reparse_tag(&landed),
			TAG_SYMLINK,
			"the directory symlink landed as another kind of link"
		);
		assert!(
			std::fs::symlink_metadata(&landed)
				.expect("landed")
				.file_type()
				.is_symlink_dir(),
			"the symlink landed as a file symlink"
		);
		assert_eq!(std::fs::read_link(&landed).expect("link"), target);
		assert!(
			std::fs::symlink_metadata(&link).is_err(),
			"the source symlink stays"
		);
		assert_target_untouched(&real);
	}

	/// When the source junction cannot be removed, the junction made at the
	/// destination is removed again: one link, never two, and the target
	/// keeps every file.
	#[cfg(windows)]
	#[tokio::test]
	async fn a_junction_whose_source_cannot_be_removed_leaves_one_link() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = link_target(&fixture);
		let link = fixture.source.join("shared");
		junction(&real, &link);
		let landed = fixture.destination.join("shared");

		let held = hold_link(&link);
		let output = streamed_move(&fixture, &link, Ended::Failed).await;
		drop(held);

		assert!(
			matches!(
				output,
				JobOutput::FileMove {
					moved_count: 0,
					failed_count: 1,
					..
				}
			),
			"the source was removed while held: {output:?}"
		);
		assert!(
			std::fs::symlink_metadata(&landed).is_err(),
			"the new link was left beside the source"
		);
		assert_eq!(reparse_tag(&link), TAG_JUNCTION, "the source changed");
		assert_target_untouched(&real);
	}

	/// The same for a directory symlink.
	#[cfg(windows)]
	#[tokio::test]
	async fn a_directory_symlink_whose_source_cannot_be_removed_leaves_one_link() {
		use crate::ops::files::fixture::Fixture;

		let fixture = Fixture::new().await;
		let real = link_target(&fixture);
		let link = fixture.source.join("shared");
		if !directory_symlink_or_skip(
			&real,
			&link,
			"a_directory_symlink_whose_source_cannot_be_removed_leaves_one_link",
		) {
			return;
		}
		let landed = fixture.destination.join("shared");

		let held = hold_link(&link);
		let output = streamed_move(&fixture, &link, Ended::Failed).await;
		drop(held);

		assert!(
			matches!(
				output,
				JobOutput::FileMove {
					moved_count: 0,
					failed_count: 1,
					..
				}
			),
			"the source was removed while held: {output:?}"
		);
		assert!(
			std::fs::symlink_metadata(&landed).is_err(),
			"the new link was left beside the source"
		);
		assert_eq!(reparse_tag(&link), TAG_SYMLINK, "the source changed");
		assert_target_untouched(&real);
	}

	/// Job state is saved with `rmp_serde::to_vec`, which encodes fields by
	/// position. A copy saved before `skipped_indices` existed must still
	/// decode, so the field has to stay after every field that was there.
	#[test]
	fn a_job_saved_before_skipped_indices_existed_still_decodes() {
		/// `FileCopyJob` as it was saved before `skipped_indices`.
		#[derive(Serialize)]
		struct SavedFileCopyJob {
			sources: SdPathBatch,
			destination: SdPath,
			options: CopyOptions,
			completed_indices: Vec<usize>,
			job_metadata: super::super::metadata::CopyJobMetadata,
		}

		let saved = SavedFileCopyJob {
			sources: SdPathBatch::new(vec![
				SdPath::local("/from/a.txt"),
				SdPath::local("/from/b.txt"),
			]),
			destination: SdPath::local("/to"),
			options: CopyOptions::default(),
			completed_indices: vec![0],
			job_metadata: super::super::metadata::CopyJobMetadata {
				total_bytes: 42,
				total_file_count: 2,
				..Default::default()
			},
		};
		let bytes = rmp_serde::to_vec(&saved).expect("encoded");

		let job: FileCopyJob = rmp_serde::from_slice(&bytes).expect("old state decodes");
		assert_eq!(job.sources.paths.len(), 2);
		assert_eq!(job.completed_indices, vec![0]);
		assert!(job.skipped_indices.is_empty());
		assert_eq!(job.job_metadata.total_bytes, 42);
		assert_eq!(job.job_metadata.total_file_count, 2);
	}

	/// The same for a job saved before `tallies` existed: it is a field
	/// shorter, and what follows it in the encoding must not shift.
	#[test]
	fn a_job_saved_before_tallies_existed_still_decodes() {
		/// `FileCopyJob` as it was saved before `tallies`.
		#[derive(Serialize)]
		struct SavedFileCopyJob {
			sources: SdPathBatch,
			destination: SdPath,
			options: CopyOptions,
			completed_indices: Vec<usize>,
			job_metadata: super::super::metadata::CopyJobMetadata,
			skipped_indices: Vec<usize>,
		}

		let at = |path: &str| SdPath::physical("local".to_string(), path);
		let saved = SavedFileCopyJob {
			sources: SdPathBatch::new(vec![at("/from/a.txt"), at("/from/b.txt")]),
			destination: at("/to"),
			options: CopyOptions::default(),
			completed_indices: vec![0, 1],
			job_metadata: super::super::metadata::CopyJobMetadata::new(true),
			skipped_indices: vec![1],
		};
		let bytes = rmp_serde::to_vec(&saved).expect("encoded");
		// An array of six: the fields have no names to match by.
		assert_eq!(bytes[0], 0x96);

		let mut job: FileCopyJob = rmp_serde::from_slice(&bytes).expect("old state decodes");
		assert_eq!(job.completed_indices, [0, 1]);
		assert_eq!(job.skipped_indices, [1]);
		assert!(job.job_metadata.is_move_operation);
		assert!(job.tallies.is_empty());

		job.tallies.push(SourceTally {
			index: 1,
			skipped: 4,
			made_folder: true,
			..Default::default()
		});
		let bytes = rmp_serde::to_vec(&job).expect("encoded");
		let again: FileCopyJob = rmp_serde::from_slice(&bytes).expect("new state decodes");
		assert_eq!(again.tallies, job.tallies);
	}

	fn spelled(path: &SdPath) -> String {
		path.as_local_path()
			.or_else(|| path.path().map(PathBuf::as_path))
			.map(|path| path.to_string_lossy().into_owned())
			.unwrap_or_default()
	}

	/// A destination written with a trailing separator is a folder, so one
	/// source lands inside it under its own name even before the folder
	/// exists. Without the separator it is the source's new name.
	#[tokio::test]
	async fn a_trailing_separator_means_a_folder_for_a_local_destination() {
		let dir = tempfile::tempdir().expect("tempdir");
		let root = dir.path().canonicalize().expect("root");
		let new = root.join("new");
		let written = SdPath::local(format!("{}/", new.display()));
		let landed = landing(&written, "a.txt", 1).await;
		assert_eq!(landed.as_local_path(), Some(new.join("a.txt").as_path()));

		let renamed = landing(&SdPath::local(&new), "a.txt", 1).await;
		assert_eq!(renamed.as_local_path(), Some(new.as_path()));

		// An existing file: the source lands beside it.
		let file = root.join("file.txt");
		std::fs::write(&file, b"x").expect("file");
		let beside = landing(&SdPath::local(&file), "a.txt", 1).await;
		assert_eq!(beside.as_local_path(), Some(root.join("a.txt").as_path()));
	}

	/// A destination on another device keeps its spelling, trailing `/`
	/// included, and always takes the source's name, as before.
	#[tokio::test]
	async fn a_remote_destination_with_a_trailing_slash_is_a_folder() {
		let remote = SdPath::physical("another-device".into(), "/remote/dst/");
		let landed = landing(&remote, "a.txt", 1).await;
		assert_eq!(landed.device_slug(), Some("another-device"));
		assert_eq!(spelled(&landed), "/remote/dst/a.txt");
		let landed = landing(&remote, "a.txt", 3).await;
		assert_eq!(spelled(&landed), "/remote/dst/a.txt");
	}

	/// On Windows `canonicalize` returns the verbatim form, where `/` is not
	/// a separator. Both suffixes must land in the folder `dst`, not in an
	/// entry called `dst/`.
	#[cfg(windows)]
	#[tokio::test]
	async fn a_verbatim_destination_with_a_suffix_lands_in_the_folder() {
		let dir = tempfile::tempdir().expect("tempdir");
		let root = dir.path().canonicalize().expect("root");
		assert!(
			root.to_string_lossy().starts_with(r"\\?\"),
			"{}",
			root.display()
		);
		let dst = root.join("dst");
		std::fs::create_dir_all(&dst).expect("dst");
		let expected = format!(r"{}\a.txt", dst.display());
		for suffix in ["/", r"\"] {
			let written = SdPath::local(format!("{}{suffix}", dst.display()));
			for sources in [1, 2] {
				let landed = landing(&written, "a.txt", sources).await;
				assert_eq!(spelled(&landed), expected, "suffix {suffix:?}");
			}
			// Before the folder exists the suffix still names it.
			let missing = SdPath::local(format!(r"{}\new{suffix}", root.display()));
			let landed = landing(&missing, "a.txt", 1).await;
			assert_eq!(
				spelled(&landed),
				format!(r"{}\new\a.txt", root.display()),
				"suffix {suffix:?}"
			);
		}
	}

	#[test]
	fn test_speed_tracker_creation() {
		let tracker = SpeedTracker::new();
		assert_eq!(tracker.current_rate(), 0.0);
		assert_eq!(tracker.avg_rate(), 0.0);
	}

	#[test]
	fn test_speed_tracker_update() {
		let mut tracker = SpeedTracker::new();

		// Wait to ensure we exceed the 50ms throttle
		thread::sleep(Duration::from_millis(60));

		// Simulate 1MB transferred
		let rate = tracker.update(1024 * 1024);

		// Rate should be positive (bytes transferred over time)
		assert!(rate > 0.0, "Rate should be positive after transfer");
		assert!(tracker.current_rate() > 0.0);
		assert!(tracker.avg_rate() > 0.0);
	}

	#[test]
	fn test_speed_tracker_throttling() {
		let mut tracker = SpeedTracker::new();

		// First call should return 0 (no time elapsed)
		let rate1 = tracker.update(1000);
		assert_eq!(rate1, 0.0, "First immediate call should be throttled");

		// Call again immediately - should still be throttled
		let rate2 = tracker.update(2000);
		assert_eq!(rate2, 0.0, "Immediate second call should be throttled");
	}

	#[test]
	fn test_speed_tracker_eta() {
		let mut tracker = SpeedTracker::new();

		// Wait and update to establish a rate
		thread::sleep(Duration::from_millis(60));
		tracker.update(1024 * 1024); // 1MB

		// Calculate ETA for remaining bytes
		let eta = tracker.calculate_eta(1024 * 1024 * 10); // 10MB remaining

		// Should have an ETA now
		assert!(
			eta.is_some(),
			"ETA should be calculable after rate established"
		);
	}

	#[test]
	fn test_speed_tracker_eta_zero_rate() {
		let tracker = SpeedTracker::new();

		// No updates, rate is 0
		let eta = tracker.calculate_eta(1024 * 1024);

		// Should return None when rate is too low
		assert!(eta.is_none(), "ETA should be None when rate is 0");
	}

	#[test]
	fn test_speed_tracker_elapsed() {
		let tracker = SpeedTracker::new();

		thread::sleep(Duration::from_millis(50));

		let elapsed = tracker.elapsed();
		assert!(
			elapsed >= Duration::from_millis(50),
			"Elapsed time should be at least 50ms"
		);
	}

	#[test]
	fn test_speed_tracker_exponential_smoothing() {
		let mut tracker = SpeedTracker::new();

		// Simulate varying speeds
		thread::sleep(Duration::from_millis(60));
		tracker.update(1024 * 100); // 100KB

		thread::sleep(Duration::from_millis(60));
		let rate1 = tracker.update(1024 * 200); // 200KB total

		thread::sleep(Duration::from_millis(60));
		let rate2 = tracker.update(1024 * 400); // 400KB total

		// Average rate should be smoothed (not jumping wildly)
		let avg = tracker.avg_rate();
		assert!(avg > 0.0, "Average rate should be positive");

		// The smoothed average should be between the current rates
		// (exponential smoothing prevents extreme jumps)
	}

	#[test]
	fn test_copy_progress_to_generic() {
		let progress = CopyProgress {
			phase: CopyPhase::Copying,
			current_file: "test.txt".to_string(),
			current_source_path: None,
			files_copied: 5,
			total_files: 10,
			bytes_copied: 1024 * 1024 * 50, // 50MB
			total_bytes: 1024 * 1024 * 100, // 100MB
			current_operation: "Copying files".to_string(),
			estimated_remaining: Some(Duration::from_secs(30)),
			preparation_complete: true,
			error_count: 0,
			transfer_rate: 10.0 * 1024.0 * 1024.0, // 10 MB/s
			elapsed: Some(Duration::from_secs(5)),
			strategy_metadata: None,
		};

		let generic = progress.to_generic_progress();

		assert_eq!(generic.percentage, 0.5); // 50%
		assert_eq!(generic.phase, "Copying");
		assert_eq!(generic.completion.completed, 5);
		assert_eq!(generic.completion.total, 10);
		assert_eq!(generic.completion.bytes_completed, Some(1024 * 1024 * 50));
		assert_eq!(generic.performance.rate, 10.0 * 1024.0 * 1024.0);
		assert_eq!(
			generic.performance.estimated_remaining,
			Some(Duration::from_secs(30))
		);
	}

	#[test]
	fn test_copy_progress_with_strategy_metadata() {
		use crate::ops::files::copy::input::CopyMethod;
		use crate::ops::files::copy::routing::CopyStrategyMetadata;

		let metadata = CopyStrategyMetadata {
			strategy_name: "FastCopy".to_string(),
			strategy_description: "Fast copy (APFS clone)".to_string(),
			is_cross_device: false,
			is_cross_volume: false,
			is_fast_operation: true,
			copy_method: CopyMethod::Auto,
		};

		let progress = CopyProgress {
			phase: CopyPhase::Copying,
			current_file: "test.txt".to_string(),
			current_source_path: None,
			files_copied: 1,
			total_files: 5,
			bytes_copied: 1024,
			total_bytes: 5120,
			current_operation: "Fast copy (APFS clone)".to_string(),
			estimated_remaining: Some(Duration::from_secs(10)),
			preparation_complete: true,
			error_count: 0,
			transfer_rate: 512.0,
			elapsed: Some(Duration::from_secs(2)),
			strategy_metadata: Some(metadata.clone()),
		};

		assert!(progress.strategy_metadata.is_some());
		let meta = progress.strategy_metadata.unwrap();
		assert_eq!(meta.strategy_name, "FastCopy");
		assert!(meta.is_fast_operation);
		assert!(!meta.is_cross_device);
	}
}
