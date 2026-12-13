//! Linux-specific volume detection helpers

use crate::common::redact::redact_url_credentials;
use crate::volume::{
	classification::{get_classifier, VolumeDetectionInfo},
	error::{VolumeError, VolumeResult},
	fs::zfs,
	types::{DiskType, FileSystem, MountType, Volume, VolumeDetectionConfig, VolumeFingerprint},
	utils,
};
use std::path::PathBuf;
use std::process::Command;
use tokio::task;
use tracing::debug;
use uuid::Uuid;

/// Mount information from /proc/mounts or df output
#[derive(Debug, Clone)]
pub struct MountInfo {
	pub device: String,
	pub mount_point: String,
	pub filesystem_type: String,
	pub total_bytes: u64,
	pub available_bytes: u64,
}

/// Detect Linux volumes using df command
pub async fn detect_volumes(
	device_id: Uuid,
	config: &VolumeDetectionConfig,
) -> VolumeResult<Vec<Volume>> {
	let config = config.clone(); // Clone to move into async block
	task::spawn_blocking(move || {
		let (df_text, block_size) = run_df_command()?;
		parse_df_output(&df_text, block_size, device_id, &config)
	})
	.await
	.map_err(|e| VolumeError::platform(format!("Task join error: {}", e)))?
}

/// Run `df` in `C` locale without human-readable suffixes so numbers never depend on locale.
fn run_df_command() -> VolumeResult<(String, u64)> {
	// Prefer exact 1-byte blocks with POSIX single-line output (-P) and filesystem type (-T).
	let exact_bytes = Command::new("df")
		.env("LC_ALL", "C")
		.args(["-B1", "-P", "-T"])
		.output()
		.map_err(|e| VolumeError::platform(format!("Failed to run df: {}", e)))?;

	if exact_bytes.status.success() {
		return Ok((String::from_utf8_lossy(&exact_bytes.stdout).into_owned(), 1));
	}

	// Fall back to POSIX 1024-byte blocks for minimal `df` implementations (e.g. BusyBox) without -B1.
	let kilobytes = Command::new("df")
		.env("LC_ALL", "C")
		.args(["-k", "-P", "-T"])
		.output()
		.map_err(|e| VolumeError::platform(format!("Failed to run df: {}", e)))?;

	if !kilobytes.status.success() {
		return Err(VolumeError::platform("df command failed"));
	}

	Ok((
		String::from_utf8_lossy(&kilobytes.stdout).into_owned(),
		1024,
	))
}

fn parse_df_output(
	df_text: &str,
	block_size: u64,
	device_id: Uuid,
	config: &VolumeDetectionConfig,
) -> VolumeResult<Vec<Volume>> {
	let mut volumes = Vec::new();

	for line in df_text.lines().skip(1) {
		if let Some(volume) = parse_df_line(line, block_size, device_id, config)? {
			volumes.push(volume);
		}
	}

	Ok(volumes)
}

/// Parse a single df output line into a Volume
fn parse_df_line(
	line: &str,
	block_size: u64,
	device_id: Uuid,
	config: &VolumeDetectionConfig,
) -> VolumeResult<Option<Volume>> {
	let Some((
		[filesystem_device, filesystem_type, size_str, _used_str, available_str, _capacity],
		mount_point,
	)) = utils::split_df_columns(line)
	else {
		return Ok(None);
	};

	// Skip system filesystems unless requested
	if !config.include_system && utils::is_system_filesystem(filesystem_device) {
		return Ok(None);
	}

	// Skip virtual filesystems unless requested
	if !config.include_virtual && utils::is_virtual_filesystem(filesystem_type) {
		return Ok(None);
	}

	let mount_path = PathBuf::from(mount_point);

	let total_bytes = utils::parse_df_block_count(size_str, block_size)?;
	let available_bytes = utils::parse_df_block_count(available_str, block_size)?;

	let name = if mount_point == "/" {
		"Root".to_string()
	} else {
		mount_path
			.file_name()
			.unwrap_or_default()
			.to_string_lossy()
			.to_string()
	};

	let mount_type = determine_mount_type(mount_point, filesystem_device, filesystem_type);
	let disk_type = detect_disk_type_linux(filesystem_device)?;
	let file_system = utils::parse_filesystem_type(filesystem_type);
	let volume_type = classify_volume(&mount_path, &file_system, &name);

	// Determine if volume should be user-visible
	let is_user_visible = should_be_user_visible_linux(&mount_path, filesystem_type);

	// Auto-track eligibility: only user-visible primary/user-data volumes
	let auto_track_eligible = is_user_visible
		&& matches!(
			volume_type,
			crate::volume::types::VolumeType::Primary | crate::volume::types::VolumeType::UserData
		);

	// Generate stable fingerprint based on volume type
	let fingerprint = match volume_type {
		crate::volume::types::VolumeType::External => {
			// Try to read/create dotfile for external volumes
			if let Some(spacedrive_id) =
				utils::read_or_create_dotfile_sync(&mount_path, device_id, None)
			{
				VolumeFingerprint::from_external_volume(spacedrive_id)
			} else {
				// Dotfile unavailable (read-only or full volume): derive
				// identity from the filesystem itself so the fingerprint
				// survives remounts and other machines
				utils::external_volume_fallback_fingerprint(
					&mount_path,
					Some(filesystem_device),
					&file_system,
					total_bytes,
				)
			}
		}
		crate::volume::types::VolumeType::Network => {
			// Use filesystem device as backend identifier for network volumes
			VolumeFingerprint::from_network_volume(filesystem_device, &mount_path.to_string_lossy())
		}
		_ => {
			// Primary, UserData, Secondary, System, Virtual, Unknown
			// All use stable mount_point + device_id
			VolumeFingerprint::from_primary_volume(&mount_path, device_id)
		}
	};

	let mut volume = Volume::new(device_id, fingerprint, name.clone(), mount_path);

	volume.mount_type = mount_type;
	volume.volume_type = volume_type;
	volume.disk_type = disk_type;
	volume.file_system = file_system;
	volume.total_capacity = total_bytes;
	volume.available_space = available_bytes;
	volume.is_read_only = false;
	volume.hardware_id = Some(redact_url_credentials(filesystem_device).into_owned());
	volume.is_user_visible = is_user_visible;
	volume.auto_track_eligible = auto_track_eligible;

	Ok(Some(volume))
}

/// A volume for a ZFS dataset that is not in the mount table.
///
/// Nothing inside the dataset can be read, so there is no identity file to
/// fingerprint it by and the stable mount-point derivation is used whatever
/// the dataset would classify as once mounted. A tracked dataset is matched
/// to its row by mount point at refresh, which is where the row's own
/// fingerprint takes over.
pub fn volume_for_unmounted_dataset(
	dataset: &crate::volume::fs::zfs::ZfsDatasetInfo,
	device_id: Uuid,
) -> Option<Volume> {
	let mount_path = dataset.mount_point.clone()?;
	let mount_point = mount_path.to_string_lossy().into_owned();
	let name = mount_path
		.file_name()
		.unwrap_or_default()
		.to_string_lossy()
		.to_string();
	let file_system = FileSystem::ZFS;
	let volume_type = classify_volume(&mount_path, &file_system, &name);
	let is_user_visible = should_be_user_visible_linux(&mount_path, "zfs");
	let auto_track_eligible = is_user_visible
		&& matches!(
			volume_type,
			crate::volume::types::VolumeType::Primary | crate::volume::types::VolumeType::UserData
		);
	let fingerprint = VolumeFingerprint::from_primary_volume(&mount_path, device_id);

	let mut volume = Volume::new(device_id, fingerprint, name, mount_path);
	volume.mount_type = determine_mount_type(&mount_point, &dataset.name, "zfs");
	volume.volume_type = volume_type;
	volume.file_system = file_system;
	volume.total_capacity = dataset.used_bytes.saturating_add(dataset.available_bytes);
	volume.available_space = dataset.available_bytes;
	volume.hardware_id = Some(dataset.name.clone());
	volume.is_user_visible = is_user_visible;
	volume.auto_track_eligible = auto_track_eligible;
	volume.is_mounted = false;
	volume.locked = dataset.locked;
	Some(volume)
}

/// Determine whether a Linux volume should be visible to the user in
/// the default UI view.
///
/// We still track hidden volumes internally (fingerprints remain stable,
/// locations can be added via path), but by default the user should only
/// see their own data drives — not OS/system mounts, nested app volumes,
/// or virtual filesystems.
fn should_be_user_visible_linux(mount_point: &std::path::Path, filesystem_type: &str) -> bool {
	if utils::is_virtual_filesystem(filesystem_type) {
		return false;
	}

	if utils::is_system_mount_point(mount_point) {
		debug!("VISIBILITY: Hiding system mount: {}", mount_point.display());
		return false;
	}

	if utils::is_nested_app_mount(mount_point) {
		debug!(
			"VISIBILITY: Hiding nested app mount: {}",
			mount_point.display()
		);
		return false;
	}

	true
}

/// Classify a volume using the platform-specific classifier
fn classify_volume(
	mount_point: &PathBuf,
	file_system: &FileSystem,
	name: &str,
) -> crate::volume::types::VolumeType {
	let classifier = get_classifier();
	let detection_info = VolumeDetectionInfo {
		mount_point: mount_point.clone(),
		file_system: file_system.clone(),
		total_bytes_capacity: 0, // We don't have this info yet in some contexts
		is_removable: None,      // Would need additional detection
		is_network_drive: None,  // Would need additional detection
		device_model: None,      // Would need additional detection
	};

	classifier.classify(&detection_info)
}

/// Detect disk type (SSD vs HDD) using Linux /sys filesystem
fn detect_disk_type_linux(device: &str) -> VolumeResult<DiskType> {
	// Try to detect using /sys/block/*/queue/rotational
	if let Some(device_name) = device.strip_prefix("/dev/") {
		let base_device = device_name.trim_end_matches(char::is_numeric);
		let rotational_path = format!("/sys/block/{}/queue/rotational", base_device);

		if let Ok(contents) = std::fs::read_to_string(rotational_path) {
			return match contents.trim() {
				"0" => Ok(DiskType::SSD),
				"1" => Ok(DiskType::HDD),
				_ => Ok(DiskType::Unknown),
			};
		}
	}

	Ok(DiskType::Unknown)
}

/// Where desktops and administrators mount drives that come and go: udisks2
/// uses `/run/media/<user>` on Fedora and Arch and `/media/<user>` on Debian
/// derivatives, and `/mnt` is the conventional manual mount root.
const REMOVABLE_MOUNT_PREFIXES: [&str; 3] = ["/run/media/", "/media/", "/mnt/"];

/// Determine mount type based on mount point and device.
///
/// A mount is System only when its path is a system path or it is a dataset
/// on a system ZFS pool. Anything else that is not removable or network is
/// User, so a data disk or a ZFS dataset mounted at its own path is never
/// mistaken for the operating system.
fn determine_mount_type(mount_point: &str, device: &str, filesystem_type: &str) -> MountType {
	if filesystem_type == "zfs"
		&& zfs::is_system_zfs_pool(device.split('/').next().unwrap_or(device))
	{
		return MountType::System;
	}
	if device.starts_with("//") || device.contains("nfs") {
		return MountType::Network;
	}
	if REMOVABLE_MOUNT_PREFIXES
		.iter()
		.any(|prefix| mount_point.starts_with(prefix))
	{
		return MountType::External;
	}
	if utils::is_system_mount_point(std::path::Path::new(mount_point)) {
		return MountType::System;
	}
	MountType::User
}

/// Parse /proc/mounts for detailed mount information
pub async fn parse_proc_mounts() -> VolumeResult<Vec<MountInfo>> {
	task::spawn_blocking(|| {
		let contents = std::fs::read_to_string("/proc/mounts")
			.map_err(|e| VolumeError::platform(format!("Failed to read /proc/mounts: {}", e)))?;

		let mut mounts = Vec::new();

		for line in contents.lines() {
			let parts: Vec<&str> = line.split_whitespace().collect();
			if parts.len() >= 3 {
				let device = parts[0].to_string();
				let mount_point = parts[1].to_string();
				let filesystem_type = parts[2].to_string();

				// Skip virtual filesystems
				if utils::is_virtual_filesystem(&filesystem_type) {
					continue;
				}

				// Get size information using statvfs
				let (total_bytes, available_bytes) = get_filesystem_space(&mount_point)?;

				mounts.push(MountInfo {
					device,
					mount_point,
					filesystem_type,
					total_bytes,
					available_bytes,
				});
			}
		}

		Ok(mounts)
	})
	.await
	.map_err(|e| VolumeError::platform(format!("Task join error: {}", e)))?
}

/// Get filesystem space using statvfs
fn get_filesystem_space(mount_point: &str) -> VolumeResult<(u64, u64)> {
	use std::ffi::CString;
	use std::mem;

	let path = CString::new(mount_point)
		.map_err(|e| VolumeError::platform(format!("Invalid path: {}", e)))?;

	unsafe {
		let mut statvfs: libc::statvfs = mem::zeroed();
		if libc::statvfs(path.as_ptr(), &mut statvfs) == 0 {
			let total_bytes = statvfs.f_blocks * statvfs.f_frsize;
			let available_bytes = statvfs.f_bavail * statvfs.f_frsize;
			Ok((total_bytes, available_bytes))
		} else {
			Ok((0, 0))
		}
	}
}

/// Create a Volume from MountInfo
pub fn create_volume_from_mount(mount: MountInfo, device_id: Uuid) -> VolumeResult<Volume> {
	let mount_path = PathBuf::from(&mount.mount_point);
	let file_system = utils::parse_filesystem_type(&mount.filesystem_type);

	let name = if mount.mount_point == "/" {
		"Root".to_string()
	} else {
		mount_path
			.file_name()
			.unwrap_or_default()
			.to_string_lossy()
			.to_string()
	};

	let mount_type =
		determine_mount_type(&mount.mount_point, &mount.device, &mount.filesystem_type);
	let disk_type = detect_disk_type_linux(&mount.device)?;
	let volume_type = classify_volume(&mount_path, &file_system, &name);

	let is_user_visible = should_be_user_visible_linux(&mount_path, &mount.filesystem_type);
	let auto_track_eligible = is_user_visible
		&& matches!(
			volume_type,
			crate::volume::types::VolumeType::Primary | crate::volume::types::VolumeType::UserData
		);

	// Generate stable fingerprint based on volume type
	let fingerprint = match volume_type {
		crate::volume::types::VolumeType::External => {
			// Try to read/create dotfile for external volumes
			if let Some(spacedrive_id) =
				utils::read_or_create_dotfile_sync(&mount_path, device_id, None)
			{
				VolumeFingerprint::from_external_volume(spacedrive_id)
			} else {
				// Dotfile unavailable (read-only or full volume): derive
				// identity from the filesystem itself so the fingerprint
				// survives remounts and other machines
				utils::external_volume_fallback_fingerprint(
					&mount_path,
					Some(&mount.device),
					&file_system,
					mount.total_bytes,
				)
			}
		}
		crate::volume::types::VolumeType::Network => {
			// Use device as backend identifier for network volumes
			VolumeFingerprint::from_network_volume(&mount.device, &mount_path.to_string_lossy())
		}
		_ => {
			// Primary, UserData, Secondary, System, Virtual, Unknown
			// All use stable mount_point + device_id
			VolumeFingerprint::from_primary_volume(&mount_path, device_id)
		}
	};

	let mut volume = Volume::new(device_id, fingerprint, name.clone(), mount_path);

	volume.mount_type = mount_type;
	volume.volume_type = volume_type;
	volume.disk_type = disk_type;
	volume.file_system = file_system;
	volume.total_capacity = mount.total_bytes;
	volume.available_space = mount.available_bytes;
	volume.is_read_only = false;
	volume.hardware_id = Some(redact_url_credentials(&mount.device).into_owned());
	volume.is_user_visible = is_user_visible;
	volume.auto_track_eligible = auto_track_eligible;

	Ok(volume)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn udisks2_mounts_under_run_media_are_external() {
		assert_eq!(
			determine_mount_type("/run/media/alice/USB", "/dev/sdb1", "vfat"),
			MountType::External
		);
	}

	#[test]
	fn mounts_under_media_are_external() {
		assert_eq!(
			determine_mount_type("/media/alice/Backup", "/dev/sdc1", "exfat"),
			MountType::External
		);
	}

	#[test]
	fn mounts_under_mnt_are_external() {
		assert_eq!(
			determine_mount_type("/mnt/archive", "/dev/sdd1", "ext4"),
			MountType::External
		);
		assert_eq!(
			determine_mount_type("/mnt/tank", "tank", "zfs"),
			MountType::External
		);
	}

	#[test]
	fn system_paths_are_system() {
		for mount_point in ["/", "/boot", "/boot/efi", "/home", "/var", "/run/user/1000"] {
			assert_eq!(
				determine_mount_type(mount_point, "/dev/nvme0n1p2", "ext4"),
				MountType::System,
				"{mount_point}"
			);
		}
	}

	#[test]
	fn network_mounts_are_network() {
		assert_eq!(
			determine_mount_type("/srv/share", "//nas/share", "cifs"),
			MountType::Network
		);
	}

	#[test]
	fn a_data_disk_at_its_own_path_is_user() {
		assert_eq!(
			determine_mount_type("/data2", "/dev/sde1", "xfs"),
			MountType::User
		);
	}

	#[test]
	fn zfs_datasets_off_the_system_pool_are_not_system() {
		assert_eq!(
			determine_mount_type("/tank/photos", "tank/photos", "zfs"),
			MountType::User
		);
		assert_eq!(
			determine_mount_type("/mnt/tank/footage", "tank/footage", "zfs"),
			MountType::External
		);
	}

	#[test]
	fn zfs_datasets_on_a_system_pool_are_system() {
		assert_eq!(
			determine_mount_type("/", "rpool/ROOT/ubuntu", "zfs"),
			MountType::System
		);
		assert_eq!(
			determine_mount_type("/home/alice", "rpool/USERDATA/alice", "zfs"),
			MountType::System
		);
		assert_eq!(
			determine_mount_type("/mnt/boot-pool", "boot-pool", "zfs"),
			MountType::System
		);
	}

	#[test]
	fn parse_df_output_parses_exact_bytes_and_skips_virtual_filesystems() {
		let df = "\
Filesystem     Type     1B-blocks         Used    Available Capacity Mounted on
tmpfs          tmpfs    838860800            0    838860800       0% /run
/dev/nvme0n1p2 ext4  1000204886016 400000000000 550000000000      43% /
/dev/sda1      xfs   2000000000000 100000000000 1900000000000      5% /data2
";
		let volumes =
			parse_df_output(df, 1, Uuid::new_v4(), &VolumeDetectionConfig::default()).unwrap();
		assert_eq!(volumes.len(), 2);

		assert_eq!(volumes[0].mount_point, PathBuf::from("/"));
		assert_eq!(volumes[0].total_capacity, 1_000_204_886_016);
		assert_eq!(volumes[0].available_space, 550_000_000_000);

		assert_eq!(volumes[1].mount_point, PathBuf::from("/data2"));
		assert_eq!(volumes[1].total_capacity, 2_000_000_000_000);
		assert_eq!(volumes[1].available_space, 1_900_000_000_000);
	}

	#[test]
	fn parse_df_output_handles_1k_blocks_dash_and_spaces_in_mount_point() {
		let temp = tempfile::tempdir().unwrap();
		let spaced_mount = temp.path().join("My  External Drive");
		std::fs::create_dir(&spaced_mount).unwrap();

		let df = format!(
			"Filesystem     Type 1024-blocks Used Available Capacity Mounted on\n\
			 /dev/sdb1      exfat   1048576  262144    786432      25% {}\n\
			 //nas/share    cifs          -       -         -       - /srv/share\n",
			spaced_mount.display()
		);
		let volumes =
			parse_df_output(&df, 1024, Uuid::new_v4(), &VolumeDetectionConfig::default()).unwrap();
		assert_eq!(volumes.len(), 2);

		assert_eq!(volumes[0].mount_point, spaced_mount);
		assert_eq!(volumes[0].total_capacity, 1_048_576 * 1024);
		assert_eq!(volumes[0].available_space, 786_432 * 1024);

		assert_eq!(volumes[1].mount_point, PathBuf::from("/srv/share"));
		assert_eq!(volumes[1].total_capacity, 0);
		assert_eq!(volumes[1].available_space, 0);
	}
}
