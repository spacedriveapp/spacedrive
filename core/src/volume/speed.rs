//! Volume speed testing functionality

use crate::volume::{
	error::{VolumeError, VolumeResult},
	types::{MountType, Volume, VolumeType},
};
use std::{
	fs::OpenOptions,
	future::Future,
	io,
	path::{Path, PathBuf},
	sync::{Arc, Mutex, MutexGuard, PoisonError},
	time::Instant,
};
use tokio::{
	fs::File,
	io::{AsyncReadExt, AsyncWriteExt},
	task::{spawn_blocking, JoinError},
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

/// Longest the caller waits for a cleanup, between iterations and at the end.
///
/// The caller holds the volume manager's write lock, so this is kept far below
/// the per-phase I/O timeout: a healthy drive removes one file and one empty
/// directory well within it. It bounds only the await. A removal that is still
/// running when it expires cannot be cancelled and carries on in the
/// background, holding its ledger reference.
///
/// This is not a ceiling on how long that lock is held. With the default config
/// the bounded waits total 95 s per iteration, plus unbounded directory create
/// and synchronous Drop cleanup.
const CLEANUP_WAIT: Duration = Duration::from_secs(5);

type UuidSource = Box<dyn Fn() -> Uuid + Send + Sync>;
type PathHook = Arc<dyn Fn(&Path) + Send + Sync>;
type FileHook = Arc<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// Injection points. Production uses [`Seams::production`]; tests replace them.
///
/// Every hook runs on the thread that does the matching operation, or, for the
/// write and read hooks, on a blocking thread just before it.
struct Seams {
	/// Source of the UUID used in every generated name.
	next_uuid: UuidSource,
	/// Directory used for system volumes.
	temp_dir: PathBuf,
	/// Force creation of the unique directory to fail (exercises the root fallback).
	fail_dir_create: bool,
	/// Called before each attempt to create the unique directory.
	before_dir_create: Option<PathHook>,
	/// Called after this run created and recorded the directory.
	after_dir_created: Option<PathHook>,
	/// Called before each attempt to create a file.
	before_file_create: Option<PathHook>,
	/// Called after this run created a file and before it recorded it.
	before_file_record: Option<PathHook>,
	/// Called after this run created and recorded a file.
	after_file_created: Option<FileHook>,
	/// Called before the write test, while the file is open.
	before_write: Option<PathHook>,
	/// Called before the read test.
	before_read: Option<PathHook>,
	/// Called before each removal call. An error stands in for that call
	/// failing.
	before_remove: Option<FileHook>,
	/// See [`CLEANUP_WAIT`].
	cleanup_wait: Duration,
}

impl Seams {
	fn production() -> Self {
		Self {
			next_uuid: Box::new(Uuid::new_v4),
			temp_dir: std::env::temp_dir(),
			fail_dir_create: false,
			before_dir_create: None,
			after_dir_created: None,
			before_file_create: None,
			before_file_record: None,
			after_file_created: None,
			before_write: None,
			before_read: None,
			before_remove: None,
			cleanup_wait: CLEANUP_WAIT,
		}
	}
}

/// Run a speed test on the given volume
///
/// The volume manager holds its volumes write lock across this call. Directory
/// create and the synchronous Drop backstop run under it with no time limit.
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

	let location = TestLocation::new(volume_path, mount_type, seams).await?;
	let result = perform_speed_test(&location, config, seams).await;

	// Clean up on every path (success, I/O error, timeout). Drop also covers
	// panics and cancellation.
	location.finish(seams.cleanup_wait).await;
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

/// Paths this run created and has not yet tried to remove.
///
/// Shared by [`TestLocation`] and every operation on the test volume. Those
/// operations are not cancelled: after a timeout or a dropped future they still
/// run to completion. Each one holds the ledger until it has finished and closed
/// its handle, so a path created late is still recorded, and dropping the last
/// reference removes it.
///
/// Each path gets one removal call. It is taken off the ledger before the call
/// and never put back: once a name has been deleted or replaced it is no longer
/// ours, and checking it first would not close the gap before a removal by path.
/// Whatever that call cannot remove is logged and left in place. That includes a
/// directory still holding a file that is being written or removed (where
/// deletion of an open file is deferred, as on some Windows filesystems and
/// NFS) or that was created but not yet recorded.
///
/// [`CLEANUP_WAIT`] does not cover the synchronous Drop backstop, which is
/// unbounded and runs while the caller holds the volumes write lock.
#[derive(Default)]
struct Ledger {
	paths: Mutex<Recorded>,
	/// [`Seams::before_remove`].
	before_remove: Option<FileHook>,
}

#[derive(Default)]
struct Recorded {
	dir: Option<PathBuf>,
	files: Vec<PathBuf>,
}

impl Ledger {
	fn recorded(&self) -> MutexGuard<'_, Recorded> {
		self.paths.lock().unwrap_or_else(PoisonError::into_inner)
	}

	/// Make the single removal call for a path already taken off the ledger.
	fn remove_once(&self, path: &Path, remove: fn(&Path) -> io::Result<()>) -> io::Result<()> {
		if let Some(hook) = &self.before_remove {
			hook(path)?;
		}
		remove(path)
	}

	/// Remove recorded files.
	fn remove_files(&self) {
		// The lock is not held during I/O.
		let files = std::mem::take(&mut self.recorded().files);
		for file in files {
			match self.remove_once(&file, |path| std::fs::remove_file(path)) {
				Ok(()) => {}
				Err(e) if e.kind() == io::ErrorKind::NotFound => {}
				Err(e) => {
					warn!(
						"Failed to remove test file {} (left in place): {}",
						file.display(),
						e
					);
				}
			}
		}
	}

	/// Remove only what this run created. Never recursive; a non-empty owned
	/// directory is left in place.
	fn remove_all(&self) {
		self.remove_files();

		let dir = self.recorded().dir.take();
		if let Some(dir) = dir {
			match self.remove_once(&dir, |path| std::fs::remove_dir(path)) {
				Ok(()) => {}
				Err(e) if e.kind() == io::ErrorKind::NotFound => {}
				Err(e) => {
					warn!(
						"Failed to remove test directory {} (left in place): {}",
						dir.display(),
						e
					);
				}
			}
		}
	}
}

impl Drop for Ledger {
	fn drop(&mut self) {
		self.remove_all();
	}
}

/// The outcome of a spawned operation, re-raising its panic.
fn joined<T>(result: Result<io::Result<T>, JoinError>) -> io::Result<T> {
	match result {
		Ok(result) => result,
		Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
		Err(e) => Err(io::Error::other(e)),
	}
}

/// Run blocking filesystem work off the async workers. Dropping the returned
/// future does not stop the work.
async fn blocking<T: Send + 'static>(
	work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
	joined(spawn_blocking(work).await)
}

/// Run async file I/O on its own task. Dropping the returned future does not
/// drop the I/O part way, so `work` keeps its handle until it is done. The task
/// holds `ledger` past that and releases it on a blocking thread, because a last
/// drop removes files.
async fn detached<T: Send + 'static>(
	ledger: Arc<Ledger>,
	work: impl Future<Output = io::Result<T>> + Send + 'static,
) -> io::Result<T> {
	let task = tokio::spawn(async move {
		let result = work.await;
		let released = blocking(move || {
			drop(ledger);
			Ok(())
		})
		.await;
		result.and_then(|value| released.map(|()| value))
	});
	joined(task.await)
}

/// Wait at most `limit` for a cleanup. Past that it carries on in the
/// background, so a stalled drive does not hold up the caller.
async fn bounded_cleanup(limit: Duration, work: impl FnOnce() + Send + 'static) {
	let work = blocking(move || {
		work();
		Ok(())
	});
	match timeout(limit, work).await {
		Ok(Ok(())) => {}
		Ok(Err(e)) => warn!("Speed test cleanup was cancelled: {e}"),
		Err(_) => warn!("Speed test cleanup is still running in the background"),
	}
}

/// A file this run created. Field order matters: the handle closes before the
/// ledger reference is released.
struct OwnedFile {
	file: File,
	ledger: Arc<Ledger>,
}

/// Helper for managing test files and directories.
///
/// A resource is recorded only after this run created it, and cleanup removes
/// only recorded resources.
struct TestLocation {
	/// Directory new files are created in.
	base: PathBuf,
	/// What this run created.
	ledger: Arc<Ledger>,
	/// Set once [`TestLocation::finish`] has taken over cleanup.
	finished: bool,
}

impl TestLocation {
	async fn new(volume_path: &Path, mount_type: &MountType, seams: &Seams) -> VolumeResult<Self> {
		let mut location = Self {
			base: volume_path.to_path_buf(),
			ledger: Arc::new(Ledger {
				paths: Mutex::default(),
				before_remove: seams.before_remove.clone(),
			}),
			finished: false,
		};
		match mount_type {
			MountType::System => location.base = seams.temp_dir.clone(),
			_ if !crate::volume::write_guard::permits(volume_path) => {
				return Err(VolumeError::PermissionDenied(format!(
					"test build: {} is not a volume this test created",
					volume_path.display()
				)));
			}
			// Directory create is unbounded: no timeout covers it, and the caller
			// holds the volumes write lock.
			_ => match create_unique_dir(volume_path, &location.ledger, seams).await {
				Ok(dir) => location.base = dir,
				Err(e) => {
					// Root fallback: a unique file directly in the volume root.
					warn!("Could not create speed test directory, using volume root: {e}");
				}
			},
		}
		Ok(location)
	}

	/// Exclusively create a uniquely named file in the base directory.
	async fn create_file(&self, seams: &Seams) -> VolumeResult<(OwnedFile, PathBuf)> {
		for _ in 0..MAX_NAME_ATTEMPTS {
			let path = self
				.base
				.join(format!("{NAME_PREFIX}{}.tmp", (seams.next_uuid)()));
			let ledger = self.ledger.clone();
			let before = seams.before_file_create.clone();
			let before_record = seams.before_file_record.clone();
			let after = seams.after_file_created.clone();
			let target = path.clone();
			// The path is recorded on the thread that creates it, so ownership
			// survives a caller that has stopped waiting.
			let created = blocking(move || {
				if let Some(hook) = before {
					hook(&target);
				}
				let file = match OpenOptions::new()
					.write(true)
					.create_new(true)
					.open(&target)
				{
					Ok(file) => file,
					Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
					Err(e) => return Err(e),
				};
				if let Some(hook) = before_record {
					hook(&target);
				}
				let owned = OwnedFile {
					file: File::from_std(file),
					ledger,
				};
				owned.ledger.recorded().files.push(target.clone());
				if let Some(hook) = after {
					hook(&target)?;
				}
				Ok(Some(owned))
			})
			.await?;
			if let Some(owned) = created {
				return Ok((owned, path));
			}
		}
		Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			"could not find an unused speed test file name",
		)
		.into())
	}

	/// Remove owned files only (between iterations).
	async fn remove_files(&self, limit: Duration) {
		let ledger = self.ledger.clone();
		bounded_cleanup(limit, move || ledger.remove_files()).await;
	}

	/// Normal-path cleanup, off the async workers.
	async fn finish(mut self, limit: Duration) {
		let ledger = self.ledger.clone();
		self.finished = true;
		// Release this reference first, so a last drop with paths still recorded
		// happens on the blocking thread.
		drop(self);
		bounded_cleanup(limit, move || ledger.remove_all()).await;
	}
}

/// Backstop for panics and cancellation. It runs synchronously, with no time
/// limit, while the caller still holds the volumes write lock.
impl Drop for TestLocation {
	fn drop(&mut self) {
		if !self.finished {
			self.ledger.remove_all();
		}
	}
}

/// Exclusively create a uniquely named directory inside `parent` and record it.
async fn create_unique_dir(
	parent: &Path,
	ledger: &Arc<Ledger>,
	seams: &Seams,
) -> io::Result<PathBuf> {
	if seams.fail_dir_create {
		return Err(io::Error::other("injected directory creation failure"));
	}
	for _ in 0..MAX_NAME_ATTEMPTS {
		let path = parent.join(format!("{NAME_PREFIX}{}", (seams.next_uuid)()));
		let ledger = ledger.clone();
		let before = seams.before_dir_create.clone();
		let after = seams.after_dir_created.clone();
		let target = path.clone();
		let created = blocking(move || {
			if let Some(hook) = before {
				hook(&target);
			}
			match std::fs::create_dir(&target) {
				Ok(()) => {
					ledger.recorded().dir = Some(target.clone());
					if let Some(hook) = after {
						hook(&target);
					}
					Ok(true)
				}
				Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
				Err(e) => Err(e),
			}
		})
		.await?;
		if created {
			return Ok(path);
		}
	}
	Err(io::Error::new(
		io::ErrorKind::AlreadyExists,
		"could not find an unused speed test directory name",
	))
}

/// Perform the actual speed test
async fn perform_speed_test(
	location: &TestLocation,
	config: &SpeedTestConfig,
	seams: &Seams,
) -> VolumeResult<SpeedTestResult> {
	let test_data = Arc::new(generate_test_data(config.file_size_mb));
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

		// Bounded on its own, so it is not part of the write timing.
		let (file, path) = timeout(timeout_duration, location.create_file(seams))
			.await
			.map_err(|_| VolumeError::Timeout)??;

		// Write test
		let write = perform_write_test(file, path.clone(), test_data.clone(), seams);
		let write_speed = timeout(timeout_duration, write)
			.await
			.map_err(|_| VolumeError::Timeout)??;

		write_speeds.push(write_speed);

		// Read test
		let read = perform_read_test(path, test_data.len(), location.ledger.clone(), seams);
		let read_speed = timeout(timeout_duration, read)
			.await
			.map_err(|_| VolumeError::Timeout)??;

		read_speeds.push(read_speed);

		// Remove this iteration's file (owned) before the next one
		if iteration < config.iterations - 1 {
			location.remove_files(seams.cleanup_wait).await;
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

/// Perform write speed test on a file this run created, then close it.
///
/// Both tests measure chunked `tokio::fs` I/O. Results are stored and shown next
/// to earlier ones, so changing how they are measured would make them
/// incomparable.
async fn perform_write_test(
	owned: OwnedFile,
	path: PathBuf,
	data: Arc<Vec<u8>>,
	seams: &Seams,
) -> VolumeResult<f64> {
	let before = seams.before_write.clone();
	let ledger = owned.ledger.clone();
	Ok(detached(ledger, write_file(owned, path, data, before)).await?)
}

/// Takes the whole [`OwnedFile`], so its ledger reference lives as long as the
/// handle.
async fn write_file(
	mut owned: OwnedFile,
	path: PathBuf,
	data: Arc<Vec<u8>>,
	before: Option<PathHook>,
) -> io::Result<f64> {
	if let Some(hook) = before {
		blocking(move || {
			hook(&path);
			Ok(())
		})
		.await?;
	}
	let start = Instant::now();

	owned.file.write_all(&data).await?;
	// A failed write is reported by the next write or flush, not by `sync_all`.
	owned.file.flush().await?;
	owned.file.sync_all().await?; // Ensure data is written to disk

	let duration = start.elapsed();
	Ok((data.len() as f64 / 1024.0 / 1024.0) / duration.as_secs_f64())
}

/// Perform read speed test
async fn perform_read_test(
	file_path: PathBuf,
	expected_size: usize,
	ledger: Arc<Ledger>,
	seams: &Seams,
) -> VolumeResult<f64> {
	let before = seams.before_read.clone();
	Ok(detached(ledger, read_file(file_path, expected_size, before)).await?)
}

async fn read_file(
	file_path: PathBuf,
	expected_size: usize,
	before: Option<PathHook>,
) -> io::Result<f64> {
	if let Some(hook) = before {
		let target = file_path.clone();
		blocking(move || {
			hook(&target);
			Ok(())
		})
		.await?;
	}
	let start = Instant::now();

	let mut file = File::open(&file_path).await?;
	let mut buffer = Vec::with_capacity(expected_size);
	file.read_to_end(&mut buffer).await?;

	let duration = start.elapsed();
	Ok((buffer.len() as f64 / 1024.0 / 1024.0) / duration.as_secs_f64())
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
	use tokio::sync::mpsc;

	#[derive(Debug, PartialEq)]
	enum Entry {
		File(Vec<u8>, SystemTime),
		Dir,
		Link(PathBuf),
	}

	/// Snapshot a tree without following symlinks (bytes + mtime for files).
	fn snapshot(root: &Path) -> BTreeMap<PathBuf, Entry> {
		try_snapshot(root).unwrap()
	}

	fn try_snapshot(root: &Path) -> io::Result<BTreeMap<PathBuf, Entry>> {
		fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Entry>) -> io::Result<()> {
			for entry in std::fs::read_dir(dir)? {
				let path = entry?.path();
				let rel = path.strip_prefix(root).unwrap().to_path_buf();
				let meta = std::fs::symlink_metadata(&path)?;
				if meta.file_type().is_symlink() {
					out.insert(rel, Entry::Link(std::fs::read_link(&path)?));
				} else if meta.is_dir() {
					out.insert(rel, Entry::Dir);
					walk(root, &path, out)?;
				} else {
					out.insert(rel, Entry::File(std::fs::read(&path)?, meta.modified()?));
				}
			}
			Ok(())
		}
		let mut out = BTreeMap::new();
		walk(root, root, &mut out)?;
		Ok(out)
	}

	/// Whether `root` is empty, for polling while a background cleanup runs. An
	/// entry that vanishes during the walk means "not yet". So does access
	/// denied on Windows, which reports it for an entry whose deletion is
	/// pending. Any other error fails the test.
	fn is_emptied(root: &Path) -> bool {
		match try_snapshot(root) {
			Ok(tree) => tree.is_empty(),
			Err(e) if e.kind() == io::ErrorKind::NotFound => false,
			Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => false,
			Err(e) => panic!("snapshot of {} failed: {e}", root.display()),
		}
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
		// A dangling symlink at the first generated file name must not create
		// its target.
		let u = Uuid::new_v4();
		let dangling = outside.path().join("dangling_target");
		symlink(&dangling, vol.path().join(format!("{NAME_PREFIX}{u}.tmp"))).unwrap();

		let vol_before = snapshot(vol.path());
		let out_before = snapshot(outside.path());

		run(vol.path(), MountType::External, Seams::production())
			.await
			.unwrap();
		// The root fallback takes its first UUID for the file, so it hits the link.
		let seams = Seams {
			fail_dir_create: true,
			next_uuid: sequence(vec![u]),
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
	async fn forced_file_collision_retries_with_fresh_name() {
		let vol = TempDir::new().unwrap();
		let u = Uuid::new_v4();
		let colliding = vol.path().join(format!("{NAME_PREFIX}{u}.tmp"));
		std::fs::write(&colliding, b"user file").unwrap();
		let before = snapshot(vol.path());

		let created = Arc::new(Mutex::new(Vec::new()));
		let seen = created.clone();
		let seams = Seams {
			fail_dir_create: true,
			next_uuid: sequence(vec![u]),
			after_file_created: Some(Arc::new(move |p: &Path| {
				seen.lock().unwrap().push(p.to_path_buf());
				Ok(())
			})),
			..Seams::production()
		};
		run(vol.path(), MountType::External, seams).await.unwrap();

		let created = created.lock().unwrap();
		assert_eq!(created.len(), 1);
		assert_ne!(created[0], colliding);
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
			after_file_created: Some(Arc::new(move |p: &Path| {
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
			after_file_created: Some(Arc::new(move |p: &Path| {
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
			after_file_created: Some(Arc::new(move |p: &Path| {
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
		let vol = TempDir::new().unwrap();
		let temp = TempDir::new().unwrap();
		write_legacy_fixtures(temp.path());
		let vol_before = snapshot(vol.path());
		let temp_before = snapshot(temp.path());

		let created = Arc::new(Mutex::new(Vec::new()));
		let seen = created.clone();
		let seams = Seams {
			temp_dir: temp.path().to_path_buf(),
			after_file_created: Some(Arc::new(move |p: &Path| {
				seen.lock().unwrap().push(p.to_path_buf());
				Ok(())
			})),
			..Seams::production()
		};
		run(vol.path(), MountType::System, seams).await.unwrap();

		let created = created.lock().unwrap();
		assert_eq!(created.len(), 1);
		assert_eq!(created[0].parent().unwrap(), temp.path());
		assert_eq!(vol_before, snapshot(vol.path()));
		assert_eq!(temp_before, snapshot(temp.path()));
	}

	#[tokio::test]
	async fn owned_dir_with_extra_file_is_left_in_place() {
		let vol = TempDir::new().unwrap();
		let seams = Seams {
			after_file_created: Some(Arc::new(|p: &Path| {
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

	/// Test side of a hook that blocks its thread until released.
	struct Gate {
		entered: mpsc::UnboundedReceiver<PathBuf>,
		release: std::sync::mpsc::Sender<()>,
	}

	impl Gate {
		async fn entered(&mut self) -> PathBuf {
			next(&mut self.entered).await
		}

		fn release(&self) {
			self.release.send(()).unwrap();
		}
	}

	fn gate() -> (PathHook, Gate) {
		let (entered_tx, entered) = mpsc::unbounded_channel();
		let (release, release_rx) = std::sync::mpsc::channel();
		let release_rx = Mutex::new(release_rx);
		let hook: PathHook = Arc::new(move |p: &Path| {
			entered_tx.send(p.to_path_buf()).unwrap();
			// Bounded, so a failing test cannot hang.
			let _ = release_rx
				.lock()
				.unwrap()
				.recv_timeout(Duration::from_secs(30));
		});
		(hook, Gate { entered, release })
	}

	async fn next<T>(rx: &mut mpsc::UnboundedReceiver<T>) -> T {
		timeout(Duration::from_secs(10), rx.recv())
			.await
			.expect("hook did not run")
			.expect("hook was dropped")
	}

	async fn eventually(condition: impl Fn() -> bool) {
		for _ in 0..1000 {
			if condition() {
				return;
			}
			tokio::time::sleep(Duration::from_millis(10)).await;
		}
		panic!("condition not met in time");
	}

	/// Hook reporting each created file and whether it really existed.
	fn report_files() -> (FileHook, mpsc::UnboundedReceiver<(PathBuf, bool)>) {
		let (tx, rx) = mpsc::unbounded_channel();
		let hook: FileHook = Arc::new(move |p: &Path| {
			tx.send((p.to_path_buf(), p.exists())).unwrap();
			Ok(())
		});
		(hook, rx)
	}

	fn short_timeout() -> SpeedTestConfig {
		SpeedTestConfig {
			timeout_secs: 1,
			..small_config()
		}
	}

	/// Drop the run once the gated hook is reached.
	async fn cancel_at(gate: &mut Gate, volume: &Path, seams: &Seams) -> PathBuf {
		let config = small_config();
		let mount_type = MountType::External;
		let mut run = Box::pin(run_speed_test_inner(volume, &mount_type, &config, seams));
		let path = tokio::select! {
			_ = &mut run => panic!("run finished before it was cancelled"),
			path = gate.entered() => path,
		};
		drop(run);
		path
	}

	#[tokio::test]
	async fn file_created_after_open_timeout_is_removed() {
		let vol = TempDir::new().unwrap();
		let (before, mut gate) = gate();
		let (after, mut created) = report_files();
		// Root fallback, so the late open still succeeds.
		let seams = Seams {
			fail_dir_create: true,
			before_file_create: Some(before),
			after_file_created: Some(after),
			..Seams::production()
		};

		let result =
			run_speed_test_inner(vol.path(), &MountType::External, &short_timeout(), &seams).await;
		assert!(matches!(result, Err(VolumeError::Timeout)));
		let path = gate.entered().await;
		assert!(!path.exists());

		gate.release();
		assert_eq!(next(&mut created).await, (path, true));
		eventually(|| is_emptied(vol.path())).await;
	}

	/// Removal hook that only records the calls.
	///
	/// The receiver closes once the seams and the run's ledger are both gone,
	/// and the ledger's last cleanup has finished by then.
	fn observe_removals() -> (FileHook, mpsc::UnboundedReceiver<PathBuf>) {
		let (tx, rx) = mpsc::unbounded_channel();
		let hook: FileHook = Arc::new(move |p: &Path| {
			tx.send(p.to_path_buf()).unwrap();
			Ok(())
		});
		(hook, rx)
	}

	/// Every removal call of a run, once its ledger has been dropped.
	async fn all_removals(mut rx: mpsc::UnboundedReceiver<PathBuf>) -> Vec<PathBuf> {
		timeout(Duration::from_secs(10), async {
			let mut paths = Vec::new();
			while let Some(path) = rx.recv().await {
				paths.push(path);
			}
			paths
		})
		.await
		.expect("ledger was not dropped")
	}

	#[tokio::test]
	async fn failed_dir_removal_is_not_retried_after_the_handle_closes() {
		let vol = TempDir::new().unwrap();
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		// An unrecorded entry makes the first directory removal fail, standing
		// in for a delete that is deferred while the file is open.
		let seams = Seams {
			before_write: Some(Arc::new(move |p: &Path| {
				std::fs::write(p.parent().unwrap().join("blocker"), b"blocker").unwrap();
				stall(p);
			})),
			before_remove: Some(observe),
			..Seams::production()
		};

		let result =
			run_speed_test_inner(vol.path(), &MountType::External, &short_timeout(), &seams).await;
		assert!(matches!(result, Err(VolumeError::Timeout)));
		let path = gate.entered().await;
		let dir = path.parent().unwrap().to_path_buf();
		assert!(dir.join("blocker").exists());

		std::fs::remove_file(dir.join("blocker")).unwrap();
		drop(seams);
		gate.release();
		let removals = all_removals(removals).await;
		assert_eq!(removals.iter().filter(|p| **p == dir).count(), 1);
		assert!(dir.is_dir());
	}

	#[tokio::test]
	async fn cancel_during_dir_create_removes_late_dir() {
		let vol = TempDir::new().unwrap();
		let (before, mut gate) = gate();
		let (tx, mut created) = mpsc::unbounded_channel();
		let seams = Seams {
			before_dir_create: Some(before),
			after_dir_created: Some(Arc::new(move |p: &Path| {
				tx.send(p.is_dir()).unwrap();
			})),
			..Seams::production()
		};

		let dir = cancel_at(&mut gate, vol.path(), &seams).await;
		assert!(!dir.exists());

		gate.release();
		assert!(next(&mut created).await);
		eventually(|| is_emptied(vol.path())).await;
	}

	#[tokio::test]
	async fn cancel_during_file_create_removes_late_file() {
		let vol = TempDir::new().unwrap();
		let (before, mut gate) = gate();
		let (after, mut created) = report_files();
		let seams = Seams {
			fail_dir_create: true,
			before_file_create: Some(before),
			after_file_created: Some(after),
			..Seams::production()
		};

		let path = cancel_at(&mut gate, vol.path(), &seams).await;
		assert!(!path.exists());

		gate.release();
		assert_eq!(next(&mut created).await, (path, true));
		eventually(|| is_emptied(vol.path())).await;
	}

	#[tokio::test]
	#[cfg(windows)]
	async fn pending_deletion_is_not_yet_emptied() {
		use std::os::windows::fs::OpenOptionsExt;

		const DELETE: u32 = 0x0001_0000;
		const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

		let vol = TempDir::new().unwrap();
		let path = vol.path().join("pending");
		// Closing the second handle marks the file for deletion. The first one
		// keeps the deletion pending.
		let open = std::fs::File::create(&path).unwrap();
		drop(
			OpenOptions::new()
				.access_mode(DELETE)
				.custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
				.open(&path)
				.unwrap(),
		);

		let error = try_snapshot(vol.path()).unwrap_err();
		assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
		assert!(!is_emptied(vol.path()));

		drop(open);
		eventually(|| is_emptied(vol.path())).await;
	}

	#[tokio::test]
	async fn cancel_during_write_cleans_up_on_drop() {
		let vol = TempDir::new().unwrap();
		write_legacy_fixtures(vol.path());
		let before = snapshot(vol.path());
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		let seams = Seams {
			before_write: Some(stall),
			before_remove: Some(observe),
			..Seams::production()
		};

		cancel_at(&mut gate, vol.path(), &seams).await;
		// Drop removes the open file at once. Where deletion is deferred, the
		// directory is left in place.
		#[cfg(unix)]
		assert_eq!(before, snapshot(vol.path()));

		drop(seams);
		gate.release();
		all_removals(removals).await;
		let after = snapshot(vol.path());
		assert!(before
			.iter()
			.all(|(path, entry)| after.get(path) == Some(entry)));
		#[cfg(unix)]
		assert_eq!(before, after);
	}

	/// What takes over a recorded path after its removal failed.
	#[cfg(unix)]
	#[derive(Debug, Clone, Copy)]
	enum Foreign {
		File,
		LinkToFile,
		LinkToDir,
		EmptyDir,
	}

	#[cfg(unix)]
	const FOREIGN: [Foreign; 4] = [
		Foreign::File,
		Foreign::LinkToFile,
		Foreign::LinkToDir,
		Foreign::EmptyDir,
	];

	#[cfg(unix)]
	type Tree = Arc<Mutex<Option<BTreeMap<PathBuf, Entry>>>>;

	/// Symlink targets, outside the volume under test.
	#[cfg(unix)]
	fn link_targets() -> TempDir {
		let outside = TempDir::new().unwrap();
		std::fs::write(outside.path().join("file"), b"outside file").unwrap();
		std::fs::create_dir(outside.path().join("dir")).unwrap();
		std::fs::write(outside.path().join("dir/inside"), b"outside dir").unwrap();
		outside
	}

	/// Removal hook that fails the first removal of the test file (or of the
	/// test directory) after putting a foreign entry in its place. Later calls
	/// go through, so a retry would reach the foreign entry. Also returns the
	/// volume as it was right after the replacement.
	#[cfg(unix)]
	fn replace_on_removal(
		replace_dir: bool,
		foreign: Foreign,
		volume: &Path,
		outside: &Path,
	) -> (FileHook, mpsc::UnboundedReceiver<PathBuf>, Tree) {
		use std::os::unix::fs::symlink;

		let (tx, rx) = mpsc::unbounded_channel();
		let tree = Tree::default();
		let seen = tree.clone();
		let volume = volume.to_path_buf();
		let outside = outside.to_path_buf();
		let hook: FileHook = Arc::new(move |p: &Path| {
			tx.send(p.to_path_buf()).unwrap();
			let mut seen = seen.lock().unwrap();
			// Only the test file has an extension.
			if p.extension().is_none() != replace_dir || seen.is_some() {
				return Ok(());
			}
			if replace_dir {
				std::fs::remove_dir(p).unwrap();
			} else {
				std::fs::remove_file(p).unwrap();
			}
			match foreign {
				Foreign::File => std::fs::write(p, b"foreign").unwrap(),
				Foreign::LinkToFile => symlink(outside.join("file"), p).unwrap(),
				Foreign::LinkToDir => symlink(outside.join("dir"), p).unwrap(),
				Foreign::EmptyDir => std::fs::create_dir(p).unwrap(),
			}
			*seen = Some(snapshot(&volume));
			Err(io::Error::other("injected removal failure"))
		});
		(hook, rx, tree)
	}

	#[cfg(unix)]
	fn assert_one_call_per_path(removals: &[PathBuf]) {
		// One file and one directory.
		assert_eq!(removals.len(), 2, "{removals:?}");
		assert_ne!(removals[0], removals[1]);
	}

	/// Unix only, as is the cancellation variant below.
	///
	/// A retry would fail anyway for File, LinkToFile and LinkToDir at the dir path,
	/// and for EmptyDir at the file path. There the unchanged tree shows nothing and
	/// only the removal call count is evidence. A call count is not proof against
	/// replacement.
	#[cfg(unix)]
	#[tokio::test]
	async fn replacement_after_failed_removal_survives_a_normal_run() {
		for replace_dir in [false, true] {
			for foreign in FOREIGN {
				let vol = TempDir::new().unwrap();
				let outside = link_targets();
				let outside_before = snapshot(outside.path());
				let (hook, removals, tree) =
					replace_on_removal(replace_dir, foreign, vol.path(), outside.path());
				let seams = Seams {
					before_remove: Some(hook),
					..Seams::production()
				};

				run(vol.path(), MountType::External, seams).await.unwrap();
				assert_one_call_per_path(&all_removals(removals).await);

				let replaced = tree.lock().unwrap().take().expect("nothing was replaced");
				assert_eq!(replaced, snapshot(vol.path()), "{replace_dir} {foreign:?}");
				assert_eq!(outside_before, snapshot(outside.path()));
			}
		}
	}

	/// Unix only. The limits on the evidence noted on the normal-run test apply.
	#[cfg(unix)]
	#[tokio::test]
	async fn replacement_after_failed_removal_survives_cancellation() {
		for replace_dir in [false, true] {
			for foreign in FOREIGN {
				let vol = TempDir::new().unwrap();
				let outside = link_targets();
				let outside_before = snapshot(outside.path());
				let (hook, removals, tree) =
					replace_on_removal(replace_dir, foreign, vol.path(), outside.path());
				let (stall, mut gate) = gate();
				let seams = Seams {
					before_write: Some(stall),
					before_remove: Some(hook),
					..Seams::production()
				};

				// The Drop backstop makes the failing calls; the last ledger
				// reference is dropped after the gate is released.
				cancel_at(&mut gate, vol.path(), &seams).await;
				drop(seams);
				gate.release();
				assert_one_call_per_path(&all_removals(removals).await);

				let replaced = tree.lock().unwrap().take().expect("nothing was replaced");
				assert_eq!(replaced, snapshot(vol.path()), "{replace_dir} {foreign:?}");
				assert_eq!(outside_before, snapshot(outside.path()));
			}
		}
	}

	#[tokio::test]
	async fn read_timeout_is_reported_and_cleaned_up() {
		let vol = TempDir::new().unwrap();
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		let seams = Seams {
			before_read: Some(stall),
			before_remove: Some(observe),
			..Seams::production()
		};
		// Room for the write to finish on a slow runner before the read stalls.
		let config = SpeedTestConfig {
			timeout_secs: 5,
			..small_config()
		};

		let result = run_speed_test_inner(vol.path(), &MountType::External, &config, &seams).await;
		assert!(matches!(result, Err(VolumeError::Timeout)));
		gate.entered().await;
		assert!(snapshot(vol.path()).is_empty());

		drop(seams);
		gate.release();
		all_removals(removals).await;
		assert!(snapshot(vol.path()).is_empty());
	}

	#[tokio::test]
	async fn caller_stops_waiting_for_a_stalled_cleanup() {
		let vol = TempDir::new().unwrap();
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		let seams = Seams {
			before_remove: Some(Arc::new(move |p: &Path| {
				if p.extension().is_some() {
					stall(p);
				}
				observe(p)
			})),
			cleanup_wait: Duration::from_millis(50),
			..Seams::production()
		};

		run_speed_test_inner(vol.path(), &MountType::External, &small_config(), &seams)
			.await
			.unwrap();
		// The run has returned and the removal has not happened.
		let path = gate.entered().await;
		assert!(path.exists());

		drop(seams);
		gate.release();
		assert_eq!(all_removals(removals).await.len(), 2);
		assert!(snapshot(vol.path()).is_empty());
	}

	#[tokio::test]
	async fn stalled_removal_between_iterations_leaves_the_empty_dir() {
		let vol = TempDir::new().unwrap();
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		let first = AtomicUsize::new(0);
		let seams = Seams {
			before_remove: Some(Arc::new(move |p: &Path| {
				if first.fetch_add(1, Ordering::SeqCst) == 0 {
					stall(p);
				}
				observe(p)
			})),
			..Seams::production()
		};
		let config = SpeedTestConfig {
			iterations: 2,
			..small_config()
		};

		run_speed_test_inner(vol.path(), &MountType::External, &config, &seams)
			.await
			.unwrap();
		let path = gate.entered().await;
		assert!(path.exists());

		drop(seams);
		gate.release();
		// Two files and the directory, which was not empty at its one attempt.
		assert_eq!(all_removals(removals).await.len(), 3);
		let after = snapshot(vol.path());
		assert_eq!(after.values().collect::<Vec<_>>(), vec![&Entry::Dir]);
	}

	#[tokio::test]
	async fn cancel_between_open_and_record_removes_the_late_file() {
		let vol = TempDir::new().unwrap();
		let (stall, mut gate) = gate();
		let (observe, removals) = observe_removals();
		let seams = Seams {
			before_file_record: Some(stall),
			before_remove: Some(observe),
			..Seams::production()
		};

		let path = cancel_at(&mut gate, vol.path(), &seams).await;
		assert!(path.exists());

		drop(seams);
		gate.release();
		assert_eq!(all_removals(removals).await.len(), 2);
		// The directory was not empty at its one attempt, so it stays.
		let after = snapshot(vol.path());
		assert_eq!(after.values().collect::<Vec<_>>(), vec![&Entry::Dir]);
	}

	#[test]
	fn second_cleanup_is_a_no_op() {
		let vol = TempDir::new().unwrap();
		let dir = vol.path().join("dir");
		let file = dir.join("file");
		std::fs::create_dir(&dir).unwrap();
		std::fs::write(&file, b"owned").unwrap();
		let ledger = Ledger::default();
		ledger.recorded().dir = Some(dir.clone());
		ledger.recorded().files.push(file.clone());

		ledger.remove_all();
		assert!(!dir.exists());

		// Whatever appears at those paths afterwards is not ours.
		std::fs::create_dir(&dir).unwrap();
		std::fs::write(&file, b"someone else's").unwrap();
		let before = snapshot(vol.path());
		ledger.remove_all();
		drop(ledger);
		assert_eq!(before, snapshot(vol.path()));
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
