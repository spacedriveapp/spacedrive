//! Paths while a paired device has the same slug as this one.
//!
//! Such a device is named by its UUID, so its paths stay apart from this
//! device's. Everything here is in memory or beneath a temporary directory,
//! and no other device is contacted.

mod helpers;

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use helpers::*;
use sd_core::{
	domain::{
		addressing::{SdPath, SdPathBatch},
		Device,
	},
	infra::{
		api::Caller, daemon::rpc::execute_json_operation_with_context, db::entities,
		job::prelude::*,
	},
	library::Library,
	ops::{
		files::{
			copy::{
				action::FileConflictResolution, input::CopyMethod, CopyOptions, FileCopyJob,
				MoveMode,
			},
			delete::{DeleteJob, DeleteMode, DeleteTargets},
		},
		indexing::{state::EntryKind, Arena, EntryMetadata},
		search::input::{
			FileSearchInput, PaginationOptions, SearchFilters, SearchMode, SearchScope, SortOptions,
		},
	},
	service::{
		mounts::peer::{restore_known_replicas, ReplicaEntry, ReplicaManifest},
		network::{
			device::registry::DeviceRegistry,
			protocol::{
				byterange::RemoteSourceInfo,
				remote_ops::{RemoteOpResponse, RemoteOpsProtocolHandler},
			},
			utils::logging::SilentLogger,
		},
	},
	volume::spelling::index_spelling_owned,
	Core,
};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::{Mutex, MutexGuard, RwLock};
use uuid::Uuid;

/// A core sets the process-wide device ID and slug, so one runs at a time.
static ONE_CORE: Mutex<()> = Mutex::const_new(());

struct Host {
	temp: TempDir,
	core: Core,
	library: Arc<Library>,
	/// This device's slug, which the paired device has too.
	slug: String,
	here: Uuid,
	peer: Uuid,
	_one: MutexGuard<'static, ()>,
}

fn at(device: &str, path: impl Into<PathBuf>) -> SdPath {
	SdPath::physical(device.to_string(), path)
}

impl Host {
	async fn new() -> Self {
		let one = ONE_CORE.lock().await;
		let temp = TempDir::new().unwrap();
		let data = temp.path().join("data");
		std::fs::create_dir_all(&data).unwrap();
		TestConfigBuilder::new(data.clone()).build().unwrap();
		let core = Core::new(data).await.expect("core");
		let library = core
			.libraries
			.create_library("Host", None, core.context.clone())
			.await
			.expect("library");
		let devices = &core.context.device_manager;
		let config = devices.config().unwrap();
		let peer = Uuid::new_v4();
		devices
			.cache_paired_device(config.slug.clone(), peer)
			.unwrap();
		Self {
			temp,
			library,
			slug: config.slug,
			here: config.id,
			peer,
			core,
			_one: one,
		}
	}

	/// A new folder with `a.txt`, `b.txt` and `into/a.txt` in it.
	fn folder(&self, name: &str) -> PathBuf {
		let folder = self.temp.path().canonicalize().unwrap().join(name);
		std::fs::create_dir_all(folder.join("into")).unwrap();
		for file in ["a.txt", "b.txt", "into/a.txt"] {
			std::fs::write(folder.join(file), file).unwrap();
		}
		folder
	}

	/// What core names the paired device in a path.
	fn peer_name(&self) -> String {
		self.core
			.context
			.device_manager
			.path_name_of(self.peer)
			.expect("the paired device has a name")
	}

	async fn call(&self, method: &str, input: Value) -> Result<Value, String> {
		execute_json_operation_with_context(
			method,
			Some(self.library.id()),
			input,
			&self.core.context,
			Caller::Local,
			None,
		)
		.await
	}

	async fn run<J>(&self, job: J) -> Result<(), String>
	where
		J: Job + JobHandler + sd_core::infra::job::traits::DynJob,
	{
		let handle = self.library.jobs().dispatch(job).await.expect("dispatched");
		tokio::time::timeout(Duration::from_secs(60), handle.wait())
			.await
			.expect("in time")
			.map(|_| ())
			.map_err(|error| error.to_string())
	}

	async fn delete(&self, path: SdPath) -> Result<(), String> {
		let targets = DeleteTargets::Paths { paths: vec![path] };
		self.run(DeleteJob::new(targets, DeleteMode::Permanent))
			.await
	}

	/// Give this device the slug `own` in the library, and the paired device
	/// the slug they share.
	async fn rename_in_library(&self, own: &str) {
		let db = self.library.db().conn();
		let row = entities::device::Entity::find()
			.all(db)
			.await
			.unwrap()
			.into_iter()
			.find(|device| device.uuid == self.here)
			.expect("this device is in the library");
		let mut row = row.into_active_model();
		row.slug = Set(own.to_string());
		row.update(db).await.unwrap();

		let mut peer = Device::new("Peer".to_string());
		peer.id = self.peer;
		peer.slug = self.slug.clone();
		entities::device::ActiveModel::from(peer)
			.insert(db)
			.await
			.unwrap();
		self.core
			.context
			.device_manager
			.set_library_slug(self.library.id(), own.to_string())
			.unwrap();
		self.library.reload_device_cache().await.unwrap();
	}
}

/// The files and folders beneath `folder`, with what the files hold.
fn tree(folder: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
	let mut found = BTreeMap::new();
	let mut folders = vec![folder.to_path_buf()];
	while let Some(folder) = folders.pop() {
		for entry in std::fs::read_dir(folder).unwrap() {
			let path = entry.unwrap().path();
			if path.is_dir() {
				folders.push(path.clone());
				found.insert(path, None);
			} else {
				let bytes = std::fs::read(&path).unwrap();
				found.insert(path, Some(bytes));
			}
		}
	}
	found
}

/// The jobs run without the actions and their validation, as a saved job does.
#[tokio::test]
async fn jobs_leave_local_files_alone_for_a_paired_devices_path() {
	let host = Host::new().await;
	let peer = host.peer_name();
	let mut changed = Vec::new();
	for name in [
		"delete",
		"copy",
		"move",
		"copy into",
		"move into",
		"overwrite",
	] {
		let folder = host.folder(name);
		let before = tree(&folder);
		let theirs = |path: &str| at(&peer, folder.join(path));
		let ours = |path: &str| at("local", folder.join(path));
		let copy = |from, to| FileCopyJob::from_paths(vec![from], to);
		let relocate =
			|from, to| FileCopyJob::new_move(SdPathBatch::new(vec![from]), to, MoveMode::Move);
		// Whether a job fails or completes with failed files is its own rule.
		let _ = match name {
			"delete" => host.delete(theirs("a.txt")).await,
			"copy" => host.run(copy(theirs("b.txt"), ours("into"))).await,
			"move" => host.run(relocate(theirs("b.txt"), ours("into"))).await,
			"copy into" => host.run(copy(ours("b.txt"), theirs("into"))).await,
			"move into" => host.run(relocate(ours("b.txt"), theirs("into"))).await,
			_ => {
				let job = copy(ours("a.txt"), theirs("into")).with_options(CopyOptions {
					overwrite: true,
					conflict_resolution: Some(FileConflictResolution::Overwrite),
					..Default::default()
				});
				host.run(job).await
			}
		};
		if tree(&folder) != before {
			changed.push(name);
		}
	}
	assert!(changed.is_empty(), "local files changed by: {changed:?}");
}

#[tokio::test]
async fn operations_refuse_a_paired_devices_path() {
	let host = Host::new().await;
	let folder = host.folder("files");
	let before = tree(&folder);
	let peer = host.peer_name();
	let theirs = |path: &str| at(&peer, folder.join(path));
	let ours = |path: &str| at("local", folder.join(path));
	let merge = |from: SdPath, to: SdPath| {
		json!({
			"sources": { "paths": [from] },
			"destination": to,
			"on_conflict": "skip",
			"consume_sources": false,
		})
	};
	std::fs::create_dir(folder.join("empty")).unwrap();
	let before = {
		let mut before = before;
		before.insert(folder.join("empty"), None);
		before
	};

	let mut allowed = Vec::new();
	for (method, input) in [
		(
			"action:files.delete.input",
			json!({
				"targets": DeleteTargets::Paths { paths: vec![theirs("a.txt")] },
				"permanent": true,
				"recursive": true,
			}),
		),
		(
			"action:files.rename.input",
			json!({ "target": theirs("b.txt"), "new_name": "c.txt" }),
		),
		(
			"action:files.merge.input",
			merge(theirs("into"), ours("empty")),
		),
		(
			"action:files.merge.input",
			merge(ours("into"), theirs("empty")),
		),
		(
			"action:files.createFolder.input",
			json!({ "parent": theirs(""), "name": "new" }),
		),
		("query:files.local_path", json!({ "path": theirs("a.txt") })),
		(
			"query:files.directory_listing",
			json!({
				"path": theirs(""),
				"limit": null,
				"include_hidden": null,
				"sort_by": "name",
				"folders_first": null,
			}),
		),
		(
			"action:thumbstrips.request.input",
			json!({ "path": theirs("a.txt") }),
		),
	] {
		if let Ok(answer) = host.call(method, input).await {
			allowed.push(format!("{method}: {answer}"));
		}
	}
	assert!(allowed.is_empty(), "not refused: {allowed:#?}");
	assert_eq!(tree(&folder), before);
}

#[tokio::test]
async fn this_devices_paths_work_during_a_collision() {
	let host = Host::new().await;
	let id = host.here.to_string();
	for (index, device) in ["local", host.slug.as_str(), id.as_str()]
		.into_iter()
		.enumerate()
	{
		let folder = host.folder(&format!("files {index}"));
		let ours = |path: &str| at(device, folder.join(path));

		let found = host
			.call("query:files.local_path", json!({ "path": ours("a.txt") }))
			.await
			.expect("this device's file");
		// macOS has two spellings of one path; core answers with the index's.
		let expected = index_spelling_owned(folder.join("a.txt"));
		assert_eq!(found["path"], json!(expected), "{device}");

		host.call(
			"action:files.createFolder.input",
			json!({ "parent": ours(""), "name": "new" }),
		)
		.await
		.expect("created");
		// Two spellings of this device are one device.
		for other in ["local", host.slug.as_str(), id.as_str()] {
			let to = folder.join("new").join(other);
			host.run(FileCopyJob::from_paths(vec![ours("a.txt")], at(other, &to)))
				.await
				.expect("copied");
			assert_eq!(std::fs::read(&to).unwrap(), b"a.txt", "{device} to {other}");
		}

		// A move that streams removes its source, however each end is spelled.
		for other in ["local", host.slug.as_str(), id.as_str()] {
			let from = folder.join(format!("moving {other}"));
			let to = folder.join("new").join(format!("moved {other}"));
			std::fs::write(&from, "moved").unwrap();
			let job = FileCopyJob::from_paths(vec![at(device, &from)], at(other, &to))
				.with_options(CopyOptions {
					copy_method: CopyMethod::Streaming,
					delete_after_copy: true,
					move_mode: Some(MoveMode::Move),
					..Default::default()
				});
			host.run(job).await.expect("moved");
			assert_eq!(std::fs::read(&to).unwrap(), b"moved", "{device} to {other}");
			assert!(!from.exists(), "{device} to {other} kept its source");
		}

		host.delete(ours("b.txt")).await.expect("deleted");
		assert!(!folder.join("b.txt").exists(), "{device}");
	}
}

/// A path without an ID, from an older client or a saved job, keeps its
/// meaning. An ID no device here has names no device.
#[tokio::test]
async fn missing_and_unknown_ids_follow_the_rule() {
	let host = Host::new().await;
	let folder = host.folder("files");

	assert!(at(&host.slug, folder.join("a.txt")).is_local());
	host.call(
		"action:files.createFolder.input",
		json!({ "parent": at("", &folder), "name": "new" }),
	)
	.await
	.expect("no device means this one");

	let unknown = Uuid::new_v4().to_string();
	assert_eq!(host.library.resolve_device_slug(&unknown), None);
	host.delete(at(&unknown, folder.join("a.txt")))
		.await
		.expect_err("the device is not known");
	assert!(folder.join("a.txt").exists());

	let peer = host.peer_name();
	assert_eq!(host.library.resolve_device_slug(&peer), Some(host.peer));
	assert_eq!(
		host.library.resolve_device_slug(&host.slug),
		Some(host.here)
	);
	// The name is stored in the field older paths use.
	let saved = serde_json::to_value(at(&peer, "/a.txt")).unwrap();
	assert_eq!(
		saved,
		json!({ "Physical": { "device_slug": host.peer.to_string(), "path": "/a.txt" } })
	);
	let read: SdPath = serde_json::from_value(saved).unwrap();
	assert!(!read.is_local());
}

/// A search hit from the paired device's replica, at a path that exists here
/// too, still names the paired device.
#[tokio::test]
async fn a_search_hit_names_the_device_that_holds_it() {
	let host = Host::new().await;
	let folder = host.folder("files");
	let file = folder.join("collision-needle.txt");
	std::fs::write(&file, "here").unwrap();

	let source = Uuid::new_v4();
	let replica = host
		.core
		.context
		.data_dir
		.join("mounts-remote")
		.join(host.peer.simple().to_string());
	std::fs::create_dir_all(&replica).unwrap();
	let mut index = Arena::new().unwrap();
	index
		.add_entry(
			file.clone(),
			Uuid::new_v4(),
			EntryMetadata {
				path: file.clone(),
				kind: EntryKind::File,
				size: 4,
				modified: None,
				accessed: None,
				created: None,
				inode: None,
				permissions: None,
				uid: None,
				gid: None,
				link_target: None,
				is_hidden: false,
			},
		)
		.unwrap();
	index
		.save_snapshot(
			&replica.join(format!("{}.snapshot", source.simple())),
			source,
			&folder,
		)
		.unwrap();
	let manifest = ReplicaManifest {
		device_id: host.peer,
		device_label: "Peer".to_string(),
		sources: vec![ReplicaEntry {
			info: RemoteSourceInfo {
				id: source,
				root: folder.clone(),
				volume_uuid: None,
				attached: true,
				volume_state: None,
				entry_count: Some(1),
				total_bytes: Some(4),
				generation: 1,
				dirty: false,
				nested: false,
				sidecar_store: Uuid::nil(),
				sidecar_cursor: 0,
			},
			generation: 1,
			synced_at_secs: 1,
		}],
		facts: None,
	};
	std::fs::write(
		replica.join("manifest.json"),
		serde_json::to_vec(&manifest).unwrap(),
	)
	.unwrap();
	assert_eq!(restore_known_replicas(&host.core.context).await, (1, 1));

	let theirs = at(&host.peer.to_string(), &file);
	for scope in [
		SearchScope::Library,
		SearchScope::Path {
			path: at(&host.peer.to_string(), &folder),
		},
	] {
		let input = FileSearchInput {
			query: "collision-needle".to_string(),
			scope,
			mode: SearchMode::Fast,
			filters: SearchFilters::default(),
			sort: SortOptions::default(),
			pagination: PaginationOptions::default(),
		};
		let found = host
			.call("query:search.files", serde_json::to_value(input).unwrap())
			.await
			.expect("searched");
		let hits: Vec<SdPath> = found["results"]
			.as_array()
			.unwrap()
			.iter()
			.map(|hit| serde_json::from_value(hit["file"]["sd_path"].clone()).unwrap())
			.collect();
		assert!(hits.contains(&theirs), "{hits:?}");
	}
	host.delete(theirs)
		.await
		.expect_err("another device's file");
	assert_eq!(std::fs::read(&file).unwrap(), b"here");
}

#[tokio::test]
async fn a_library_slug_names_this_device_only_when_it_is_unambiguous() {
	let host = Host::new().await;
	let own = format!("{}-2", host.slug);
	let folder = host.folder("files");
	let create = |name: &str| json!({ "parent": at(&own, &folder), "name": name });

	host.call("action:files.createFolder.input", create("early"))
		.await
		.expect_err("the library does not use this slug yet");
	host.rename_in_library(&own).await;

	// Clients build paths from these slugs.
	let listed = host
		.call(
			"query:devices.list",
			json!({ "include_offline": true, "include_details": false }),
		)
		.await
		.expect("listed");
	let slug_of = |id: Uuid| {
		let mut devices = listed.as_array().unwrap().iter();
		devices.find(|device| device["id"] == json!(id)).unwrap()["slug"].clone()
	};
	assert_eq!(slug_of(host.here), json!(own));
	assert_eq!(slug_of(host.peer), json!(host.peer.to_string()));

	host.call("action:files.createFolder.input", create("new"))
		.await
		.expect("the library's slug for this device");
	assert!(folder.join("new").is_dir());

	host.core
		.context
		.device_manager
		.cache_paired_device(own.clone(), Uuid::new_v4())
		.unwrap();
	host.call("action:files.createFolder.input", create("late"))
		.await
		.expect_err("a paired device has this slug too");
	assert!(!folder.join("late").exists());
}

/// A peer's path is checked as the call will use it.
#[tokio::test]
async fn a_library_slug_does_not_get_a_peer_past_the_path_check() {
	let host = Host::new().await;
	let own = format!("{}-2", host.slug);
	host.rename_in_library(&own).await;
	let context = host.core.context.clone();
	let registry = DeviceRegistry::new(
		context.device_manager.clone(),
		context.key_manager.clone(),
		Arc::new(SilentLogger),
	);
	let handler = RemoteOpsProtocolHandler::new(context.clone(), Arc::new(RwLock::new(registry)));
	let file = context.data_dir.join("kept");
	std::fs::write(&file, "kept").unwrap();

	let response = handler
		.respond_call(
			host.peer,
			"action:files.delete.input".to_string(),
			Some(host.library.id()),
			json!({
				"targets": DeleteTargets::Paths { paths: vec![at(&own, &file)] },
				"permanent": true,
				"recursive": true,
			}),
		)
		.await;
	assert!(
		matches!(&response, RemoteOpResponse::Err(error) if error.contains("not allowed from a peer")),
		"{response:?}"
	);
	assert!(file.exists());
}
