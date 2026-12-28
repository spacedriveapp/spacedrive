//! Volume speed testing functionality

use crate::volume::{
	error::{VolumeError, VolumeResult},
	types::{MountType, Volume, VolumeType},
};
use std::{
	io,
	path::{Path, PathBuf},
	time::Instant,
};
use tokio::{
	fs::{File, OpenOptions},
	io::{AsyncReadExt, AsyncWriteExt},
	time::{timeout, Duration},
};
use tracing::{debug, instrument, warn};
use uuid::Uuid;

/// Configuration for speed tests
#[derive(Debug, Clone)]
pub struct SpeedTestConfig {
	/// Size of the test file in megabytes
	pub file_size_mb: usize,
	/// Timeout for the test in seconds
	pub timeout_secs: u64,
	/// Number of test iterations for averaging
	pub iterations: usize,
}

impl Default for SpeedTestConfig {
	fn default() -> Self {
		Self {
			file_size_mb: 10,
			timeout_secs: 30,
			iterations: 1,
		}
	}
}

/// Result of a speed test
#[derive(Debug, Clone)]
pub struct SpeedTestResult {
	/// Write speed in MB/s
	pub write_speed_mbps: f64,
	/// Read speed in MB/s
	pub read_speed_mbps: f64,
	/// Total time taken for the test
	pub duration_secs: f64,
}

/// Maximum number of unique names tried (for dirs and files separately) before giving up.
const MAX_NAME_ATTEMPTS: usize = 3;

/// Prefix of every entry the speed test creates.
const NAME_PREFIX: &str = ".spacedrive-speedtest-";

type UuidSource = Box<dyn Fn() -> Uuid + Send + Sync>;
type FileHook = Box<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// Injection points. Production uses [`Seams::production`]; tests replace them.
struct Seams {
	/// Source of the UUID used in every generated name.
	next_uuid: UuidSource,
	/// Directory used for system volumes.
	temp_dir: PathBuf,
	/// Force creation of the unique directory to fail (exercises the root fallback).
	fail_dir_create: bool,
	/// Called with the path of each file right after this run created it.
	after_file_created: Option<FileHook>,
}

impl Seams {
	fn production() -> Self {
		Self {
			next_uuid: Box::new(Uuid::new_v4),
			temp_dir: std::env::temp_dir(),
			fail_dir_create: false,
			after_file_created: None,
		}
	}
}

/// Run a speed test on the given volume
#[instrument(skip(volume), fields(volume_name = %volume.name))]
pub async fn run_speed_test(volume: &Volume) -> VolumeResult<(u64, u64)> {
	run_speed_test_with_config(volume, SpeedTestConfig::default()).await
}

/// Run a speed test with custom configuration
#[instrument(skip(volume, config), fields(volume_name = %volume.name))]
pub async fn run_speed_test_with_config(
	volume: &Volume,
	config: SpeedTestConfig,
) -> VolumeResult<(u64, u64)> {
	if !volume.is_mounted {
		return Err(VolumeError::NotMounted(volume.name.clone()));
	}

	if volume.is_read_only {
		return Err(VolumeError::ReadOnly(volume.name.clone()));
	}

	run_speed_test_inner(
		&volume.mount_point,
		&volume.mount_type,
		&config,
		&Seams::production(),
	)
	.await
}

async fn run_speed_test_inner(
	volume_path: &Path,
	mount_type: &MountType,
	config: &SpeedTestConfig,
	seams: &Seams,
) -> VolumeResult<(u64, u64)> {
	debug!("Starting speed test with config: {:?}", config);

	let mut location = TestLocation::new(volume_path, mount_type, seams).await?;
	let result = perform_speed_test(&mut location, config, seams).await;

	// Clean up on every path (success, I/O error, timeout). Drop also covers
	// panics and cancellation.
	location.cleanup();
	let result = result?;

	debug!(
		"Speed test completed: {:.2} MB/s write, {:.2} MB/s read",
		result.write_speed_mbps, result.read_speed_mbps
	);

	Ok((
		result.read_speed_mbps as u64,
		result.write_speed_mbps as u64,
	))
}

/// Helper for managing test files and directories.
///
/// A resource is recorded only after this run created it, and cleanup removes
/// only recorded resources.
struct TestLocation {
	/// Directory new files are created in.
	base: PathBuf,
	/// Directory created by this run, if any.
	owned_dir: Option<PathBuf>,
	/// Files created by this run that still exist.
	owned_files: Vec<PathBuf>,
}

impl TestLocation {
	async fn new(volume_path: &Path, mount_type: &MountType, seams: &Seams) -> VolumeResult<Self> {
		match mount_type {
			MountType::System => Ok(Self {
				base: seams.temp_dir.clone(),
				owned_dir: None,
				owned_files: Vec::new(),
			}),
			_ => {
				let mut location = Self {
					base: volume_path.to_path_buf(),
					owned_dir: None,
					owned_files: Vec::new(),
				};
				match create_unique_dir(volume_path, seams).await {
					Ok(dir) => {
						location.base = dir.clone();
						location.owned_dir = Some(dir);
					}
					Err(e) => {
						// Root fallback: a unique file directly in the volume root.
						warn!("Could not create speed test directory, using volume root: {e}");
					}
				}
				Ok(location)
			}
		}
	}

	/// Exclusively create a uniquely named file in the base directory.
	async fn create_file(&mut self, seams: &Seams) -> VolumeResult<(File, PathBuf)> {
		for _ in 0..MAX_NAME_ATTEMPTS {
			let path = self
				.base
				.join(format!("{NAME_PREFIX}{}.tmp", (seams.next_uuid)()));
			match OpenOptions::new()
				.write(true)
				.create_new(true)
				.open(&path)
				.await
			{
				Ok(file) => {
					self.owned_files.push(path.clone());
					if let Some(hook) = &seams.after_file_created {
						hook(&path)?;
					}
					return Ok((file, path));
				}
				Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
				Err(e) => return Err(e.into()),
			}
		}
		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			"could not find an unused speed test file name",
		)
		.into())
	}

	/// Remove owned files only (between iterations).
	fn cleanup_files(&mut self) {
		for file in self.owned_files.drain(..) {
			if let Err(e) = std::fs::remove_file(&file) {
				if e.kind() != io::ErrorKind::NotFound {
					warn!("Failed to remove test file {}: {}", file.display(), e);
				}
			}
		}
	}

	/// Remove only what this run created. Never recursive; a non-empty owned
	/// directory is left in place.
	fn cleanup(&mut self) {
		self.cleanup_files();

		if let Some(dir) = self.owned_dir.take() {
			if let Err(e) = std::fs::remove_dir(&dir) {
				warn!(
					"Failed to remove test directory {} (left in place): {}",
					dir.display(),
					e
				);
			}
		}
	}
}

impl Drop for TestLocation {
	fn drop(&mut self) {
		self.cleanup();
	}
}

/// Exclusively create a uniquely named directory inside `parent`.
async fn create_unique_dir(parent: &Path, seams: &Seams) -> io::Result<PathBuf> {
	if seams.fail_dir_create {
		return Err(io::Error::other("injected directory creation failure"));
	}
	for _ in 0..MAX_NAME_ATTEMPTS {
		let path = parent.join(format!("{NAME_PREFIX}{}", (seams.next_uuid)()));
		match tokio::fs::create_dir(&path).await {
			Ok(()) => return Ok(path),
			Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
			Err(e) => return Err(e),
		}
	}
	Err(io::Error::new(
		io::ErrorKind::AlreadyExists,
		"could not find an unused speed test directory name",
	))
}

/// Perform the actual speed test
async fn perform_speed_test(
	location: &mut TestLocation,
	config: &SpeedTestConfig,
	seams: &Seams,
) -> VolumeResult<SpeedTestResult> {
	let test_data = generate_test_data(config.file_size_mb);
	let timeout_duration = Duration::from_secs(config.timeout_secs);

	let mut write_speeds = Vec::new();
	let mut read_speeds = Vec::new();
	let overall_start = Instant::now();

	for iteration in 0..config.iterations {
		debug!(
			"Speed test iteration {}/{}",
			iteration + 1,
			config.iterations
		);

		let (mut file, path) = location.create_file(seams).await?;

		// Write test
		let write_speed = timeout(timeout_duration, perform_write_test(&mut file, &test_data))
			.await
			.map_err(|_| VolumeError::Timeout)??;
		drop(file);

		write_speeds.push(write_speed);

		// Read test
		let read_speed = timeout(timeout_duration, perform_read_test(&path, test_data.len()))
			.await
			.map_err(|_| VolumeError::Timeout)??;

		read_speeds.push(read_speed);

		// Remove this iteration's file (owned) before the next one
		if iteration < config.iterations - 1 {
			location.cleanup_files();
		}
	}

	let avg_write_speed = write_speeds.iter().sum::<f64>() / write_speeds.len() as f64;
	let avg_read_speed = read_speeds.iter().sum::<f64>() / read_speeds.len() as f64;

	Ok(SpeedTestResult {
		write_speed_mbps: avg_write_speed,
		read_speed_mbps: avg_read_speed,
		duration_secs: overall_start.elapsed().as_secs_f64(),
	})
}

/// Generate test data for speed testing
fn generate_test_data(size_mb: usize) -> Vec<u8> {
	let size_bytes = size_mb * 1024 * 1024;

	// Use a pattern instead of zeros to avoid compression optimizations
	let pattern = b"SpacedriveSpeedTest0123456789ABCDEF";
	let mut data = Vec::with_capacity(size_bytes);

	for i in 0..size_bytes {
		data.push(pattern[i % pattern.len()]);
	}

	data
}

/// Perform write speed test on a file this run created
async fn perform_write_test(file: &mut File, data: &[u8]) -> VolumeResult<f64> {
	let start = Instant::now();

	file.write_all(data).await?;
	file.sync_all().await?; // Ensure data is written to disk

	let duration = start.elapsed();
	let speed_mbps = (data.len() as f64 / 1024.0 / 1024.0) / duration.as_secs_f64();

	Ok(speed_mbps)
}

/// Perform read speed test
async fn perform_read_test(file_path: &Path, expected_size: usize) -> VolumeResult<f64> {
	let start = Instant::now();

	let mut file = File::open(file_path).await?;
	let mut buffer = Vec::with_capacity(expected_size);
	file.read_to_end(&mut buffer).await?;

	let duration = start.elapsed();
	let speed_mbps = (buffer.len() as f64 / 1024.0 / 1024.0) / duration.as_secs_f64();

	Ok(speed_mbps)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::volume::{
		types::{DiskType, FileSystem},
		VolumeFingerprint,
	};
	use std::{
		collections::{BTreeMap, VecDeque},
		sync::{
			atomic::{AtomicUsize, Ordering},
			Arc, Mutex,
		},
		time::SystemTime,
	};
	use tempfile::TempDir;

	#[derive(Debug, PartialEq)]
	enum Entry {
		File(Vec<u8>, SystemTime),
		Dir,
		Link(PathBuf),
	}

	/// Snapshot a tree without following symlinks (bytes + mtime for files).
	fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
		fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Entry>) {
			for entry in std::fs::read_dir(dir).unwrap() {
				let path = entry.unwrap().path();
				let rel = path.strip_prefix(root).unwrap().to_path_buf();
				let meta = std::fs::symlink_metadata(&path).unwrap();
				if meta.file_type().is_symlink() {
					out.insert(rel, Entry::Link(std::fs::read_link(&path).unwrap()));
				} else if meta.is_dir() {
					out.insert(rel, Entry::Dir);
					walk(root, &path, out);
				} else {
					out.insert(
						rel,
						Entry::File(std::fs::read(&path).unwrap(), meta.modified().unwrap()),
					);
				}
			}
		}
		let mut out = BTreeMap::new();
		walk(root, root, &mut out);
		out
	}

	fn small_config() -> SpeedTestConfig {
		SpeedTestConfig {
			file_size_mb: 1,
			timeout_secs: 10,
			iterations: 1,
		}
	}

	async fn run(volume: &Path, mount_type: MountType, seams: Seams) -> VolumeResult<(u64, u64)> {
		run_speed_test_inner(volume, &mount_type, &small_config(), &seams).await
	}

	/// UUIDs from `first` in order, then random ones.
	fn sequence(first: Vec<Uuid>) -> UuidSource {
		let queue = Mutex::new(VecDeque::from(first));
		Box::new(move || {
			queue
				.lock()
				.unwrap()
				.pop_front()
				.unwrap_or_else(Uuid::new_v4)
		})
	}

	fn write_legacy_fixtures(volume: &Path) {
		std::fs::create_dir_all(volume.join("tmp/nested")).unwrap();
		std::fs::write(volume.join("tmp/nested/user.txt"), b"precious").unwrap();
		std::fs::create_dir_all(volume.join(".spacedrive_temp")).unwrap();
		std::fs::write(volume.join(".spacedrive_temp/keep.bin"), b"keep").unwrap();
		std::fs::write(volume.join("test_write_permissions"), b"user data 1").unwrap();
		std::fs::write(volume.join("spacedrive_speed_test.tmp"), b"user data 2").unwrap();
	}

	#[tokio::test]
	async fn test_speed_test_config() {
		let config = SpeedTestConfig::default();
		assert_eq!(config.file_size_mb, 10);
		assert_eq!(config.timeout_secs, 30);
		assert_eq!(config.iterations, 1);
	}

	#[tokio::test]
	async fn test_generate_test_data() {
		let data = generate_test_data(1); // 1MB
		assert_eq!(data.len(), 1024 * 1024);

		// Verify pattern is not all zeros
		assert!(data.iter().any(|&b| b != 0));
	}

	#[tokio::test]
	async fn normal_run_leaves_nothing_behind() {
		let vol = TempDir::new().unwrap();
		run(vol.path(), MountType::External, Seams::production())
			.await
			.unwrap();
		assert!(snapshot(vol.path()).is_empty());
	}

	#[tokio::test]
	async fn multiple_iterations_leave_nothing_behind() {
		let vol = TempDir::new().unwrap();
		let config = SpeedTestConfig {
			iterations: 3,
			..small_config()
		};
		run_speed_test_inner(
			vol.path(),
			&MountType::External,
			&config,
			&Seams::production(),
		)
		.await
		.unwrap();
		assert!(snapshot(vol.path()).is_empty());
	}

	#[tokio::test]
	async fn legacy_names_survive_unchanged() {
		let vol = TempDir::new().unwrap();
		write_legacy_fixtures(vol.path());
		let before = snapshot(vol.path());

		run(vol.path(), MountType::External, Seams::production())
			.await
			.unwrap();

		assert_eq!(before, snapshot(vol.path()));
	}

	#[tokio::test]
	async fn legacy_names_survive_in_root_fallback() {
		let vol = TempDir::new().unwrap();
		write_legacy_fixtures(vol.path());
		let before = snapshot(vol.path());

		let seams = Seams {
			fail_dir_create: true,
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		assert_eq!(before, snapshot(vol.path()));
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn legacy_symlinks_and_outside_targets_untouched() {
		use std::os::unix::fs::symlink;

		let vol = TempDir::new().unwrap();
		let outside = TempDir::new().unwrap();
		let target_dir = outside.path().join("target_dir");
		std::fs::create_dir_all(&target_dir).unwrap();
		std::fs::write(target_dir.join("inside.txt"), b"outside dir data").unwrap();
		let target_file = outside.path().join("target_file");
		std::fs::write(&target_file, b"outside file data").unwrap();

		symlink(&target_dir, vol.path().join("tmp")).unwrap();
		symlink(&target_dir, vol.path().join(".spacedrive_temp")).unwrap();
		symlink(&target_file, vol.path().join("test_write_permissions")).unwrap();
		symlink(&target_file, vol.path().join("spacedrive_speed_test.tmp")).unwrap();
		// Dangling symlink target must not be created either.
		let dangling = outside.path().join("dangling_target");
		symlink(&dangling, vol.path().join("dangling")).unwrap();

		let vol_before = snapshot(vol.path());
		let out_before = snapshot(outside.path());

		run(vol.path(), MountType::External, Seams::production())
			.await
			.unwrap();
		let seams = Seams {
			fail_dir_create: true,
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		assert_eq!(vol_before, snapshot(vol.path()));
		assert_eq!(out_before, snapshot(outside.path()));
		assert!(!dangling.exists());
	}

	#[cfg(unix)]
	#[tokio::test]
	async fn symlink_at_generated_names_is_not_followed() {
		use std::os::unix::fs::symlink;

		let vol = TempDir::new().unwrap();
		let outside = TempDir::new().unwrap();
		let target = outside.path().join("target");
		std::fs::write(&target, b"outside data").unwrap();
		let u = Uuid::new_v4();
		// Symlinks sitting exactly where the generator will point.
		symlink(outside.path(), vol.path().join(format!("{NAME_PREFIX}{u}"))).unwrap();
		symlink(&target, vol.path().join(format!("{NAME_PREFIX}{u}.tmp"))).unwrap();
		let vol_before = snapshot(vol.path());
		let out_before = snapshot(outside.path());

		let seams = Seams {
			next_uuid: Box::new(move || u),
			..Seams::production()
		};
		assert!(run(vol.path(), MountType::External, seams).await.is_err());

		assert_eq!(vol_before, snapshot(vol.path()));
		assert_eq!(out_before, snapshot(outside.path()));
	}

	#[tokio::test]
	async fn forced_collision_retries_with_fresh_name() {
		let vol = TempDir::new().unwrap();
		let u = Uuid::new_v4();
		let colliding = vol.path().join(format!("{NAME_PREFIX}{u}"));
		std::fs::create_dir_all(colliding.join("sub")).unwrap();
		std::fs::write(colliding.join("sub/user.txt"), b"mine").unwrap();
		let before = snapshot(vol.path());

		let seams = Seams {
			next_uuid: sequence(vec![u]),
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		assert_eq!(before, snapshot(vol.path()));
	}

	#[tokio::test]
	async fn forced_collision_gives_up_after_three_attempts() {
		let vol = TempDir::new().unwrap();
		let u = Uuid::new_v4();
		let dir = vol.path().join(format!("{NAME_PREFIX}{u}"));
		std::fs::create_dir_all(&dir).unwrap();
		std::fs::write(dir.join("user.txt"), b"mine").unwrap();
		let file = vol.path().join(format!("{NAME_PREFIX}{u}.tmp"));
		std::fs::write(&file, b"user file").unwrap();
		let before = snapshot(vol.path());

		let calls = Arc::new(AtomicUsize::new(0));
		let counter = calls.clone();
		let seams = Seams {
			next_uuid: Box::new(move || {
				counter.fetch_add(1, Ordering::SeqCst);
				u
			}),
			..Seams::production()
		};
		let result = run(vol.path(), MountType::External, seams).await;

		assert!(result.is_err());
		// 3 directory attempts, then 3 file attempts in the root fallback.
		assert_eq!(calls.load(Ordering::SeqCst), 6);
		assert_eq!(before, snapshot(vol.path()));
	}

	#[tokio::test]
	async fn failure_after_create_cleans_owned_resources_only() {
		let vol = TempDir::new().unwrap();
		write_legacy_fixtures(vol.path());
		let before = snapshot(vol.path());

		let created = Arc::new(Mutex::new(Vec::new()));
		let seen = created.clone();
		let seams = Seams {
			after_file_created: Some(Box::new(move |p| {
				assert!(p.exists());
				seen.lock().unwrap().push(p.to_path_buf());
				Err(io::Error::other("injected failure"))
			})),
			..Seams::production()
		};
		let result = run(vol.path(), MountType::External, seams).await;

		assert!(result.is_err());
		let created = created.lock().unwrap();
		assert_eq!(created.len(), 1);
		assert!(!created[0].exists());
		assert_eq!(before, snapshot(vol.path()));
	}

	#[tokio::test]
	async fn failure_after_create_in_root_fallback_removes_owned_file() {
		let vol = TempDir::new().unwrap();
		write_legacy_fixtures(vol.path());
		let before = snapshot(vol.path());

		let created = Arc::new(Mutex::new(Vec::new()));
		let seen = created.clone();
		let seams = Seams {
			fail_dir_create: true,
			after_file_created: Some(Box::new(move |p| {
				seen.lock().unwrap().push(p.to_path_buf());
				Err(io::Error::other("injected failure"))
			})),
			..Seams::production()
		};
		assert!(run(vol.path(), MountType::External, seams).await.is_err());

		let created = created.lock().unwrap();
		assert_eq!(created.len(), 1);
		// The only file created is directly in the volume root.
		assert_eq!(created[0].parent().unwrap(), vol.path());
		assert_eq!(before, snapshot(vol.path()));
	}

	#[tokio::test]
	async fn root_fallback_creates_only_an_owned_file() {
		let vol = TempDir::new().unwrap();
		let created = Arc::new(Mutex::new(Vec::new()));
		let seen = created.clone();
		let root = vol.path().to_path_buf();
		let seams = Seams {
			fail_dir_create: true,
			after_file_created: Some(Box::new(move |p| {
				// At this moment the root holds exactly the owned file, no dirs.
				let names: Vec<_> = std::fs::read_dir(&root)
					.unwrap()
					.map(|e| e.unwrap().path())
					.collect();
				assert_eq!(names, vec![p.to_path_buf()]);
				seen.lock().unwrap().push(p.to_path_buf());
				Ok(())
			})),
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		assert_eq!(created.lock().unwrap().len(), 1);
		assert!(snapshot(vol.path()).is_empty());
	}

	#[tokio::test]
	async fn system_mount_uses_unique_file_and_preserves_existing() {
		let temp = TempDir::new().unwrap();
		write_legacy_fixtures(temp.path());
		let before = snapshot(temp.path());

		let seams = Seams {
			temp_dir: temp.path().to_path_buf(),
			..Seams::production()
		};
		run(temp.path(), MountType::System, seams).await.unwrap();

		assert_eq!(before, snapshot(temp.path()));
	}

	#[tokio::test]
	async fn owned_dir_with_extra_file_is_left_in_place() {
		let vol = TempDir::new().unwrap();
		let seams = Seams {
			after_file_created: Some(Box::new(|p| {
				std::fs::write(p.parent().unwrap().join("extra.txt"), b"extra")?;
				Ok(())
			})),
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		let after = snapshot(vol.path());
		// Only the owned dir and the extra file remain; the owned file is gone.
		assert_eq!(after.len(), 2);
		let (dir, entry) = after.iter().next().unwrap();
		assert_eq!(*entry, Entry::Dir);
		assert!(dir.to_string_lossy().starts_with(NAME_PREFIX));
		let (extra, entry) = after.iter().nth(1).unwrap();
		assert_eq!(extra, &dir.join("extra.txt"));
		assert!(matches!(entry, Entry::File(b, _) if b == b"extra"));
	}

	#[tokio::test]
	async fn test_full_speed_test() {
		let temp_dir = TempDir::new().unwrap();

		let device_id = uuid::Uuid::new_v4();
		let mount_path = temp_dir.path().to_path_buf();
		let fingerprint = VolumeFingerprint::from_primary_volume(&mount_path, device_id);
		let now = chrono::Utc::now();

		let volume = Volume {
			id: uuid::Uuid::new_v4(),
			fingerprint,
			cloud_identifier: None,
			cloud_config: None,
			device_id,
			name: "Test Volume".to_string(),
			library_id: None,
			is_tracked: false,
			mount_point: mount_path.clone(),
			mount_points: vec![mount_path],
			volume_type: VolumeType::External,
			mount_type: MountType::External,
			disk_type: DiskType::Unknown,
			file_system: FileSystem::Other("test".to_string()),
			total_capacity: 1000000000,
			available_space: 500000000,
			is_read_only: false,
			is_mounted: true,
			locked: false,
			hardware_id: None,
			backend: None,
			apfs_container: None,
			container_volume_id: None,
			path_mappings: Vec::new(),
			is_user_visible: true,
			auto_track_eligible: false,
			read_speed_mbps: None,
			write_speed_mbps: None,
			created_at: now,
			updated_at: now,
			last_seen_at: now,
			total_files: None,
			total_directories: None,
			unique_bytes: None,
			indexed_bytes: None,
			last_stats_update: None,
			display_name: Some("Test Volume".to_string()),
			is_favorite: false,
			color: None,
			icon: None,
			error_message: None,
			supports_block_cloning: false,
		};

		let config = SpeedTestConfig {
			file_size_mb: 1, // Small test file
			timeout_secs: 10,
			iterations: 1,
		};

		let result = run_speed_test_with_config(&volume, config).await;
		assert!(result.is_ok());

		let (read_speed, write_speed) = result.unwrap();
		assert!(read_speed > 0);
		assert!(write_speed > 0);
	}
}
