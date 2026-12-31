//! Volume indexing action - map an entire volume into the volume index

use super::{map::MapOptions, map_volume, IndexVolumeInput, IndexVolumeOutput};
use crate::ops::indexing::summary::Retention;
use crate::{
	context::CoreContext,
	infra::{
		action::{context::ActionContext, error::ActionError, LibraryAction},
		job::types::JobPriority,
	},
	library::Library,
	volume::VolumeFingerprint,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use tracing::{error, info};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexVolumeAction {
	input: IndexVolumeInput,
}

impl IndexVolumeAction {
	pub fn new(input: IndexVolumeInput) -> Self {
		Self { input }
	}
}

impl LibraryAction for IndexVolumeAction {
	type Input = IndexVolumeInput;
	type Output = IndexVolumeOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		Ok(IndexVolumeAction::new(input))
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		// 1. Parse fingerprint and find volume
		let fingerprint = VolumeFingerprint(self.input.fingerprint.clone());

		let volume = context
			.volume_manager
			.get_volume(&fingerprint)
			.await
			.ok_or_else(|| ActionError::Internal(format!("Volume not found: {}", fingerprint.0)))?;

		info!(
			"Starting indexing for volume: {} ({})",
			volume.name, fingerprint.0
		);

		// 2. Dispatch the walk. Doing it here rather than by hand keeps this on
		// the same path as the background map, which is the only way the two
		// stay in step on what is easy to forget: seeding from the snapshot,
		// and clearing what the new pass will not revisit.
		let action_context = ActionContext::new(
			"volumes.index",
			json!({
				"fingerprint": fingerprint.to_string(),
				"scope": format!("{:?}", self.input.scope),
			}),
			json!({
				"volume_fingerprint": fingerprint.to_string(),
				"volume_name": volume.name,
			}),
		);

		let job_id = map_volume(
			&library,
			&context,
			&volume,
			MapOptions {
				scope: self.input.scope,
				priority: JobPriority::NORMAL,
				reindex: true,
				// Asking for a drive to be indexed is asking for all of it,
				// including an accounting for what the rules hold back. The
				// background map is the one that trades detail for memory.
				retention: Retention::source(),
				announce: true,
			},
			Some(action_context),
		)
		.await?;

		info!(
			"Dispatched indexing job {} for volume {}",
			job_id, volume.name
		);

		// 3. Save the drive's totals once the walk reports them.
		let library_clone = library.clone();
		let context_clone = context.clone();
		let fingerprint_clone = fingerprint.clone();
		let volume_name = volume.name.clone();
		let job_id_str = job_id.to_string();

		let mut event_rx = context.events.subscribe();
		tokio::spawn(async move {
			while let Ok(event) = event_rx.recv().await {
				match event {
					crate::infra::event::Event::JobCompleted {
						job_id: event_job_id,
						output,
						..
					} => {
						if event_job_id == job_id_str {
							// Extract stats from job output
							if let crate::infra::job::output::JobOutput::Indexed { stats, .. } =
								output
							{
								info!(
									"Volume indexing complete: {} files, {} directories",
									stats.files, stats.dirs
								);

								// Save stats to database
								if let Err(e) = Self::save_volume_stats_static(
									&library_clone,
									&fingerprint_clone,
									stats.files,
									stats.dirs,
								)
								.await
								{
									error!("Failed to save volume stats: {}", e);
								}

								// The walk settled its own claim and set up its own
								// watch before its job completed.

								// Emit Refresh so frontend invalidates directory listing cache
								context_clone
									.events
									.emit(crate::infra::event::Event::Refresh);
							}
							break;
						}
					}
					crate::infra::event::Event::JobFailed {
						job_id: event_job_id,
						error,
						..
					} => {
						if event_job_id == job_id_str {
							error!("Volume indexing job failed: {}", error);
							break;
						}
					}
					_ => {}
				}
			}
		});

		Ok(IndexVolumeOutput {
			volume_id: volume.id,
			job_id: job_id.into(),
			total_files: None,
			total_directories: None,
			message: format!("Indexing volume '{}' (job {})", volume_name, job_id),
		})
	}

	fn action_kind(&self) -> &'static str {
		"volumes.index"
	}
}

impl IndexVolumeAction {
	/// Save volume indexing stats to database and trigger sync
	async fn save_volume_stats_static(
		library: &Library,
		fingerprint: &VolumeFingerprint,
		file_count: u64,
		dir_count: u64,
	) -> Result<(), ActionError> {
		use crate::infra::db::entities;
		use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};

		let db = library.db().conn();
		let now = chrono::Utc::now();

		// Update volume stats
		let update_result = entities::volume::Entity::update_many()
			.filter(entities::volume::Column::Fingerprint.eq(&fingerprint.0))
			.set(entities::volume::ActiveModel {
				total_file_count: Set(Some(file_count as i64)),
				total_directory_count: Set(Some(dir_count as i64)),
				last_indexed_at: Set(Some(now.into())),
				..Default::default()
			})
			.exec(db)
			.await
			.map_err(ActionError::SeaOrm)?;

		if update_result.rows_affected == 0 {
			return Err(ActionError::Internal(
				"Volume not found in database".to_string(),
			));
		}

		info!(
			"Saved volume stats to database: {} files, {} dirs (will sync to other devices)",
			file_count, dir_count
		);

		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		infra::event::{Event, EventSubscriber},
		ops::{
			files::fixture::Fixture,
			indexing::job::{
				held::{self, Stage},
				IndexScope,
			},
		},
		volume::{backend::CloudServiceType, CloudBackend, Volume},
	};

	async fn index(fixture: &Fixture, volume: &Volume) -> String {
		let action = IndexVolumeAction::new(IndexVolumeInput {
			fingerprint: volume.fingerprint.0.clone(),
			scope: IndexScope::Recursive,
		});
		action
			.execute(fixture.library.clone(), fixture.core.context.clone())
			.await
			.expect("dispatched")
			.job_id
			.to_string()
	}

	/// Wait until the action has handled `job`'s completion. It sends a refresh
	/// as its last step, and nothing else in this test sends one.
	async fn handled(events: &mut EventSubscriber, job: &str) {
		tokio::time::timeout(std::time::Duration::from_secs(60), async {
			let mut completed = false;
			loop {
				match events.recv().await.expect("event") {
					Event::JobCompleted { job_id, .. } if job_id == job => completed = true,
					Event::Refresh if completed => break,
					_ => {}
				}
			}
		})
		.await
		.expect("the completion was handled");
	}

	/// The completion of one index of a volume arrives while a second is
	/// running. It used to settle the second walk, so the root was served as
	/// complete while its rows were still arriving.
	#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
	async fn a_late_completion_leaves_a_newer_walk_in_progress() {
		let fixture = Fixture::new().await;
		let context = &fixture.core.context;

		// A bucket in memory stands in for a drive, which would have to be a
		// real mount point.
		let operator = opendal::Operator::new(opendal::services::Memory::default())
			.expect("operator")
			.finish();
		operator.write("a.txt", "x").await.expect("write");
		let bucket = format!("bucket-{}", uuid::Uuid::now_v7().simple());
		let mut volume = Volume::new(
			context.device_manager.device_id().expect("device"),
			VolumeFingerprint(bucket.clone()),
			bucket.clone(),
			format!("s3://{bucket}").into(),
		);
		volume.cloud_identifier = Some(bucket);
		volume.backend = Some(Arc::new(CloudBackend::from_operator(
			operator,
			CloudServiceType::S3,
		)));
		context
			.volume_manager
			.register_cloud_volume(volume.clone())
			.await;
		let root = &volume.mount_point;
		let cache = context.volume_index();

		// The first walk has settled, and its job has yet to complete.
		let finishing = held::hold(root, Stage::Settled);
		let first = index(&fixture, &volume).await;
		finishing.reached().await;
		assert!(cache.is_indexed(root) && !cache.is_indexing(root));

		let landed = held::hold(root, Stage::Landed);
		let settled = held::hold(root, Stage::Settled);
		let second = index(&fixture, &volume).await;
		assert_ne!(first, second, "a settled walk is not joined");
		landed.reached().await;

		let mut events = context.events.subscribe();
		finishing.release();
		handled(&mut events, &first).await;
		assert!(
			cache.is_indexing(root) && !cache.is_indexed(root),
			"the second walk is still running"
		);

		landed.release();
		settled.reached().await;
		assert!(cache.is_indexed(root) && !cache.is_indexing(root));
		assert_eq!(held::walks(root), 2);

		// A bucket has no events to watch, so its index leaves no watch behind.
		let mut events = context.events.subscribe();
		settled.release();
		handled(&mut events, &second).await;
		assert!(cache.is_indexed(root), "a watch could be registered");
		assert!(!cache.is_watched(root), "a bucket is not watched");
	}
}
