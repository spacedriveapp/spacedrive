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
		sources::track::action::{TrackSourceAction, TrackSourceInput},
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
	let mut config = TestConfigBuilder::new(data_dir.to_path_buf())
		.build()
		.expect("config");
	config.services.fs_watcher_enabled = true;
	config.save().expect("save config");
	Arc::new(Core::new(data_dir.to_path_buf()).await.expect("core"))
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
	output.root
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
	let core = boot(data_dir.path()).await;
	let library = only_library(&core).await;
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
