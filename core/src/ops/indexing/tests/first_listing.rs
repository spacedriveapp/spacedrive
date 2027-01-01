//! A browse walk reads one folder. What the map already holds further down,
//! such as what a startup reconcile found, stays and is brought up to date.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use sd_fs_watcher::{FsEvent, FsEventKind};
use uuid::Uuid;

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
			sources::VolumeKey,
			state::EntryKind,
			store::SourceStore,
			types::Rollup,
			volume_index::{held_handoff, tests::tracked_volume},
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
		tags::{
			apply::{ApplyTagsAction, ApplyTagsInput, TagTargets},
			create::{CreateTagAction, CreateTagInput},
		},
	},
	volume::utils::stand_in::{self, Mount},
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

/// Names no library, so no hashing job is queued. One would read whatever a
/// test has put at a recorded path by then, and tags follow equal bytes.
async fn reconcile(setup: &Setup) {
	reconcile_source(&setup.core.context, None, &setup.root, true)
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

/// What a drive of its own holds, each row tagged with its own path.
const DRIVE: [&str; 8] = [
	"fold",
	"fold/a.txt",
	"fold/sub",
	"fold/sub/b.txt",
	"other",
	"other/c.txt",
	"plain.txt",
	"xray",
];

/// A path, its identity in the map and in the store, and the tags on it.
type Row = (&'static str, Option<Uuid>, Option<Uuid>, Vec<String>);

/// A source on a drive that can leave and come back. While it is away, the
/// folder left at its mount point is another one.
struct Drive {
	setup: Setup,
	root: PathBuf,
	volume: Uuid,
	store: Arc<SourceStore>,
}

impl Drive {
	async fn new(mount: Mount) -> Self {
		let setup = setup().await;
		let (core, library) = (&setup.core, &setup.library);
		let index = core.context.volume_index();
		let root = setup.root.join("drive");
		write(
			&root,
			&[
				"fold/a.txt",
				"fold/sub/b.txt",
				"other/c.txt",
				"plain.txt",
				"xray",
			],
		);
		// A tag reaches every copy of the same bytes, so each file has its own.
		for path in DRIVE.map(|path| root.join(path)) {
			if path.is_file() {
				std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("write");
			}
		}
		stand_in::mount(&root, Mount::Answers);
		let anchor = tracked_volume(library.db(), &root).await;
		let volume = anchor.uuid;
		index.track_volume(volume, root.clone());
		// Held to being a mount point, as a detected drive is.
		index
			.volume_state_changed(volume, &root, VolumeState::Mounted)
			.await;
		index
			.register_source_in(Some(library.id()), &root, Some(anchor))
			.await
			.expect("registered");
		let store = index.store_for(&root).await.expect("store");
		let drive = Self {
			root,
			volume,
			store,
			setup,
		};
		drive.reconcile().await;
		for (path, held, stored, _) in drive.rows().await {
			assert!(held.is_some() && held == stored, "{path}");
			drive.tag(path, held.expect("held")).await;
		}
		for (path, _, _, tags) in drive.rows().await {
			assert_eq!(tags, [path.replace('/', "-")]);
		}
		stand_in::mount(&drive.root, mount);
		drive
	}

	async fn tag(&self, path: &str, record: Uuid) {
		let (library, context) = (&self.setup.library, &self.setup.core.context);
		let tag = CreateTagAction::from_input(CreateTagInput {
			path: path.replace('/', "-"),
			color: None,
			icon: None,
		})
		.expect("input")
		.execute(library.clone(), context.clone())
		.await
		.expect("created")
		.tag;
		ApplyTagsAction::from_input(ApplyTagsInput {
			targets: TagTargets::File(vec![record]),
			tag_ids: vec![tag.id],
		})
		.expect("input")
		.execute(library.clone(), context.clone())
		.await
		.expect("tagged");
	}

	async fn reconcile(&self) {
		let context = &self.setup.core.context;
		reconcile_source(context, None, &self.root, true)
			.await
			.expect("reconciled");
	}

	async fn rows(&self) -> Vec<Row> {
		self.store.flush().await.expect("flush");
		let arena = self.setup.core.context.volume_index();
		let arena = arena.resolve_index(&self.root);
		let mut rows = Vec::new();
		for path in DRIVE {
			let held = arena.read().await.get_entry_uuid(&self.root.join(path));
			let db = self.store.db();
			let stored = db.resolve_path(path).await.expect("resolved");
			let mut tags = Vec::new();
			if let Some(uuid) = stored {
				let state = db.tags_for_records(&[uuid]).await.expect("tags");
				tags.extend(state.into_values().flatten().map(|tag| tag.path));
			}
			rows.push((path, held, stored, tags));
		}
		rows
	}

	/// Unmount it, and have that recorded or not.
	async fn leave(&self, recorded: bool) {
		stand_in::unmount(&self.root);
		std::fs::rename(&self.root, self.setup.root.join("away")).expect("rename");
		std::fs::create_dir(&self.root).expect("mkdir");
		let index = self.setup.core.context.volume_index();
		if recorded {
			index
				.volume_state_changed(self.volume, &self.root, VolumeState::Unmounted)
				.await;
		}
		assert_eq!(index.volume_mounted(self.volume), Some(!recorded));
		assert!(index.dispatch_refusal(&self.root).is_some());
	}

	/// Mount it again and compare it with the disk.
	async fn come_back(&self) {
		std::fs::remove_dir_all(&self.root).expect("remove");
		std::fs::rename(self.setup.root.join("away"), &self.root).expect("rename");
		stand_in::mount(&self.root, Mount::Answers);
		let index = self.setup.core.context.volume_index();
		index
			.volume_state_changed(self.volume, &self.root, VolumeState::Mounted)
			.await;
		self.reconcile().await;
	}

	async fn apply(&self, event: FsEvent) {
		let context = &self.setup.core.context;
		responder::apply(context, &self.root, event, RuleToggles::default())
			.await
			.expect("applied");
	}

	async fn create(&self, path: &str) {
		write(&self.root, &[path]);
		self.apply(FsEvent::create(self.root.join(path))).await;
	}

	async fn remove(&self, path: &str) {
		let path = self.root.join(path);
		if path.is_dir() {
			std::fs::remove_dir_all(&path).expect("remove");
		} else {
			std::fs::remove_file(&path).expect("remove");
		}
		self.apply(FsEvent::remove(path)).await;
	}

	async fn rename(&self, from: &str, to: &str) {
		let (from, to) = (self.root.join(from), self.root.join(to));
		std::fs::rename(&from, &to).expect("rename");
		self.apply(FsEvent::rename(from, to)).await;
	}
}

/// Creating a file over a folder's path and removing it, in the folder a drive
/// left behind, leaves the drive's own rows alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_made_and_removed_over_a_folder_of_a_gone_drive_changes_nothing() {
	for recorded in [true, false] {
		let drive = Drive::new(Mount::Answers).await;
		let before = drive.rows().await;
		drive.leave(recorded).await;
		drive.create("fold").await;
		drive.remove("fold").await;
		assert_eq!(drive.rows().await, before, "away, recorded: {recorded}");
		drive.come_back().await;
		assert_eq!(drive.rows().await, before, "back, recorded: {recorded}");
	}
}

/// So does moving an indexed file onto a folder's path and back again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_moved_over_a_folder_of_a_gone_drive_and_back_keeps_its_identity() {
	for recorded in [true, false] {
		let drive = Drive::new(Mount::Answers).await;
		let before = drive.rows().await;
		drive.leave(recorded).await;
		write(&drive.root, &["xray"]);
		drive.rename("xray", "fold").await;
		drive.rename("fold", "xray").await;
		assert_eq!(drive.rows().await, before, "away, recorded: {recorded}");
		assert!(held_rows(&drive.setup.core, &drive.root, &["xray/a.txt"])
			.await
			.is_empty());
		drive.come_back().await;
		assert_eq!(drive.rows().await, before, "back, recorded: {recorded}");
	}
}

/// A plain removal and a folder moved onto a folder say as little.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removals_and_folder_moves_on_a_gone_drive_change_nothing() {
	for recorded in [true, false] {
		for removes in [true, false] {
			let case = format!("recorded: {recorded}, removes: {removes}");
			let drive = Drive::new(Mount::Answers).await;
			let before = drive.rows().await;
			drive.leave(recorded).await;
			write(&drive.root, &["fold/a.txt", "plain.txt"]);
			std::fs::create_dir(drive.root.join("other")).expect("mkdir");
			if removes {
				drive.remove("fold").await;
				drive.remove("plain.txt").await;
			} else {
				std::fs::remove_dir_all(drive.root.join("fold")).expect("remove");
				drive.rename("other", "fold").await;
			}
			assert_eq!(drive.rows().await, before, "away, {case}");
			drive.come_back().await;
			assert_eq!(drive.rows().await, before, "back, {case}");
		}
	}
}

/// A mounted drive takes every kind of change, also when only the mount table
/// lists it, as for a bind mount.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mounted_drive_takes_every_change() {
	for mount in [Mount::Answers, Mount::ListedOnly] {
		let drive = Drive::new(mount).await;
		let core = &drive.setup.core;
		let index = core.context.volume_index();
		assert_eq!(
			index.dispatch_refusal(&drive.root).is_some(),
			mount == Mount::ListedOnly
		);
		let before = drive.rows().await;
		let identity = |rows: &[Row], path: &str| {
			let row = rows.iter().find(|row| row.0 == path).expect("row");
			(row.1, row.2, row.3.clone())
		};

		drive.create("new.txt").await;
		drive.remove("plain.txt").await;
		// An indexed file moved onto a folder's path, and back.
		std::fs::remove_dir_all(drive.root.join("fold")).expect("remove");
		drive.rename("xray", "fold").await;
		let paths = ["new.txt", "plain.txt", "xray", "fold", "fold/a.txt"];
		assert_eq!(
			held_rows(core, &drive.root, &paths).await,
			["new.txt", "fold"],
			"{mount:?}"
		);
		assert_eq!(
			kind(core, &drive.root.join("fold")).await,
			Some(EntryKind::File)
		);
		let after = drive.rows().await;
		assert_eq!(identity(&after, "fold"), identity(&before, "xray"));
		assert_eq!(identity(&after, "fold/sub/b.txt"), (None, None, vec![]));
		assert_eq!(identity(&after, "plain.txt"), (None, None, vec![]));
		drive.rename("fold", "xray").await;
		assert_eq!(
			identity(&drive.rows().await, "xray"),
			identity(&before, "xray")
		);

		// A file created over a folder takes the folder's place.
		std::fs::remove_dir_all(drive.root.join("other")).expect("remove");
		drive.create("other").await;
		assert_eq!(
			held_rows(core, &drive.root, &["other", "other/c.txt"]).await,
			["other"],
			"{mount:?}"
		);
	}
}

/// A batch under one root loses only the events on the drive that is gone. A
/// file moved off it arrives as a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_keeps_the_events_of_drives_that_are_there() {
	let drive = Drive::new(Mount::Answers).await;
	let (core, root) = (&drive.setup.core, &drive.setup.root);
	let before = drive.rows().await;
	drive.leave(false).await;
	write(root, &["here.txt", "moved.txt", "drive/stray.txt"]);
	let events = vec![
		FsEvent::create(root.join("drive/stray.txt")),
		FsEvent::create(root.join("here.txt")),
		FsEvent::rename(root.join("drive/plain.txt"), root.join("moved.txt")),
	];
	responder::apply_batch(&core.context, root, events, RuleToggles::default())
		.await
		.expect("applied");
	assert_eq!(
		held_rows(core, root, &["here.txt", "moved.txt", "drive/stray.txt"]).await,
		["here.txt", "moved.txt"]
	);
	assert_eq!(drive.rows().await, before);
}

/// Counting a summarized folder again does not read a gone drive's folder as
/// deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_recount_on_a_gone_drive_removes_nothing() {
	for recorded in [true, false] {
		let drive = Drive::new(Mount::Answers).await;
		let context = &drive.setup.core.context;
		let index = context.volume_index();
		let other = drive.root.join("other");
		index.register_for_watching(drive.root.clone());
		index
			.resolve_index(&other)
			.write()
			.await
			.summarise(&other, Rollup { bytes: 1, files: 1 });
		let before = drive.rows().await;
		let change = other.join("c.txt");
		assert_eq!(index.watched_root_for_change(&change).await, None);

		drive.leave(recorded).await;
		assert_eq!(responder::recount_summaries(context).await, 0);
		assert_eq!(drive.rows().await, before, "recorded: {recorded}");
	}
}

/// What the source around the drive holds of its own, each row tagged.
const AROUND: [&str; 3] = ["loose.txt", "pack", "pack/in.txt"];

/// A path, its identity in the map and in the store, and the tags on it.
type OwnedRow = (String, Option<Uuid>, Option<Uuid>, Vec<String>);

impl Drive {
	/// Index and tag `AROUND` in the source around the drive, and watch both.
	async fn surround(&self) -> Vec<OwnedRow> {
		let (root, context) = (&self.setup.root, &self.setup.core.context);
		write(root, &["loose.txt", "pack/in.txt"]);
		for path in ["loose.txt", "pack/in.txt"] {
			std::fs::write(root.join(path), format!("around {path}")).expect("write");
		}
		for path in ["loose.txt", "pack"] {
			let event = FsEvent::create(root.join(path));
			responder::apply(context, root, event, RuleToggles::default())
				.await
				.expect("applied");
		}
		for (path, held, stored, _) in self.around(&AROUND).await {
			assert!(held.is_some() && held == stored, "{path}");
			self.tag(&path, held.expect("held")).await;
		}
		let index = context.volume_index();
		assert!(index.register_for_watching(root.clone()));
		assert!(index.register_for_watching(self.root.clone()));
		let rows = self.around(&AROUND).await;
		for (path, _, _, tags) in &rows {
			assert_eq!(*tags, [path.replace('/', "-")]);
		}
		rows
	}

	/// What the map and the store of the source around the drive hold.
	async fn around(&self, paths: &[&str]) -> Vec<OwnedRow> {
		let (root, index) = (&self.setup.root, self.setup.core.context.volume_index());
		let store = index.store_for(root).await.expect("store");
		store.flush().await.expect("flush");
		let arena = index.resolve_index(root);
		let mut rows = Vec::new();
		for path in paths {
			let held = arena.read().await.get_entry_uuid(&root.join(path));
			let stored = store.db().resolve_path(path).await.expect("resolved");
			let mut tags = Vec::new();
			if let Some(uuid) = stored {
				let state = store.db().tags_for_records(&[uuid]).await.expect("tags");
				tags.extend(state.into_values().flatten().map(|tag| tag.path));
			}
			rows.push((path.to_string(), held, stored, tags));
		}
		rows
	}

	/// Move `from` to `to`, both relative to the source around the drive, and
	/// apply it under the root the watcher would pick, which is returned.
	async fn carry(&self, from: &str, to: &str) -> PathBuf {
		let context = &self.setup.core.context;
		let (from, to) = (self.setup.root.join(from), self.setup.root.join(to));
		std::fs::rename(&from, &to).expect("rename");
		let root = context.volume_index().watched_root_for_change(&to).await;
		let root = root.expect("watched");
		let event = FsEvent::rename(from, to);
		responder::apply(context, &root, event, RuleToggles::default())
			.await
			.expect("applied");
		root
	}
}

fn without_rows(paths: &[&str]) -> Vec<OwnedRow> {
	let row = |path: &&str| (path.to_string(), None, None, Vec::new());
	paths.iter().map(row).collect()
}

/// A file and a folder moved from a drive that is there onto one that is gone
/// leave no row behind, and keep identity and tags when moved back. While the
/// unmount is not recorded the gone drive's own root takes the event, which is
/// dropped, so the old rows wait for the move back or a reconcile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_onto_a_gone_drive_leaves_no_row_behind() {
	for recorded in [true, false] {
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		let before = drive.rows().await;
		drive.leave(recorded).await;
		for path in ["loose.txt", "pack"] {
			let root = drive.carry(path, &format!("drive/{path}")).await;
			assert_eq!(root == drive.setup.root, recorded);
		}
		let away = drive.around(&AROUND).await;
		if recorded {
			assert_eq!(away, without_rows(&AROUND));
		} else {
			assert_eq!(away, around);
		}
		assert_eq!(drive.rows().await, before, "away, recorded: {recorded}");
		// One the map never held has no row to take away, and gets none.
		write(&drive.setup.root, &["fresh.txt"]);
		drive.carry("fresh.txt", "drive/fresh.txt").await;
		let fresh = ["fresh.txt", "drive/fresh.txt"];
		assert_eq!(drive.around(&fresh).await, without_rows(&fresh));

		// Touched while away, so only the move itself says it is the same file.
		let touched = std::time::UNIX_EPOCH + std::time::Duration::from_secs(4_000_000_000);
		std::fs::File::options()
			.write(true)
			.open(drive.root.join("loose.txt"))
			.and_then(|file| file.set_modified(touched))
			.expect("touched");
		for path in ["loose.txt", "pack"] {
			drive.carry(&format!("drive/{path}"), path).await;
		}
		let case = format!("moved back, recorded: {recorded}");
		assert_eq!(drive.around(&AROUND).await, around, "{case}");
		assert_eq!(drive.rows().await, before, "{case}");
		let passed = ["drive/loose.txt", "drive/pack", "drive/pack/in.txt"];
		assert_eq!(drive.around(&passed).await, without_rows(&passed), "{case}");
		if recorded {
			// On to another path that is there, its children come along.
			drive.carry("pack", "drive/pack").await;
			drive.carry("drive/pack", "crate").await;
			let moved = drive.around(&["crate", "crate/in.txt"]).await;
			for (moved, old) in moved.iter().zip(&around[1..]) {
				assert_eq!((moved.1, moved.2, &moved.3), (old.1, old.2, &old.3));
			}
			drive.carry("crate", "pack").await;
		}
		drive.come_back().await;
		assert_eq!(drive.rows().await, before, "back, recorded: {recorded}");
		reconcile(&drive.setup).await;
		assert_eq!(drive.around(&AROUND).await, around, "reconciled, {case}");
	}
}

/// What the gone drive holds where the move ends is not touched, whether that
/// is a file or a folder with children, nor is it after the drive returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_onto_a_row_of_a_gone_drive_keeps_that_row() {
	for recorded in [true, false] {
		for (from, to) in [
			("loose.txt", "drive/plain.txt"),
			("loose.txt", "drive/fold"),
			("pack", "drive/fold"),
			("pack", "drive/plain.txt"),
		] {
			let case = format!("{from} to {to}, recorded: {recorded}");
			let drive = Drive::new(Mount::Answers).await;
			let around = drive.surround().await;
			let before = drive.rows().await;
			drive.leave(recorded).await;
			drive.carry(from, to).await;
			assert_eq!(drive.rows().await, before, "away, {case}");
			let moved: Vec<&str> = AROUND
				.into_iter()
				.filter(|path| path.starts_with(from))
				.collect();
			if recorded {
				assert_eq!(drive.around(&moved).await, without_rows(&moved), "{case}");
			}
			drive.carry(to, from).await;
			assert_eq!(drive.rows().await, before, "moved back, {case}");
			assert_eq!(drive.around(&AROUND).await, around, "moved back, {case}");
			drive.come_back().await;
			assert_eq!(drive.rows().await, before, "back, {case}");
		}
	}
}

/// A drive whose folders are still being handed over from scratch keeps its
/// events while the mount table lists it, and loses them once it is gone. A
/// move from elsewhere in scratch then takes no row of the drive's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drive_still_in_scratch_follows_the_mount_table() {
	let setup = setup().await;
	let (context, library) = (&setup.core.context, &setup.library);
	let index = context.volume_index();
	let spelled = |dir: &tempfile::TempDir| {
		let root = dir.path().canonicalize().expect("root");
		crate::volume::spelling::index_spelling_owned(root)
	};
	let dirs = [(); 2].map(|()| tempfile::tempdir().expect("dir"));
	let (drive, elsewhere) = (spelled(&dirs[0]), spelled(&dirs[1]));
	let browsed = drive.join("browsed");
	write(&browsed, &["kept.txt"]);
	write(&elsewhere, &["loose.txt"]);
	for (root, file) in [(&browsed, "kept.txt"), (&elsewhere, "loose.txt")] {
		index.create_for_indexing(root.clone());
		index.mark_indexing_complete(root);
		let event = FsEvent::create(root.join(file));
		responder::apply(context, root, event, RuleToggles::default())
			.await
			.expect("applied");
	}

	stand_in::mount(&drive, Mount::ListedOnly);
	let anchor = tracked_volume(library.db(), &drive).await;
	let volume = anchor.uuid;
	held_handoff::hold(&drive);
	index
		.volume_state_changed(volume, &drive, VolumeState::Mounted)
		.await;
	let register = {
		let (index, library, drive) = (index.clone(), library.id(), drive.clone());
		tokio::spawn(async move {
			index
				.register_source_in(Some(library), &drive, Some(anchor))
				.await
				.expect("registered")
		})
	};
	let limit = std::time::Duration::from_secs(120);
	tokio::time::timeout(limit, held_handoff::reached(&drive))
		.await
		.expect("the copy reached its hold");
	assert_eq!(index.resolve(&browsed).volume, VolumeKey::Scratch);
	assert_eq!(index.resolve(&elsewhere).volume, VolumeKey::Scratch);
	assert!(index.dispatch_refusal(&browsed).is_some());

	let uuid = |path: PathBuf| async move {
		let arena = index.resolve_index(&path);
		let arena = arena.read().await;
		arena.get_entry_uuid(&path)
	};
	let create = |file: &'static str| {
		let browsed = browsed.clone();
		async move {
			write(&browsed, &[file]);
			let event = FsEvent::create(browsed.join(file));
			responder::apply(context, &browsed, event, RuleToggles::default())
				.await
				.expect("applied");
		}
	};
	create("listed.txt").await;
	assert!(uuid(browsed.join("listed.txt")).await.is_some());

	let kept = uuid(browsed.join("kept.txt")).await;
	assert!(kept.is_some());
	stand_in::unmount(&drive);
	create("unlisted.txt").await;
	let (from, to) = (elsewhere.join("loose.txt"), browsed.join("kept.txt"));
	std::fs::rename(&from, &to).expect("rename");
	let event = FsEvent::rename(from, to.clone());
	responder::apply(context, &elsewhere, event, RuleToggles::default())
		.await
		.expect("applied");
	assert_eq!(uuid(to).await, kept);

	// Recorded as unmounted, it is gone whatever the mount table lists.
	stand_in::mount(&drive, Mount::ListedOnly);
	index
		.volume_state_changed(volume, &drive, VolumeState::Unmounted)
		.await;
	create("recorded.txt").await;
	for file in ["unlisted.txt", "recorded.txt"] {
		assert_eq!(uuid(browsed.join(file)).await, None, "{file}");
	}

	held_handoff::release(&drive);
	register.await.expect("task");
	stand_in::unmount(&drive);
}

/// A reconcile of the source around a drive reads through the mount point, so
/// that source can hold rows of its own for the drive's files. A move onto one
/// of them is dropped, and one back or of a stray file takes no identity from
/// them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_over_a_gone_drive_spares_the_rows_of_the_source_around_it() {
	let inside = DRIVE.map(|path| format!("drive/{path}"));
	let inside = inside.each_ref().map(String::as_str);
	for (from, to) in [
		("loose.txt", "drive/plain.txt"),
		("loose.txt", "drive/fold"),
		("pack", "drive/fold"),
		("pack", "drive/plain.txt"),
	] {
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		reconcile(&drive.setup).await;
		let copies = drive.around(&inside).await;
		for (path, held, stored, _) in &copies {
			assert!(held.is_some() && held == stored, "{path}");
		}
		let before = drive.rows().await;
		drive.leave(true).await;
		for (from, to) in [(from, to), (to, from)] {
			let case = format!("{from} to {to}");
			drive.carry(from, to).await;
			assert_eq!(drive.around(&inside).await, copies, "{case}");
			assert_eq!(drive.around(&AROUND).await, around, "{case}");
			assert_eq!(drive.rows().await, before, "{case}");
		}

		// A file that was never the drive's own, moved out of what it left.
		write(&drive.root, &["plain.txt"]);
		drive.carry("drive/plain.txt", "stray.txt").await;
		assert_eq!(drive.around(&inside).await, copies, "stray");
		let (_, held, stored, tags) = drive.around(&["stray.txt"]).await.remove(0);
		assert!(held.is_some() && held == stored && tags.is_empty());
		assert!(copies.iter().all(|copy| copy.1 != held));
	}
}

/// A file moved onto a gone drive and back before either event is applied
/// keeps its identity and tags, whether the events come one by one or together.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_onto_a_gone_drive_undone_before_it_is_applied_changes_nothing() {
	for together in [true, false] {
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		drive.leave(true).await;
		let (context, root) = (&drive.setup.core.context, &drive.setup.root);
		let mut events = Vec::new();
		for path in ["loose.txt", "pack"] {
			let (here, there) = (root.join(path), drive.root.join(path));
			events.push(FsEvent::rename(here.clone(), there.clone()));
			events.push(FsEvent::rename(there, here));
		}
		let batches = if together {
			vec![events]
		} else {
			events.into_iter().map(|event| vec![event]).collect()
		};
		for events in batches {
			responder::apply_batch(context, root, events, RuleToggles::default())
				.await
				.expect("applied");
		}
		assert_eq!(drive.around(&AROUND).await, around, "together: {together}");
		let passed = ["drive/loose.txt", "drive/pack", "drive/pack/in.txt"];
		assert_eq!(drive.around(&passed).await, without_rows(&passed));
	}
}

impl Drive {
	/// Apply events under the source around the drive, one by one.
	async fn deliver(&self, events: Vec<FsEvent>) {
		for event in events {
			let context = &self.setup.core.context;
			responder::apply(context, &self.setup.root, event, RuleToggles::default())
				.await
				.expect("applied");
		}
	}
}

/// Move `from` onto a gone drive, delete it there and put `stranger` in its
/// place before any event is applied, then move that one out. It arrives as
/// new, and what was deleted leaves with the next reconcile.
async fn replace_on_a_gone_drive(from: &str, stranger: &str, arrives: &[&str]) {
	let drive = Drive::new(Mount::Answers).await;
	let around = drive.surround().await;
	let before = drive.rows().await;
	drive.leave(true).await;
	let (here, there) = (drive.setup.root.join(from), drive.root.join("x"));
	let out = drive.setup.root.join("out");
	// Made before the other goes, so it cannot reuse its inode.
	write(&drive.root, &[stranger]);
	std::fs::rename(&here, &there).expect("rename");
	if there.is_dir() {
		std::fs::remove_dir_all(&there).expect("remove");
	} else {
		std::fs::remove_file(&there).expect("remove");
	}
	std::fs::rename(drive.root.join("stranger"), &there).expect("rename");
	drive
		.deliver(vec![
			FsEvent::rename(here, there.clone()),
			FsEvent::remove(there.clone()),
			FsEvent::create(there.clone()),
		])
		.await;
	std::fs::rename(&there, &out).expect("rename");
	drive.deliver(vec![FsEvent::rename(there, out)]).await;

	let arrived = drive.around(arrives).await;
	for (path, held, stored, tags) in &arrived {
		assert!(held.is_some() && held == stored, "{path}");
		assert!(around.iter().all(|old| old.1 != *held), "{path}");
		assert!(tags.is_empty(), "{path}: {tags:?}");
	}
	drive.come_back().await;
	reconcile(&drive.setup).await;
	assert_eq!(drive.around(arrives).await, arrived, "reconciled");
	let gone: Vec<&str> = AROUND
		.into_iter()
		.filter(|path| path.starts_with(from))
		.collect();
	assert_eq!(drive.around(&gone).await, without_rows(&gone));
	assert_eq!(drive.rows().await, before, "back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_replaced_a_moved_one_on_a_gone_drive_arrives_as_new() {
	replace_on_a_gone_drive("loose.txt", "stranger", &["out"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_that_replaced_a_moved_one_on_a_gone_drive_arrives_as_new() {
	replace_on_a_gone_drive("pack", "stranger/in.txt", &["out", "out/in.txt"]).await;
}

/// Two files made in the same second are moved onto one path of a gone drive
/// in turn, and the one left there moves out before any event is applied. It
/// keeps its own identity and tags.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_moved_over_another_on_a_gone_drive_keeps_its_own_identity() {
	let drive = Drive::new(Mount::Answers).await;
	let root = drive.setup.root.clone();
	let [x1, x2, out] = ["x1.txt", "x2.txt", "out.txt"].map(|path| root.join(path));
	let second = |path: &Path| {
		let created = std::fs::metadata(path).and_then(|metadata| metadata.created());
		let since = created.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
		Some(since.as_secs())
	};
	loop {
		for path in [&x1, &x2] {
			let _ = std::fs::remove_file(path);
			std::fs::write(path, path.to_string_lossy().as_bytes()).expect("write");
		}
		if second(&x1) == second(&x2) {
			break;
		}
	}
	drive
		.deliver(vec![
			FsEvent::create(x1.clone()),
			FsEvent::create(x2.clone()),
		])
		.await;
	for (path, held, stored, _) in drive.around(&["x1.txt", "x2.txt"]).await {
		assert!(held.is_some() && held == stored, "{path}");
		drive.tag(&path, held.expect("held")).await;
	}
	let (_, held, stored, tags) = drive.around(&["x2.txt"]).await.remove(0);
	assert_eq!(tags, ["x2.txt"]);
	let moved = vec![("out.txt".to_string(), held, stored, tags)];
	let before = drive.rows().await;

	drive.leave(true).await;
	let there = drive.root.join("x");
	let mut events = Vec::new();
	for (from, to) in [(&x1, &there), (&x2, &there), (&there, &out)] {
		std::fs::rename(from, to).expect("rename");
		events.push(FsEvent::rename(from.clone(), to.clone()));
	}
	drive.deliver(events).await;
	assert_eq!(drive.around(&["out.txt"]).await, moved);

	drive.come_back().await;
	reconcile(&drive.setup).await;
	assert_eq!(drive.around(&["out.txt"]).await, moved, "reconciled");
	let gone = ["x1.txt", "x2.txt", "drive/x"];
	assert_eq!(drive.around(&gone).await, without_rows(&gone));
	assert_eq!(drive.rows().await, before, "back");
}

/// What `around` holds for `from` and beneath it, as it reads once `from` is
/// at `to`.
fn moved_to(around: &[OwnedRow], from: &str, to: &str) -> Vec<OwnedRow> {
	let rows = around.iter().filter(|row| row.0.starts_with(from));
	rows.cloned()
		.map(|row| (row.0.replacen(from, to, 1), row.1, row.2, row.3))
		.collect()
}

fn paths(rows: &[OwnedRow]) -> Vec<&str> {
	rows.iter().map(|row| row.0.as_str()).collect()
}

/// Move `from` onto a gone drive, where `edited` is written to, and out again.
/// It keeps its identity and tags, and so does what it holds. With `renamed` it
/// is renamed first and no event is applied until it is on the drive. The
/// events of the way there are applied before it moves out and, in another
/// run, only after.
async fn pass_over_a_gone_drive(from: &str, renamed: bool, edited: Option<&str>) {
	// Without the rename, each event in its turn is covered by other tests.
	let runs: &[bool] = if renamed { &[false, true] } else { &[true] };
	for &late in runs {
		let case = format!("{from}, renamed: {renamed}, late: {late}");
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		let before = drive.rows().await;
		drive.leave(true).await;
		let root = drive.setup.root.clone();
		let go = |from: &str, to: &str| {
			let (from, to) = (root.join(from), root.join(to));
			std::fs::rename(&from, &to).expect("rename");
			FsEvent::rename(from, to)
		};
		let mut events = Vec::new();
		if renamed {
			events.push(go(from, "via"));
			events.push(go("via", "drive/x"));
		} else {
			events.push(go(from, "drive/x"));
		}
		if !late {
			drive.deliver(std::mem::take(&mut events)).await;
		}
		if let Some(edited) = edited {
			std::fs::write(root.join(edited), "edited while away").expect("write");
		}
		events.push(go("drive/x", "out"));
		drive.deliver(events).await;

		let moved = moved_to(&around, from, "out");
		assert_eq!(drive.around(&paths(&moved)).await, moved, "{case}");
		drive.come_back().await;
		reconcile(&drive.setup).await;
		let case = format!("reconciled, {case}");
		assert_eq!(drive.around(&paths(&moved)).await, moved, "{case}");
		for left in [from, "via", "drive/x"] {
			let left = moved_to(&around, from, left);
			let left = paths(&left);
			assert_eq!(drive.around(&left).await, without_rows(&left), "{case}");
		}
		assert_eq!(drive.rows().await, before, "{case}");
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_renamed_and_moved_over_a_gone_drive_keeps_its_identity() {
	pass_over_a_gone_drive("loose.txt", true, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_renamed_and_moved_over_a_gone_drive_keeps_its_identity() {
	pass_over_a_gone_drive("pack", true, Some("drive/x/in.txt")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_edited_on_a_gone_drive_before_events_apply_keeps_its_identity() {
	pass_over_a_gone_drive("loose.txt", false, Some("drive/x")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_edited_on_a_gone_drive_before_events_apply_keeps_its_identity() {
	pass_over_a_gone_drive("pack", false, Some("drive/x/in.txt")).await;
}

/// A file moved over another one on a gone drive arrives as new also when every
/// event is applied in one batch after it moved out. Its move within the drive
/// is dropped, so the batch alone does not show that it is another file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_gives_a_replacement_from_a_gone_drive_no_identity() {
	let drive = Drive::new(Mount::Answers).await;
	let around = drive.surround().await;
	drive.leave(true).await;
	let root = &drive.setup.root;
	let [here, stranger, there, out] =
		["loose.txt", "drive/stranger", "drive/x", "out"].map(|path| root.join(path));
	write(&drive.root, &["stranger"]);
	std::fs::rename(&here, &there).expect("rename");
	std::fs::rename(&stranger, &there).expect("rename");
	std::fs::rename(&there, &out).expect("rename");
	let events = vec![
		FsEvent::rename(here, there.clone()),
		FsEvent::rename(stranger, there.clone()),
		FsEvent::rename(there, out),
	];
	let context = &drive.setup.core.context;
	responder::apply_batch(context, root, events, RuleToggles::default())
		.await
		.expect("applied");
	let (_, held, stored, tags) = drive.around(&["out"]).await.remove(0);
	assert!(held.is_some() && held == stored && tags.is_empty());
	assert!(around.iter().all(|old| old.1 != held));
}

/// On a drive that is there, a rename applied after its file went on keeps the
/// identity, the tags and the recorded inode, also when the file was indexed
/// just before and the store may not have written it yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_rename_on_a_drive_that_is_there_keeps_the_record() {
	let drive = Drive::new(Mount::Answers).await;
	let around = drive.surround().await;
	let root = drive.setup.root.clone();
	let inode = |path: PathBuf| async move {
		let metadata = crate::ops::indexing::metadata::extract_metadata(&path, None).await;
		metadata.expect("metadata").inode.map(|inode| inode as i64)
	};
	let store = drive
		.setup
		.core
		.context
		.volume_index()
		.store_for(&root)
		.await;
	let store = store.expect("store");
	for (from, edited) in [("loose.txt", "out"), ("pack", "out/in.txt")] {
		let [here, via, out] = [from, "via", "out"].map(|path| root.join(path));
		std::fs::rename(&here, &via).expect("rename");
		std::fs::rename(&via, &out).expect("rename");
		std::fs::write(root.join(edited), "edited meanwhile").expect("write");
		drive
			.deliver(vec![FsEvent::rename(here.clone(), via.clone())])
			.await;
		let carried = moved_to(&around, from, "via");
		assert_eq!(drive.around(&paths(&carried)).await, carried, "{from}");
		let uuid = carried[0].2.expect("stored");
		let row = store.db().entry_by_uuid(uuid).await.expect("read");
		let recorded = row.expect("row").inode;
		assert!(recorded.is_some() && recorded == inode(out.clone()).await);

		drive.deliver(vec![FsEvent::rename(via, out.clone())]).await;
		let moved = moved_to(&around, from, "out");
		assert_eq!(drive.around(&paths(&moved)).await, moved, "{from}");
		reconcile(&drive.setup).await;
		assert_eq!(
			drive.around(&paths(&moved)).await,
			moved,
			"reconciled, {from}"
		);
		std::fs::rename(&out, &here).expect("rename");
		drive.deliver(vec![FsEvent::rename(out, here)]).await;
	}
	assert_eq!(drive.around(&AROUND).await, around);

	write(&root, &["fresh.txt"]);
	let [here, via, out] = ["fresh.txt", "via", "out"].map(|path| root.join(path));
	drive.deliver(vec![FsEvent::create(here.clone())]).await;
	std::fs::rename(&here, &via).expect("rename");
	std::fs::rename(&via, &out).expect("rename");
	drive.deliver(vec![FsEvent::rename(here, via)]).await;
	let (_, held, stored, _) = drive.around(&["via"]).await.remove(0);
	assert!(held.is_some() && held == stored);
	let row = store.db().entry_by_uuid(stored.expect("stored")).await;
	let recorded = row.expect("read").expect("row").inode;
	assert!(recorded.is_some() && recorded == inode(out).await);
}

/// A file and a folder that left a gone drive and were renamed again before any
/// event is applied keep their identity and tags.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rename_after_leaving_a_gone_drive_keeps_the_identity() {
	for from in ["loose.txt", "pack"] {
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		drive.leave(true).await;
		let path = [from, "drive/x", "out", "last"].map(|path| drive.setup.root.join(path));
		let mut events = Vec::new();
		for step in path.windows(2) {
			std::fs::rename(&step[0], &step[1]).expect("rename");
			events.push(FsEvent::rename(step[0].clone(), step[1].clone()));
		}
		drive.deliver(events).await;
		let moved = moved_to(&around, from, "last");
		assert_eq!(drive.around(&paths(&moved)).await, moved, "{from}");
		drive.come_back().await;
		reconcile(&drive.setup).await;
		assert_eq!(
			drive.around(&paths(&moved)).await,
			moved,
			"reconciled, {from}"
		);
	}
}

/// Move `from` onto a gone drive, edit it, move it out and put another file in
/// the place it left, and `taken` also at its old path, before any event is
/// applied. What moved keeps its identity and tags, and nothing else gets them.
async fn lose_its_place_on_a_gone_drive(from: &str, held: &str, taken: bool) {
	for together in [false, true] {
		let case = format!("{from}, old path taken: {taken}, together: {together}");
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		let before = drive.rows().await;
		drive.leave(true).await;
		let root = drive.setup.root.clone();
		let [here, there, out] = [from, "drive/x", "out"].map(|path| root.join(path));
		std::fs::rename(&here, &there).expect("rename");
		std::fs::write(root.join(format!("drive/x{held}")), "edited while away").expect("write");
		std::fs::rename(&there, &out).expect("rename");
		write(&root, &[&format!("drive/x{held}")]);
		let mut events = vec![FsEvent::rename(here.clone(), there.clone())];
		if taken {
			write(&root, &[&format!("{from}{held}")]);
			events.push(FsEvent::create(here));
		}
		events.push(FsEvent::rename(there.clone(), out));
		events.push(FsEvent::create(there));
		if together {
			let context = &drive.setup.core.context;
			responder::apply_batch(context, &root, events, RuleToggles::default())
				.await
				.expect("applied");
		} else {
			drive.deliver(events).await;
		}

		let moved = moved_to(&around, from, "out");
		let old = moved_to(&around, from, from);
		for step in ["applied", "reconciled", "reconciled twice"] {
			if step == "reconciled" {
				drive.come_back().await;
			}
			if step != "applied" {
				reconcile(&drive.setup).await;
			}
			assert_eq!(drive.around(&paths(&moved)).await, moved, "{step}, {case}");
			for (path, held, stored, tags) in drive.around(&paths(&old)).await {
				assert_eq!(held, stored, "{path}, {step}, {case}");
				assert_eq!(held.is_some(), taken, "{path}, {step}, {case}");
				assert!(around.iter().all(|row| held.is_none() || row.1 != held));
				assert!(tags.is_empty(), "{path}, {step}, {case}: {tags:?}");
			}
			let place = moved_to(&around, from, "drive/x");
			for (path, held, _, tags) in drive.around(&paths(&place)).await {
				assert!(around.iter().all(|row| held.is_none() || row.1 != held));
				assert!(tags.is_empty(), "{path}, {step}, {case}: {tags:?}");
			}
		}
		assert_eq!(drive.rows().await, before, "{case}");
	}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_whose_place_on_a_gone_drive_was_taken_keeps_its_identity() {
	lose_its_place_on_a_gone_drive("loose.txt", "", false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_whose_place_on_a_gone_drive_was_taken_keeps_its_identity() {
	lose_its_place_on_a_gone_drive("pack", "/in.txt", false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_whose_old_path_was_taken_too_keeps_its_identity() {
	lose_its_place_on_a_gone_drive("loose.txt", "", true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_whose_old_path_was_taken_too_keeps_its_identity() {
	lose_its_place_on_a_gone_drive("pack", "/in.txt", true).await;
}

/// A file moved over another on a gone drive, then edited and moved out, keeps
/// its own identity whenever the events are applied.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edited_file_moved_over_another_on_a_gone_drive_keeps_its_identity() {
	for late in [false, true] {
		let drive = Drive::new(Mount::Answers).await;
		let around = drive.surround().await;
		let root = drive.setup.root.clone();
		write(&root, &["first.txt"]);
		drive
			.deliver(vec![FsEvent::create(root.join("first.txt"))])
			.await;
		drive.leave(true).await;
		let [first, here, there, out] =
			["first.txt", "loose.txt", "drive/x", "out"].map(|path| root.join(path));
		std::fs::rename(&first, &there).expect("rename");
		std::fs::rename(&here, &there).expect("rename");
		let mut events = vec![
			FsEvent::rename(first, there.clone()),
			FsEvent::rename(here, there.clone()),
		];
		if !late {
			drive.deliver(std::mem::take(&mut events)).await;
		}
		std::fs::write(&there, "edited while away").expect("write");
		std::fs::rename(&there, &out).expect("rename");
		events.push(FsEvent::rename(there, out));
		drive.deliver(events).await;
		let moved = moved_to(&around, "loose.txt", "out");
		assert_eq!(drive.around(&["out"]).await, moved, "late: {late}");
		drive.come_back().await;
		reconcile(&drive.setup).await;
		assert_eq!(drive.around(&["out"]).await, moved, "reconciled: {late}");
	}
}

/// A hard link made on a gone drive, written to and moved out is not the file
/// moving: the file still at the recorded path keeps its row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hard_link_from_a_gone_drive_leaves_the_file_its_row() {
	let drive = Drive::new(Mount::Answers).await;
	let around = drive.surround().await;
	drive.leave(true).await;
	let [here, there, out] =
		["loose.txt", "drive/x", "out"].map(|path| drive.setup.root.join(path));
	std::fs::hard_link(here, &there).expect("link");
	std::fs::write(&there, "edited while away").expect("write");
	std::fs::rename(&there, &out).expect("rename");
	drive.deliver(vec![FsEvent::rename(there, out)]).await;
	assert_eq!(drive.around(&AROUND).await, around);
}

/// A late rename and a move off a gone drive both wait for the store. A write
/// that failed before is still there for the job whose write it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_rename_leaves_a_failed_write_to_its_job() {
	let drive = Drive::new(Mount::Answers).await;
	drive.surround().await;
	let root = drive.setup.root.clone();
	let index = drive.setup.core.context.volume_index();
	let store = index.store_for(&root).await.expect("store");
	sqlx::raw_sql(
		"CREATE TRIGGER refuse BEFORE INSERT ON record WHEN NEW.title = 'bad.txt'
		 BEGIN SELECT RAISE(ABORT, 'refused'); END;",
	)
	.execute(store.db().pool())
	.await
	.expect("trigger");
	store.flush().await.expect("clean");

	// The refused row is the one the late rename asks for.
	let [bad, via, out] = ["bad.txt", "via", "out"].map(|path| root.join(path));
	write(&root, &["bad.txt"]);
	drive.deliver(vec![FsEvent::create(bad.clone())]).await;
	std::fs::rename(&bad, &via).expect("rename");
	std::fs::rename(&via, &out).expect("rename");
	drive.deliver(vec![FsEvent::rename(bad.clone(), via)]).await;
	assert!(store.flush().await.is_err(), "after a late rename");

	drive.leave(true).await;
	drive.carry("loose.txt", "drive/x").await;
	store.flush().await.expect("clean");
	write(&root, &["bad.txt"]);
	drive.deliver(vec![FsEvent::create(bad)]).await;
	drive.carry("drive/x", "loose.txt").await;
	assert!(store.flush().await.is_err(), "after a move off the drive");
}
