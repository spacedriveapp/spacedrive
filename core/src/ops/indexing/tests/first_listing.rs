//! A browse walk reads one folder. What the map already holds further down,
//! such as what a startup reconcile found, stays and is brought up to date.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use sd_fs_watcher::{FsEvent, FsEventKind};

use crate::{
	config::AppConfig,
	domain::{addressing::SdPath, volume::VolumeState},
	infra::{action::LibraryAction, api::SessionContext, event::Event, query::LibraryQuery},
	library::Library,
	ops::{
		files::query::directory_listing::{
			DirectoryListingInput, DirectoryListingQuery, DirectorySortBy,
		},
		indexing::{
			job::held::{self, Stage},
			reconcile::{reconcile_attached_sources, reconcile_source, revisit_awaiting_access},
			responder,
			state::EntryKind,
			volume_index::tests::tracked_volume,
			RuleToggles,
		},
		search::{
			input::{
				FileSearchInput, PaginationOptions, SearchFilters, SearchMode, SearchScope,
				SortDirection, SortField, SortOptions,
			},
			query::FileSearchQuery,
		},
		sources::track::action::{TrackSourceAction, TrackSourceInput},
	},
	Core,
};

/// A core with the watcher, volume monitoring and networking off. Startup still
/// reconciles the sources it knows, so a test's own pass may run beside that
/// one.
async fn boot(data: &Path) -> Core {
	let mut config = AppConfig::load_or_create(&data.to_path_buf()).expect("config");
	config.services.fs_watcher_enabled = false;
	config.services.volume_monitoring_enabled = false;
	config.services.networking_enabled = false;
	config.save().expect("save config");
	Core::new(data.to_path_buf()).await.expect("core")
}

struct Setup {
	core: Core,
	library: Arc<Library>,
	root: PathBuf,
	_data: tempfile::TempDir,
	_files: tempfile::TempDir,
}

/// A library with one empty registered source.
async fn setup() -> Setup {
	let data = tempfile::tempdir().expect("data dir");
	let files = tempfile::tempdir().expect("files dir");
	let root = files.path().canonicalize().expect("root");
	let core = boot(data.path()).await;
	let library = core
		.libraries
		.create_library("Listing", None, core.context.clone())
		.await
		.expect("library");
	let root = core
		.context
		.volume_manager
		.locate_path(&root)
		.await
		.map_or(root, |(_, spelled)| spelled);
	// The map's own spelling, which is not the canonical one on macOS.
	let root = crate::volume::spelling::index_spelling_owned(root);
	core.context
		.volume_index()
		.register_source_in(Some(library.id()), &root, None)
		.await
		.expect("registered");
	Setup {
		core,
		library,
		root,
		_data: data,
		_files: files,
	}
}

fn session(core: &Core, library: &Library) -> SessionContext {
	let device = core.context.device_manager.device_id().expect("device");
	SessionContext::device_session(device, "test".to_string()).with_library(library.id())
}

fn write(root: &Path, files: &[&str]) {
	for file in files {
		let path = root.join(file);
		std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
		std::fs::write(path, "x").expect("write");
	}
}

/// Sorted names a listing returns, without extensions.
async fn list(core: &Core, library: &Library, dir: &Path) -> Vec<String> {
	let listing = DirectoryListingQuery::from_input(DirectoryListingInput {
		path: SdPath::Physical {
			device_slug: crate::device::get_current_device_slug(),
			path: dir.to_path_buf(),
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
	.execute(core.context.clone(), session(core, library))
	.await
	.expect("listing");
	let mut names: Vec<String> = listing.files.into_iter().map(|file| file.name).collect();
	names.sort();
	names
}

/// List `dir` and wait for the walk that starts to finish everything it does.
async fn browse(core: &Core, library: &Library, dir: &Path) {
	let done = held::hold(dir, Stage::Refreshed);
	list(core, library, dir).await;
	done.reached().await;
	done.release();
}

/// Which of `paths` the map holds under `root`.
async fn held_rows<'a>(core: &Core, root: &Path, paths: &[&'a str]) -> Vec<&'a str> {
	let arena = core.context.volume_index().resolve_index(root);
	let arena = arena.read().await;
	paths
		.iter()
		.copied()
		.filter(|path| arena.has_entry(&root.join(path)))
		.collect()
}

async fn reconcile(setup: &Setup) {
	reconcile_source(
		&setup.core.context,
		Some(setup.library.id()),
		&setup.root,
		true,
	)
	.await
	.expect("reconciled");
}

/// Wait until no read of `dir` is under way, then read again what is queued.
async fn retry(core: &Core, dir: &Path) {
	let index = core.context.volume_index();
	// The watcher service also listens for the answer, so wait on the state.
	tokio::time::timeout(std::time::Duration::from_secs(60), async {
		while index.access_blocked(dir) {
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("the read returned");
	revisit_awaiting_access(&core.context).await;
}

/// What the map says `path` is.
async fn kind(core: &Core, path: &Path) -> Option<EntryKind> {
	let arena = core.context.volume_index().resolve_index(path);
	let arena = arena.read().await;
	arena
		.get_entry_ref(&path.to_path_buf())
		.map(|entry| entry.kind)
}

/// Turn the folder `victor` in `dir` into a file and the file `xray` into a
/// folder.
fn swap_kinds(dir: &Path) {
	std::fs::remove_dir_all(dir.join("victor")).expect("remove");
	std::fs::remove_file(dir.join("xray")).expect("remove");
	write(dir, &["victor", "xray/yankee.txt"]);
}

/// The map after [`swap_kinds`], once the folder was read again.
async fn assert_swapped(core: &Core, library: &Library, dir: &Path) {
	assert_eq!(
		held_rows(
			core,
			dir,
			&["victor", "victor/november.txt", "xray", "xray/yankee.txt"]
		)
		.await,
		["victor", "xray", "xray/yankee.txt"]
	);
	assert_eq!(kind(core, &dir.join("victor")).await, Some(EntryKind::File));
	assert_eq!(
		kind(core, &dir.join("xray")).await,
		Some(EntryKind::Directory)
	);
	assert!(search(core, library, dir, "november").await.is_empty());
	assert_eq!(
		search(core, library, dir, "yankee").await,
		[dir.join("xray/yankee.txt")]
	);
}

/// How many times clients were told to read everything again.
fn refreshes(events: &mut crate::infra::event::EventSubscriber) -> usize {
	let mut count = 0;
	while let Ok(event) = events.try_recv() {
		count += usize::from(matches!(event, Event::Refresh));
	}
	count
}

/// Paths a search under `root` finds for a word.
async fn search(core: &Core, library: &Library, root: &Path, word: &str) -> Vec<PathBuf> {
	FileSearchQuery::new(FileSearchInput {
		query: word.to_string(),
		scope: SearchScope::Path {
			path: SdPath::local(root.to_path_buf()),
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
	.execute(core.context.clone(), session(core, library))
	.await
	.expect("search")
	.results
	.into_iter()
	.filter_map(|result| result.file.sd_path.as_local_path().map(Path::to_path_buf))
	.collect()
}

/// A source that was empty at shutdown and has no snapshot at the next start
/// is filled by the startup reconcile and is not marked as walked. Listing it
/// keeps what the reconcile found further down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_first_listing_after_a_restart_without_a_snapshot_keeps_nested_files() {
	let data = tempfile::tempdir().expect("data dir");
	let files = tempfile::tempdir().expect("files dir");
	let core = boot(data.path()).await;
	let library = core
		.libraries
		.create_library("Restart", None, core.context.clone())
		.await
		.expect("library");
	let library_path = library.path().to_path_buf();
	// The spelling the source is registered under, which the map is keyed by.
	let folder = files.path().canonicalize().expect("root");
	let folder = crate::volume::spelling::index_spelling_owned(folder);
	let tracked = TrackSourceAction::from_input(TrackSourceInput {
		path: folder.clone(),
		name: None,
		overrides: Default::default(),
	})
	.expect("input")
	.execute(library.clone(), core.context.clone())
	.await
	.expect("track");
	if let Some(walk) = library
		.jobs()
		.get_job(crate::infra::job::types::JobId(
			tracked.job_id.expect("a walk"),
		))
		.await
	{
		walk.wait().await.expect("walk");
	}
	let root = core.context.volume_index().sources()[0].root.clone();
	let snapshot = core
		.context
		.volume_index()
		.snapshot_path_for(&root)
		.expect("snapshot path");
	drop(library);
	core.shutdown().await.expect("shutdown");
	drop(core);

	std::fs::remove_file(&snapshot).expect("remove the snapshot");
	let paths = ["sierra.txt", "tango/uniform.txt", "tango/deep/whiskey.txt"];
	write(&root, &paths);

	let core = boot(data.path()).await;
	let library = core
		.libraries
		.list()
		.await
		.into_iter()
		.find(|library| library.path() == library_path)
		.expect("the library loads");
	reconcile_attached_sources(core.context.clone()).await;
	assert_eq!(held_rows(&core, &root, &paths).await, paths);
	assert!(!core.context.volume_index().is_indexed(&root));

	let mut events = core.context.events.subscribe();
	browse(&core, &library, &root).await;

	// The first listing answers with nothing, so its walk has to name the
	// rows that were there already.
	let mut announced = std::collections::BTreeSet::new();
	while let Ok(event) = events.try_recv() {
		if let Event::ResourceChangedBatch { resources, .. } = event {
			for file in resources.as_array().into_iter().flatten() {
				announced.extend(file["name"].as_str().map(str::to_owned));
			}
		}
	}
	assert!(
		announced.contains("sierra") && announced.contains("tango"),
		"{announced:?}"
	);
	assert_eq!(list(&core, &library, &root).await, ["sierra", "tango"]);
	assert_eq!(held_rows(&core, &root, &paths).await, paths);
	assert_eq!(
		search(&core, &library, &root, "whiskey").await,
		[root.join("tango/deep/whiskey.txt")]
	);
	drop(library);
	core.shutdown().await.expect("shutdown");
}

/// A reconcile can land after a walk failed and before the next listing
/// starts its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconcile_between_a_failed_walk_and_the_next_keeps_nested_files() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["sierra.txt"]);
	held::fail(root);
	browse(core, library, root).await;
	assert!(!core.context.volume_index().is_indexed(root));

	let late = held::hold(root, Stage::Claim);
	let done = held::hold(root, Stage::Refreshed);
	tokio::join!(list(core, library, root), async {
		late.reached().await;
		write(root, &["tango/deep/whiskey.txt"]);
		reconcile(&setup).await;
		late.release();
	});
	done.reached().await;
	done.release();

	assert_eq!(
		held_rows(core, root, &["sierra.txt", "tango/deep/whiskey.txt"]).await,
		["sierra.txt", "tango/deep/whiskey.txt"]
	);
}

/// After a failed walk, the next one brings the rows held further down up to
/// date: what is gone or changed in kind leaves, what is new and kept by the
/// rules arrives.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_walk_after_a_failed_one_drops_stale_nested_rows() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(
		root,
		&[
			"tango/uniform.txt",
			"tango/old.txt",
			"tango/gone/x.txt",
			"tango/deep/kind/y.txt",
			"victor/v.txt",
		],
	);
	reconcile(&setup).await;
	held::fail(root);
	browse(core, library, root).await;
	assert!(!core.context.volume_index().is_indexed(root));

	std::fs::remove_file(root.join("tango/old.txt")).expect("remove");
	std::fs::remove_dir_all(root.join("tango/gone")).expect("remove");
	std::fs::remove_dir_all(root.join("tango/deep/kind")).expect("remove");
	std::fs::remove_dir_all(root.join("victor")).expect("remove");
	write(
		root,
		&["tango/deep/kind", "tango/deep/new.txt", "tango/.DS_Store"],
	);
	browse(core, library, root).await;

	assert_eq!(
		held_rows(
			core,
			root,
			&[
				"tango/uniform.txt",
				"tango/old.txt",
				"tango/gone",
				"tango/gone/x.txt",
				"tango/deep/kind",
				"tango/deep/kind/y.txt",
				"tango/deep/new.txt",
				"tango/.DS_Store",
				"victor",
				"victor/v.txt",
			]
		)
		.await,
		["tango/uniform.txt", "tango/deep/kind", "tango/deep/new.txt"]
	);
	assert_eq!(
		list(core, library, &root.join("tango")).await,
		["deep", "uniform"]
	);
}

/// A folder that cannot be read keeps its rows, and does not count as walked.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_folder_keeps_its_rows() {
	use std::os::unix::fs::PermissionsExt;

	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["tango/uniform.txt"]);
	reconcile(&setup).await;
	let tango = root.join("tango");
	let mode = |mode| std::fs::set_permissions(&tango, std::fs::Permissions::from_mode(mode));
	mode(0o000).expect("chmod");
	browse(core, library, root).await;
	mode(0o755).expect("chmod");

	assert_eq!(
		held_rows(core, root, &["tango/uniform.txt"]).await,
		["tango/uniform.txt"]
	);
	assert!(!core.context.volume_index().is_indexed(&tango));
}

/// A folder the watcher removes or moves away stops counting as walked, with
/// everything beneath it, so one made again at that path is walked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_the_watcher_removed_is_walked_when_it_returns() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(
		root,
		&["tango/deep/x.txt", "tango two/x.txt", "victor/x.txt"],
	);
	reconcile(&setup).await;
	let index = core.context.volume_index();
	let [tango, deep, sibling, victor] =
		["tango", "tango/deep", "tango two", "victor"].map(|path| root.join(path));
	for dir in [root, &tango, &deep, &sibling, &victor] {
		index.mark_indexing_complete(dir);
	}

	std::fs::remove_dir_all(&tango).expect("remove");
	std::fs::rename(&victor, root.join("whiskey")).expect("rename");
	for event in [
		FsEvent::remove(tango.clone()),
		FsEvent::rename(victor.clone(), root.join("whiskey")),
	] {
		responder::apply(&core.context, root, event, RuleToggles::default())
			.await
			.expect("applied");
	}
	assert!(!index.is_indexed(&tango), "removed");
	assert!(!index.is_indexed(&deep), "beneath a removed folder");
	assert!(!index.is_indexed(&victor), "moved away");
	assert!(index.is_indexed(&sibling), "shares a name prefix");

	// It comes back empty and gains its file unannounced, so only a walk of
	// it can find the file.
	std::fs::create_dir(&tango).expect("mkdir");
	responder::apply(
		&core.context,
		root,
		FsEvent::new(tango.clone(), FsEventKind::Create),
		RuleToggles::default(),
	)
	.await
	.expect("applied");
	write(root, &["tango/uniform.txt"]);
	browse(core, library, &tango).await;
	assert_eq!(list(core, library, &tango).await, ["uniform"]);
}

/// The second read that confirms a removal can outlast its bound. The folder
/// is queued to be read again, and the deleted file leaves then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_not_confirmed_in_time_is_read_again() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["sierra.txt", "tango.txt"]);
	reconcile(&setup).await;
	std::fs::remove_file(root.join("sierra.txt")).expect("remove");

	// Held until after the walk settles, which it can only do by giving up.
	let recheck = held::hold(root, Stage::Recheck);
	browse(core, library, root).await;
	recheck.reached().await;
	let index = core.context.volume_index();
	let queued = index.access_blocked(root);
	let kept = held_rows(core, root, &["sierra.txt"]).await;
	// Released before the asserts: a read still held would stall the
	// runtime's shutdown instead of failing the test.
	recheck.release();
	assert!(queued, "queued to be read again");
	assert_eq!(kept, ["sierra.txt"]);
	retry(core, root).await;
	assert_eq!(
		held_rows(core, root, &["sierra.txt", "tango.txt"]).await,
		["tango.txt"]
	);
}

/// A kind change the second read does not confirm in time is not written over
/// the old row, or a folder's children would stay under what is now a file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kind_change_not_confirmed_in_time_waits_for_the_next_read() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["victor/november.txt", "xray"]);
	reconcile(&setup).await;
	swap_kinds(root);

	let recheck = held::hold(root, Stage::Recheck);
	browse(core, library, root).await;
	recheck.reached().await;
	recheck.release();
	retry(core, root).await;
	assert_swapped(core, library, root).await;
}

/// The same in a folder read again beneath the browsed one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_nested_kind_change_not_confirmed_in_time_waits_for_the_next_read() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let tango = root.join("tango");
	write(&tango, &["victor/november.txt", "xray"]);
	reconcile(&setup).await;
	swap_kinds(&tango);

	let recheck = held::hold(&tango, Stage::Recheck);
	browse(core, library, root).await;
	recheck.reached().await;
	recheck.release();
	retry(core, &tango).await;
	assert_swapped(core, library, &tango).await;
}

/// A second read that fails queues the folder as well. While it cannot be
/// read it keeps its rows and its place in the queue.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kind_change_whose_second_read_fails_waits_for_the_next_read() {
	use std::os::unix::fs::PermissionsExt;

	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["victor/november.txt", "xray"]);
	reconcile(&setup).await;
	swap_kinds(root);

	let mode = |mode| std::fs::set_permissions(root, std::fs::Permissions::from_mode(mode));
	let listed = held::hold(root, Stage::Listed);
	let done = held::hold(root, Stage::Refreshed);
	list(core, library, root).await;
	listed.reached().await;
	mode(0o000).expect("chmod");
	listed.release();
	done.reached().await;
	done.release();
	retry(core, root).await;
	let queued = core.context.volume_index().awaiting_access_under(root);
	let kept = held_rows(core, root, &["victor/november.txt"]).await;
	mode(0o755).expect("chmod");
	assert_eq!(queued, [root.clone()]);
	assert_eq!(kept, ["victor/november.txt"]);

	retry(core, root).await;
	assert_swapped(core, library, root).await;
	assert!(core
		.context
		.volume_index()
		.awaiting_access_under(root)
		.is_empty());
}

/// A folder listed before it is read again can show a deleted file. Clients
/// are told once when the pass drops rows, and not when it drops none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_dropped_below_a_browsed_folder_refresh_clients_once() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let tango = root.join("tango");
	write(root, &["tango/kept.txt", "tango/old.txt", "victor/old.txt"]);
	reconcile(&setup).await;
	std::fs::remove_file(root.join("tango/old.txt")).expect("remove");
	std::fs::remove_file(root.join("victor/old.txt")).expect("remove");

	let mut events = core.context.events.subscribe();
	let settled = held::hold(root, Stage::Settled);
	let done = held::hold(root, Stage::Refreshed);
	list(core, library, root).await;
	settled.reached().await;
	let early = list(core, library, &tango).await;
	settled.release();
	done.reached().await;
	done.release();
	assert_eq!(early, ["kept", "old"]);
	assert_eq!(refreshes(&mut events), 1);
	assert_eq!(list(core, library, &tango).await, ["kept"]);

	core.context.volume_index().invalidate_path(root);
	browse(core, library, root).await;
	assert_eq!(refreshes(&mut events), 0);
}

/// A pass stopped partway still tells clients what it dropped, and leaves the
/// browsed folder to be walked again, which corrects the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_pass_is_finished_by_the_next_listing() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let paths = ["tango/old.txt", "tango/deep/old.txt", "tango/deep/kept.txt"];
	write(root, &paths);
	reconcile(&setup).await;
	std::fs::remove_file(root.join(paths[0])).expect("remove");
	std::fs::remove_file(root.join(paths[1])).expect("remove");

	let mut events = core.context.events.subscribe();
	held::fail(&root.join("tango/deep"));
	browse(core, library, root).await;
	assert_eq!(held_rows(core, root, &paths).await, paths[1..]);
	assert!(!core.context.volume_index().is_indexed(root));
	assert_eq!(refreshes(&mut events), 1);

	browse(core, library, root).await;
	assert_eq!(held_rows(core, root, &paths).await, paths[2..]);
	assert!(core.context.volume_index().is_indexed(root));
}

/// A folder the reconcile finds gone stops counting as walked, with everything
/// beneath it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_the_reconcile_removed_is_not_walked() {
	let setup = setup().await;
	let (core, root) = (&setup.core, &setup.root);
	write(root, &["tango/deep/x.txt", "victor/x.txt"]);
	reconcile(&setup).await;
	let index = core.context.volume_index();
	let [tango, deep, victor] = ["tango", "tango/deep", "victor"].map(|path| root.join(path));
	for dir in [&tango, &deep, &victor] {
		index.mark_indexing_complete(dir);
	}

	std::fs::remove_dir_all(&tango).expect("remove");
	reconcile(&setup).await;
	assert!(!index.is_indexed(&tango), "removed");
	assert!(!index.is_indexed(&deep), "beneath a removed folder");
	assert!(index.is_indexed(&victor), "still there");
}

/// A folder moved onto a path walked earlier is not walked itself, nor is
/// anything beneath it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_moved_onto_a_walked_path_is_walked() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	std::fs::create_dir(root.join("tango")).expect("mkdir");
	reconcile(&setup).await;
	// Arrives unannounced, so only a walk of the folder can find it.
	write(root, &["tango/uniform.txt"]);
	let index = core.context.volume_index();
	let [whiskey, deep] = ["whiskey", "whiskey/deep"].map(|path| root.join(path));
	for dir in [&whiskey, &deep] {
		index.mark_indexing_complete(dir);
	}

	std::fs::rename(root.join("tango"), &whiskey).expect("rename");
	responder::apply(
		&core.context,
		root,
		FsEvent::rename(root.join("tango"), whiskey.clone()),
		RuleToggles::default(),
	)
	.await
	.expect("applied");
	assert!(!index.is_indexed(&whiskey), "moved onto");
	assert!(!index.is_indexed(&deep), "beneath it");
	browse(core, library, &whiskey).await;
	assert_eq!(list(core, library, &whiskey).await, ["uniform"]);
}

/// Reconcile, and let search answer from the map, which it does only under a
/// walked folder. Checks that it finds `november` before anything changes.
async fn reconcile_searchable(setup: &Setup) {
	reconcile(setup).await;
	let (core, root) = (&setup.core, &setup.root);
	core.context.volume_index().mark_indexing_complete(root);
	assert_eq!(
		search(core, &setup.library, root, "november").await.len(),
		1
	);
}

/// Queue folders to be read again, as a read that failed does.
fn queue(core: &Core, dirs: &[&Path]) {
	for dir in dirs {
		core.context.volume_index().await_access(
			dir.to_path_buf(),
			std::time::Duration::ZERO,
			tokio::spawn(async {}),
		);
	}
}

/// Read every one of `dirs` again in one pass.
async fn retry_all(core: &Core, dirs: &[&Path]) {
	let index = core.context.volume_index();
	tokio::time::timeout(std::time::Duration::from_secs(60), async {
		while dirs.iter().any(|dir| index.access_blocked(dir)) {
			tokio::task::yield_now().await;
		}
	})
	.await
	.expect("the reads returned");
	revisit_awaiting_access(&core.context).await;
}

fn queued(core: &Core, root: &Path) -> Vec<PathBuf> {
	core.context.volume_index().awaiting_access_under(root)
}

/// A folder that cannot be read does not hold up a kind change in another one
/// read in the same pass. What is only absent waits, and so does its folder's
/// place in the queue.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_neighbor_does_not_hold_up_a_kind_change() {
	use std::os::unix::fs::PermissionsExt;

	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let [tango, sierra] = ["tango", "sierra"].map(|path| root.join(path));
	write(&tango, &["victor/november.txt", "xray", "gone.txt"]);
	write(&sierra, &["kept.txt"]);
	reconcile_searchable(&setup).await;
	swap_kinds(&tango);
	std::fs::remove_file(tango.join("gone.txt")).expect("remove");

	let mode = |mode| std::fs::set_permissions(&sierra, std::fs::Permissions::from_mode(mode));
	mode(0o000).expect("chmod");
	queue(core, &[&tango, &sierra]);
	retry_all(core, &[&tango, &sierra]).await;
	mode(0o755).expect("chmod");
	assert_swapped(core, library, &tango).await;
	assert_eq!(
		held_rows(core, root, &["tango/gone.txt", "sierra/kept.txt"]).await,
		["tango/gone.txt", "sierra/kept.txt"]
	);
	assert_eq!(queued(core, root), [sierra.clone(), tango.clone()]);

	retry_all(core, &[&tango, &sierra]).await;
	assert_eq!(
		held_rows(core, root, &["tango/gone.txt", "sierra/kept.txt"]).await,
		["sierra/kept.txt"]
	);
	assert!(queued(core, root).is_empty());
}

/// The retry sees only the queued folder, so a large folder that became a file
/// is more than half of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_folder_replaced_by_a_file_is_corrected_by_the_retry() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let tango = root.join("tango");
	write(&tango, &["victor/november.txt", "xray"]);
	for n in 0..150 {
		write(&tango, &[&format!("victor/{n}.txt")]);
	}
	for n in 0..400 {
		write(root, &[&format!("rest/{n}.txt")]);
	}
	reconcile_searchable(&setup).await;
	swap_kinds(&tango);

	queue(core, &[&tango]);
	retry_all(core, &[&tango]).await;
	assert_swapped(core, library, &tango).await;
	assert_eq!(
		held_rows(core, root, &["tango/victor/149.txt", "rest/399.txt"]).await,
		["rest/399.txt"]
	);
	assert!(queued(core, root).is_empty());
}

/// Entries that are only missing from a read are still withheld when they are
/// most of it, also beside a kind change that is applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_that_finds_most_entries_missing_keeps_them() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let tango = root.join("tango");
	let files: Vec<String> = (0..150).map(|n| format!("{n}.txt")).collect();
	let files: Vec<&str> = files.iter().map(String::as_str).collect();
	write(&tango, &files);
	write(&tango, &["victor/november.txt", "xray"]);
	reconcile_searchable(&setup).await;
	swap_kinds(&tango);
	for file in &files[..120] {
		std::fs::remove_file(tango.join(file)).expect("remove");
	}

	queue(core, &[&tango]);
	retry_all(core, &[&tango]).await;
	assert_eq!(held_rows(core, &tango, &files).await, files);
	assert_swapped(core, library, &tango).await;
	assert_eq!(queued(core, root), [tango]);
}

/// The new file can be edited before the folder is read again, and the watcher
/// then writes it over the folder's row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_before_the_retry_takes_the_old_children_along() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	write(root, &["victor/november.txt", "xray"]);
	reconcile(&setup).await;
	let index = core.context.volume_index();
	let victor = root.join("victor");
	index.mark_indexing_complete(&victor);
	swap_kinds(root);

	let recheck = held::hold(root, Stage::Recheck);
	browse(core, library, root).await;
	recheck.reached().await;
	let before = kind(core, &victor).await;
	// The read stays held, so only the edit can have dropped anything.
	std::fs::write(&victor, "edited").expect("write");
	let applied = responder::apply(
		&core.context,
		root,
		FsEvent::new(victor.clone(), FsEventKind::Modify),
		RuleToggles::default(),
	)
	.await;
	let after = held_rows(core, root, &["victor", "victor/november.txt"]).await;
	let walked = index.is_indexed(&victor);
	recheck.release();
	applied.expect("applied");
	assert_eq!(before, Some(EntryKind::Directory));
	assert_eq!(after, ["victor"]);
	assert!(!walked);
	assert_eq!(search(core, library, root, "victor").await, [victor]);

	retry(core, root).await;
	assert_swapped(core, library, root).await;
}

/// A queued folder that became a file is corrected by its own read, and leaves
/// the queue with what was queued beneath it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_folder_replaced_by_a_file_leaves_the_queue() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let tango = root.join("tango");
	let deep = tango.join("deep");
	write(root, &["tango/deep/november.txt", "sierra.txt"]);
	reconcile_searchable(&setup).await;
	std::fs::remove_dir_all(&tango).expect("remove");
	write(root, &["tango"]);

	queue(core, &[&tango, &deep]);
	retry_all(core, &[&tango, &deep]).await;
	assert!(queued(core, root).is_empty());
	assert_eq!(kind(core, &tango).await, Some(EntryKind::File));
	assert_eq!(
		held_rows(core, root, &["tango", "tango/deep", "sierra.txt"]).await,
		["tango", "sierra.txt"]
	);
	assert!(search(core, library, root, "november").await.is_empty());
	assert_eq!(search(core, library, root, "tango").await, [tango]);
}

/// A folder moved away and linked from its old path still leads to a source
/// registered beneath it, so the link does not drop what the map holds.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_over_a_folder_holding_a_source_keeps_its_rows() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let victor = root.join("victor");
	write(root, &["victor/source/november.txt"]);
	reconcile(&setup).await;
	core.context
		.volume_index()
		.register_source_in(Some(library.id()), &victor.join("source"), None)
		.await
		.expect("registered");
	std::fs::rename(&victor, root.join("whiskey")).expect("rename");
	std::os::unix::fs::symlink(root.join("whiskey"), &victor).expect("symlink");

	responder::apply(
		&core.context,
		root,
		FsEvent::new(victor.clone(), FsEventKind::Modify),
		RuleToggles::default(),
	)
	.await
	.expect("applied");
	assert_eq!(
		held_rows(core, root, &["victor/source/november.txt"]).await,
		["victor/source/november.txt"]
	);
}

/// Put a file over three folders on a drive, each through its own watcher
/// event: an edit, a save through a name that was never indexed, and a move of
/// an indexed file. Returns what the map and the store then hold of
/// `REPLACED`, and what the map says the three are, with the drive unmounted
/// before the events if `away`.
async fn replace_folders_on_a_drive(
	away: bool,
) -> ([Vec<&'static str>; 2], Vec<Option<EntryKind>>) {
	let setup = setup().await;
	let (core, library) = (&setup.core, &setup.library);
	let index = core.context.volume_index();
	let drive = setup.root.join("drive");
	write(&drive, &REPLACED[..3]);
	write(&drive, &["xray"]);
	let anchor = tracked_volume(library.db(), &drive).await;
	let volume = anchor.uuid;
	index.track_volume(volume, drive.clone());
	index
		.register_source_in(Some(library.id()), &drive, Some(anchor))
		.await
		.expect("registered");
	reconcile_source(&core.context, Some(library.id()), &drive, true)
		.await
		.expect("reconciled");
	let store = index.store_for(&drive).await.expect("store");
	store.flush().await.expect("flush");
	assert_eq!(held_rows(core, &drive, &REPLACED).await, REPLACED);
	for path in REPLACED {
		assert!(store.contains_path(&drive.join(path)).await, "{path}");
	}

	if away {
		index
			.volume_state_changed(volume, &drive, VolumeState::Unmounted)
			.await;
	}
	assert_eq!(index.dispatch_refusal(&drive).is_some(), away);

	let [edited, saved, moved] = ["edited", "saved", "moved"].map(|path| drive.join(path));
	let [draft, xray] = ["draft", "xray"].map(|path| drive.join(path));
	// Written before the folders go, so no new file reuses an old one's inode.
	write(&drive, &["edit", "draft"]);
	for (from, to) in [
		(&drive.join("edit"), &edited),
		(&draft, &saved),
		(&xray, &moved),
	] {
		std::fs::remove_dir_all(to).expect("remove");
		std::fs::rename(from, to).expect("rename");
	}
	for event in [
		FsEvent::new(edited, FsEventKind::Modify),
		FsEvent::rename(draft, saved),
		FsEvent::rename(xray, moved),
	] {
		responder::apply(&core.context, &drive, event, RuleToggles::default())
			.await
			.expect("applied");
	}

	store.flush().await.expect("flush");
	let mut stored = Vec::new();
	for path in REPLACED {
		if store.contains_path(&drive.join(path)).await {
			stored.push(path);
		}
	}
	let mut kinds = Vec::new();
	for path in &REPLACED[3..] {
		kinds.push(kind(core, &drive.join(path)).await);
	}
	([held_rows(core, &drive, &REPLACED).await, stored], kinds)
}

const REPLACED: [&str; 6] = [
	"edited/november.txt",
	"saved/november.txt",
	"moved/november.txt",
	"edited",
	"saved",
	"moved",
];

/// What is at a folder's path while its volume is away is not on that volume,
/// so it takes nothing from the map or the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_over_a_folder_on_an_unmounted_volume_drops_nothing() {
	assert_eq!(
		replace_folders_on_a_drive(true).await,
		(
			[REPLACED.to_vec(), REPLACED.to_vec()],
			vec![Some(EntryKind::Directory); 3]
		)
	);
}

/// On a mounted volume the same events take the children along, in the map and
/// the store.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_over_a_folder_drops_its_children_from_the_store() {
	assert_eq!(
		replace_folders_on_a_drive(false).await,
		(
			[REPLACED[3..].to_vec(), REPLACED[3..].to_vec()],
			vec![Some(EntryKind::File); 3]
		)
	);
}
