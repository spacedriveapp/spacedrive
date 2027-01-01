//! A test run must not write to the disks of the machine it runs on.
//!
//! Detection creates an ID file on external volumes and speed-tests the ones it
//! finds. Here a directory under cargo's target directory stands in for a disk
//! the test did not supply: it is outside the temporary directory, so a write
//! the guard failed to stop lands in the build output and nowhere else.

mod helpers;

use std::{path::Path, sync::Arc};

use helpers::{IndexingHarnessBuilder, TestConfigBuilder};
use sd_core::{
	library::Library,
	volume::{
		error::VolumeError,
		types::{MountType, Volume, VolumeFingerprint},
		utils,
	},
	Core,
};
use uuid::Uuid;

const ID_FILE: &str = ".spacedrive-volume-id";

fn external_volume(core: &Core, mount_point: &Path) -> Volume {
	let mut volume = Volume::new(
		core.context.device_manager.device_id().expect("device"),
		VolumeFingerprint::from_primary_volume(mount_point, Uuid::new_v4()),
		"Stand-in".to_string(),
		mount_point.to_path_buf(),
	);
	volume.mount_type = MountType::External;
	volume
}

/// Speed test and track `mount_point` through a running core. A core with
/// detection on drops volumes it did not detect at each refresh, so register
/// again if one lands between the two calls.
async fn speed_test_and_track(
	core: &Core,
	library: &Arc<Library>,
	mount_point: &Path,
) -> Result<(), VolumeError> {
	let volume = external_volume(core, mount_point);
	let speed_test = loop {
		core.volumes.register_cloud_volume(volume.clone()).await;
		match core.volumes.run_speed_test(&volume.fingerprint).await {
			Err(VolumeError::NotFound(_)) => continue,
			other => break other,
		}
	};
	loop {
		core.volumes.register_cloud_volume(volume.clone()).await;
		match core
			.volumes
			.track_volume(library, &volume.fingerprint, None)
			.await
		{
			Err(VolumeError::NotFound(_)) => continue,
			other => {
				other.expect("track");
				break;
			}
		}
	}
	speed_test
}

/// Neither the calls detection makes nor the ones a person makes may create a
/// file on a volume the test did not supply.
async fn assert_not_written(core: &Core, library: &Arc<Library>) {
	let disk = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("stand-in disk");
	let device_id = Uuid::new_v4();

	let speed_test = speed_test_and_track(core, library, disk.path()).await;
	assert!(
		matches!(speed_test, Err(VolumeError::PermissionDenied(_))),
		"the speed test was not refused: {speed_test:?}"
	);
	assert_eq!(
		utils::read_or_create_dotfile_sync(disk.path(), device_id, None),
		None
	);
	assert_eq!(
		utils::read_or_create_dotfile(disk.path(), device_id, None).await,
		None
	);
	assert_eq!(
		std::fs::read_dir(disk.path()).expect("read").count(),
		0,
		"something was written to the stand-in disk"
	);
}

/// The same calls still write to a volume the test did supply.
#[tokio::test]
async fn only_supplied_volumes_are_written() {
	let data_dir = tempfile::tempdir().expect("data dir");
	TestConfigBuilder::new(data_dir.path().to_path_buf())
		.build()
		.expect("config");
	let core = Core::new(data_dir.path().to_path_buf())
		.await
		.expect("core");
	assert!(!core.volumes.has_detected(), "this core has detection off");
	let library = core
		.libraries
		.create_library("Write guard", None, core.context.clone())
		.await
		.expect("library");

	assert_not_written(&core, &library).await;

	let supplied = tempfile::tempdir().expect("supplied volume");
	speed_test_and_track(&core, &library, supplied.path())
		.await
		.expect("speed test");
	assert!(supplied.path().join(ID_FILE).is_file());

	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// The harness turns detection on, so this core sees every disk of the machine.
#[tokio::test]
async fn a_harness_core_leaves_other_disks_alone() {
	let harness = IndexingHarnessBuilder::new("volume_write_guard")
		.disable_watcher()
		.build()
		.await
		.expect("harness");
	assert!(harness.core.volumes.has_detected(), "detection ran");

	assert_not_written(&harness.core, &harness.library).await;

	harness.shutdown().await.expect("shutdown");
}
