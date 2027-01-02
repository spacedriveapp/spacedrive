//! Indexer job implementation.
//!
//! This module contains the main `IndexerJob` struct that orchestrates the multi-phase
//! walk: discovery, then processing into the volume index's arena and, when the walk
//! runs under a source, into that source's store.
//!

use crate::{
	domain::addressing::SdPath,
	infra::db::entities,
	infra::job::{prelude::*, traits::DynJob},
};

use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Statement};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
	collections::HashSet,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};
use tokio::sync::RwLock;
use tracing::info;
use uuid::Uuid;

use super::{
	metrics::{IndexerMetrics, PhaseTimer},
	phases,
	state::{IndexError, IndexPhase, IndexerProgress, IndexerState, IndexerStats, Phase},
	store::is_disk_full,
	summary::Retention,
	Arena, ArenaWriter, Notify, Rollup, Seen,
};

/// Whether to index just one directory level or recurse through subdirectories.
///
/// Current scope is used for UI navigation where users expand folders on-demand,
/// while Recursive scope is used for a full source walk. Current scope with
/// persistent storage enables progressive indexing where the UI drives which
/// directories get indexed based on user interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
pub enum IndexScope {
	/// Index only the current directory (single level)
	Current,
	/// Index recursively through all subdirectories
	Recursive,
}

impl Default for IndexScope {
	fn default() -> Self {
		IndexScope::Recursive
	}
}

impl From<&str> for IndexScope {
	fn from(s: &str) -> Self {
		match s.to_lowercase().as_str() {
			"current" => IndexScope::Current,
			"recursive" => IndexScope::Recursive,
			_ => IndexScope::Recursive,
		}
	}
}

impl std::fmt::Display for IndexScope {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			IndexScope::Current => write!(f, "current"),
			IndexScope::Recursive => write!(f, "recursive"),
		}
	}
}

/// Configuration for an indexer job.
///
/// Every walk fills the volume index for the drive it is on. What varies is
/// how much of the drive it reaches, what it keeps of what it sees, and
/// whether anyone is watching it happen.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct IndexerJobConfig {
	pub path: SdPath,
	pub scope: IndexScope,
	pub max_depth: Option<u32>,
	#[serde(default)]
	pub rule_toggles: super::rules::RuleToggles,
	/// Whether to run this job in the background (not persisted to database, no UI updates)
	#[serde(default)]
	pub run_in_background: bool,
	/// Whether this is indexing a full volume (for progress tracking)
	#[serde(default)]
	pub is_volume_indexing: bool,
	/// What the walk keeps of what it visits. Everything by default; the
	/// background map of a drive keeps structure and counts the rest.
	#[serde(default)]
	pub retention: super::summary::Retention,
	/// Someone asked for this walk by hand, so it reports its start and
	/// completion on the event bus. Walks the system dispatches for itself —
	/// browses, the launch map of each drive — run without announcements; the
	/// job row and its logs are kept either way.
	#[serde(default)]
	pub announce: bool,
}

impl IndexerJobConfig {
	pub fn new(path: SdPath, scope: IndexScope, is_volume: bool) -> Self {
		Self {
			path,
			scope,
			max_depth: if scope == IndexScope::Current {
				Some(1)
			} else {
				None
			},
			rule_toggles: Default::default(),
			run_in_background: false,
			is_volume_indexing: is_volume,
			retention: Retention::everything(),
			announce: false,
		}
	}

	/// Whether this walk enumerates the whole source with nothing filtered out.
	///
	/// Only such a walk may open a sweep on the durable store. A sweep reads
	/// absence as deletion, which is sound only when the walk would have seen
	/// the file had it been there — so it rules out a browse, which stops at
	/// one directory, and every walk that applies rules, which hide files on
	/// purpose. In practice this is archiving a removable drive, where the
	/// origin goes in a drawer, and listing a bucket, which sends no events:
	/// in both, absence is the only signal there will ever be.
	pub fn enumerates_whole_source(&self) -> bool {
		(self.is_volume_indexing || self.path.is_cloud())
			&& self.scope == IndexScope::Recursive
			&& self.max_depth.is_none()
			&& self.rule_toggles == super::rules::RuleToggles::none()
	}

	/// Check if this is a current scope (single level) job
	pub fn is_current_scope(&self) -> bool {
		self.scope == IndexScope::Current
	}
}

/// Walks a path and fills the volume index for the drive it is on.
///
/// The job is a state machine over Discovery and Processing: discovery reads
/// the filesystem in batches, processing applies each batch to the arena
/// through `ArenaWriter`. State is serialized between phases, so a job that is
/// interrupted resumes where it stopped rather than re-reading the tree.
#[derive(Debug, Serialize, Deserialize, Job)]
pub struct IndexerJob {
	pub config: IndexerJobConfig,
	state: Option<IndexerState>,
	#[serde(skip)]
	arena: Option<Arc<RwLock<Arena>>>,
	/// The claim the walk settles when it ends.
	#[serde(skip)]
	walk: Option<Arc<super::volume_index::Walk>>,
	/// Whether the walk clears what an earlier one left before it starts.
	#[serde(skip)]
	clears_first: bool,
	/// Whether a one-level walk also reads again the folders beneath that
	/// the map holds rows for.
	#[serde(skip)]
	refreshes_held: bool,
	#[serde(skip)]
	source_store: Option<Arc<crate::ops::indexing::SourceStore>>,
	#[serde(skip)]
	timer: Option<PhaseTimer>,
	#[serde(skip)]
	db_operations: (u64, u64),
	#[serde(skip)]
	batch_info: (u64, usize),
}

impl Job for IndexerJob {
	const NAME: &'static str = "indexer";
	// A walk is a sweep, and a sweep's observation set lives in memory: what
	// this run has seen so far dies with the process. A resumed walk that
	// finished its sweep would delete everything the interrupted half
	// observed, which is exactly what happened the one time it ran. A fresh
	// walk is cheap and correct; there is nothing here worth resuming.
	const RESUMABLE: bool = false;
	const DESCRIPTION: Option<&'static str> = Some("Index files in a location");
}

impl DynJob for IndexerJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}

	/// One walk per root at a time. A second track of the same root while a
	/// walk is running would race the sweep it is part of. The claim is part
	/// of the key, so a dispatch only joins the walk that will settle it, not
	/// one that has settled already or that writes into another partition.
	fn dedup_key(&self) -> Option<String> {
		let path = self.config.path.display();
		Some(match &self.walk {
			Some(walk) => format!("{path}#{}", walk.id()),
			None => path,
		})
	}

	fn should_persist(&self) -> bool {
		!self.config.run_in_background
	}

	fn should_emit_events(&self) -> bool {
		self.config.announce
	}
}

impl JobProgress for IndexerProgress {}

impl IndexerJob {
	async fn run_job_phases(&mut self, ctx: &JobContext<'_>) -> JobResult<IndexerOutput> {
		if self.state.is_none() {
			ctx.log(format!(
				"Starting new indexer job (scope: {})",
				self.config.scope
			));
			ctx.log_debug("Job starting with no saved state - creating new state");
			self.state = Some(IndexerState::new(&self.config.path));
		} else {
			ctx.log("Resuming indexer from saved state");
			ctx.log_debug(format!(
				"Job resuming with saved state - phase: {:?}, entry_batches: {}, seen_paths: {}",
				self.state.as_ref().unwrap().phase,
				self.state.as_ref().unwrap().entry_batches.len(),
				self.state.as_ref().unwrap().seen_paths.len()
			));
		}

		let state = self.state.as_mut().unwrap();

		// A bucket walks under its full URL, which is how its source store and
		// the volume index key its objects.
		let Some(root_path_buf) = self.config.path.index_key() else {
			return Err(JobError::execution(
				"Index root path is not local".to_string(),
			));
		};
		let root_path = root_path_buf.as_path();

		// Resolve volume backend for I/O operations and get capacity for progress
		let mut volume_total_capacity: Option<u64> = None;
		let volume_backend: Option<Arc<dyn crate::volume::VolumeBackend>> =
			if let Some(vm) = ctx.volume_manager() {
				match vm
					.resolve_volume_for_sdpath(&self.config.path, ctx.library())
					.await
				{
					Ok(Some(mut volume)) => {
						ctx.log(format!(
							"Using volume backend: {} for path: {}",
							volume.name, self.config.path
						));

						// Store volume capacity for progress calculations if indexing full volume
						if self.config.is_volume_indexing {
							volume_total_capacity = Some(volume.total_capacity);
							ctx.log(format!(
								"Volume indexing: total capacity {} GB",
								volume.total_capacity / (1024 * 1024 * 1024)
							));
						}

						Some(vm.backend_for_volume(&mut volume))
					}
					Ok(None) => {
						if self.config.path.is_cloud() {
							ctx.log(format!(
								"Cloud volume not found for path: {}",
								self.config.path
							));
							return Err(JobError::execution(format!(
							"Cloud volume not found for path: {}. The cloud volume may not be registered yet.",
							self.config.path
						)));
						}

						ctx.log(format!(
							"No volume found for path: {}, will use LocalBackend fallback",
							self.config.path
						));
						None
					}
					Err(e) => {
						ctx.log(format!("Failed to resolve volume: {}", e));
						return Err(JobError::execution(format!(
							"Failed to resolve volume: {}",
							e
						)));
					}
				}
			} else {
				ctx.log("No volume manager available, will use LocalBackend fallback");
				None
			};

		// Store volume capacity in state for progress calculations
		state.volume_total_capacity = volume_total_capacity;

		if state.dirs_to_walk.is_empty() {
			state.dirs_to_walk.push_back(root_path.to_path_buf());
		}

		loop {
			ctx.check_interrupt().await?;

			let current_phase = state.phase.clone();
			match current_phase {
				Phase::Discovery => {
					let cloud_url_base =
						if let Some((service, identifier, _)) = self.config.path.as_cloud() {
							Some(format!("{}://{}/", service.scheme(), identifier))
						} else {
							None
						};

					if self.config.is_current_scope() {
						Self::run_current_scope_discovery_static(
							state,
							&ctx,
							root_path,
							self.arena.as_ref(),
						)
						.await?;
					} else {
						phases::run_discovery_phase(
							state,
							&ctx,
							root_path,
							self.config.rule_toggles.clone(),
							self.config.retention.clone(),
							volume_backend.as_ref(),
							cloud_url_base,
						)
						.await?;
					}

					self.batch_info.0 = state.entry_batches.len() as u64;
					self.batch_info.1 = state.entry_batches.iter().map(|b| b.len()).sum();

					if let Some(timer) = &mut self.timer {
						timer.start_processing();
					}
				}

				Phase::Processing => {
					let arena = self.arena.clone().ok_or_else(|| {
						JobError::execution("Volume index not initialized".to_string())
					})?;

					// A walk over the whole source marks the store before its
					// first write and clears the mark once the last one has
					// landed, so a walk that stops anywhere between leaves a
					// store the coverage heal knows to walk again.
					let walks_whole_source = self.config.scope == IndexScope::Recursive
						&& self.config.max_depth.is_none()
						&& self
							.source_store
							.as_ref()
							.is_some_and(|store| store.root() == root_path);

					// Discovery has finished by now, so the walk's full reach,
					// and everything it failed to read, is known.
					if let Some(store) = &self.source_store {
						if walks_whole_source {
							store.begin_walk().await.map_err(store_failure)?;
						}
						if self.config.enumerates_whole_source() && !state.sweep_open {
							store.begin_sweep().await;
							state.sweep_open = true;
						}
					}

					Self::run_arena_processing_static(
						state,
						&ctx,
						arena.clone(),
						self.source_store.clone(),
						root_path,
						volume_backend.as_ref(),
						self.config.is_volume_indexing,
						self.refreshes_held,
					)
					.await?;

					// Only reached when every batch landed. An interrupt
					// returns above, leaving the sweep open for the resume
					// rather than closing it over half a walk.
					if let Some(store) = &self.source_store {
						if state.sweep_open {
							store.finish_sweep(&state.unreachable_paths()).await;
							state.sweep_open = false;
						}
						// The walk is only done once what it wrote has
						// landed. A batch that did not is this walk's
						// failure, not a later reader's surprise.
						store.flush().await.map_err(store_failure)?;
						if walks_whole_source {
							store.finish_walk().await.map_err(store_failure)?;
						}
					}

					state.phase = Phase::Complete;
				}

				Phase::Complete => break,
			}
		}

		let final_progress = IndexerProgress {
			phase: IndexPhase::Finalizing {
				processed: 0,
				total: 0,
			},
			current_path: "Completed".to_string(),
			total_found: state.stats,
			processing_rate: 0.0,
			estimated_remaining: None,
			scope: None,
			action_context: None,
			volume_total_capacity,
		};
		ctx.progress(Progress::generic(final_progress.to_generic_progress()));

		let metrics = if let Some(timer) = &self.timer {
			IndexerMetrics::calculate(&state.stats, timer, self.db_operations, self.batch_info)
		} else {
			IndexerMetrics::default()
		};

		ctx.log(&metrics.format_summary());

		Ok(IndexerOutput {
			stats: state.stats,
			duration: state.started_at.elapsed(),
			errors: state.errors.clone(),
			metrics: Some(metrics),
		})
	}
}

// JobHandler trait implementation
#[async_trait::async_trait]
impl JobHandler for IndexerJob {
	type Output = IndexerOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		#[cfg(test)]
		if let Some(root) = self.config.path.index_key() {
			held::count(&root);
		}
		if self.timer.is_none() {
			self.timer = Some(PhaseTimer::new());
		}

		// Dispatch sites check this too; a job resumed from a previous
		// session arrives here without one.
		if let Some(local_path) = self.config.path.as_local_path() {
			let cache = ctx.library().core_context().volume_index();
			if let Some(reason) = cache.dispatch_refusal(local_path) {
				// Dropping the claim releases the folder.
				self.walk = None;
				return Err(JobError::execution(reason));
			}
		}

		if let Some(walk) = &self.walk {
			walk.begin(std::mem::take(&mut self.clears_first)).await;
		}

		if self.arena.is_none() {
			// Try to load from snapshot first
			let cache = ctx.library().core_context().volume_index();
			let snapshot_loaded = if let Some(local_path) = self.config.path.as_local_path() {
				match cache.try_load_snapshot_or_create(local_path).await {
					Ok(true) => {
						ctx.log(format!(
							"Loaded arena from snapshot for: {}",
							local_path.display()
						));
						true
					}
					Ok(false) => {
						ctx.log("No snapshot found, will perform full index");
						false
					}
					Err(e) => {
						ctx.log(format!(
							"Failed to load snapshot, will perform full index: {}",
							e
						));
						false
					}
				}
			} else {
				false
			};

			// If snapshot not loaded, create new index for indexing
			if !snapshot_loaded {
				let index = Arena::new()
					.map_err(|e| JobError::Other(format!("Failed to create arena: {}", e)))?;
				self.arena = Some(Arc::new(RwLock::new(index)));
				ctx.log("Initialized an arena for this walk");
			}
		}

		let mut result = self.run_job_phases(&ctx).await;

		#[cfg(test)]
		if let Some(root) = self.config.path.index_key() {
			if held::told_to_fail(&root) {
				result = Err(JobError::execution("a walk told to fail"));
			}
			held::wait(&root, held::Stage::Landed).await;
		}

		// Settle the indexing flags either way: leaving a path in progress
		// blocks every future attempt at it, and recording a failed run as
		// indexed serves a partial arena as if it were complete.
		let mut snapshot_failure = None;
		{
			if let Some(local_path) = self.config.path.index_key() {
				let local_path = local_path.as_path();
				let cache = ctx.library().core_context().volume_index();
				// The walk's own arena says which partition it wrote to, so a
				// walk whose folder moved to a new partition while it ran
				// settles there and leaves the new partition alone.
				let arena = self.arena.as_ref();
				match (&self.walk, &result) {
					(Some(walk), _) => cache.settle_walk(walk, result.is_ok()),
					// Without a claim, a folder in progress is another walk's.
					(None, _) if cache.is_indexing(local_path) => {}
					(None, Ok(_)) => cache.mark_walk_complete(local_path, arena),
					(None, Err(_)) => cache.mark_walk_failed_in(local_path, arena),
				}
				#[cfg(test)]
				held::wait(local_path, held::Stage::Settled).await;
				match &result {
					Ok(_) => {
						ctx.log(format!(
							"Marked indexing complete for: {}",
							local_path.display()
						));

						// Save snapshot for fast restoration next time
						if let Err(e) = ctx
							.library()
							.core_context()
							.volume_index()
							.save_snapshot(local_path)
							.await
						{
							ctx.log(format!(
								"Warning: Failed to save snapshot for {}: {:#}",
								local_path.display(),
								e
							));
							// The store holds the walk and the map rebuilds
							// from it, but a full disk stops whatever writes
							// next, so it fails the job where someone sees it.
							if is_disk_full(&e) {
								snapshot_failure = Some(JobError::execution(format!(
									"disk full: the walk of {} landed but its snapshot could not be saved ({e:#})",
									local_path.display()
								)));
							}
						} else {
							ctx.log(format!("Saved snapshot for: {}", local_path.display()));
						}

						// Watch what was walked, so changes reach the index as
						// they happen. A bucket has no events to watch, and is
						// listed again instead.
						let watcher = match self.config.path.is_cloud() {
							true => None,
							false => ctx.library().core_context().get_fs_watcher().await,
						};
						if let Some(watcher) = watcher {
							if let Err(e) = watcher.watch_root(local_path.to_path_buf()).await {
								ctx.add_warning(format!(
									"Failed to add watch for {}: {}",
									local_path.display(),
									e
								));
							} else {
								ctx.log(format!("Added watch for: {}", local_path.display()));
							}
						}
					}
					Err(e) => ctx.log(format!(
						"Indexing failed ({}) for {}; cleared so the next \
						 browse re-dispatches",
						e,
						local_path.display()
					)),
				}
				// After the folder is settled and watched, so it lists its own rows and
				// hears of changes while the ones held further down are read.
				if result.is_ok() && self.refreshes_held {
					if let Some(arena) = &self.arena {
						let store = self.source_store.clone();
						let mut dropped = false;
						let refreshed =
							Self::refresh_held(&ctx, arena, store, local_path, &mut dropped).await;
						if let Err(error) = refreshed {
							// Not all of it was brought up to date, so the next
							// listing walks again.
							cache.invalidate_path(local_path);
							result = Err(error);
						}
						// Dropped rows are announced by nothing else, and a folder
						// beneath may have been listed before its turn came. Sent for
						// a pass that stopped partway too.
						if dropped {
							ctx.library()
								.event_bus()
								.emit(crate::infra::event::Event::Refresh);
						}
					}
				}
				#[cfg(test)]
				held::wait(local_path, held::Stage::Refreshed).await;
			}
		}

		if let Some(failure) = snapshot_failure {
			result = Err(failure);
		}
		result
	}

	async fn on_resume(&mut self, ctx: &JobContext<'_>) -> JobResult {
		if let Some(state) = &self.state {
			ctx.log(format!("Resuming indexer in {:?} phase", state.phase));
			ctx.log(format!(
				"Progress: {} files, {} dirs, {} errors so far",
				state.stats.files, state.stats.dirs, state.stats.errors
			));

			self.timer = Some(PhaseTimer::new());
		} else {
			self.state = Some(IndexerState::new(&self.config.path));
		}
		Ok(())
	}

	async fn on_pause(&mut self, ctx: &JobContext<'_>) -> JobResult {
		ctx.log("Pausing indexer job");
		Ok(())
	}

	async fn on_cancel(&mut self, ctx: &JobContext<'_>) -> JobResult {
		ctx.log("Cancelling indexer job");
		if let Some(state) = &self.state {
			ctx.log(format!(
				"Final stats: {} files, {} dirs indexed before cancellation",
				state.stats.files, state.stats.dirs
			));
		}
		Ok(())
	}

	fn is_resuming(&self) -> bool {
		self.state.is_some()
	}
}

impl IndexerJob {
	pub fn new(config: IndexerJobConfig) -> Self {
		Self {
			config,
			state: None,
			arena: None,
			walk: None,
			clears_first: false,
			refreshes_held: false,
			source_store: None,
			timer: None,
			db_operations: (0, 0),
			batch_info: (0, 0),
		}
	}

	/// Sets the claim the job walks under, and whether it clears what an
	/// earlier walk left before it starts.
	///
	/// The walk writes into the claimed partition's own arena, so the volume
	/// index serves what it finds as it finds it, without the job handing
	/// results back.
	pub fn set_walk(&mut self, walk: Arc<super::volume_index::Walk>, clears_first: bool) {
		self.arena = Some(walk.arena());
		self.walk = Some(walk);
		self.clears_first = clears_first;
	}

	/// Have a one-level walk bring the rows held below its folder up to
	/// date, as a browse does. Their folders are listed from those rows once
	/// the walked folder covers them, and nothing else reads them again.
	pub fn refresh_held_folders(&mut self) {
		self.refreshes_held = true;
	}

	/// Sets the durable store the walk writes alongside the arena.
	///
	/// Absent for a partition with no identity to key a store on, in which
	/// case the walk fills the arena and nothing outlives the session.
	pub fn set_source_store(&mut self, store: Arc<crate::ops::indexing::SourceStore>) {
		self.source_store = Some(store);
	}

	/// Every entry directly in `root_path`. An error means the listing is
	/// not whole, so nothing it lacks counts as gone.
	async fn read_one_level(
		cache: &Arc<super::VolumeIndex>,
		root_path: &std::path::Path,
	) -> JobResult<Vec<super::state::DirEntry>> {
		use super::reconcile::{bounded, Bounded, READ_BOUND};
		use super::state::{DirEntry, EntryKind};
		use tokio::fs;

		// The same bound as a walk: a folder behind an unanswered privacy
		// prompt fails this browse and waits on access, rather than holding
		// the job until someone answers.
		let waits_on_permission = || {
			JobError::execution(format!(
				"{} did not open within {}s; it waits on permission",
				root_path.display(),
				READ_BOUND.as_secs()
			))
		};
		if cache.access_blocked_needed(root_path) {
			return Err(waits_on_permission());
		}
		let open = {
			let dir = root_path.to_path_buf();
			tokio::spawn(async move { fs::read_dir(dir).await })
		};
		let mut entries = match bounded(READ_BOUND, open).await {
			Bounded::Answered(Ok(entries)) => entries
				.map_err(|e| JobError::execution(format!("Failed to read directory: {}", e)))?,
			Bounded::Answered(Err(e)) => {
				return Err(JobError::execution(format!(
					"Failed to read directory: {}",
					e
				)));
			}
			Bounded::Unanswered(open) => {
				cache.await_access(root_path.to_path_buf(), READ_BOUND, open);
				return Err(waits_on_permission());
			}
		};

		let mut found = Vec::new();
		while let Some(entry) = entries
			.next_entry()
			.await
			.map_err(|e| JobError::execution(format!("Failed to read directory entry: {}", e)))?
		{
			let path = entry.path();
			let metadata = entry
				.metadata()
				.await
				.map_err(|e| JobError::execution(format!("Failed to read metadata: {}", e)))?;

			let entry_kind = if metadata.is_dir() {
				EntryKind::Directory
			} else if metadata.is_symlink() {
				EntryKind::Symlink
			} else {
				EntryKind::File
			};

			#[cfg(unix)]
			let (permissions, uid, gid) = {
				use std::os::unix::fs::MetadataExt;
				(
					Some(metadata.mode()),
					Some(metadata.uid()),
					Some(metadata.gid()),
				)
			};
			#[cfg(not(unix))]
			let (permissions, uid, gid) = (None, None, None);

			let link_target = if matches!(entry_kind, EntryKind::Symlink) {
				tokio::fs::read_link(&path)
					.await
					.ok()
					.map(|t| t.to_string_lossy().into_owned())
			} else {
				None
			};

			let dir_entry = DirEntry {
				path: path.clone(),
				kind: entry_kind,
				size: metadata.len(),
				modified: metadata.modified().ok(),
				created: crate::ops::indexing::metadata::birth_time(&path, &metadata),
				accessed: metadata.accessed().ok(),
				inode: crate::ops::indexing::metadata::get_inode(&path, &metadata),
				permissions,
				uid,
				gid,
				link_target,
			};

			found.push(dir_entry);
		}

		Ok(found)
	}

	/// The rows in `known` that `listed`, a whole listing of their folder,
	/// no longer has as they are.
	fn stale_rows(
		known: Vec<super::arena::KnownChild>,
		listed: &[super::state::DirEntry],
	) -> Vec<PathBuf> {
		use super::metadata::map_spelling;

		let listed: std::collections::HashMap<_, _> = listed
			.iter()
			.map(|entry| (map_spelling(&entry.path), entry.kind))
			.collect();
		known
			.into_iter()
			.filter(|row| listed.get(row.path.as_path()) != Some(&row.kind))
			.map(|row| row.path)
			.collect()
	}

	async fn run_current_scope_discovery_static(
		state: &mut IndexerState,
		ctx: &JobContext<'_>,
		root_path: &std::path::Path,
		arena: Option<&Arc<RwLock<Arena>>>,
	) -> JobResult<()> {
		use super::metadata;
		use super::state::EntryKind;

		let cache = ctx.library().core_context().volume_index();
		// Taken before the read, so a row that arrives during it is never
		// weighed against a listing that could not have seen it.
		let known = match arena {
			Some(arena) => arena
				.read()
				.await
				.known_children(&metadata::map_spelling(root_path))
				.unwrap_or_default(),
			None => Vec::new(),
		};
		for entry in Self::read_one_level(cache, root_path).await? {
			match entry.kind {
				EntryKind::File => state.stats.files += 1,
				EntryKind::Directory => state.stats.dirs += 1,
				EntryKind::Symlink => state.stats.symlinks += 1,
			}
			state.items_since_last_update += 1;
			state.pending_entries.push(entry);
		}

		#[cfg(test)]
		held::wait(root_path, held::Stage::Listed).await;

		// Every error above returns, so the listing is whole by here and a
		// row it lacks is one that is gone.
		if let Some(arena) = arena {
			let stale = Self::stale_rows(known, &state.pending_entries);
			if !stale.is_empty() {
				let kept = Self::drop_stale_rows(cache, arena, root_path, stale)
					.await
					.kept;
				state
					.pending_entries
					.retain(|entry| !kept.contains(metadata::map_spelling(&entry.path).as_ref()));
			}
		}

		if !state.pending_entries.is_empty() {
			let batch = state.create_batch();
			state.entry_batches.push_back(batch);
		}

		state.phase = Phase::Processing;
		ctx.log(format!(
			"Current scope discovery complete: {} entries found",
			state.stats.files + state.stats.dirs
		));

		Ok(())
	}

	/// Read again every folder beneath `root_path` that the map holds rows
	/// for, dropping what is gone and adding what is missing and the rules
	/// keep. Rows are left there by a startup reconcile or a walk that stopped
	/// partway, and once `root_path` counts as walked a listing below it
	/// serves them as they are.
	///
	/// A folder that cannot be read keeps its rows. A folder with none is
	/// walked when someone opens it, and a walked one is left as it is. So is
	/// one in another source than `root_path`.
	/// `dropped` is set once any row is dropped, also when this stops partway.
	async fn refresh_held(
		ctx: &JobContext<'_>,
		arena: &Arc<RwLock<Arena>>,
		source_store: Option<Arc<crate::ops::indexing::SourceStore>>,
		root_path: &std::path::Path,
		dropped: &mut bool,
	) -> JobResult<()> {
		use super::metadata::{is_provider_placeholder, map_spelling, EntryMetadata};
		use super::reconcile::DirectoryRules;
		use super::state::EntryKind;

		fn seconds(time: Option<std::time::SystemTime>) -> Option<u64> {
			time.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
				.map(|since| since.as_secs())
		}

		async fn holding_rows(arena: &RwLock<Arena>, dir: &Path) -> Vec<PathBuf> {
			let arena = arena.read().await;
			arena
				.known_children(dir)
				.unwrap_or_default()
				.into_iter()
				.filter(|row| row.kind == EntryKind::Directory)
				.filter(|row| arena.child_count(&row.path).is_some_and(|count| count > 0))
				.map(|row| row.path)
				.collect()
		}

		let cache = ctx.library().core_context().volume_index();
		// A folder of another source, or one being filled from its store, is
		// left to that source's reconcile. A row written here would not reach
		// its store, and the reconcile would find the map equal to the disk and
		// never write it.
		let source = source_store
			.as_ref()
			.map(|store| store.root().to_path_buf());
		let answers_for =
			|dir: &Path| cache.source_root_for(dir) == source && !cache.is_filling_from_store(dir);
		// The rules of the source the folder is in, as the reconcile applies
		// them. Outside any source there are none, as for a browse: the folder is
		// listed from these rows, and one left out would never be found.
		let toggles = match &source {
			Some(root) => cache.rule_toggles_for(root),
			None => super::rules::RuleToggles::none(),
		};
		let source_root = source.as_deref().unwrap_or(root_path);
		let writer = ArenaWriter::new(
			arena.clone(),
			ctx.library().event_bus().clone(),
			source_store,
		)
		.notifying(Notify::Batched)
		.forgetting_walked(cache.clone())
		.replacing_folders();
		let mut pending = holding_rows(arena, &map_spelling(root_path)).await;

		while let Some(dir) = pending.pop() {
			ctx.check_interrupt().await?;
			#[cfg(test)]
			if held::told_to_fail(&dir) {
				return Err(JobError::Interrupted);
			}
			// A walked folder answers for itself, and another drive's folder
			// is that partition's to answer for.
			if cache.is_indexed(&dir)
				|| !answers_for(&dir)
				|| !Arc::ptr_eq(&cache.resolve_index(&dir), arena)
				|| cache.dispatch_refusal(&dir).is_some()
			{
				continue;
			}
			// Listing a folder a cloud provider has not downloaded fetches it.
			if tokio::fs::symlink_metadata(&dir)
				.await
				.is_ok_and(|metadata| is_provider_placeholder(&metadata))
			{
				continue;
			}
			let (known, stranded) = {
				let arena = arena.read().await;
				let known = arena.known_children(&dir).unwrap_or_default();
				let stranded: HashSet<PathBuf> = known
					.iter()
					.filter(|row| super::writer::is_file_with_children(&arena, &row.path))
					.map(|row| row.path.clone())
					.collect();
				(known, stranded)
			};
			let entries = match Self::read_one_level(cache, &dir).await {
				Ok(entries) => entries,
				Err(error) => {
					ctx.log(format!("Kept the rows of {}: {error}", dir.display()));
					continue;
				}
			};
			// Asked again before each write: a source can be added, or its refill
			// start, during the read.
			if !answers_for(&dir) {
				continue;
			}
			// What the map already has as it is stays untouched, and what a
			// source walk would leave out is not added.
			let held: std::collections::HashMap<_, _> = known
				.iter()
				.map(|row| (row.path.clone(), (row.kind, row.size, row.modified)))
				.collect();
			let stale = Self::stale_rows(known, &entries);
			let mut kept = HashSet::new();
			if !stale.is_empty() {
				let rechecked = Self::drop_stale_rows(cache, arena, &dir, stale).await;
				*dropped |= rechecked.dropped;
				kept = rechecked.kept;
			}
			let mut rules = DirectoryRules {
				toggles,
				root: source_root,
				dir: &dir,
				ruler: None,
			};
			let mut news = Vec::new();
			for entry in entries {
				if kept.contains(map_spelling(&entry.path).as_ref()) {
					continue;
				}
				match held.get(map_spelling(&entry.path).as_ref()) {
					Some(&(kind, size, modified)) if kind == entry.kind => {
						if kind != EntryKind::Directory
							&& (size != entry.size
								|| seconds(modified) != seconds(entry.modified)
								|| stranded.contains(map_spelling(&entry.path).as_ref()))
						{
							news.push(EntryMetadata::from(entry));
						}
					}
					_ => {
						if !rules.reject(&entry.path, entry.kind).await {
							news.push(EntryMetadata::from(entry));
						}
					}
				}
			}
			if !news.is_empty() && answers_for(&dir) {
				writer.apply(Seen::Entries(news)).await;
			}
			pending.extend(holding_rows(arena, &dir).await);
		}
		Ok(())
	}

	/// How long [`Self::drop_stale_rows`] may hold the arena's lock for its
	/// read. Every listing on the drive waits for that lock.
	const RECHECK_BOUND: std::time::Duration = std::time::Duration::from_secs(1);

	/// Drop the rows a one-level walk found gone or changed in kind, with
	/// everything beneath them. A folder that is still there keeps its
	/// subtree, which this walk does not read.
	///
	/// Only the map changes, as when a walk clears it, and a dropped folder
	/// stops counting as walked along with every folder beneath it. The folder
	/// is read again under the arena's lock: whatever puts a path back later
	/// also writes its row later, so a row that returned is not dropped. A read
	/// that fails or does not answer within [`Self::RECHECK_BOUND`] drops
	/// nothing, and the folder is queued to be read again: once when that read
	/// has returned, then every [`super::reconcile::ACCESS_RETRY`] until it can
	/// be read or is gone.
	///
	/// The caller must not write its own listing over the rows that were kept.
	/// A file written over a folder's row would keep the folder's children, and
	/// the next read would find the kinds equal and never drop them.
	async fn drop_stale_rows(
		cache: &Arc<super::VolumeIndex>,
		arena: &Arc<RwLock<Arena>>,
		root_path: &Path,
		stale: Vec<PathBuf>,
	) -> Rechecked {
		use super::metadata::map_spelling;
		use super::reconcile::{bounded, Bounded};
		use super::state::EntryKind;

		let mut index = arena.write().await;
		let dir = root_path.to_path_buf();
		// Names as the folder stores them: a stat would still find the old
		// spelling of a case-only rename on a case-insensitive volume.
		let read = tokio::task::spawn_blocking(move || {
			#[cfg(test)]
			tokio::runtime::Handle::current().block_on(held::wait(&dir, held::Stage::Recheck));
			std::fs::read_dir(dir)?
				.map(|entry| {
					let entry = entry?;
					let kind = entry.file_type()?;
					let kind = if kind.is_dir() {
						EntryKind::Directory
					} else if kind.is_symlink() {
						EntryKind::Symlink
					} else {
						EntryKind::File
					};
					Ok((map_spelling(&entry.path()).into_owned(), kind))
				})
				.collect::<std::io::Result<std::collections::HashMap<_, _>>>()
		});
		let on_disk = match bounded(Self::RECHECK_BOUND, read).await {
			Bounded::Answered(Ok(Ok(on_disk))) => on_disk,
			// Read again later, or the rows stay listed.
			Bounded::Answered(_) => {
				let answered = tokio::spawn(async {});
				cache.await_access(root_path.to_path_buf(), std::time::Duration::ZERO, answered);
				return Rechecked::keeping(stale);
			}
			Bounded::Unanswered(read) => {
				cache.await_access(root_path.to_path_buf(), Self::RECHECK_BOUND, read);
				return Rechecked::keeping(stale);
			}
		};
		// A drive that went away leaves an empty directory that lists fine.
		if cache.dispatch_refusal(root_path).is_some() {
			return Rechecked::keeping(stale);
		}
		let mut dropped = Vec::new();
		let mut kept = HashSet::new();
		for path in stale {
			let Some(row) = index.get_entry_ref(&path) else {
				continue;
			};
			if on_disk.get(&path) == Some(&row.kind) {
				kept.insert(path);
			} else {
				// With all it holds, also where the watcher wrote a file over a
				// folder's row and the row is no folder's now.
				index.remove_directory_tree(&path);
				dropped.push(path);
			}
		}
		if !dropped.is_empty() {
			// Still under the lock, which a handoff also needs before it moves
			// a folder to another partition.
			super::writer::forget_walked(cache, arena, &dropped);
		}
		Rechecked {
			dropped: !dropped.is_empty(),
			kept,
		}
	}

	async fn run_arena_processing_static(
		state: &mut IndexerState,
		ctx: &JobContext<'_>,
		arena: Arc<RwLock<Arena>>,
		source_store: Option<Arc<crate::ops::indexing::SourceStore>>,
		root_path: &Path,
		_volume_backend: Option<&Arc<dyn crate::volume::VolumeBackend>>,
		is_volume_indexing: bool,
		is_browse: bool,
	) -> JobResult<()> {
		use super::metadata::EntryMetadata;

		ctx.log("Starting arena processing");

		// Mapping a drive is not something anyone asked to watch happen, and
		// eleven million notices would be its own denial of service. A walk of
		// a folder someone opened answers with one event per batch.
		let writer = ArenaWriter::new(
			arena.clone(),
			ctx.library().event_bus().clone(),
			source_store.clone(),
		)
		.notifying(if is_volume_indexing {
			Notify::Silent
		} else {
			Notify::Batched
		})
		.announcing_unchanged(is_browse)
		.forgetting_walked(ctx.library().core_context().volume_index().clone())
		.replacing_folders();

		let total_batches = state.entry_batches.len();
		let mut batch_number = 0;
		let disk_full_mark = source_store
			.as_ref()
			.map_or(0, |store| store.disk_full_mark());

		while let Some(batch) = state.entry_batches.pop_front() {
			ctx.check_interrupt().await?;

			batch_number += 1;

			// Emit progress
			let indexer_progress = IndexerProgress {
				phase: IndexPhase::Processing {
					batch: batch_number,
					total_batches,
				},
				current_path: format!("Batch {}/{}", batch_number, total_batches),
				total_found: state.stats,
				processing_rate: state.calculate_rate(),
				estimated_remaining: state.estimate_remaining(),
				scope: None,
				action_context: None,
				volume_total_capacity: state.volume_total_capacity,
			};
			ctx.progress(Progress::generic(indexer_progress.to_generic_progress()));

			// One call, and everything that has to know does. Identity comes
			// from the store's ledger, which is where the batch is taken in;
			// the arena is written; clients hear one event for the batch, or
			// nothing at all when the walk is mapping a drive nobody asked to
			// see.
			writer
				.apply(Seen::Entries(
					batch.into_iter().map(EntryMetadata::from).collect(),
				))
				.await;

			// Stop at the batch that found the volume full. The walk would
			// otherwise read the rest of the tree into a store that keeps
			// none of it.
			if let Some(store) = &source_store {
				if let Some(reason) = store.disk_full_since(disk_full_mark) {
					// Drain the writer's failure count with this walk, so the
					// next walk's flush answers for its own writes only.
					let _ = store.flush().await;
					return Err(JobError::execution(reason));
				}
			}
		}

		// The directories the walk turned back at are in the arena by now, so
		// the counts taken at the time can be attached to them. Last, because a
		// summary written before its own entry arrived would have nothing to
		// attach to, and one written before a child arrived would be undone by
		// it.
		if !state.summaries.is_empty() {
			let summaries = std::mem::take(&mut state.summaries);
			let summarised = summaries.len();
			for (path, bytes, files) in summaries {
				writer
					.apply(Seen::Counted {
						path,
						totals: Rollup { bytes, files },
					})
					.await;
			}
			ctx.log(format!("Summarised {summarised} directories"));
		}

		state.phase = Phase::Complete;

		ctx.log("Arena processing complete");
		Ok(())
	}
}

/// What became of the rows [`IndexerJob::drop_stale_rows`] was given.
struct Rechecked {
	/// Whether any row was dropped.
	dropped: bool,
	/// The rows still there, which the listing that called them stale must not
	/// be written over.
	kept: HashSet<PathBuf>,
}

impl Rechecked {
	fn keeping(stale: Vec<PathBuf>) -> Self {
		Self {
			dropped: false,
			kept: stale.into_iter().collect(),
		}
	}
}

/// A store failure as the job reports it, with every cause in the chain, so a
/// full disk reads as one and names the store.
fn store_failure(error: anyhow::Error) -> JobError {
	JobError::execution(format!("{error:#}"))
}

/// Job output with comprehensive results
#[derive(Debug, Serialize, Deserialize)]
pub struct IndexerOutput {
	pub stats: IndexerStats,
	pub duration: Duration,
	pub errors: Vec<IndexError>,
	pub metrics: Option<IndexerMetrics>,
}

impl From<IndexerOutput> for JobOutput {
	fn from(output: IndexerOutput) -> Self {
		JobOutput::Indexed {
			stats: output.stats,
			metrics: output.metrics.unwrap_or_default(),
		}
	}
}

/// Holds a walk, or the browse about to dispatch one, at a chosen point, so
/// a test can put another browse exactly there.
#[cfg(test)]
pub(crate) mod held {
	use std::{
		collections::HashMap,
		path::{Path, PathBuf},
		sync::{Arc, LazyLock},
		time::Duration,
	};

	use parking_lot::Mutex;
	use tokio::sync::Semaphore;

	#[derive(Debug, Clone, Copy, PartialEq, Eq)]
	pub enum Stage {
		/// A browse found no finished index and is about to claim a walk.
		Claim,
		/// A one-level walk has read its folder and changed no rows yet.
		Listed,
		/// The second read of a folder, before rows are dropped, has not begun.
		Recheck,
		/// The walk has written its rows and not settled its flags.
		Landed,
		/// The walk has settled its flags and its job is still live.
		Settled,
		/// A browse walk has also read the folders held beneath its own.
		Refreshed,
		/// A source's store has put rows in the map and its refill is not over.
		Filling,
	}

	#[derive(Clone)]
	pub struct Hold {
		reached: Arc<Semaphore>,
		gate: Arc<Semaphore>,
	}

	impl Hold {
		/// Wait until something is held here.
		pub async fn reached(&self) {
			tokio::time::timeout(Duration::from_secs(60), self.reached.acquire())
				.await
				.expect("the hold was reached")
				.expect("open")
				.forget();
		}

		pub fn release(&self) {
			self.gate.add_permits(1);
		}
	}

	static HELD: Mutex<Vec<(PathBuf, Stage, Hold)>> = Mutex::new(Vec::new());
	static FAILING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
	static WALKS: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

	/// Hold the next arrival at `stage` for `dir`. Later ones pass.
	pub fn hold(dir: &Path, stage: Stage) -> Hold {
		let hold = Hold {
			reached: Arc::new(Semaphore::new(0)),
			gate: Arc::new(Semaphore::new(0)),
		};
		HELD.lock().push((dir.to_path_buf(), stage, hold.clone()));
		hold
	}

	/// Make the next walk of `dir` fail once it has written its rows, or a
	/// walk above it stop, as if interrupted, when it is about to read `dir`
	/// again.
	pub fn fail(dir: &Path) {
		FAILING.lock().push(dir.to_path_buf());
	}

	/// How many walks of `dir` have started.
	pub fn walks(dir: &Path) -> usize {
		WALKS.lock().get(dir).copied().unwrap_or_default()
	}

	pub(super) fn count(dir: &Path) {
		*WALKS.lock().entry(dir.to_path_buf()).or_default() += 1;
	}

	pub(super) fn told_to_fail(dir: &Path) -> bool {
		let mut failing = FAILING.lock();
		let at = failing.iter().position(|path| path == dir);
		at.map(|at| failing.remove(at)).is_some()
	}

	pub(crate) async fn wait(dir: &Path, stage: Stage) {
		let hold = {
			let mut held = HELD.lock();
			let at = held
				.iter()
				.position(|(path, at, _)| path == dir && *at == stage);
			at.map(|at| held.remove(at).2)
		};
		if let Some(hold) = hold {
			hold.reached.add_permits(1);
			hold.gate.acquire().await.expect("open").forget();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ops::indexing::rules::RuleToggles;

	fn archival_walk() -> IndexerJobConfig {
		let mut config = IndexerJobConfig::new(
			SdPath::local(std::path::PathBuf::from("/Volumes/Archive")),
			IndexScope::Recursive,
			true,
		);
		config.rule_toggles = RuleToggles::none();
		config
	}

	#[test]
	fn only_a_whole_unfiltered_walk_may_sweep() {
		assert!(archival_walk().enumerates_whole_source());
	}

	#[test]
	fn a_browse_may_not_sweep() {
		// Every directory listing dispatches one of these. A sweep after one
		// would read the rest of the source as deleted.
		let config = IndexerJobConfig::new(
			SdPath::local(std::path::PathBuf::from("/Volumes/Archive/photos")),
			IndexScope::Current,
			false,
		);
		assert!(!config.enumerates_whole_source());
	}

	#[test]
	fn rules_bar_a_sweep() {
		// Rules hide files on purpose, so what the walk did not see is not
		// what is not there.
		let mut config = archival_walk();
		config.rule_toggles = RuleToggles::default();
		assert!(!config.enumerates_whole_source());

		config.rule_toggles = RuleToggles::none();
		config.rule_toggles.no_git = true;
		assert!(!config.enumerates_whole_source());
	}

	#[test]
	fn a_depth_limit_bars_a_sweep() {
		let mut config = archival_walk();
		config.max_depth = Some(3);
		assert!(!config.enumerates_whole_source());
	}
}
