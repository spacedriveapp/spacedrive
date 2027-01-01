//! The volumes Spacedrive may create files on. Every one, except in a test
//! build: see the `sd-volume-guard` crate.

pub use sd_volume_guard::*;

#[cfg(test)]
mod tests {
	use crate::volume::{
		error::VolumeError,
		speed,
		types::{MountType, Volume, VolumeFingerprint},
		utils,
	};
	use uuid::Uuid;

	/// Most unit tests build their core with no config file, so with the
	/// default one, which has detection on. This is that config with
	/// networking off, so the test announces nothing.
	#[tokio::test]
	async fn a_default_config_core_leaves_other_disks_alone() {
		let data = tempfile::tempdir().expect("data dir");
		let mut config = crate::config::AppConfig::default_with_dir(data.path().to_path_buf());
		config.services.networking_enabled = false;
		config.save().expect("config");
		let core = crate::Core::new(data.path().to_path_buf())
			.await
			.expect("core");
		assert!(
			core.volumes.has_detected(),
			"the default config detects volumes"
		);

		// Stands in for a disk no test supplied: the directory of the test
		// binary is outside the temporary directory.
		let binary = std::env::current_exe().expect("test binary");
		let disk = tempfile::tempdir_in(binary.parent().expect("parent")).expect("stand-in disk");
		let mut volume = Volume::new(
			Uuid::new_v4(),
			VolumeFingerprint::from_primary_volume(disk.path(), Uuid::new_v4()),
			"Stand-in".to_string(),
			disk.path().to_path_buf(),
		);
		volume.mount_type = MountType::External;

		let speed_test = speed::run_speed_test(&volume).await;
		assert!(
			matches!(speed_test, Err(VolumeError::PermissionDenied(_))),
			"the speed test was not refused: {speed_test:?}"
		);
		assert_eq!(
			utils::read_or_create_dotfile_sync(disk.path(), Uuid::new_v4(), None),
			None
		);
		assert_eq!(std::fs::read_dir(disk.path()).expect("read").count(), 0);

		core.shutdown().await.expect("shutdown");
	}
}
