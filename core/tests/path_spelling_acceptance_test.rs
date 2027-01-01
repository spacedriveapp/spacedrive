//! A path names one record however it is spelled, and only the spelling on
//! disk names it.
//!
//! On a case-insensitive volume a case-only rename (`Readme.md` to
//! `README.md`) leaves the old spelling answering a stat, so a removal check
//! built on a stat kept the old record beside the new one. These tests rename
//! files and folders by case while the daemon is stopped and while it runs,
//! and expect exactly one record under the new spelling with its identity and
//! tags kept. A case-sensitive volume keeps `Readme.md` and `README.md` as two
//! files.
//!
//! A path reached through another spelling of the same directory (a symlink
//! here, a firmlink such as `/Users` on macOS) finds the record the index holds
//! under the volume's spelling, and is answered in the spelling it was asked
//! in.
//!
//! The case-insensitive volume is the temporary directory on macOS, and an
//! ext4 image formatted with casefold on Linux, which needs passwordless sudo,
//! a loop device and a kernel built with casefold. Where there is none the
//! case-insensitive tests skip with a reason.

mod helpers;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use helpers::TestConfigBuilder;
#[cfg(target_os = "macos")]
use sd_core::ops::{
	decisions::get::{DecisionGetInput, DecisionGetQuery},
	grants::{
		create::{CreateGrantAction, CreateGrantInput},
		protect::Protection,
		GrantCap,
	},
	indexing::{action::IndexingAction, IndexInput},
	paths::{reach, PathContextInput, PathContextQuery},
	search::{
		input::{
			FileSearchInput, PaginationOptions, SearchFilters, SearchMode, SearchScope,
			SortDirection, SortField, SortOptions,
		},
		query::FileSearchQuery,
	},
	thumbs::generate::{ThumbnailGenerateAction, ThumbnailGenerateInput},
};
use sd_core::{
	domain::{addressing::SdPath, File},
	infra::{action::LibraryAction, api::SessionContext, query::LibraryQuery},
	library::Library,
	ops::{
		files::query::{
			directory_listing::{DirectoryListingInput, DirectoryListingQuery, DirectorySortBy},
			FileByPathQuery,
		},
		sources::track::action::{TrackSourceAction, TrackSourceInput, TrackSourceOutput},
		tags::{
			apply::{action::ApplyTagsAction, input::ApplyTagsInput, input::TagTargets},
			create::{action::CreateTagAction, input::CreateTagInput},
		},
	},
	volume::spelling::index_spelling,
	Core,
};
use tempfile::TempDir;
use uuid::Uuid;

async fn boot(data_dir: &Path) -> Arc<Core> {
	boot_with(data_dir, true).await
}

async fn boot_with(data_dir: &Path, watcher: bool) -> Arc<Core> {
	let mut config = TestConfigBuilder::new(data_dir.to_path_buf())
		.build()
		.expect("config");
	config.services.fs_watcher_enabled = watcher;
	config.save().expect("save config");
	Arc::new(Core::new(data_dir.to_path_buf()).await.expect("core"))
}

/// Start a core with no watcher, so a made-up volume at a real mount point is
/// never watched, and wait for what a start leaves running.
///
/// The startup reconcile runs without the watcher too. It, and the hashing it
/// queues for what changed, mark a source as just seen when they finish, which
/// would change the row that answers for a folder with two in mid-test.
/// Walks and hashing resumed from before a stop are not waited for, so a test
/// with two such rows lets its walks finish before a stop and also uses
/// [`without_hashing`].
#[cfg(target_os = "macos")]
async fn boot_settled(data_dir: &Path) -> (Arc<Core>, Arc<Library>) {
	use sd_core::ops::indexing::content_identity::ContentIdentityJob;

	let core = boot_with(data_dir, false).await;
	let library = only_library(&core).await;
	tokio::time::timeout(
		Duration::from_secs(300),
		core.services.fs_watcher.startup_reconciled(),
	)
	.await
	.expect("the startup reconcile did not finish within five minutes");
	for source in core.context.volume_index().sources() {
		let hashing = ContentIdentityJob::background(source.root);
		if library.jobs().has_live(&hashing).await {
			// Joins the live job. How it ends does not matter here.
			let hashing = library.jobs().dispatch(hashing).await.expect("join");
			hashing.wait().await.ok();
		}
	}
	(core, library)
}

/// Leave out the hashing that follows an add. It marks the source as just seen
/// whenever it finishes, so a test with two rows for one folder goes without.
#[cfg(target_os = "macos")]
async fn without_hashing(library: &Library) {
	library
		.update_config(|config| config.settings.adding.identify_content = false)
		.await
		.expect("config");
}

async fn only_library(core: &Core) -> Arc<Library> {
	core.libraries
		.list()
		.await
		.into_iter()
		.next()
		.expect("default library")
}

fn session(library: &Library) -> SessionContext {
	let mut session = SessionContext::device_session(
		sd_core::device::get_current_device_id(),
		sd_core::device::get_current_device_slug(),
	);
	session.current_library_id = Some(library.id());
	session
}

/// Sorted names a listing returns. `File::name` is the stem.
async fn list_dir(core: &Arc<Core>, library: &Arc<Library>, path: PathBuf) -> Vec<String> {
	let listing = DirectoryListingQuery::from_input(DirectoryListingInput {
		path: SdPath::Physical {
			device_slug: sd_core::device::get_current_device_slug(),
			path,
		},
		limit: None,
		include_hidden: Some(false),
		sort_by: DirectorySortBy::Name,
		folders_first: Some(false),
		overlay: None,
		offset: None,
		after: None,
	})
	.expect("input")
	.execute(core.context.clone(), session(library))
	.await
	.expect("listing");
	let mut names: Vec<String> = listing.files.iter().map(|file| file.name.clone()).collect();
	names.sort();
	names
}

/// Poll a listing until it reads `expected`, and return what it last read.
async fn listing_settles(
	core: &Arc<Core>,
	library: &Arc<Library>,
	path: PathBuf,
	expected: &[&str],
) -> Vec<String> {
	let mut listed = Vec::new();
	for _ in 0..150 {
		listed = list_dir(core, library, path.clone()).await;
		if listed == expected {
			break;
		}
		tokio::time::sleep(Duration::from_millis(200)).await;
	}
	listed
}

async fn file_info(core: &Arc<Core>, library: &Arc<Library>, path: PathBuf) -> Option<File> {
	FileByPathQuery::new(path)
		.execute(core.context.clone(), session(library))
		.await
		.expect("file info")
}

/// Track a root and wait for its first walk. Returns the root the source
/// holds, which is the volume's spelling of it.
async fn track(core: &Arc<Core>, library: &Arc<Library>, root: &Path) -> PathBuf {
	add(core, library, root).await.root
}

/// [`track`], returning the whole reply.
async fn add(core: &Arc<Core>, library: &Arc<Library>, root: &Path) -> TrackSourceOutput {
	let output = TrackSourceAction::from_input(TrackSourceInput {
		path: root.to_path_buf(),
		name: None,
		overrides: Default::default(),
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("track");
	if let Some(walk) = library
		.jobs()
		.get_job(sd_core::infra::job::prelude::JobId(
			output.job_id.expect("tracking dispatched a walk"),
		))
		.await
	{
		walk.wait().await.expect("walk");
	}
	output
}

/// Tag the file at `path` and return its record and the tag.
async fn tag(core: &Arc<Core>, library: &Arc<Library>, path: &Path) -> (Uuid, Uuid) {
	let record = file_info(core, library, path.to_path_buf())
		.await
		.unwrap_or_else(|| panic!("{} is indexed", path.display()))
		.id;
	let tag = CreateTagAction::from_input(CreateTagInput {
		path: format!("Spelling/{}", Uuid::new_v4()),
		color: None,
		icon: None,
	})
	.expect("tag input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("create tag")
	.tag;
	ApplyTagsAction::from_input(ApplyTagsInput {
		targets: TagTargets::File(vec![record]),
		tag_ids: vec![tag.id],
	})
	.expect("apply input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("apply tag");
	(record, tag.id)
}

/// The record at `path` keeps `record` and `tag`.
async fn kept(core: &Arc<Core>, library: &Arc<Library>, path: &Path, record: Uuid, tag: Uuid) {
	let file = file_info(core, library, path.to_path_buf())
		.await
		.unwrap_or_else(|| panic!("{} is indexed", path.display()));
	assert_eq!(file.id, record, "{} keeps its record", path.display());
	assert!(
		file.tags.iter().any(|applied| applied.id == tag),
		"{} keeps its tag: {:?}",
		path.display(),
		file.tags
	);
}

/// Rename `from` to `to`, which differ only in case.
///
/// Linux treats a rename between two spellings of one casefolded name as a
/// rename of a file onto itself and leaves the name alone, so there it goes
/// through a temporary name, as a person on Linux has to. The old spelling
/// still answers a stat afterwards, which is what the reconcile is tested on.
fn recase(from: &Path, to: &Path) {
	if cfg!(target_os = "linux") {
		let via = from.with_file_name("recasing");
		std::fs::rename(from, &via).expect("rename to the temporary name");
		std::fs::rename(&via, to).expect("rename to the new spelling");
	} else {
		std::fs::rename(from, to).expect("rename by case");
	}
	let stored = std::fs::read_dir(to.parent().unwrap())
		.unwrap()
		.filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
		.any(|name| Some(name.as_os_str()) == to.file_name());
	assert!(stored, "{} is stored under its new spelling", to.display());
}

/// A directory on a case-insensitive volume, unmounted when dropped.
struct Folding {
	root: PathBuf,
	_temp: Option<TempDir>,
	#[cfg(target_os = "linux")]
	_mount: Option<casefold::Mount>,
}

impl Folding {
	fn root(&self) -> &Path {
		&self.root
	}
}

/// Whether `dir` answers a stat for a spelling it does not store.
fn folds_case(dir: &Path) -> bool {
	let probe = dir.join("Probe");
	if std::fs::write(&probe, b"probe").is_err() {
		return false;
	}
	let folds = std::fs::symlink_metadata(dir.join("PROBE")).is_ok();
	std::fs::remove_file(&probe).ok();
	folds
}

/// A case-insensitive directory to work in, or why there is none here.
async fn folding_dir(name: &str) -> Result<Folding, String> {
	#[cfg(target_os = "linux")]
	{
		let mount = casefold::Mount::new(name)?;
		let root = mount.dir.clone();
		if !folds_case(&root) {
			return Err("the casefold directory does not fold case".into());
		}
		Ok(Folding {
			root,
			_temp: None,
			_mount: Some(mount),
		})
	}
	#[cfg(not(target_os = "linux"))]
	{
		let temp = tempfile::Builder::new()
			.prefix(name)
			.tempdir()
			.map_err(|e| e.to_string())?;
		if !folds_case(temp.path()) {
			return Err("the temporary directory is on a case-sensitive volume".into());
		}
		// FSEvents reports /var/folders as /private/var/folders, so the
		// source is tracked under the spelling its events arrive in.
		let root = temp.path().canonicalize().map_err(|e| e.to_string())?;
		Ok(Folding {
			root,
			_temp: Some(temp),
		})
	}
}

#[cfg(target_os = "linux")]
mod casefold {
	use std::path::PathBuf;
	use std::process::Command;

	/// An ext4 image formatted with casefold, loop-mounted, with one
	/// directory flagged to fold case and owned by the test's user.
	pub struct Mount {
		pub dir: PathBuf,
		mount_point: PathBuf,
		_holder: tempfile::TempDir,
	}

	fn run(program: &str, args: &[&str]) -> Result<String, String> {
		let output = Command::new(program)
			.args(args)
			.output()
			.map_err(|e| format!("{program}: {e}"))?;
		if !output.status.success() {
			return Err(format!(
				"{program} {}: {}",
				args.join(" "),
				String::from_utf8_lossy(&output.stderr).trim()
			));
		}
		Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
	}

	impl Mount {
		pub fn new(name: &str) -> Result<Self, String> {
			run("sudo", &["-n", "true"]).map_err(|e| format!("no passwordless sudo: {e}"))?;
			let holder = tempfile::Builder::new()
				.prefix(name)
				.tempdir()
				.map_err(|e| e.to_string())?;
			let image = holder.path().join("casefold.img");
			let mount_point = holder.path().join("mnt");
			std::fs::create_dir(&mount_point).map_err(|e| e.to_string())?;
			std::fs::File::create(&image)
				.and_then(|file| file.set_len(64 * 1024 * 1024))
				.map_err(|e| e.to_string())?;
			let image = image.to_str().unwrap();
			run("mkfs.ext4", &["-q", "-F", "-O", "casefold", image])
				.or_else(|_| {
					run(
						"sudo",
						&["-n", "mkfs.ext4", "-q", "-F", "-O", "casefold", image],
					)
				})
				.map_err(|e| format!("mkfs.ext4 -O casefold: {e}"))?;
			run(
				"sudo",
				&[
					"-n",
					"mount",
					"-o",
					"loop",
					image,
					mount_point.to_str().unwrap(),
				],
			)
			.map_err(|e| format!("mounting the casefold image: {e}"))?;
			let mount = Self {
				dir: mount_point.join("fold"),
				mount_point,
				_holder: holder,
			};
			let dir = mount.dir.to_str().unwrap().to_string();
			let owner = format!("{}:{}", run("id", &["-u"])?, run("id", &["-g"])?);
			run("sudo", &["-n", "mkdir", &dir])?;
			run("sudo", &["-n", "chattr", "+F", &dir])
				.map_err(|e| format!("this kernel cannot fold case on ext4: {e}"))?;
			run("sudo", &["-n", "chown", &owner, &dir])?;
			Ok(mount)
		}
	}

	impl Drop for Mount {
		fn drop(&mut self) {
			run(
				"sudo",
				&["-n", "umount", self.mount_point.to_str().unwrap()],
			)
			.ok();
		}
	}
}

/// What a test needs once a source is tracked and walked.
struct Tracked {
	core: Arc<Core>,
	library: Arc<Library>,
	root: PathBuf,
	data_dir: TempDir,
}

async fn tracked(dir: &Path, files: &[&str]) -> Tracked {
	for file in files {
		let path = dir.join(file);
		std::fs::create_dir_all(path.parent().unwrap()).expect("mkdir");
		std::fs::write(&path, file).expect("write");
	}
	let data_dir = tempfile::tempdir().expect("data dir");
	let core = boot(data_dir.path()).await;
	let library = only_library(&core).await;
	let root = track(&core, &library, dir).await;
	Tracked {
		core,
		library,
		root,
		data_dir,
	}
}

/// Stop the daemon cleanly, keeping its data directory for a restart.
async fn stop(tracked: Tracked) -> TempDir {
	let Tracked {
		core,
		library,
		root,
		data_dir,
	} = tracked;
	if let Some(store) = core.context.volume_index().store_for(&root).await {
		store.flush().await.ok();
	}
	drop(library);
	core.shutdown().await.expect("shutdown");
	drop(core);
	tokio::time::sleep(Duration::from_secs(2)).await;
	data_dir
}

async fn restart(data_dir: &TempDir) -> (Arc<Core>, Arc<Library>) {
	let core = boot(data_dir.path()).await;
	let library = only_library(&core).await;
	(core, library)
}

#[tokio::test]
async fn a_case_only_rename_while_stopped_leaves_one_record() {
	let _ = tracing_subscriber::fmt::try_init();
	let folding = match folding_dir("sd-case-stopped").await {
		Ok(folding) => folding,
		Err(reason) => {
			eprintln!("skipping: {reason}");
			return;
		}
	};
	let dir = folding.root();
	let source = tracked(dir, &["Readme.md", "keep/inner.txt", "other.txt"]).await;
	let root = source.root.clone();
	let (readme, readme_tag) = tag(&source.core, &source.library, &root.join("Readme.md")).await;
	let (inner, inner_tag) = tag(&source.core, &source.library, &root.join("keep/inner.txt")).await;
	let data_dir = stop(source).await;

	recase(&dir.join("Readme.md"), &dir.join("README.md"));
	recase(&dir.join("keep"), &dir.join("Keep"));
	assert!(
		std::fs::symlink_metadata(dir.join("Readme.md")).is_ok(),
		"the old spelling still answers a stat, which is the case under test"
	);

	let (core, library) = restart(&data_dir).await;
	let expected = ["Keep", "README", "other"];
	assert_eq!(
		listing_settles(&core, &library, root.clone(), &expected).await,
		expected,
		"one entry per file, under the new spelling"
	);
	assert_eq!(
		list_dir(&core, &library, root.join("Keep")).await,
		["inner"]
	);
	assert!(
		file_info(&core, &library, root.join("Readme.md"))
			.await
			.is_none(),
		"the old spelling has no record"
	);
	kept(&core, &library, &root.join("README.md"), readme, readme_tag).await;
	kept(
		&core,
		&library,
		&root.join("Keep/inner.txt"),
		inner,
		inner_tag,
	)
	.await;

	drop(library);
	core.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn a_case_only_rename_under_the_watcher_leaves_one_record() {
	let _ = tracing_subscriber::fmt::try_init();
	let folding = match folding_dir("sd-case-live").await {
		Ok(folding) => folding,
		Err(reason) => {
			eprintln!("skipping: {reason}");
			return;
		}
	};
	let dir = folding.root();
	let source = tracked(dir, &["f01.txt", "keep/inner.txt", "other.txt"]).await;
	let (core, library, root) = (
		source.core.clone(),
		source.library.clone(),
		source.root.clone(),
	);
	let (file, file_tag) = tag(&core, &library, &root.join("f01.txt")).await;
	let (inner, inner_tag) = tag(&core, &library, &root.join("keep/inner.txt")).await;

	// Give the watcher time to settle on the fresh source before renaming.
	tokio::time::sleep(Duration::from_secs(2)).await;
	recase(&dir.join("f01.txt"), &dir.join("F01.txt"));
	recase(&dir.join("keep"), &dir.join("Keep"));

	let expected = ["F01", "Keep", "other"];
	assert_eq!(
		listing_settles(&core, &library, root.clone(), &expected).await,
		expected,
		"one entry per file, under the new spelling"
	);
	// Late events for the old spelling must not bring it back.
	tokio::time::sleep(Duration::from_secs(3)).await;
	assert_eq!(list_dir(&core, &library, root.clone()).await, expected);
	assert_eq!(
		list_dir(&core, &library, root.join("Keep")).await,
		["inner"]
	);
	kept(&core, &library, &root.join("F01.txt"), file, file_tag).await;
	kept(
		&core,
		&library,
		&root.join("Keep/inner.txt"),
		inner,
		inner_tag,
	)
	.await;

	// A restart's reconcile agrees with what the watcher left.
	drop((core, library));
	let data_dir = stop(source).await;
	let (core, library) = restart(&data_dir).await;
	tokio::time::sleep(Duration::from_secs(2)).await;
	assert_eq!(
		listing_settles(&core, &library, root.clone(), &expected).await,
		expected
	);
	kept(&core, &library, &root.join("F01.txt"), file, file_tag).await;

	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// On a case-sensitive volume two spellings are two files, before and after
/// a restart.
#[tokio::test]
async fn two_spellings_stay_two_files_on_a_case_sensitive_volume() {
	let _ = tracing_subscriber::fmt::try_init();
	let temp = tempfile::Builder::new()
		.prefix("sd-case-sensitive")
		.tempdir()
		.expect("temp dir");
	if folds_case(temp.path()) {
		eprintln!("skipping: the temporary directory is on a case-insensitive volume");
		return;
	}
	let dir = temp.path();
	let source = tracked(dir, &["Readme.md", "other.txt"]).await;
	let root = source.root.clone();
	let data_dir = stop(source).await;

	std::fs::write(dir.join("README.md"), "a second file").expect("write");

	let (core, library) = restart(&data_dir).await;
	let expected = ["README", "Readme", "other"];
	assert_eq!(
		listing_settles(&core, &library, root.clone(), &expected).await,
		expected
	);
	let lower = file_info(&core, &library, root.join("Readme.md"))
		.await
		.expect("Readme.md");
	let upper = file_info(&core, &library, root.join("README.md"))
		.await
		.expect("README.md");
	assert_ne!(lower.id, upper.id, "two files, two records");

	std::fs::remove_file(dir.join("README.md")).expect("remove");
	let expected = ["Readme", "other"];
	assert_eq!(
		listing_settles(&core, &library, root.clone(), &expected).await,
		expected,
		"removing one spelling leaves the other"
	);

	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A path reached through another spelling of the same directory finds the
/// record, and is answered in the spelling it was asked in. A symlink stands
/// in for a macOS firmlink: both reach one directory by two paths.
#[cfg(unix)]
#[tokio::test]
async fn another_spelling_of_a_tracked_folder_finds_the_record() {
	let _ = tracing_subscriber::fmt::try_init();
	let temp = tempfile::Builder::new()
		.prefix("sd-spelling")
		.tempdir()
		.expect("temp dir");
	let real = temp.path().join("real");
	std::fs::create_dir(&real).expect("mkdir");
	let real = real.canonicalize().expect("canonical");
	let alias = temp.path().join("alias");
	std::os::unix::fs::symlink(&real, &alias).expect("symlink");

	let source = tracked(&real, &["a.txt", "sub/b.txt"]).await;
	let (core, library, root) = (
		source.core.clone(),
		source.library.clone(),
		source.root.clone(),
	);

	let held = file_info(&core, &library, root.join("a.txt"))
		.await
		.expect("the held spelling");
	for path in [
		alias.join("a.txt"),
		alias.join("sub").join("..").join("a.txt"),
	] {
		let asked = file_info(&core, &library, path.clone())
			.await
			.unwrap_or_else(|| panic!("{} finds the record", path.display()));
		assert_eq!(asked.id, held.id);
		assert_eq!(
			asked.sd_path.as_local_path(),
			Some(path.as_path()),
			"answered in the spelling it was asked in"
		);
	}
	let nested = file_info(&core, &library, alias.join("sub/b.txt"))
		.await
		.expect("a nested file through the other spelling");
	assert_eq!(
		Some(nested.id),
		file_info(&core, &library, root.join("sub/b.txt"))
			.await
			.map(|file| file.id)
	);
	assert!(file_info(&core, &library, alias.join("missing.txt"))
		.await
		.is_none());

	drop((core, library));
	stop(source).await;
}

/// Both spellings of a firmlinked path find one record, whichever one the
/// source was tracked with. These configurations detect no volumes, so the
/// lookup has only the firmlink table to go by. Only macOS has two spellings
/// to tell apart.
#[cfg(unix)]
#[tokio::test]
async fn both_firmlink_spellings_find_the_record_with_no_volume() {
	let _ = tracing_subscriber::fmt::try_init();
	let data_dir = tempfile::tempdir().expect("data dir");
	let core = boot(data_dir.path()).await;
	let library = only_library(&core).await;
	assert!(
		core.context
			.volume_manager
			.get_all_volumes()
			.await
			.is_empty(),
		"no volume is detected, which is the case under test"
	);

	for track_long in [false, true] {
		let root_dir = tempfile::tempdir().expect("root dir");
		std::fs::create_dir(root_dir.path().join("sub")).expect("mkdir");
		std::fs::write(root_dir.path().join("sub/a.txt"), "a").expect("write");
		// The default temp directory is behind the `/var` symlink. Its
		// target is what has a second spelling.
		let short = root_dir.path().canonicalize().expect("canonicalize");
		let long = index_spelling(&short).into_owned();
		track(&core, &library, if track_long { &long } else { &short }).await;

		let mut records = Vec::new();
		for path in [long.join("sub/a.txt"), short.join("sub/a.txt")] {
			let file = file_info(&core, &library, path.clone())
				.await
				.unwrap_or_else(|| {
					panic!(
						"{} finds the record (tracked long: {track_long})",
						path.display()
					)
				});
			assert_eq!(
				file.sd_path.as_local_path(),
				Some(path.as_path()),
				"answered in the spelling it was asked in"
			);
			records.push(file.id);
		}
		assert_eq!(records[0], records[1], "one record under both spellings");
	}

	// A firmlink's own parent is not under any firmlink, so the whole path
	// has to be respelled rather than its directory alone.
	#[cfg(target_os = "macos")]
	assert_eq!(
		core.context
			.volume_manager
			.index_spelling(Path::new("/Users"))
			.await,
		Path::new("/System/Volumes/Data/Users")
	);

	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A folder under the system temporary directory in both of its spellings,
/// and a core that detects no volumes, so only the firmlink table can tell
/// that the two name one directory.
#[cfg(target_os = "macos")]
struct Unlocated {
	core: Arc<Core>,
	library: Arc<Library>,
	short: PathBuf,
	long: PathBuf,
	_dirs: (TempDir, TempDir),
}

#[cfg(target_os = "macos")]
async fn unlocated() -> Unlocated {
	let _ = tracing_subscriber::fmt::try_init();
	let data_dir = tempfile::tempdir().expect("data dir");
	let (core, library) = boot_settled(data_dir.path()).await;
	assert!(core
		.context
		.volume_manager
		.get_all_volumes()
		.await
		.is_empty());
	let root_dir = tempfile::tempdir().expect("root dir");
	std::fs::create_dir(root_dir.path().join("sub")).expect("mkdir");
	std::fs::write(root_dir.path().join("sub/sierra.txt"), "sierra").expect("write");
	let short = root_dir.path().canonicalize().expect("canonicalize");
	let long = index_spelling(&short).into_owned();
	assert_ne!(short, long, "the folder has two spellings");
	Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, root_dir),
	}
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_space_is_located_by_the_short_spelling_with_no_volume() {
	let fixture = unlocated().await;
	track(&fixture.core, &fixture.library, &fixture.short).await;

	let located = sd_core::ops::spaces::store::locate(
		&fixture.library,
		&fixture.core.context,
		&fixture.short.join("sub"),
	)
	.await
	.expect("the source holds the folder");
	assert_eq!(located.root, fixture.long);
	assert_eq!(located.relative, "sub");

	drop((located, fixture.library));
	fixture.core.shutdown().await.expect("shutdown");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn indexing_a_short_spelling_walks_the_index_spelling() {
	let fixture = unlocated().await;
	let receipt = IndexingAction::from_input(IndexInput::new(
		fixture.library.id(),
		[fixture.short.clone()],
	))
	.expect("input")
	.execute(fixture.library.clone(), fixture.core.context.clone())
	.await
	.expect("index");
	let job = fixture.library.jobs().get_job(receipt.id).await;
	if let Some(job) = job {
		job.wait().await.expect("walk");
	}

	let walked = fixture.core.context.volume_index().indexed_paths();
	assert!(walked.contains(&fixture.long), "walked: {walked:?}");
	assert!(!walked.contains(&fixture.short), "walked: {walked:?}");

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn path_context_answers_in_the_index_spelling_with_no_volume() {
	let fixture = unlocated().await;

	let output = PathContextQuery::from_input(PathContextInput {
		path: SdPath::local(fixture.short.clone()),
	})
	.expect("input")
	.execute(fixture.core.context.clone(), session(&fixture.library))
	.await
	.expect("path context");
	assert_eq!(
		output.canonical_path.as_local_path(),
		Some(fixture.long.as_path())
	);

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

/// A path built in-process is not respelled on the way in, as a path a
/// client sends is.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn search_and_thumbnails_take_a_short_spelling_with_no_volume() {
	let fixture = unlocated().await;
	track(&fixture.core, &fixture.library, &fixture.short).await;

	let found = FileSearchQuery::new(FileSearchInput {
		query: "sierra".to_string(),
		scope: SearchScope::Path {
			path: SdPath::local(fixture.short.clone()),
		},
		mode: SearchMode::Normal,
		filters: SearchFilters::default(),
		sort: SortOptions {
			field: SortField::Relevance,
			direction: SortDirection::Desc,
		},
		pagination: PaginationOptions {
			limit: 50,
			offset: 0,
		},
	})
	.execute(fixture.core.context.clone(), session(&fixture.library))
	.await
	.expect("search");
	assert_eq!(found.results.len(), 1, "search under the short spelling");

	ThumbnailGenerateAction::from_input(ThumbnailGenerateInput {
		scope: SdPath::local(fixture.short.clone()),
		recursive: false,
		mode: Default::default(),
	})
	.expect("input")
	.execute(fixture.library.clone(), fixture.core.context.clone())
	.await
	.expect("thumbnails are queued under the short spelling");

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

/// With no volume detected, a folder tracked through a symlink is the folder
/// it points at, reached by either path.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_tracked_through_a_symlink_is_one_source_under_its_target() {
	let fixture = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&fixture.short, &alias).expect("symlink");

	assert_eq!(
		track(&fixture.core, &fixture.library, &alias).await,
		fixture.long
	);
	let file = fixture.long.join("sub/sierra.txt");
	let (record, tag_id) = tag(&fixture.core, &fixture.library, &file).await;
	let source = fixture.core.context.volume_index().sources()[0].id;
	assert_eq!(
		track(&fixture.core, &fixture.library, &fixture.short).await,
		fixture.long
	);
	let sources = fixture.core.context.volume_index().sources();
	assert_eq!(sources.len(), 1);
	assert_eq!(sources[0].id, source);
	kept(&fixture.core, &fixture.library, &file, record, tag_id).await;
	for path in [&alias, &fixture.short, &fixture.long] {
		let reached =
			reach::stores_beneath(&fixture.core.context, &SdPath::local(path.join("sub"))).await;
		assert_eq!(reached.len(), 1, "{} reaches the source", path.display());
	}

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

/// Stop the core, point the stored rows and descriptors in `roots` somewhere
/// else as an older version would have written them, run `away` while nothing
/// is running, and start again.
#[cfg(target_os = "macos")]
async fn reopened(
	core: Arc<Core>,
	library: Arc<Library>,
	data_dir: &TempDir,
	roots: &[(Uuid, &Path, i64)],
	away: impl FnOnce(),
) -> (Arc<Core>, Arc<Library>) {
	reopened_on(core, library, data_dir, roots, None, away).await
}

/// [`reopened`], with the rows in `roots` saved on `volume` when there is one.
#[cfg(target_os = "macos")]
async fn reopened_on(
	core: Arc<Core>,
	library: Arc<Library>,
	data_dir: &TempDir,
	roots: &[(Uuid, &Path, i64)],
	volume: Option<Uuid>,
	away: impl FnOnce(),
) -> (Arc<Core>, Arc<Library>) {
	use sd_core::infra::db::entities::source;
	use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, Set};

	let index = core.context.volume_index();
	for source in index.sources() {
		if let Some(store) = index.store_for(&source.root).await {
			store.flush().await.expect("flush");
		}
	}
	let stores: Vec<PathBuf> = roots
		.iter()
		.map(|(id, ..)| index.store_dir(*id).expect("store"))
		.collect();
	// A map saved under a root the row no longer has is not one an older version
	// would have left, and would answer for whichever row is there instead.
	let snapshots: Vec<PathBuf> = roots
		.iter()
		.filter_map(|(id, ..)| index.snapshot_path_for(&index.source_root(*id)?))
		.collect();
	let database = library.path().join("library.db");
	drop(library);
	core.shutdown().await.expect("shutdown");
	drop(core);
	for snapshot in snapshots {
		std::fs::remove_file(snapshot).ok();
	}

	let db = sea_orm::Database::connect(format!("sqlite://{}", database.display()))
		.await
		.expect("library database");
	for ((id, root, seen), store) in roots.iter().zip(stores) {
		let row = source::Entity::find()
			.filter(source::Column::Uuid.eq(*id))
			.one(&db)
			.await
			.expect("read row")
			.expect("row");
		let mut row: source::ActiveModel = row.into();
		row.root = Set(Some(root.to_string_lossy().into_owned()));
		row.last_seen_at = Set(chrono::Utc::now() + chrono::Duration::hours(*seen));
		if volume.is_some() {
			row.volume_uuid = Set(volume);
		}
		row.update(&db).await.expect("write row");
		describe_as(&store, root);
		if let Some(volume) = volume {
			describe(&store, "volume_uuid", serde_json::json!(volume));
		}
	}
	db.close().await.expect("close");
	away();

	boot_settled(data_dir.path()).await
}

/// Make a store's descriptor name `root`.
#[cfg(target_os = "macos")]
fn describe_as(store: &Path, root: &Path) {
	describe(store, "relative_root", serde_json::json!(root));
}

#[cfg(target_os = "macos")]
fn describe(store: &Path, field: &str, value: serde_json::Value) {
	let path = store.join("source.json");
	let mut descriptor: serde_json::Value =
		serde_json::from_slice(&std::fs::read(&path).expect("descriptor")).expect("json");
	descriptor[field] = value;
	std::fs::write(&path, descriptor.to_string()).expect("write descriptor");
}

#[cfg(target_os = "macos")]
fn source_at(core: &Core, path: &Path) -> Uuid {
	core.context
		.volume_index()
		.source_id_for(path)
		.unwrap_or_else(|| panic!("{} is tracked", path.display()))
}

/// A row an older version saved under a symlink, beside the row at its target.
/// Each answers by its own path, whichever was seen last, and none is dropped.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn adding_a_folder_again_keeps_its_tags_beside_a_row_behind_a_symlink() {
	for link_seen in [-1, 1] {
		let Unlocated {
			core,
			library,
			short,
			long,
			_dirs: (data_dir, _root_dir),
		} = unlocated().await;
		let links = tempfile::tempdir().expect("links");
		let alias = links.path().join("alias");
		std::os::unix::fs::symlink(&short, &alias).expect("symlink");
		// Where an older version saved a source added through the symlink.
		let saved = index_spelling(&alias).into_owned();
		let elsewhere = tempfile::tempdir().expect("elsewhere");
		let other_root = track(&core, &library, elsewhere.path()).await;
		let other = source_at(&core, &other_root);
		track(&core, &library, &short).await;
		let tagged = source_at(&core, &long);
		let file = long.join("sub/sierra.txt");
		let (record, tag_id) = tag(&core, &library, &file).await;

		let (core, library) = reopened(
			core,
			library,
			&data_dir,
			&[(other, &alias, link_seen)],
			|| {},
		)
		.await;
		kept(&core, &library, &file, record, tag_id).await;
		for (path, root, source) in [(&alias, &saved, other), (&short, &long, tagged)] {
			assert_eq!(track(&core, &library, path).await, *root);
			assert_eq!(source_at(&core, root), source);
			kept(&core, &library, &file, record, tag_id).await;
		}

		let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
		kept(&core, &library, &file, record, tag_id).await;
		assert_eq!(source_at(&core, &long), tagged);
		assert_eq!(source_at(&core, &saved), other);
		assert_eq!(core.context.volume_index().sources().len(), 2);
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// What an older version saved under a symlink is found by paths through it,
/// although the same paths otherwise name the folder it leads to.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_source_saved_under_a_symlink_is_found_through_it() {
	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	// Where an older version saved a source added through the symlink.
	let saved = index_spelling(&alias).into_owned();
	let saved_file = saved.join("sub/sierra.txt");
	track(&core, &library, &alias).await;
	let source = source_at(&core, &long);
	let (record, tag_id) = tag(&core, &library, &long.join("sub/sierra.txt")).await;
	let (core, library) = reopened(core, library, &data_dir, &[(source, &alias, 0)], || {}).await;

	assert_eq!(
		listing_settles(&core, &library, alias.join("sub"), &["sierra"]).await,
		["sierra"]
	);
	kept(&core, &library, &saved_file, record, tag_id).await;
	let reached = reach::stores_beneath(&core.context, &SdPath::local(alias.join("sub"))).await;
	assert_eq!(reached.len(), 1);
	assert_eq!(reached[0].source.id, source);
	let found = DecisionGetQuery::from_input(DecisionGetInput {
		path: SdPath::local(alias.join("sub/sierra.txt")),
	})
	.expect("input")
	.execute(core.context.clone(), session(&library))
	.await
	.expect("decisions");
	assert_eq!(found.record_uuid, Some(record));
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A symlink that leads nowhere as the library opens is the same source once
/// its target is back.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn adding_a_folder_again_finds_a_source_whose_target_was_away() {
	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	// Where an older version saved a source added through the symlink.
	let saved = index_spelling(&alias).into_owned();
	let saved_file = saved.join("sub/sierra.txt");
	track(&core, &library, &alias).await;
	let source = source_at(&core, &long);
	let (record, tag_id) = tag(&core, &library, &long.join("sub/sierra.txt")).await;
	let parked = links.path().join("parked");
	let (core, library) = reopened(core, library, &data_dir, &[(source, &alias, 0)], || {
		std::fs::rename(&short, &parked).expect("take the target away")
	})
	.await;
	std::fs::rename(&parked, &short).expect("bring the target back");

	assert_eq!(track(&core, &library, &alias).await, saved);
	assert_eq!(source_at(&core, &saved), source);
	kept(&core, &library, &saved_file, record, tag_id).await;

	let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
	let sources = core.context.volume_index().sources();
	assert_eq!(sources.len(), 1);
	assert_eq!((sources[0].id, &sources[0].root), (source, &saved));
	kept(&core, &library, &saved_file, record, tag_id).await;
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A second folder holding a file named like the first one's.
#[cfg(target_os = "macos")]
fn twin() -> (TempDir, PathBuf) {
	let dir = tempfile::tempdir().expect("twin");
	std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
	std::fs::write(dir.path().join("sub/sierra.txt"), "other").expect("write");
	let short = dir.path().canonicalize().expect("canonicalize");
	(dir, short)
}

#[cfg(target_os = "macos")]
fn repoint(link: &Path, target: &Path) {
	std::fs::remove_file(link).expect("remove symlink");
	std::os::unix::fs::symlink(target, link).expect("symlink");
}

#[cfg(target_os = "macos")]
async fn remove(core: &Arc<Core>, library: &Arc<Library>, source: Uuid) {
	use sd_core::ops::sources::delete::action::{DeleteSourceAction, DeleteSourceInput};

	DeleteSourceAction::from_input(DeleteSourceInput {
		source_id: source.to_string(),
		delete_catalog: false,
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("remove");
}

/// Track the twin by its own path, expecting a source and a record of its own
/// with no tags, then tag its file.
#[cfg(target_os = "macos")]
async fn track_apart(
	core: &Arc<Core>,
	library: &Arc<Library>,
	twin: &Path,
	not: (Uuid, Uuid),
) -> (Uuid, PathBuf, Uuid, Uuid) {
	let root = track(core, library, twin).await;
	let source = source_at(core, &root);
	assert_ne!(source, not.0, "another folder's source");
	let file = root.join("sub/sierra.txt");
	let found = file_info(core, library, file.clone())
		.await
		.expect("indexed");
	assert_ne!(found.id, not.1, "another folder's record");
	assert!(found.tags.is_empty(), "another folder's tags");
	let (record, tag_id) = tag(core, library, &file).await;
	(source, file, record, tag_id)
}

/// A removed source whose catalog is saved under a symlink reopens through it.
/// The folder the symlink is pointed at meanwhile, added by its own path, does
/// not get the catalog.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_removed_catalog_stays_with_its_folder_when_its_symlink_moves() {
	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	// Where an older version saved a source added through the symlink.
	let saved = index_spelling(&alias).into_owned();
	let saved_file = saved.join("sub/sierra.txt");
	track(&core, &library, &alias).await;
	let source = source_at(&core, &long);
	let (record, tag_id) = tag(&core, &library, &long.join("sub/sierra.txt")).await;
	let (core, library) = reopened(core, library, &data_dir, &[(source, &alias, 0)], || {}).await;
	remove(&core, &library, source).await;

	let (_twin_dir, twin) = twin();
	repoint(&alias, &twin);
	let (twin_source, twin_file, twin_record, twin_tag) =
		track_apart(&core, &library, &twin, (source, record)).await;

	repoint(&alias, &short);
	assert_eq!(track(&core, &library, &alias).await, saved);
	assert_eq!(source_at(&core, &saved), source);
	kept(&core, &library, &saved_file, record, tag_id).await;
	kept(&core, &library, &twin_file, twin_record, twin_tag).await;

	let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
	assert_eq!(source_at(&core, &saved), source);
	assert_eq!(source_at(&core, &twin_file), twin_source);
	kept(&core, &library, &saved_file, record, tag_id).await;
	kept(&core, &library, &twin_file, twin_record, twin_tag).await;
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A source or catalog saved under a symlink, added through it after it was
/// pointed at another folder. That folder does not keep it: added by its own
/// path it is a source of its own, and with the symlink back the first has its
/// tags. The same when the symlink led nowhere as the library opened.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_source_added_through_a_changed_symlink_returns_with_it() {
	for how in ["registered", "removed", "target away"] {
		let Unlocated {
			core,
			library,
			short,
			long,
			_dirs: (data_dir, _root_dir),
		} = unlocated().await;
		let links = tempfile::tempdir().expect("links");
		let alias = links.path().join("alias");
		std::os::unix::fs::symlink(&short, &alias).expect("symlink");
		// Where an older version saved a source added through the symlink.
		let saved = index_spelling(&alias).into_owned();
		let saved_file = saved.join("sub/sierra.txt");
		track(&core, &library, &alias).await;
		let source = source_at(&core, &long);
		let (record, tag_id) = tag(&core, &library, &long.join("sub/sierra.txt")).await;
		let (_twin_dir, twin) = twin();
		let parked = links.path().join("parked");
		let (core, library) = reopened(core, library, &data_dir, &[(source, &alias, 0)], || {
			if how == "target away" {
				std::fs::rename(&short, &parked).expect("take the target away");
			}
		})
		.await;
		if how == "removed" {
			remove(&core, &library, source).await;
		}
		repoint(&alias, &twin);

		assert_eq!(track(&core, &library, &alias).await, saved);
		assert_eq!(source_at(&core, &saved), source);
		assert_eq!(core.context.volume_index().sources().len(), 1);
		let (twin_source, twin_file, twin_record, twin_tag) =
			track_apart(&core, &library, &twin, (source, record)).await;

		let (core, library) = reopened(core, library, &data_dir, &[], || {
			if how == "target away" {
				std::fs::rename(&parked, &short).expect("bring the target back");
			}
			repoint(&alias, &short)
		})
		.await;
		assert_eq!(track(&core, &library, &alias).await, saved);
		assert_eq!(source_at(&core, &saved), source);
		kept(&core, &library, &saved_file, record, tag_id).await;
		assert_eq!(source_at(&core, &twin_file), twin_source);
		kept(&core, &library, &twin_file, twin_record, twin_tag).await;
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// A row behind a symlink, beside the row at its target, is not given to the
/// folder the symlink is pointed at later, in this run, after a restart, or
/// after a restart that found the symlink leading nowhere.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_row_behind_a_symlink_does_not_follow_it_to_another_folder() {
	for how in ["running", "restarted", "dangling"] {
		let Unlocated {
			core,
			library,
			short,
			long,
			_dirs: (data_dir, _root_dir),
		} = unlocated().await;
		let links = tempfile::tempdir().expect("links");
		let alias = links.path().join("alias");
		std::os::unix::fs::symlink(&short, &alias).expect("symlink");
		// Where an older version saved a source added through the symlink.
		let saved = index_spelling(&alias).into_owned();
		let saved_file = saved.join("sub/sierra.txt");
		let (_first_dir, first) = twin();
		let first = track(&core, &library, &first).await;
		let linked = source_at(&core, &first);
		let (linked_record, _) = tag(&core, &library, &first.join("sub/sierra.txt")).await;
		track(&core, &library, &short).await;
		let source = source_at(&core, &long);
		let file = long.join("sub/sierra.txt");
		let (record, tag_id) = tag(&core, &library, &file).await;
		let (mut core, mut library) =
			reopened(core, library, &data_dir, &[(linked, &alias, 1)], || {}).await;

		let (_twin_dir, twin) = twin();
		if how != "running" {
			let missing = links.path().join("missing");
			let target = if how == "dangling" { &missing } else { &twin };
			(core, library) =
				reopened(core, library, &data_dir, &[], || repoint(&alias, target)).await;
		}
		repoint(&alias, &twin);
		let (twin_source, twin_file, twin_record, twin_tag) =
			track_apart(&core, &library, &twin, (linked, linked_record)).await;
		kept(&core, &library, &file, record, tag_id).await;

		repoint(&alias, &short);
		assert_eq!(track(&core, &library, &short).await, long);
		let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
		assert_eq!(source_at(&core, &file), source);
		assert_eq!(source_at(&core, &saved_file), linked);
		assert_eq!(source_at(&core, &twin_file), twin_source);
		kept(&core, &library, &file, record, tag_id).await;
		kept(&core, &library, &twin_file, twin_record, twin_tag).await;
		assert_eq!(core.context.volume_index().sources().len(), 3);
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// A tracked folder, or a parent of it, is replaced by a symlink to another
/// one while nothing runs, or the parent by a folder holding an older symlink,
/// whose age says nothing. The source's saved path stays, the other folder is a
/// source of its own, and the first has its tags once it is back.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_replaced_by_a_symlink_while_stopped_keeps_its_source() {
	for how in ["folder", "parent", "older symlink"] {
		let Unlocated {
			core,
			library,
			_dirs: (data_dir, _root_dir),
			..
		} = unlocated().await;
		let dir = tempfile::tempdir().expect("dir");
		let base = dir.path().canonicalize().expect("canonicalize");
		for (name, content) in [("one", "sierra"), ("two", "other")] {
			let sub = base.join(name).join("folder/sub");
			std::fs::create_dir_all(&sub).expect("mkdir");
			std::fs::write(sub.join("sierra.txt"), content).expect("write");
		}
		let (folder, twin) = (base.join("one/folder"), base.join("two/folder"));
		std::fs::create_dir(base.join("older")).expect("mkdir");
		std::os::unix::fs::symlink(&twin, base.join("older/folder")).expect("symlink");
		let root = track(&core, &library, &folder).await;
		let source = source_at(&core, &root);
		let file = root.join("sub/sierra.txt");
		let (record, tag_id) = tag(&core, &library, &file).await;
		// Opened once as it was.
		let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;

		let (replaced, target) = match how {
			"folder" => (folder.clone(), twin.clone()),
			_ => (base.join("one"), base.join("two")),
		};
		let parked = base.join("parked");
		let (core, library) = reopened(core, library, &data_dir, &[], || {
			std::fs::rename(&replaced, &parked).expect("take the folder away");
			if how == "older symlink" {
				std::fs::rename(base.join("older"), &replaced).expect("swap the parent");
			} else {
				std::os::unix::fs::symlink(&target, &replaced).expect("symlink");
			}
		})
		.await;
		assert_eq!(
			core.context.volume_index().source_root(source),
			Some(root.clone()),
			"starting moved the source"
		);
		let (twin_source, twin_file, twin_record, twin_tag) =
			track_apart(&core, &library, &twin, (source, record)).await;

		let (core, library) = reopened(core, library, &data_dir, &[], || {
			if how == "older symlink" {
				std::fs::rename(&replaced, base.join("older")).expect("swap the parent back");
			} else {
				std::fs::remove_file(&replaced).expect("remove symlink");
			}
			std::fs::rename(&parked, &replaced).expect("put the folder back");
		})
		.await;
		assert_eq!(track(&core, &library, &folder).await, root);
		assert_eq!(source_at(&core, &file), source);
		kept(&core, &library, &file, record, tag_id).await;
		assert_eq!(source_at(&core, &twin_file), twin_source);
		kept(&core, &library, &twin_file, twin_record, twin_tag).await;
		assert_eq!(core.context.volume_index().sources().len(), 2);
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// A row behind a symlink whose catalog is kept in the folder itself, beside a
/// row at that folder. Once the symlink is pointed elsewhere the catalog cannot
/// be read through it, and the other folder still gets a source of its own.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_row_with_its_catalog_on_the_source_is_not_given_to_another_folder() {
	use sd_core::{library::AddOverrides, ops::indexing::sources::StorePlacement};

	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	let saved = index_spelling(&alias).into_owned();
	let added = TrackSourceAction::from_input(TrackSourceInput {
		path: short.clone(),
		name: None,
		overrides: AddOverrides {
			placement: Some(StorePlacement::OnSource),
			..Default::default()
		},
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("track");
	let walk = sd_core::infra::job::prelude::JobId(added.job_id.expect("walk"));
	if let Some(walk) = library.jobs().get_job(walk).await {
		walk.wait().await.expect("walk");
	}
	let linked = source_at(&core, &long);
	let file = long.join("sub/sierra.txt");
	let (record, tag_id) = tag(&core, &library, &file).await;
	let (_first_dir, first) = twin();
	let first = track(&core, &library, &first).await;
	let beside = source_at(&core, &first);
	let (core, library) = reopened(
		core,
		library,
		&data_dir,
		&[(linked, &alias, 1), (beside, &long, 0)],
		|| {},
	)
	.await;
	assert_eq!(source_at(&core, &long), beside);

	let (_twin_dir, twin) = twin();
	let (core, library) = reopened(core, library, &data_dir, &[], || repoint(&alias, &twin)).await;
	let (twin_source, twin_file, twin_record, twin_tag) =
		track_apart(&core, &library, &twin, (linked, record)).await;
	assert_eq!(
		core.context.volume_index().source_root(linked),
		Some(saved.clone()),
		"the row stays at its symlink"
	);

	// With the symlink back and the row beside it gone, it is found again.
	remove(&core, &library, beside).await;
	let (core, library) = reopened(core, library, &data_dir, &[], || repoint(&alias, &short)).await;
	assert_eq!(track(&core, &library, &alias).await, saved);
	assert_eq!(source_at(&core, &saved), linked);
	kept(
		&core,
		&library,
		&saved.join("sub/sierra.txt"),
		record,
		tag_id,
	)
	.await;
	assert_eq!(source_at(&core, &twin_file), twin_source);
	kept(&core, &library, &twin_file, twin_record, twin_tag).await;
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A row behind a symlink, beside the row at its target, is removed and the
/// symlink pointed at another folder. Added through the symlink, that folder
/// shows the catalog, as it always did, but does not keep it: it is a source of
/// its own once it is added by its own path, and with the symlink back the
/// catalog has its tags.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_catalog_removed_beside_its_folders_own_returns_with_its_symlink() {
	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	// Where an older version saved a source added through the symlink.
	let saved = index_spelling(&alias).into_owned();
	track(&core, &library, &alias).await;
	let source = source_at(&core, &long);
	let (record, tag_id) = tag(&core, &library, &long.join("sub/sierra.txt")).await;
	let (_first_dir, first) = twin();
	let first = track(&core, &library, &first).await;
	let own = source_at(&core, &first);
	let (own_record, own_tag) = tag(&core, &library, &first.join("sub/sierra.txt")).await;
	let (core, library) = reopened(
		core,
		library,
		&data_dir,
		&[(source, &alias, 1), (own, &long, 0)],
		|| {},
	)
	.await;
	remove(&core, &library, source).await;

	let (_twin_dir, twin) = twin();
	repoint(&alias, &twin);
	assert_eq!(track(&core, &library, &alias).await, saved);
	assert_eq!(source_at(&core, &saved), source);
	let (twin_source, twin_file, twin_record, twin_tag) =
		track_apart(&core, &library, &twin, (source, record)).await;

	repoint(&alias, &short);
	assert_eq!(track(&core, &library, &alias).await, saved);
	let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
	for (root, id, record, tag_id) in [
		(&saved, source, record, tag_id),
		(&long, own, own_record, own_tag),
	] {
		assert_eq!(source_at(&core, root), id);
		kept(
			&core,
			&library,
			&root.join("sub/sierra.txt"),
			record,
			tag_id,
		)
		.await;
	}
	assert_eq!(source_at(&core, &twin_file), twin_source);
	kept(&core, &library, &twin_file, twin_record, twin_tag).await;
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// Have the core find a made-up volume at `mount_point` until it stops. None of
/// these tests detects a real one.
#[cfg(target_os = "macos")]
async fn find_volume(core: &Arc<Core>, mount_point: &Path) -> Uuid {
	use sd_core::volume::{Volume, VolumeFingerprint};

	let volume = Volume::new(
		sd_core::device::get_current_device_id(),
		VolumeFingerprint(format!("made up, at {}", mount_point.display())),
		"Made up".to_string(),
		mount_point.to_path_buf(),
	);
	let id = volume.id;
	core.context
		.volume_manager
		.register_cloud_volume(volume)
		.await;
	id
}

#[cfg(target_os = "macos")]
const DATA_VOLUME: &str = "/System/Volumes/Data";

/// A folder on the startup data volume is one source with its tags, by either
/// spelling, when the volume is found for only one of two adds.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_folder_added_with_and_without_the_data_volume_is_one_source() {
	for found_first in [false, true] {
		let Unlocated {
			core,
			library,
			short,
			long,
			_dirs: (data_dir, _root_dir),
		} = unlocated().await;
		let mut saved_on = None;
		if found_first {
			saved_on = Some(find_volume(&core, Path::new(DATA_VOLUME)).await);
		}
		assert_eq!(add(&core, &library, &short).await.volume_uuid, saved_on);
		let source = source_at(&core, &long);
		let file = long.join("sub/sierra.txt");
		let (record, tag_id) = tag(&core, &library, &file).await;

		let (core, library) = reopened(core, library, &data_dir, &[], || {}).await;
		if !found_first {
			find_volume(&core, Path::new(DATA_VOLUME)).await;
		}
		for path in [&short, &long] {
			let added = add(&core, &library, path).await;
			assert_eq!(added.root, long);
			assert_eq!(
				source_at(&core, &long),
				source,
				"found first: {found_first}"
			);
			assert_eq!(added.volume_uuid, saved_on, "the source keeps its volume");
			assert_eq!(core.context.volume_index().sources().len(), 1);
			kept(&core, &library, &file, record, tag_id).await;
		}
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// An older version left two rows for one folder, one on its volume and one
/// without. Added the way it first was, the folder is the first row with its
/// tags, although the other was seen later, and after a restart too.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_row_that_matches_exactly_answers_beside_a_later_duplicate() {
	for original_on_volume in [false, true] {
		let Unlocated {
			core,
			library,
			short,
			long,
			_dirs: (data_dir, _root_dir),
		} = unlocated().await;
		without_hashing(&library).await;
		let data_volume = Path::new(DATA_VOLUME);
		let (_twin_dir, twin) = twin();
		let file = long.join("sub/sierra.txt");
		let add = if original_on_volume {
			[&twin, &short]
		} else {
			[&short, &twin]
		};
		let first = track(&core, &library, add[0]).await;
		find_volume(&core, data_volume).await;
		let second = track(&core, &library, add[1]).await;
		let (first, second) = (source_at(&core, &first), source_at(&core, &second));
		let (original, duplicate) = if original_on_volume {
			(second, first)
		} else {
			(first, second)
		};
		let (record, tag_id) = tag(&core, &library, &file).await;
		let saved = if original_on_volume {
			long.clone()
		} else {
			long.strip_prefix(data_volume)
				.expect("on the data volume")
				.to_path_buf()
		};
		let (mut core, mut library) =
			reopened(core, library, &data_dir, &[(duplicate, &saved, 0)], || {}).await;
		assert_eq!(source_at(&core, &long), duplicate, "the one seen last");

		for _ in 0..2 {
			if original_on_volume {
				find_volume(&core, data_volume).await;
			}
			assert_eq!(track(&core, &library, &short).await, long);
			assert_eq!(
				source_at(&core, &long),
				original,
				"original on its volume: {original_on_volume}"
			);
			kept(&core, &library, &file, record, tag_id).await;
			assert_eq!(core.context.volume_index().sources().len(), 2);
			(core, library) = reopened(core, library, &data_dir, &[], || {}).await;
		}
		kept(&core, &library, &file, record, tag_id).await;
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// Another drive at the same path, with a volume found for only one of the two,
/// is a source of its own: nothing shows it is the first drive.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn another_drive_at_the_same_path_is_another_source() {
	for first_on_volume in [false, true] {
		let Unlocated {
			core,
			library,
			_dirs: (data_dir, _root_dir),
			..
		} = unlocated().await;
		without_hashing(&library).await;
		let dir = tempfile::tempdir().expect("dir");
		let base = index_spelling(&dir.path().canonicalize().expect("canonicalize")).into_owned();
		let (drive, other) = (base.join("drive"), base.join("other"));
		for (mount, content) in [(&drive, "sierra"), (&other, "other")] {
			std::fs::create_dir_all(mount.join("folder/sub")).expect("mkdir");
			std::fs::write(mount.join("folder/sub/sierra.txt"), content).expect("write");
		}
		let folder = drive.join("folder");
		let file = folder.join("sub/sierra.txt");
		track(&core, &library, &folder).await;
		let source = source_at(&core, &folder);
		let (record, tag_id) = tag(&core, &library, &file).await;

		let swap = || {
			let parked = base.join("parked");
			std::fs::rename(&drive, &parked).expect("take the drive away");
			std::fs::rename(&other, &drive).expect("put the other there");
			std::fs::rename(&parked, &other).expect("keep the first");
		};
		let (core, library) = if first_on_volume {
			// A made-up volume is no mount point, so nothing can be walked on
			// it. The row is moved onto it once its files are in the catalog.
			std::fs::create_dir(drive.join("empty")).expect("mkdir");
			let volume = find_volume(&core, &drive).await;
			add_refused(&core, &library, &drive.join("empty")).await;
			reopened_on(
				core,
				library,
				&data_dir,
				&[(source, Path::new("folder"), 0)],
				Some(volume),
				swap,
			)
			.await
		} else {
			reopened(core, library, &data_dir, &[], swap).await
		};
		assert_eq!(source_at(&core, &folder), source);

		if first_on_volume {
			track(&core, &library, &folder).await;
			let found = file_info(&core, &library, file.clone())
				.await
				.expect("indexed");
			assert_ne!(found.id, record, "the first drive's record");
			assert!(found.tags.is_empty(), "the first drive's tags");
		} else {
			find_volume(&core, &drive).await;
			add_refused(&core, &library, &folder).await;
			if let Some(found) = file_info(&core, &library, file.clone()).await {
				assert_ne!(found.id, record, "the first drive's record");
				assert!(found.tags.is_empty(), "the first drive's tags");
			}
		}
		let second = source_at(&core, &folder);
		assert_ne!(second, source, "first on a volume: {first_on_volume}");

		// Each drive is found again the way it was added.
		if !first_on_volume {
			let (core, library) = reopened(core, library, &data_dir, &[], swap).await;
			track(&core, &library, &folder).await;
			assert_eq!(source_at(&core, &folder), source);
			kept(&core, &library, &file, record, tag_id).await;
			drop(library);
			core.shutdown().await.expect("shutdown");
			continue;
		}
		drop(library);
		core.shutdown().await.expect("shutdown");
	}
}

/// Add a folder on a made-up volume. It is registered, and its walk refused.
#[cfg(target_os = "macos")]
async fn add_refused(core: &Arc<Core>, library: &Arc<Library>, path: &Path) {
	let refused = TrackSourceAction::from_input(TrackSourceInput {
		path: path.to_path_buf(),
		name: None,
		overrides: Default::default(),
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect_err("a made-up volume is not walked")
	.to_string();
	assert!(refused.contains("is not a mount point"), "{refused}");
}

/// A catalog an older version described by the short path is reopened when its
/// folder is added again.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_catalog_saved_in_the_short_spelling_is_reopened() {
	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs,
	} = unlocated().await;
	track(&core, &library, &short).await;
	let source = source_at(&core, &long);
	let file = long.join("sub/sierra.txt");
	let (record, tag_id) = tag(&core, &library, &file).await;
	let store = core
		.context
		.volume_index()
		.store_dir(source)
		.expect("store");
	remove(&core, &library, source).await;
	describe_as(&store, &short);

	assert_eq!(track(&core, &library, &short).await, long);
	assert_eq!(source_at(&core, &long), source);
	kept(&core, &library, &file, record, tag_id).await;
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// An older version saved one folder twice, under two symlinks. Each row is
/// found through its own, and the folder's own path is a third source.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn two_symlinks_to_one_folder_keep_a_source_each() {
	let Unlocated {
		core,
		library,
		short,
		_dirs: (data_dir, _root_dir),
		..
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let mut rows = Vec::new();
	let mut twins = Vec::new();
	for name in ["one", "two"] {
		let alias = links.path().join(name);
		std::os::unix::fs::symlink(&short, &alias).expect("symlink");
		let (dir, path) = twin();
		twins.push(dir);
		let root = track(&core, &library, &path).await;
		let (record, tag_id) = tag(&core, &library, &root.join("sub/sierra.txt")).await;
		rows.push((source_at(&core, &root), alias, record, tag_id));
	}
	let (core, library) = reopened(
		core,
		library,
		&data_dir,
		&[(rows[0].0, &rows[0].1, 0), (rows[1].0, &rows[1].1, 1)],
		|| {},
	)
	.await;

	for (source, alias, record, tag_id) in &rows {
		let saved = index_spelling(alias).into_owned();
		assert_eq!(track(&core, &library, alias).await, saved);
		assert_eq!(source_at(&core, &saved), *source);
		kept(
			&core,
			&library,
			&saved.join("sub/sierra.txt"),
			*record,
			*tag_id,
		)
		.await;
	}
	assert_eq!(core.context.volume_index().sources().len(), 2);
	let own = track(&core, &library, &short).await;
	let own = source_at(&core, &own);
	assert!(rows.iter().all(|(source, ..)| *source != own));
	assert_eq!(core.context.volume_index().sources().len(), 3);
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A folder one library saved under a symlink is refused to another library
/// through that symlink.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_second_library_cannot_add_a_folder_through_the_firsts_symlink() {
	let Unlocated {
		core,
		library,
		short,
		_dirs: (data_dir, _root_dir),
		..
	} = unlocated().await;
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&short, &alias).expect("symlink");
	let root = track(&core, &library, &alias).await;
	let source = source_at(&core, &root);
	let (core, library) = reopened(core, library, &data_dir, &[(source, &alias, 0)], || {}).await;
	let second = core
		.libraries
		.create_library_no_sync("Second", None, core.context.clone())
		.await
		.expect("second library");

	for path in [alias.clone(), alias.join("sub")] {
		let refused = TrackSourceAction::from_input(TrackSourceInput {
			path,
			name: None,
			overrides: Default::default(),
		})
		.expect("input")
		.execute(second.clone(), core.context.clone())
		.await
		.expect_err("the first library keeps it")
		.to_string();
		assert!(refused.contains("kept by one library"), "{refused}");
	}
	assert_eq!(core.context.volume_index().sources().len(), 1);
	drop((library, second));
	core.shutdown().await.expect("shutdown");
}

/// A declare that fails removes only a source it registered itself, not one
/// that already stood at the folder for another binding.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_failed_declare_keeps_a_source_another_binding_uses() {
	use sd_core::{
		infra::{api::Caller, daemon::rpc::execute_json_operation_with_context},
		ops::clients::ClientIdentity,
	};
	use serde_json::json;

	async fn call(
		core: &Arc<Core>,
		library: &Arc<Library>,
		method: &str,
		payload: serde_json::Value,
		client: Option<ClientIdentity>,
	) -> Result<serde_json::Value, String> {
		execute_json_operation_with_context(
			method,
			Some(library.id()),
			payload,
			&core.context,
			Caller::Local,
			client,
		)
		.await
	}

	let Unlocated {
		core,
		library,
		short,
		long,
		_dirs: (data_dir, _root_dir),
	} = unlocated().await;
	call(
		&core,
		&library,
		"action:config.app.update.input",
		json!({ "agent_bindings_enabled": true }),
		None,
	)
	.await
	.expect("enable bindings");
	let registered = call(
		&core,
		&library,
		"action:clients.register.input",
		json!({ "name": "test", "preapprove": [short] }),
		None,
	)
	.await
	.expect("register");
	let client = ClientIdentity {
		id: serde_json::from_value(registered["client"]["id"].clone()).expect("id"),
		name: "test".to_string(),
		library_id: library.id(),
	};
	let declare = |key: &str| {
		json!({
			"key": key,
			"entries": [{ "path": short, "mode": "read" }],
			"actor": "agent:test",
		})
	};
	let method = "action:bindings.declare.input";
	call(
		&core,
		&library,
		method,
		declare("first"),
		Some(client.clone()),
	)
	.await
	.expect("declare");
	let source = source_at(&core, &long);
	let store = core
		.context
		.volume_index()
		.store_dir(source)
		.expect("store");

	// A file where the store belongs: the folder has a source and no store, so
	// the next declare tracks it again and fails.
	let (core, library) = reopened(core, library, &data_dir, &[], || {
		std::fs::remove_dir_all(&store).expect("remove store");
		std::fs::write(&store, "not a store").expect("block store");
	})
	.await;
	call(&core, &library, method, declare("second"), Some(client))
		.await
		.expect_err("the source has no store to hold a space");
	assert_eq!(source_at(&core, &long), source);
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// Operations that take a file by path accept one through the symlink its
/// source was tracked by, and one through a symlink inside another source.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn operations_find_a_source_by_its_symlink() {
	use sd_core::{
		infra::action::CoreAction,
		ops::{
			search::content::{RebuildContentIndexAction, RebuildContentIndexInput},
			thumbs::request::{ThumbRequestAction, ThumbRequestInput},
		},
	};

	let fixture = unlocated().await;
	let (core, library) = (&fixture.core, &fixture.library);
	let outer = tempfile::tempdir().expect("outer");
	let inside = outer.path().join("inside");
	std::os::unix::fs::symlink(&fixture.short, &inside).expect("symlink");
	let links = tempfile::tempdir().expect("links");
	let alias = links.path().join("alias");
	std::os::unix::fs::symlink(&fixture.short, &alias).expect("symlink");
	track(core, library, &alias).await;
	track(core, library, outer.path()).await;
	let record = file_info(core, library, fixture.long.join("sub/sierra.txt"))
		.await
		.expect("indexed")
		.id;

	for folder in [&alias, &inside] {
		let found = DecisionGetQuery::from_input(DecisionGetInput {
			path: SdPath::local(folder.join("sub/sierra.txt")),
		})
		.expect("input")
		.execute(core.context.clone(), session(library))
		.await
		.expect("decisions");
		assert_eq!(found.record_uuid, Some(record), "{}", folder.display());
	}
	RebuildContentIndexAction::from_input(RebuildContentIndexInput {
		path: alias.join("sub"),
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("the source is found by its symlink");
	let tiles = ThumbRequestAction::from_input(ThumbRequestInput {
		paths: vec![SdPath::local(alias.join("sub/sierra.txt"))],
	})
	.expect("input")
	.execute(core.context.clone())
	.await
	.expect("thumbnails")
	.tiles;
	assert_eq!(tiles[0].as_ref().map(|tile| tile.uuid), Some(record));

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

/// A folder to track, by each path that reaches it: a symlink of its own, the
/// system's symlink (`/var`), and the ordinary short path.
#[cfg(target_os = "macos")]
fn reached_by(how: &str, links: &Path) -> (TempDir, PathBuf) {
	let dir = tempfile::tempdir().expect("folder");
	let short = dir.path().canonicalize().expect("canonicalize");
	let path = match how {
		"link" => {
			let alias = links.join("alias");
			std::os::unix::fs::symlink(&short, &alias).expect("symlink");
			alias
		}
		"system link" => {
			// `/var` and `/tmp` lead into `/private`. Spelled out here, since
			// `TMPDIR` can name either.
			let inside = short.strip_prefix("/private").expect("a system symlink");
			Path::new("/").join(inside)
		}
		_ => short,
	};
	(dir, path)
}

/// An agent's listings and searches leave out a hidden space, whichever path
/// its source was tracked by.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn agents_do_not_see_hidden_spaces_of_a_source_tracked_by_another_path() {
	use sd_core::{
		infra::{api::Caller, daemon::rpc::execute_json_operation_with_context},
		ops::clients::ClientIdentity,
		service::agent_mcp::{self, Limits},
	};
	use serde_json::{json, Value};

	let fixture = unlocated().await;
	let (core, library) = (&fixture.core, &fixture.library);
	let links = tempfile::tempdir().expect("links");
	let call = |method: &'static str, payload: Value, client: Option<ClientIdentity>| async move {
		execute_json_operation_with_context(
			method,
			Some(library.id()),
			payload,
			&core.context,
			Caller::Local,
			client,
		)
		.await
		.unwrap_or_else(|e| panic!("{method}: {e}"))
	};
	call(
		"action:config.app.update.input",
		json!({ "agent_bindings_enabled": true }),
		None,
	)
	.await;
	let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
		.await
		.expect("bind");
	let bound = agent_mcp::serve(core.context.clone(), listener, Limits::default()).expect("serve");

	for how in ["link", "system link", "short"] {
		let (_dir, root) = reached_by(how, links.path());
		for folder in ["private", "open"] {
			std::fs::create_dir(root.join(folder)).expect("mkdir");
			std::fs::write(root.join(folder).join("note.txt"), "kestrel").expect("write");
		}
		track(core, library, &root).await;
		let registered = call(
			"action:clients.register.input",
			json!({ "name": how, "preapprove": [root] }),
			None,
		)
		.await;
		let client = ClientIdentity {
			id: serde_json::from_value(registered["client"]["id"].clone()).expect("id"),
			name: how.to_string(),
			library_id: library.id(),
		};
		call(
			"action:bindings.declare.input",
			json!({
				"key": "private",
				"entries": [{ "path": root.join("private"), "mode": "read" }],
				"actor": "agent:test",
			}),
			Some(client),
		)
		.await;

		let grant = CreateGrantAction::from_input(CreateGrantInput {
			path: root.clone(),
			caps: Some(GrantCap::Read),
			ttl_seconds: None,
			label: None,
			kind: None,
			token_format: None,
		})
		.expect("input")
		.execute(library.clone(), core.context.clone())
		.await
		.expect("grant");
		for (tool, arguments, field, expected) in [
			("list_dir", json!({ "path": "" }), "entries", "open"),
			(
				"glob",
				json!({ "pattern": "**/*.txt" }),
				"matches",
				"open/note.txt",
			),
			(
				"grep",
				json!({ "pattern": "kestrel" }),
				"matches",
				"open/note.txt",
			),
		] {
			let reply = reqwest::Client::new()
				.post(format!(
					"http://{bound}/v1/spaces/{}/tools/{tool}",
					grant.grant.id
				))
				.bearer_auth(&grant.token)
				.header("content-type", "application/json")
				.body(arguments.to_string())
				.send()
				.await
				.expect("request")
				.bytes()
				.await
				.expect("body");
			let reply: Value = serde_json::from_slice(&reply).expect("json");
			let found: Vec<&str> = reply[field]
				.as_array()
				.unwrap_or_else(|| panic!("{how}, {tool}: {reply}"))
				.iter()
				.map(|item| item["path"].as_str().expect("path"))
				.collect();
			assert_eq!(found, [expected], "{how}, {tool}");
		}
	}

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}

/// A space's protected patterns hold for a grant on its folder, whichever path
/// its source was tracked by.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_space_protects_its_files_in_a_source_tracked_by_another_path() {
	use sd_core::{
		domain::SpaceKind,
		ops::spaces::{SpaceCreateAction, SpaceCreateInput},
	};

	let fixture = unlocated().await;
	let (core, library) = (&fixture.core, &fixture.library);
	let links = tempfile::tempdir().expect("links");
	for how in ["link", "system link", "short"] {
		let (_dir, root) = reached_by(how, links.path());
		std::fs::write(root.join("id.pem"), "key").expect("write");
		track(core, library, &root).await;
		SpaceCreateAction::from_input(SpaceCreateInput {
			name: None,
			kind: SpaceKind::Folder,
			path: Some(root.clone()),
			content_indexing: None,
			protected: Some(vec!["*.pem".to_string()]),
		})
		.expect("input")
		.execute(library.clone(), core.context.clone())
		.await
		.expect("space");

		// A grant resolves its path, which leaves the short spelling.
		let granted = root.canonicalize().expect("canonicalize");
		let protection = Protection::of(&core.context, &granted, library.id()).await;
		assert_eq!(
			protection.find_below(Path::new("id.pem")),
			Some("id.pem".to_string()),
			"{how}"
		);
		assert_eq!(protection.find_below(Path::new("note.txt")), None, "{how}");
	}

	drop(fixture.library);
	fixture.core.shutdown().await.expect("shutdown");
}
