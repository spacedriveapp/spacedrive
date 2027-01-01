//! A browse walk reads one folder. What the map already holds further down,
//! such as what a startup reconcile found, stays and is brought up to date.

use std::{
	path::{Path, PathBuf},
	sync::Arc,
};

use sd_fs_watcher::FsEvent;

use crate::{
	config::AppConfig,
	domain::addressing::SdPath,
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
		FsEvent::new(tango.clone(), sd_fs_watcher::FsEventKind::Create),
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
