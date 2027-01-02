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
			job::{
				held::{self, Stage},
				IndexScope, IndexerJob, IndexerJobConfig,
			},
			reconcile::{reconcile_attached_sources, reconcile_source, revisit_awaiting_access},
			responder,
			state::EntryKind,
			store::SourceStore,
			volume_index::tests::tracked_volume,
			ArenaWriter, RuleToggles, Seen,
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
	volume::utils::stand_in,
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

/// A kind change waits while another folder read in the same pass cannot be
/// read, since what the old folder held may have moved there. So do entries
/// that are only missing, and the folder keeps its place in the queue.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unreadable_neighbor_holds_up_a_kind_change() {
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
	let held = [
		"tango/victor/november.txt",
		"tango/gone.txt",
		"sierra/kept.txt",
	];
	assert_eq!(held_rows(core, root, &held).await, held);
	assert_eq!(
		kind(core, &tango.join("victor")).await,
		Some(EntryKind::Directory)
	);
	assert_eq!(kind(core, &tango.join("xray")).await, Some(EntryKind::File));
	assert_eq!(queued(core, root), [sierra.clone(), tango.clone()]);

	retry_all(core, &[&tango, &sierra]).await;
	assert_swapped(core, library, &tango).await;
	assert_eq!(held_rows(core, root, &held).await, ["sierra/kept.txt"]);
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
/// then writes it over the folder's row. The kinds match from then on, and the
/// retry still drops what the folder held.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edit_before_the_retry_does_not_keep_the_old_children() {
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
	std::fs::write(&victor, "edited").expect("write");
	let applied = responder::apply(
		&core.context,
		root,
		FsEvent::new(victor.clone(), FsEventKind::Modify),
		RuleToggles::default(),
	)
	.await;
	recheck.release();
	applied.expect("applied");
	assert_eq!(before, Some(EntryKind::Directory));

	retry(core, root).await;
	assert_swapped(core, library, root).await;
	assert!(!index.is_indexed(&victor));
	assert!(queued(core, root).is_empty());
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
	reconcile(&setup).await;
	assert_eq!(
		held_rows(core, root, &["victor/source/november.txt"]).await,
		["victor/source/november.txt"]
	);
}

/// The watcher can write a file over a folder's row, and the folder can be back
/// before its parent is listed. The walk then leaves nothing of the old folder
/// that no folder leads to.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_back_in_place_of_a_file_is_listed_whole() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let victor = root.join("victor");
	write(root, &["victor/november.txt", "victor/deep/oscar.txt"]);
	reconcile(&setup).await;
	std::fs::rename(&victor, root.join("aside")).expect("rename");
	write(root, &["victor"]);
	let event = FsEvent::new(victor.clone(), FsEventKind::Modify);
	responder::apply(&core.context, root, event, RuleToggles::default())
		.await
		.expect("applied");
	assert_eq!(kind(core, &victor).await, Some(EntryKind::File));
	std::fs::remove_file(&victor).expect("remove");
	std::fs::rename(root.join("aside"), &victor).expect("rename");

	browse(core, library, root).await;
	assert_eq!(kind(core, &victor).await, Some(EntryKind::Directory));
	{
		let arena = core.context.volume_index().resolve_index(root);
		let arena = arena.read().await;
		for path in arena.entries().into_keys() {
			if path != *root && path.starts_with(root) {
				let siblings = arena.list_directory(path.parent().expect("parent"));
				assert!(siblings.is_some_and(|all| all.contains(&path)), "{path:?}");
			}
		}
	}
	browse(core, library, &victor).await;
	assert_eq!(list(core, library, &victor).await, ["deep", "november"]);
}

/// A path, its identity in the map and in the store, and the tags on it.
type Row = (String, Option<Uuid>, Option<Uuid>, Vec<String>);

/// What a drive inside the source holds.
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

/// What the source around the drive holds of its own.
const AROUND: [&str; 3] = ["loose.txt", "pack", "pack/in.txt"];

/// A source on a drive that can leave and come back, inside another source.
/// Every row is tagged with its own path. While the drive is away, the folder
/// left at its mount point is another one.
struct Drive {
	setup: Setup,
	root: PathBuf,
	volume: Uuid,
}

impl Drive {
	async fn new() -> Self {
		let setup = setup().await;
		let (core, library) = (&setup.core, &setup.library);
		let index = core.context.volume_index();
		let root = setup.root.join("drive");
		// A tag reaches every copy of the same bytes, so each file has its own.
		for file in DRIVE.iter().filter(|path| path.contains(['.', 'x'])) {
			write(&root, &[file]);
			std::fs::write(root.join(file), format!("drive {file}")).expect("write");
		}
		for file in ["loose.txt", "pack/in.txt"] {
			write(&setup.root, &[file]);
			std::fs::write(setup.root.join(file), format!("around {file}")).expect("write");
		}
		stand_in::mount(&root);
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
		assert!(index.register_for_watching(setup.root.clone()));
		assert!(index.register_for_watching(root.clone()));
		let drive = Self {
			setup,
			root,
			volume,
		};
		drive.reconcile().await;
		for path in ["loose.txt", "pack"] {
			let event = FsEvent::create(drive.setup.root.join(path));
			responder::apply(
				&drive.setup.core.context,
				&drive.setup.root,
				event,
				RuleToggles::default(),
			)
			.await
			.expect("applied");
		}
		for (path, held, stored, _) in [drive.around(&AROUND).await, drive.inside(&DRIVE).await]
			.into_iter()
			.flatten()
		{
			assert!(held.is_some() && held == stored, "{path}");
			drive.tag(&path, held.expect("held")).await;
		}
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
		reconcile_source(&self.setup.core.context, None, &self.root, true)
			.await
			.expect("reconciled");
	}

	/// What the map and the store of the source at `root` hold of `paths`.
	async fn rows(&self, root: &Path, paths: &[&str]) -> Vec<Row> {
		let index = self.setup.core.context.volume_index();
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

	async fn inside(&self, paths: &[&str]) -> Vec<Row> {
		self.rows(&self.root, paths).await
	}

	async fn around(&self, paths: &[&str]) -> Vec<Row> {
		self.rows(&self.setup.root, paths).await
	}

	/// Unmount it, and have that recorded or not.
	async fn leave(&self, recorded: bool) {
		stand_in::unmount(&self.root);
		std::fs::rename(&self.root, self.setup._files.path().join("away")).expect("rename");
		std::fs::create_dir(&self.root).expect("mkdir");
		let index = self.setup.core.context.volume_index();
		if recorded {
			index
				.volume_state_changed(self.volume, &self.root, VolumeState::Unmounted)
				.await;
		}
		assert!(index.dispatch_refusal(&self.root).is_some());
	}

	async fn come_back(&self) {
		std::fs::remove_dir_all(&self.root).expect("remove");
		std::fs::rename(self.setup._files.path().join("away"), &self.root).expect("rename");
		stand_in::mount(&self.root);
		self.setup
			.core
			.context
			.volume_index()
			.volume_state_changed(self.volume, &self.root, VolumeState::Mounted)
			.await;
	}

	/// Rename on disk, both ends relative to the source around the drive.
	fn go(&self, from: &str, to: &str) -> FsEvent {
		let (from, to) = (self.setup.root.join(from), self.setup.root.join(to));
		std::fs::rename(&from, &to).expect("rename");
		FsEvent::rename(from, to)
	}

	/// Apply events one by one, each under the root the watcher would pick.
	async fn deliver(&self, events: impl IntoIterator<Item = FsEvent>) {
		let context = &self.setup.core.context;
		for event in events {
			let root = context.volume_index().watched_root_for_change(&event.path);
			let root = root.await.expect("watched");
			responder::apply(context, &root, event, RuleToggles::default())
				.await
				.expect("applied");
		}
	}
}

impl Drop for Drive {
	fn drop(&mut self) {
		stand_in::unmount(&self.root);
	}
}

/// The rows at `from` and beneath it, as they read once `from` is at `to`.
fn moved_to(rows: &[Row], from: &str, to: &str) -> Vec<Row> {
	rows.iter()
		.filter(|row| Path::new(&row.0).starts_with(from))
		.cloned()
		.map(|row| (row.0.replacen(from, to, 1), row.1, row.2, row.3))
		.collect()
}

fn paths(rows: &[Row]) -> Vec<&str> {
	rows.iter().map(|row| row.0.as_str()).collect()
}

/// On a mounted drive, files and folders are created, edited, renamed, moved
/// and removed by events, and two reconciles find nothing to correct.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_on_a_mounted_drive_keep_identities() {
	let drive = Drive::new().await;
	let before = drive.inside(&DRIVE).await;
	let root = drive.root.clone();
	write(&root, &["new.txt", "nest/n.txt"]);
	std::fs::write(root.join("plain.txt"), "edited").expect("write");
	drive
		.deliver([
			FsEvent::create(root.join("new.txt")),
			FsEvent::create(root.join("nest")),
			FsEvent::new(root.join("plain.txt"), FsEventKind::Modify),
		])
		.await;
	for (from, to) in [("plain.txt", "renamed.txt"), ("xray", "nest/xray")] {
		let event = drive.go(&format!("drive/{from}"), &format!("drive/{to}"));
		drive.deliver([event]).await;
	}
	let event = drive.go("drive/fold", "drive/nest/fold");
	drive.deliver([event]).await;
	std::fs::remove_dir_all(root.join("other")).expect("remove");
	drive.deliver([FsEvent::remove(root.join("other"))]).await;

	let mut moved = moved_to(&before, "plain.txt", "renamed.txt");
	moved.extend(moved_to(&before, "xray", "nest/xray"));
	moved.extend(moved_to(&before, "fold", "nest/fold"));
	let new = ["new.txt", "nest", "nest/n.txt"];
	let arrived = drive.inside(&new).await;
	for (path, held, stored, tags) in &arrived {
		assert!(held.is_some() && held == stored, "{path}");
		assert!(tags.is_empty(), "{path}: {tags:?}");
	}
	for pass in 0..3 {
		if pass > 0 {
			drive.reconcile().await;
		}
		assert_eq!(drive.inside(&paths(&moved)).await, moved, "pass {pass}");
		assert_eq!(drive.inside(&new).await, arrived, "pass {pass}");
		for (path, held, stored, _) in drive.inside(&DRIVE).await {
			assert!(held.is_none() && stored.is_none(), "{path}, pass {pass}");
		}
	}
}

/// Events in the folder a drive left behind, once its unmount is recorded,
/// leave the drive's own rows alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_on_a_gone_drive_leave_its_rows_alone() {
	let drive = Drive::new().await;
	let (before, around) = (drive.inside(&DRIVE).await, drive.around(&AROUND).await);
	drive.leave(true).await;
	let fold = drive.root.join("fold");
	write(&drive.root, &["fold"]);
	drive.deliver([FsEvent::create(fold.clone())]).await;
	std::fs::remove_file(&fold).expect("remove");
	drive.deliver([FsEvent::remove(fold)]).await;
	for (from, to) in [("loose.txt", "drive/plain.txt"), ("pack", "drive/fold")] {
		let event = drive.go(from, to);
		drive.deliver([event]).await;
		let event = drive.go(to, from);
		drive.deliver([event]).await;
	}
	assert_eq!(drive.inside(&DRIVE).await, before);
	assert_eq!(drive.around(&AROUND).await, around);
	drive.come_back().await;
	for _ in 0..2 {
		drive.reconcile().await;
		reconcile(&drive.setup).await;
		assert_eq!(drive.inside(&DRIVE).await, before);
		assert_eq!(drive.around(&AROUND).await, around);
	}
}

/// A file or folder made where another was before it moved onto a gone drive is
/// a new one, whether the other took a place there or lost its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_made_where_one_left_for_a_gone_drive_is_new() {
	for (from, held) in [("loose.txt", ""), ("pack", "/in.txt")] {
		for replaced in [false, true] {
			let case = format!("{from}, replaced there: {replaced}");
			let drive = Drive::new().await;
			let around = drive.around(&AROUND).await;
			let root = drive.setup.root.clone();
			// Made before anything is deleted, so none reuses an inode.
			for name in ["first", "fresh", "stranger"] {
				write(&root, &[&format!("{name}{held}")]);
			}
			drive.deliver([FsEvent::create(root.join("first"))]).await;
			drive.leave(true).await;
			let there = drive.root.join("x");
			let clear = || {
				if there.is_dir() {
					std::fs::remove_dir_all(&there).expect("remove");
				}
			};
			if replaced {
				let event = drive.go(from, "drive/x");
				clear();
				drive.go("stranger", "drive/x");
				drive.deliver([event]).await;
			} else {
				let event = drive.go("first", "drive/x");
				drive.deliver([event]).await;
				clear();
				let event = drive.go(from, "drive/x");
				drive.deliver([event]).await;
			}
			drive.go("fresh", from);
			drive.deliver([FsEvent::create(root.join(from))]).await;

			let old = moved_to(&around, from, from);
			let made = drive.around(&paths(&old)).await;
			for (path, held, stored, tags) in &made {
				assert!(held.is_some() && held == stored, "{path}, {case}");
				assert!(around.iter().all(|row| row.1 != *held), "{path}, {case}");
				assert!(tags.is_empty(), "{path}, {case}: {tags:?}");
			}
			drive.come_back().await;
			for _ in 0..2 {
				drive.reconcile().await;
				reconcile(&drive.setup).await;
				assert_eq!(drive.around(&paths(&old)).await, made, "{case}");
			}
		}
	}
}

/// A file that passed over a gone drive keeps its identity and tags when its
/// events are applied late: after an atomic save, with another file taking its
/// name on the way or its place on the drive, and renamed and edited since.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_passed_over_a_gone_drive_keeps_its_identity() {
	for case in ["saved", "name reused", "place taken", "renamed since"] {
		let drive = Drive::new().await;
		let around = drive.around(&AROUND).await;
		let root = drive.setup.root.clone();
		drive.leave(true).await;
		let edit = |path: &str| std::fs::write(root.join(path), "edited since").expect("write");
		let mut events = Vec::new();
		match case {
			"saved" => {
				edit("draft");
				events.push(drive.go("draft", "loose.txt"));
				events.push(drive.go("loose.txt", "drive/x"));
				events.push(drive.go("drive/x", "out"));
			}
			"name reused" => {
				events.push(drive.go("loose.txt", "via"));
				events.push(drive.go("via", "drive/x"));
				write(&root, &["via"]);
				events.push(FsEvent::create(root.join("via")));
				events.push(drive.go("drive/x", "out"));
			}
			"place taken" => {
				events.push(drive.go("loose.txt", "drive/x"));
				edit("drive/x");
				events.push(drive.go("drive/x", "out"));
				write(&root, &["drive/x"]);
				events.push(FsEvent::create(root.join("drive/x")));
			}
			_ => {
				let event = drive.go("loose.txt", "drive/x");
				drive.deliver([event]).await;
				events.push(drive.go("drive/x", "via"));
				events.push(drive.go("via", "out"));
				edit("out");
			}
		}
		drive.deliver(events).await;
		let moved = moved_to(&around, "loose.txt", "out");
		assert_eq!(drive.around(&["out"]).await, moved, "{case}");
		drive.come_back().await;
		for _ in 0..2 {
			drive.reconcile().await;
			reconcile(&drive.setup).await;
			assert_eq!(drive.around(&["out"]).await, moved, "reconciled, {case}");
		}
	}
}

/// A walk or reconcile writing a file over a folder's row, or over a file the
/// watcher put there, drops nothing while the drive is not mounted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_walk_takes_nothing_from_a_drive_that_is_not_mounted() {
	for recorded in [true, false] {
		let drive = Drive::new().await;
		let children = ["fold/a.txt", "fold/sub", "fold/sub/b.txt"];
		let before = drive.inside(&children).await;
		drive.leave(recorded).await;
		write(&drive.root, &["fold"]);
		let fold = drive.root.join("fold");
		let index = drive.setup.core.context.volume_index();
		let writer = async || {
			ArenaWriter::new(
				index.resolve_index(&drive.root),
				drive.setup.core.context.events.clone(),
				index.store_for(&drive.root).await,
			)
			.forgetting_walked(index.clone())
		};
		let seen = async || {
			let seen = crate::ops::indexing::metadata::extract_metadata(&fold, None).await;
			Seen::Entries(vec![seen.expect("metadata")])
		};
		let walk = writer().await.replacing_folders();
		walk.apply(seen().await).await;
		assert_eq!(drive.inside(&children).await, before, "a folder's row");
		// As the watcher writes it.
		writer().await.apply(seen().await).await;
		assert_eq!(
			kind(&drive.setup.core, &fold).await,
			Some(EntryKind::File),
			"recorded: {recorded}"
		);
		walk.apply(seen().await).await;
		assert_eq!(drive.inside(&children).await, before, "a file's row");
	}
}

/// The watcher wrote a file over a folder's row, and the folder is back. While
/// another folder cannot be read, the reconcile removes nothing there, so the
/// folder keeps its identity and tags. Nothing is remounted here: that starts a
/// refill of the map from the store, which can put the folder's row back first.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_back_in_place_of_a_file_keeps_its_rows_beside_an_unreadable_one() {
	use std::os::unix::fs::PermissionsExt;

	let drive = Drive::new().await;
	let rows = ["fold", "fold/a.txt", "fold/sub", "fold/sub/b.txt"];
	let before = drive.inside(&rows).await;
	let fold = drive.root.join("fold");
	let aside = drive.setup.root.join("aside");
	std::fs::rename(&fold, &aside).expect("rename");
	write(&drive.root, &["fold"]);
	drive.deliver([FsEvent::create(fold.clone())]).await;
	std::fs::remove_file(&fold).expect("remove");
	std::fs::rename(&aside, &fold).expect("rename");
	assert_eq!(kind(&drive.setup.core, &fold).await, Some(EntryKind::File));

	let mode = |mode| {
		let mode = std::fs::Permissions::from_mode(mode);
		std::fs::set_permissions(drive.root.join("other"), mode).expect("chmod");
	};
	mode(0o000);
	drive.reconcile().await;
	mode(0o755);
	assert_eq!(drive.inside(&rows).await, before);
}

impl Drive {
	/// Move `file` out of its folder into `other`, and put a file where the
	/// folder was. Answers with the file's row as it should read from then on.
	async fn replace_folder_of(&self, file: &str) -> Vec<Row> {
		let to = format!("other/{}", file.rsplit('/').next().expect("name"));
		let moved = moved_to(&self.inside(&[file]).await, file, &to);
		assert!(!moved[0].3.is_empty(), "tagged");
		std::fs::rename(self.root.join(file), self.root.join(&to)).expect("rename");
		let folder = self.root.join(file);
		let folder = folder.parent().expect("parent");
		std::fs::remove_dir_all(folder).expect("remove");
		std::fs::write(folder, "a file now").expect("write");
		moved
	}

	/// Have the watcher write the file at `path` over the folder's row.
	async fn strand(&self, path: &str) {
		let path = self.root.join(path);
		self.deliver([FsEvent::create(path.clone())]).await;
		assert_eq!(kind(&self.setup.core, &path).await, Some(EntryKind::File));
	}

	/// Whether `other` can be read.
	#[cfg(unix)]
	fn open_other(&self, open: bool) {
		use std::os::unix::fs::PermissionsExt;
		let mode = std::fs::Permissions::from_mode(if open { 0o755 } else { 0o000 });
		std::fs::set_permissions(self.root.join("other"), mode).expect("chmod");
	}

	/// Once everything can be read, `moved` has the identity and tags it had,
	/// and nothing is left beneath the file at `folder`.
	async fn assert_settles(&self, moved: &[Row], folder: &str) {
		self.reconcile().await;
		assert_eq!(self.inside(&paths(moved)).await, moved);
		let folder = self.root.join(folder);
		assert_eq!(kind(&self.setup.core, &folder).await, Some(EntryKind::File));
		let arena = self.setup.core.context.volume_index();
		let arena = arena.resolve_index(&folder);
		assert_eq!(arena.read().await.child_count(&folder).unwrap_or(0), 0);
	}
}

/// A file left a folder that a file then replaced, for a folder that cannot be
/// read. It keeps its identity and tags once it can.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_moved_out_of_a_replaced_folder_into_an_unreadable_one_keeps_its_identity() {
	let drive = Drive::new().await;
	let moved = drive.replace_folder_of("fold/a.txt").await;
	drive.open_other(false);
	drive.reconcile().await;
	drive.open_other(true);
	drive.assert_settles(&moved, "fold").await;
}

/// The same where the watcher wrote the new file over the folder's row.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_moved_out_of_a_folder_the_watcher_replaced_keeps_its_identity() {
	let drive = Drive::new().await;
	let moved = drive.replace_folder_of("fold/a.txt").await;
	drive.strand("fold").await;
	drive.open_other(false);
	drive.reconcile().await;
	drive.open_other(true);
	drive.assert_settles(&moved, "fold").await;
}

/// A browse writes its own folder before it reads the ones beneath, so the file
/// that replaced a folder is written before the moved one is found.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_browse_keeps_the_identity_of_what_left_a_replaced_folder() {
	let drive = Drive::new().await;
	let moved = drive.replace_folder_of("fold/a.txt").await;
	drive.strand("fold").await;
	browse(&drive.setup.core, &drive.setup.library, &drive.root).await;
	assert_eq!(
		drive.inside(&["fold/a.txt"]).await[0].1,
		None,
		"out of the map"
	);
	assert_eq!(drive.inside(&paths(&moved)).await, moved);
	drive.assert_settles(&moved, "fold").await;
}

/// A walk of the whole drive that clears nothing first, as the map of a drive
/// starts one, with the folder the file moved to unreadable.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_whole_walk_keeps_the_identity_of_what_left_a_replaced_folder() {
	let drive = Drive::new().await;
	let moved = drive.replace_folder_of("fold/a.txt").await;
	let index = drive.setup.core.context.volume_index();
	let config = IndexerJobConfig::new(
		SdPath::local(drive.root.clone()),
		IndexScope::Recursive,
		true,
	);
	let mut job = IndexerJob::new(config);
	job.set_walk(index.prepare_walk(&drive.root).await, false);
	job.set_source_store(index.store_for(&drive.root).await.expect("store"));
	drive.open_other(false);
	let walk = drive.setup.library.jobs().dispatch(job).await;
	let walked = walk.expect("dispatched").wait().await;
	drive.open_other(true);
	walked.expect("walked");
	assert_eq!(drive.inside(&["fold/a.txt"]).await[0].1, None);
	drive.assert_settles(&moved, "fold").await;
}

/// A retry reads only the folders that were queued. The store keeps what was
/// held beneath a file until the folder it moved to is read too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_keeps_the_identity_of_what_left_a_replaced_folder() {
	let drive = Drive::new().await;
	let moved = drive.replace_folder_of("fold/sub/b.txt").await;
	drive.strand("fold/sub").await;
	let fold = drive.root.join("fold");
	queue(&drive.setup.core, &[&fold]);
	retry_all(&drive.setup.core, &[&fold]).await;
	assert_eq!(drive.inside(&["fold/sub/b.txt"]).await[0].1, None);
	assert_eq!(
		drive.inside(&["other/b.txt"]).await[0].1,
		None,
		"not read yet"
	);
	drive.assert_settles(&moved, "fold/sub").await;
}

/// A listing around a nested source leaves what it holds to its own reconcile,
/// and writes none of it to the store of the source that was listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listing_leaves_a_nested_source_to_its_own_store() {
	let setup = setup().await;
	let (core, library, root) = (&setup.core, &setup.library, &setup.root);
	let index = core.context.volume_index();
	let inner = root.join("inner");
	write(&inner, &["deep/old.txt"]);
	index
		.register_source_in(Some(library.id()), &inner, None)
		.await
		.expect("registered");
	let reconcile_inner = async || {
		reconcile_source(&core.context, None, &inner, true)
			.await
			.expect("reconciled");
	};
	reconcile_inner().await;
	write(&inner, &["deep/new.txt"]);
	browse(core, library, root).await;

	let stored = async |root: &Path, path: &str| {
		let store = index.store_for(root).await.expect("store");
		store.flush().await.expect("flush");
		store.db().resolve_path(path).await.expect("resolved")
	};
	assert_eq!(stored(root, "inner/deep/new.txt").await, None);
	reconcile_inner().await;
	let held = index
		.resolve_index(&inner)
		.read()
		.await
		.get_entry_uuid(&inner.join("deep/new.txt"));
	assert!(held.is_some());
	assert_eq!(stored(&inner, "deep/new.txt").await, held);
}

/// A source three folders down in a home that is no source, its store filled
/// and its snapshot gone after a restart. Listing home, with the refill over or
/// held partway, leaves the source to its store and the folders on the way to
/// it whole.
async fn list_above_a_source_after_a_restart(while_filling: bool) {
	let data = tempfile::tempdir().expect("data dir");
	let files = tempfile::tempdir().expect("files dir");
	let home = files.path().canonicalize().expect("home");
	let home = crate::volume::spelling::index_spelling_owned(home);
	let source = home.join("a/b/source");
	let old = ["one.txt", "deep/two.txt"];
	write(&source, &old);
	stand_in::mount(&home);

	let core = boot(data.path()).await;
	let library = core
		.libraries
		.create_library("Home", None, core.context.clone())
		.await
		.expect("library");
	let library_path = library.path().to_path_buf();
	let anchor = tracked_volume(library.db(), &home).await;
	let volume = anchor.uuid;
	let index = core.context.volume_index();
	index
		.volume_state_changed(volume, &home, VolumeState::Mounted)
		.await;
	index
		.register_source_in(Some(library.id()), &source, Some(anchor))
		.await
		.expect("registered");
	reconcile_source(&core.context, None, &source, true)
		.await
		.expect("reconciled");
	let store = index.store_for(&source).await.expect("store");
	store.flush().await.expect("flush");
	let mut before = Vec::new();
	for path in old {
		let uuid = store.db().resolve_path(path).await.expect("resolved");
		before.push(Some(uuid.expect("stored")));
	}
	let snapshot = index.snapshot_path_for(&source).expect("snapshot path");
	drop(store);
	drop(library);
	core.shutdown().await.expect("shutdown");
	drop(core);

	if snapshot.exists() {
		std::fs::remove_file(&snapshot).expect("remove the snapshot");
	}
	write(&source, &["deep/new.txt"]);
	write(&home, &["a/build/out.txt", "a/b/target/out.txt"]);

	let core = boot(data.path()).await;
	let libraries = core.libraries.list().await;
	let library = libraries
		.into_iter()
		.find(|library| library.path() == library_path)
		.expect("the library loads");
	let index = core.context.volume_index();
	let filling = while_filling.then(|| held::hold(&source, Stage::Filling));
	index
		.volume_state_changed(volume, &home, VolumeState::Mounted)
		.await;
	let filled = async || {
		tokio::time::timeout(std::time::Duration::from_secs(60), async {
			while index.is_filling_from_store(&source) {
				tokio::task::yield_now().await;
			}
		})
		.await
		.expect("the refill ended");
	};
	match &filling {
		Some(filling) => {
			filling.reached().await;
			assert!(!index.is_indexed(&source));
		}
		None => filled().await,
	}
	assert_eq!(held_rows(&core, &source, &old).await, old);
	browse(&core, &library, &home).await;
	if let Some(filling) = filling {
		filling.release();
	}
	filled().await;
	reconcile_source(&core.context, None, &source, false)
		.await
		.expect("reconciled");

	let store = index.store_for(&source).await.expect("store");
	store.flush().await.expect("flush");
	let mut after = Vec::new();
	for path in ["one.txt", "deep/two.txt", "deep/new.txt"] {
		let arena = index.resolve_index(&source);
		let held = arena.read().await.get_entry_uuid(&source.join(path));
		let stored = store.db().resolve_path(path).await.expect("resolved");
		assert!(
			held.is_some() && held == stored,
			"{path}: {held:?}, {stored:?}"
		);
		after.push(held);
	}
	assert_eq!(after[..2], before[..]);
	assert_eq!(list(&core, &library, &home.join("a")).await, ["b", "build"]);
	assert_eq!(
		list(&core, &library, &home.join("a/b")).await,
		["source", "target"]
	);
	stand_in::unmount(&home);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listing_above_a_refilled_source_lists_every_folder_on_the_way() {
	list_above_a_source_after_a_restart(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listing_above_a_source_being_refilled_leaves_it_to_its_store() {
	list_above_a_source_after_a_restart(true).await;
}
