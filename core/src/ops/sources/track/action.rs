//! Track a root as a filesystem source, and start indexing it.
//!
//! Until now a filesystem source appeared as a side effect: browsing a
//! directory dispatched a walk, and the walk registered whatever partition it
//! landed in. This is the intent made explicit, which is what "track this
//! drive" and "track this folder" both come to.
//!
//! Indexing starts here rather than waiting to be asked. Registration is
//! instant and the walk is not, so the action returns as soon as the row
//! exists and the job reports progress against it.
//!
//! ## Against `volumes.track`
//!
//! Different axes, and the names collide on the word rather than the meaning.
//! `volumes.track` marks a *medium* as belonging to a library: it flips
//! `is_tracked` on the volume row and indexes nothing. This makes an *index* of
//! what is on one. A drive can be tracked with nothing indexed, and a root can
//! be indexed on a volume nobody tracked, which is the unanchored case.
//!
//! `volumes.index` is the older overlap: it takes a fingerprint rather than a
//! path and can only ever mean the whole drive. It retires once callers move to
//! this, since a mount point is just a path.

use crate::{
	context::CoreContext,
	domain::addressing::SdPath,
	infra::action::{error::ActionError, LibraryAction},
	library::{config::AddOverrides, Library},
	ops::grants::bucket::BucketUrl,
	ops::indexing::{
		job::{IndexScope, IndexerJob},
		rules::RuleToggles,
		sources::{SourceConfig, StorePlacement},
		VolumeAnchor,
	},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TrackSourceInput {
	/// The root to track. A volume's mount point tracks the whole drive; any
	/// path under one tracks that subtree.
	pub path: PathBuf,
	/// Display name, or the directory's own name.
	pub name: Option<String>,
	/// What this add changes from the library's defaults under Library
	/// Settings > Adding content. Absent fields take the default; nothing
	/// here writes back to the defaults.
	#[serde(default)]
	pub overrides: AddOverrides,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct TrackSourceOutput {
	pub id: Uuid,
	pub root: PathBuf,
	pub name: String,
	/// The medium underneath, when Spacedrive tracks one. A source with no
	/// volume still works; it just cannot follow a remount.
	pub volume_uuid: Option<Uuid>,
	/// Whether this root is the whole volume rather than a subtree of one.
	pub whole_volume: bool,
	/// The settings the source was saved with: the library's defaults with
	/// this add's overrides applied.
	pub settings: SourceConfig,
	/// Where the catalog lives on this machine.
	pub store_path: Option<PathBuf>,
	/// Whether the source kept an identity it already had, either as an
	/// existing registration or as a catalog adopted through its descriptor,
	/// rather than starting a fresh one.
	pub catalog_reused: bool,
	pub job_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSourceAction {
	input: TrackSourceInput,
}

impl LibraryAction for TrackSourceAction {
	type Input = TrackSourceInput;
	type Output = TrackSourceOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if !input.path.is_absolute() && BucketUrl::parse(&input.path).is_none() {
			return Err(
				"Source root must be an absolute path or a bucket URL such as s3://bucket/prefix"
					.to_string(),
			);
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		track_and_index(
			&library,
			&context,
			self.input.path,
			self.input.name,
			&self.input.overrides,
		)
		.await
	}

	fn action_kind(&self) -> &'static str {
		"sources.track"
	}
}

crate::register_library_action!(TrackSourceAction, "sources.track");

/// Register a root as a source and start walking it.
///
/// Shared by `sources.track` and `volumes.track`, because tracking a drive and
/// tracking a folder on one differ only in how the caller arrived at the path.
/// Keeping one body is what stops the two from drifting on the steps that are
/// easy to forget: registering the volume, resolving the effective settings,
/// seeding from the snapshot, and clearing what the new pass will not revisit.
///
/// Every step that saves state either lands or fails the add. A registration
/// whose volume row, settings or name did not persist is reported as the
/// failure it is rather than as a tracked source, so a retry reuses the same
/// identities instead of repairing a half-saved one.
pub async fn track_and_index(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	root: PathBuf,
	name: Option<String>,
	overrides: &AddOverrides,
) -> Result<TrackSourceOutput, ActionError> {
	track_and_index_as(library, context, root, name, overrides, false).await
}

/// [`track_and_index`] for a folder a registered client declared, with
/// `hidden` keeping the new source out of the library's source list.
///
/// Hidden applies only to a source this call registers or one already
/// hidden. A source the owner tracked stays visible, and the owner tracking
/// a hidden one by hand makes it visible for good.
pub(crate) async fn track_and_index_as(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	root: PathBuf,
	name: Option<String>,
	overrides: &AddOverrides,
	hidden: bool,
) -> Result<TrackSourceOutput, ActionError> {
	if let Some(url) = BucketUrl::parse(&root) {
		return track_bucket(library, context, url, name, overrides).await;
	}
	if !root.is_dir() {
		return Err(ActionError::Internal(format!(
			"{} is not a directory",
			root.display()
		)));
	}

	// The directory a drive leaves behind at its mount point belongs to the
	// parent filesystem. Registering it would make a second source over the
	// parent volume, and its listing would read as an empty drive.
	if let Some(volume) = context.volume_index().unmounted_volume_at(&root) {
		return Err(ActionError::Internal(format!(
			"{} is the mount point of volume {volume}, which is not mounted",
			root.display()
		)));
	}

	// Anchoring to the volume is what lets the source follow a remount, so it
	// is worth resolving even though a source without one still works.
	//
	// The volume decides how the path is written. On macOS a home directory
	// reached as `/Users/me` is the same directory as
	// `/System/Volumes/Data/Users/me`, and only the second is under the mount
	// point, so taking the caller's spelling would drop the anchor and start a
	// second map of files the drive already holds.
	//
	// With no volume to ask, the path still resolves its symlinks and takes
	// the index's spelling. The registry stores that one, so a walk under the
	// caller's would fill a second tree that no search of the source reads. A
	// source an older version saved under a symlink goes on at that path.
	let located = context.volume_manager.locate_path(&root).await;
	let given = crate::volume::spelling::index_spelling(&root).into_owned();
	let root = match &located {
		Some((_, spelled)) => spelled.clone(),
		None => match context
			.volume_index()
			.saved_behind_symlink(&root, library.id())
			.await
		{
			Some(saved) => saved,
			None => crate::volume::spelling::resolved_spelling(&root),
		},
	};
	let volume = located.as_ref().map(|(volume, _)| volume.clone());
	let whole_volume = volume
		.as_ref()
		.is_some_and(|volume| volume.mount_point == root);
	let anchor = volume.as_ref().map(|volume| VolumeAnchor {
		uuid: volume.id,
		mount_point: volume.mount_point.clone(),
	});

	// A path is kept by one library on this machine. The index resolves a
	// path to one source whatever library asks, so a root another open
	// library already covers, above or below, would walk into that
	// library's store and read its capture policy. With no volume the path as
	// given counts too: that library can have saved it through a symlink.
	let index = context.volume_index();
	let overlapping = index
		.overlapping_source_of_another_library(library.id(), &root)
		.or_else(|| {
			if located.is_some() {
				return None;
			}
			index.overlapping_source_of_another_library(library.id(), &given)
		});
	if let Some(other) = overlapping {
		return Err(ActionError::Internal(format!(
			"{} overlaps {}, a source of library {}; a path is kept by one library on this device",
			root.display(),
			other.root.display(),
			other.library.unwrap_or_default()
		)));
	}

	let settings = library.config().await.settings.adding.resolve(overrides);

	// A store opens in WAL mode, which SQLite does not support over a
	// network filesystem, so a share cannot host its own catalog; its
	// serving daemon keeps it in the library instead.
	if settings.placement == StorePlacement::OnSource {
		let on_network = volume.as_ref().is_some_and(|volume| {
			matches!(volume.mount_type, crate::domain::volume::MountType::Network)
				|| volume.parse_cloud_identity().is_some()
		});
		if on_network {
			return Err(ActionError::Internal(format!(
				"{} is on a network volume, which cannot hold its own store; add it with the store in the library",
				root.display()
			)));
		}
	}

	// A source always has its volume: the anchor is only as durable as the
	// volume row it points at, and the row is what lets the registry resolve
	// this source's absolute root on every later boot. Adding a path inside
	// a volume therefore tracks that volume in the library, once, and a
	// second folder on the same drive finds the row already there. The
	// index maps the drive too, so its mount point check and detached flag
	// apply to this source from now on.
	if let Some(volume) = &volume {
		context
			.volume_manager
			.ensure_volume_in_db(volume, library)
			.await
			.map_err(|e| {
				ActionError::Internal(format!(
					"could not track volume {} for {}: {e}",
					volume.name,
					root.display()
				))
			})?;
		context.volume_index().track_detected_volume(volume);
	}

	// A store this library already wrote for this scope carries its identity
	// with it. Reopening it is what makes removing and re-adding a folder,
	// or plugging in a drive with its catalog on it, continue where the
	// catalog left off instead of starting over beside it. The catalog is
	// reopened where it is, whatever placement the add asked for.
	let adopted = context
		.volume_index()
		.portable_identity(&root, anchor.as_ref(), settings.placement, library.id())
		.await;
	// The folder can also be registered from a time its volume was not found,
	// or was. A catalog that matches exactly comes before that.
	let offered = match adopted {
		Some((id, _)) => Some(id),
		None => {
			context
				.volume_index()
				.source_found_otherwise(library.id(), &root, anchor.as_ref())
				.await
		}
	};

	let (id, existed) = context
		.volume_index()
		.register_source_with(Some(library.id()), &root, anchor, offered)
		.await
		.map_err(|e| ActionError::Internal(format!("Failed to register source: {e}")))?;

	// The settings are the source's, not the caller's moment: the watcher
	// reads the capture policy for every later event, so they have to
	// survive with the registration. A re-track changes only what the add
	// names: capture may widen and never narrows, so a plain re-track cannot
	// silently demote an archival source (narrowing is `sources.update`'s
	// explicit job), and placement never changes, because moving a store is
	// relocation, not an add. An adopted catalog keeps the placement it was
	// found under.
	let previous = context.volume_index().source_config(id);
	let settings = match previous.clone() {
		Some(previous) if existed => SourceConfig {
			unfiltered: previous.unfiltered || overrides.unfiltered == Some(true),
			placement: previous.placement,
			keep_offline_copy: overrides
				.keep_offline_copy
				.unwrap_or(previous.keep_offline_copy),
			identify_content: overrides
				.identify_content
				.unwrap_or(previous.identify_content),
			hidden: previous.hidden && hidden,
		},
		_ => SourceConfig {
			placement: adopted
				.map(|(_, placement)| placement)
				.unwrap_or(settings.placement),
			hidden,
			..settings
		},
	};
	// A re-add that turns the offline copy off removes the copy behind the
	// same origin check `sources.update` applies, before the setting is
	// saved, so a refusal leaves the registration saying a copy is kept.
	if existed
		&& settings.placement == StorePlacement::OnSource
		&& previous.as_ref().is_some_and(|p| p.keep_offline_copy)
		&& !settings.keep_offline_copy
	{
		crate::service::mounts::offline::remove(context.volume_index(), id)
			.await
			.map_err(|e| ActionError::Internal(e.to_string()))?;
	}
	context
		.volume_index()
		.set_source_config(id, settings.clone())
		.await
		.map_err(|e| ActionError::Internal(format!("could not save the source's settings: {e}")))?;
	if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
		context
			.volume_index()
			.set_source_name(id, name)
			.await
			.map_err(|e| ActionError::Internal(format!("could not save the source's name: {e}")))?;
	}
	let name = context.volume_index().source_name(id).unwrap_or_default();

	let store_path = context.volume_index().store_dir(id);
	// Reused means the registration or a descriptor-bound catalog already
	// carried this identity, not that a file happens to exist: a hashing
	// job finishing for an enclosing source can open the new store before
	// this answers.
	let catalog_reused = existed || adopted.is_some();
	context
		.volume_index()
		.write_descriptor(id, library.id())
		.await
		.map_err(|e| ActionError::Internal(e.to_string()))?;

	// A home folder tracked now shows its user folders as spaces at once. A
	// hidden source holds only what its client declared.
	if !settings.hidden {
		if let Some(store) = context.volume_index().store_for(&root).await {
			if let Err(error) =
				crate::ops::spaces::store::adopt_deep_scope(context, id, &root, &store).await
			{
				tracing::warn!(source = %id, %error, "could not turn a source's deep scope into spaces");
			}
		}
	}

	// The source stays registered when its walk cannot start: it is marked
	// unfinished, so the next heal walks it. The caller still has to hear
	// that nothing is indexing it yet.
	let job_id = dispatch_source_walk(library, context, id, root.clone(), whole_volume, true)
		.await
		.map(Some)
		.map_err(|e| {
			ActionError::Internal(format!(
				"{} is tracked, but its first walk could not start: {e}. Spacedrive walks it the next time it starts, or when you track it again",
				root.display()
			))
		})?;

	Ok(TrackSourceOutput {
		id,
		root,
		name,
		// An add that continues a source keeps the volume it is saved on,
		// whatever was found now.
		volume_uuid: context.volume_index().source_volume(id),
		whole_volume,
		settings,
		store_path,
		catalog_reused,
		job_id,
	})
}

/// Register a prefix of a connected bucket as a source.
///
/// The bucket has to be connected first with `volumes.add_cloud`, which holds
/// its credentials; the source is anchored to that cloud volume so it follows
/// the volume's identity. A bucket cannot hold a SQLite store, so the store
/// always lives in the library. Tracking lists the prefix into the store so
/// search reaches its objects; agents still list, read and grep a bucket live
/// through its backend.
async fn track_bucket(
	library: &Arc<Library>,
	context: &Arc<CoreContext>,
	url: BucketUrl,
	name: Option<String>,
	overrides: &AddOverrides,
) -> Result<TrackSourceOutput, ActionError> {
	let volume = context
		.volume_manager
		.find_cloud_volume(url.service, &url.bucket)
		.await
		.ok_or_else(|| {
			ActionError::InvalidInput(format!(
				"{} is not connected; add the bucket with volumes.add_cloud first",
				url.volume()
			))
		})?;
	let root = url.path();
	let anchor = VolumeAnchor {
		uuid: volume.id,
		mount_point: volume.mount_point.clone(),
	};
	context
		.volume_manager
		.ensure_volume_in_db(&volume, library)
		.await
		.map_err(|e| {
			ActionError::Internal(format!(
				"could not track volume {} for {}: {e}",
				volume.name,
				root.display()
			))
		})?;

	let (id, existed) = context
		.volume_index()
		.register_source_with(Some(library.id()), &root, Some(anchor), None)
		.await
		.map_err(|e| ActionError::Internal(format!("Failed to register source: {e}")))?;
	let settings = match context.volume_index().source_config(id) {
		Some(previous) if existed => previous,
		_ => SourceConfig {
			placement: StorePlacement::InLibrary,
			identify_content: false,
			..library.config().await.settings.adding.resolve(overrides)
		},
	};
	context
		.volume_index()
		.set_source_config(id, settings.clone())
		.await
		.map_err(|e| ActionError::Internal(format!("could not save the source's settings: {e}")))?;
	if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
		context
			.volume_index()
			.set_source_name(id, name)
			.await
			.map_err(|e| ActionError::Internal(format!("could not save the source's name: {e}")))?;
	}
	// Agents move and delete objects only in a versioned bucket, so say at
	// tracking time which this is; the check runs again before each one.
	let versioned = match volume.backend.as_ref() {
		Some(backend) => backend.deletes_are_recoverable().await.unwrap_or(false),
		None => false,
	};
	tracing::info!(
		source = %id,
		root = %root.display(),
		versioned,
		"tracked a bucket source"
	);
	if !versioned {
		tracing::warn!(
			root = %root.display(),
			"the bucket does not keep object versions, so agents cannot move or delete in it until versioning is enabled"
		);
	}
	let job_id = dispatch_source_walk(library, context, id, root.clone(), url.key.is_empty(), true)
		.await
		.map_err(|e| ActionError::Internal(format!("could not start the bucket's listing: {e}")))?;
	Ok(TrackSourceOutput {
		id,
		name: context.volume_index().source_name(id).unwrap_or_default(),
		root,
		volume_uuid: Some(volume.id),
		whole_volume: url.key.is_empty(),
		settings,
		store_path: context.volume_index().store_dir(id),
		catalog_reused: existed,
		job_id: Some(job_id),
	})
}

/// Dispatch the walk and the follow-up hashing pass for a registered source.
///
/// Shared by explicit tracking and by the discovery pass's coverage heal, so
/// both honor the persisted capture policy, source retention, and the store
/// wiring the same way. `announce` distinguishes a person tracking a source
/// from a background repair.
///
/// The store is marked walk-unfinished before anything is queued, so a walk
/// that never starts, whether the mark's own write, the job row, or the
/// daemon fails first, leaves the same evidence as one that stopped partway,
/// and the coverage heal walks the source again. A refusal to walk, such as
/// the directory an unmounted drive left behind, is an error too, and leaves
/// the same mark where the store can be written without touching the root.
pub(crate) async fn dispatch_source_walk(
	library: &Arc<crate::library::Library>,
	context: &Arc<CoreContext>,
	id: Uuid,
	root: PathBuf,
	whole_volume: bool,
	announce: bool,
) -> anyhow::Result<uuid::Uuid> {
	// Whatever the stored state says, the directory left behind by an
	// unmounted drive is never walked as the drive.
	if let Some(reason) = context.volume_index().dispatch_refusal(&root) {
		// A store kept in the library is marked so the heal walks the source
		// once the refusal clears. One kept on the source is left closed:
		// opening it would write into the directory being refused, and a
		// source that never finished a walk has no record count, which the
		// heal already treats as unfinished.
		let in_library = context
			.volume_index()
			.store_dir(id)
			.is_some_and(|dir| !dir.starts_with(&root));
		if in_library {
			if let Some(store) = context.volume_index().store_for(&root).await {
				if store.root() == root {
					store.begin_walk().await?;
				}
			}
		}
		anyhow::bail!("{reason}");
	}

	// A walk with nowhere to write would index into memory only. Where the
	// store cannot open, the registry's missing record count is what tells
	// the heal this source never finished a walk.
	let store = context.volume_index().store_for(&root).await;
	if store.is_none() {
		if let Some(dir) = context.volume_index().store_dir(id) {
			anyhow::bail!("source store at {} could not be opened", dir.display());
		}
	}
	if let Some(store) = store.as_ref().filter(|store| store.root() == root) {
		store.begin_walk().await?;
	}

	let source_config = context.volume_index().source_config(id).unwrap_or_default();
	let unfiltered = source_config.unfiltered;

	let walk = context.volume_index().prepare_walk(&root).await;

	let sd_path = SdPath::indexed(&crate::device::get_current_device_slug(), root.clone());

	let mut config = crate::ops::indexing::job::IndexerJobConfig::new(
		sd_path,
		IndexScope::Recursive,
		whole_volume,
	);
	config.announce = announce;
	// A bucket is listed unfiltered, so the listing sees every object and an
	// object it misses is one that is gone.
	if unfiltered || config.path.is_cloud() {
		config.rule_toggles = RuleToggles::none();
	}
	// What the rules hold back is still on the drive, and a source that reports
	// a size missing its excluded directories is reporting the wrong size.
	config.retention = crate::ops::indexing::summary::Retention::source();

	let mut job = IndexerJob::new(config);
	// Entries from a previous pass that this one will not revisit would
	// otherwise linger in the arena as files that no longer exist.
	job.set_walk(walk, true);
	if let Some(store) = store {
		job.set_source_store(store);
	}

	// The walk is the long pole and the row already exists, so this answers now
	// and the job reports against the source it just made.
	let handle = match library.jobs().dispatch(job).await {
		Ok(handle) => handle,
		Err(e) => {
			// The claim went with the job, so the root does not read as being
			// indexed and the heal does not pass it over.
			tracing::error!(source = %id, %e, "could not start the source's walk");
			return Err(e.into());
		}
	};
	let job_id = handle.id().0;

	// Hashing reads the records the walk writes, so it starts when the walk
	// completes. The job queue runs a LOW job as soon as a worker is free, and
	// one dispatched beside the walk finds an empty store and finishes. A walk
	// that fails or is cancelled leaves hashing to the next track. A source
	// added without content identification gets its walk and nothing after.
	// The offline copy, when the source keeps one, is refreshed as soon as
	// the walk lands rather than waiting for the cadence.
	let library = library.clone();
	let context = context.clone();
	tokio::spawn(async move {
		if handle.wait().await.is_err() {
			return;
		}
		if source_config.placement == StorePlacement::OnSource && source_config.keep_offline_copy {
			crate::service::mounts::offline::sync_soon(context, id);
		}
		if !source_config.identify_content {
			return;
		}
		if let Err(e) = library
			.jobs()
			.dispatch_with_priority(
				crate::ops::indexing::content_identity::ContentIdentityJob::new(root),
				crate::infra::job::types::JobPriority::LOW,
				None,
			)
			.await
		{
			tracing::warn!(source = %id, %e, "could not start content identification");
		}
	});

	Ok(job_id)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn input(path: &str) -> TrackSourceInput {
		TrackSourceInput {
			path: PathBuf::from(path),
			name: None,
			overrides: AddOverrides::default(),
		}
	}

	/// The wire shape stays what the CLI and the modal send today: a path
	/// and an optional name, with every override optional on top.
	#[test]
	fn an_input_without_overrides_takes_the_defaults() {
		let input: TrackSourceInput =
			serde_json::from_str(r#"{"path":"/Volumes/Archive","name":null}"#).unwrap();
		assert_eq!(input.overrides, AddOverrides::default());

		let input: TrackSourceInput = serde_json::from_str(
			r#"{"path":"/Volumes/Archive","name":"Archive","overrides":{"placement":"on_source","unfiltered":true}}"#,
		)
		.unwrap();
		assert_eq!(input.overrides.placement, Some(StorePlacement::OnSource));
		assert_eq!(input.overrides.unfiltered, Some(true));
		assert_eq!(input.overrides.keep_offline_copy, None);
	}

	#[test]
	fn a_relative_root_is_refused() {
		// A source's root is resolved against a volume mount point, and a
		// relative path has no fixed meaning to resolve.
		assert!(TrackSourceAction::from_input(input("Documents")).is_err());
	}

	#[test]
	fn an_absolute_root_is_accepted() {
		let root = if cfg!(windows) {
			r"D:\Archive"
		} else {
			"/Volumes/Archive"
		};
		assert!(TrackSourceAction::from_input(input(root)).is_ok());
	}
}
