//! What a paired device is shown by the queries that list, search and count:
//! the user's files, and nothing in Spacedrive's own folders, by any
//! spelling or link. A local caller sees everything, as before.
//!
//! The calls go through `RemoteOpsProtocolHandler::respond_call`, the entry an
//! Iroh stream reaches after the pairing check. Networking, volume detection
//! and the watcher are off, and everything is beneath a temporary folder.

#![cfg(unix)]

mod helpers;

use std::{
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use chrono::Utc;
use helpers::{sync_harness::TestConfigBuilder, wait::wait_until};
use sd_core::{
	infra::{
		api::Caller,
		daemon::rpc::execute_json_operation_with_context,
		job::{journal::Effect, types::JobId},
	},
	library::Library,
	service::network::{
		device::{registry::DeviceRegistry, DeviceInfo, DeviceType, PairingType, SessionKeys},
		protocol::remote_ops::{RemoteOpResponse, RemoteOpsProtocolHandler},
		utils::{identity::NetworkFingerprint, logging::SilentLogger},
	},
	Core,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::RwLock;
use uuid::Uuid;

/// The name every file in a closed folder carries, so one test of an answer
/// finds any of them.
const MARK: &str = "closedmark";

struct Host {
	_temp: TempDir,
	base: PathBuf,
	core: Arc<Core>,
	library: Arc<Library>,
	handler: RemoteOpsProtocolHandler,
	peer: Uuid,
	source: String,
}

fn physical(path: impl AsRef<Path>) -> Value {
	json!({ "Physical": { "device_slug": "local", "path": path.as_ref() } })
}

impl Host {
	/// A tracked folder holding user files, the data directory, a closed
	/// library folder, a drive's catalog, and links into the closed ones.
	async fn new() -> anyhow::Result<Self> {
		let temp = TempDir::new()?;
		let base = temp.path().canonicalize()?;
		let data = base.join("dat\u{e9}");
		std::fs::create_dir_all(&data)?;
		let write = |path: &str, content: &str| -> std::io::Result<()> {
			let path = base.join(path);
			std::fs::create_dir_all(path.parent().expect("a parent"))?;
			std::fs::write(path, content)
		};
		write("files/plain/open.jpg", "open picture")?;
		write("files/plain/open.txt", "open words")?;
		write("files/plain/same-open.bin", &"same bytes ".repeat(100))?;
		write(
			&format!("files/Old.sdlibrary/{MARK}.jpg"),
			"a closed picture",
		)?;
		write(
			&format!("files/Old.sdlibrary/{MARK}.bin"),
			&"same bytes ".repeat(100),
		)?;
		write(&format!("files/Old.sdlibrary/inner/{MARK}.txt"), "inner")?;
		write("files/shelf/note.txt", "on a shelf")?;
		write(
			&format!("files/shelf/Deep.sdlibrary/{MARK}.txt"),
			"deep in a closed folder",
		)?;
		write("files/drive/photo.txt", "beside the catalog")?;
		write(
			&format!("files/drive/.spacedrive/sources/one/{MARK}.db"),
			"catalog",
		)?;
		std::os::unix::fs::symlink(&data, base.join("files/to_data"))?;
		std::os::unix::fs::symlink(base.join("files/Old.sdlibrary"), base.join("files/to_old"))?;

		// Networking, volume detection and the watcher are off.
		TestConfigBuilder::new(data.clone()).build()?;
		let core = Arc::new(
			Core::new(data.clone())
				.await
				.map_err(|e| anyhow::anyhow!("{e}"))?,
		);
		let library = core
			.libraries
			.create_library("Host", None, core.context.clone())
			.await?;
		std::fs::write(library.path().join(format!("{MARK}.txt")), "library")?;

		let context = core.context.clone();
		let registry = DeviceRegistry::new(
			context.device_manager.clone(),
			context.key_manager.clone(),
			Arc::new(SilentLogger),
		);
		let peer = Uuid::now_v7();
		registry
			.persistence()
			.add_paired_device(
				peer,
				DeviceInfo {
					device_id: peer,
					device_name: "Peer".to_string(),
					device_slug: "peer".to_string(),
					device_type: DeviceType::Desktop,
					os_version: "test".to_string(),
					app_version: "test".to_string(),
					network_fingerprint: NetworkFingerprint {
						node_id: "peer-node-id".to_string(),
						public_key_hash: "peer-public-key-hash".to_string(),
					},
					last_seen: Utc::now(),
				},
				SessionKeys::from_shared_secret(vec![7; 32]),
				None,
				PairingType::Direct,
				None,
				None,
			)
			.await?;
		let handler = RemoteOpsProtocolHandler::new(context, Arc::new(RwLock::new(registry)));

		let mut host = Self {
			_temp: temp,
			base,
			core,
			library,
			handler,
			peer,
			source: String::new(),
		};
		let tracked = host
			.local(
				"action:sources.track.input",
				// With its filters off the source keeps what a walk would skip,
				// a drive's catalogs among it.
				json!({
					"path": host.base.join("files"),
					"overrides": { "unfiltered": true },
				}),
			)
			.await?;
		host.source = tracked["id"].as_str().expect("a source id").to_string();
		host.settle().await?;
		Ok(host)
	}

	/// Wait for the walks and what they dispatch.
	async fn settle(&self) -> anyhow::Result<()> {
		wait_until("the jobs to finish", Duration::from_secs(120), || async {
			self.library
				.jobs()
				.list_running_jobs()
				.await
				.is_empty()
				.then_some(())
		})
		.await
	}

	fn path(&self, path: &str) -> PathBuf {
		self.base.join(path)
	}

	async fn local(&self, method: &str, input: Value) -> anyhow::Result<Value> {
		execute_json_operation_with_context(
			method,
			Some(self.library.id()),
			input,
			&self.core.context,
			Caller::Local,
			None,
		)
		.await
		.map_err(|error| anyhow::anyhow!("{method}: {error}"))
	}

	async fn respond(&self, method: &str, input: Value) -> RemoteOpResponse {
		self.handler
			.respond_call(self.peer, method.into(), Some(self.library.id()), input)
			.await
	}

	/// A peer's call, which must succeed.
	async fn peer(&self, method: &str, input: Value) -> anyhow::Result<Value> {
		match self.respond(method, input).await {
			RemoteOpResponse::Ok(value) => Ok(value),
			other => anyhow::bail!("{method}: {other:?}"),
		}
	}

	/// The owner's answer names something closed and the peer's does not.
	async fn left_out(&self, method: &str, input: Value) -> anyhow::Result<(Value, Value)> {
		let local = self.local(method, input.clone()).await?;
		assert!(
			local.to_string().contains(MARK) || local.to_string().contains("Old.sdlibrary"),
			"{method} shows the owner nothing closed, so it tests nothing: {local}"
		);
		let peer = self.peer(method, input).await?;
		assert!(!peer.to_string().contains(MARK), "{method}: {peer}");
		assert!(
			!peer.to_string().contains("Old.sdlibrary"),
			"{method}: {peer}"
		);
		Ok((local, peer))
	}
}

fn refused(response: &RemoteOpResponse) -> bool {
	matches!(response, RemoteOpResponse::Err(message) if message.contains("not allowed from a peer"))
}

fn listing(folder: &Path, limit: u32, after: Option<&str>) -> Value {
	json!({
		"path": physical(folder),
		"limit": limit,
		"include_hidden": true,
		"sort_by": "name",
		"after": after,
	})
}

fn media(folder: &Path) -> Value {
	json!({
		"path": physical(folder),
		"include_descendants": true,
		"media_types": null,
		"limit": 100,
		"sort_by": "name",
	})
}

fn search(query: &str, scope: Value) -> Value {
	json!({
		"query": query,
		"scope": scope,
		"mode": "Fast",
		"filters": { "include_hidden": true },
		"sort": { "field": "Name", "direction": "Asc" },
		"pagination": { "limit": 100, "offset": 0 },
	})
}

fn media_search(scope: Value) -> Value {
	json!({
		"query": "",
		"scope": scope,
		"filters": { "include_hidden": true },
		"after": null,
		"limit": 100,
	})
}

/// Every way of asking for a folder by name.
fn inputs(folder: &Path) -> Vec<(&'static str, Value)> {
	let path = physical(folder);
	vec![
		("query:files.directory_listing", listing(folder, 100, None)),
		("query:files.by_path", json!({ "path": folder })),
		("query:files.media_listing", media(folder)),
		("query:files.size_tree", json!({ "path": folder })),
		(
			"query:search.files",
			search("open", json!({ "Path": { "path": path } })),
		),
		(
			"query:search.media",
			media_search(json!({ "Path": { "path": path } })),
		),
		("query:paths.context", json!({ "path": path })),
		(
			"query:paths.compare",
			json!({ "a": path, "b": path, "by": "path", "show": "both", "after": null, "limit": 10 }),
		),
		("query:sources.validate_path", json!({ "path": path })),
		("query:files.local_path", json!({ "path": path })),
		("query:media.footage.summaries", json!({ "paths": [path] })),
	]
}

#[tokio::test]
async fn a_closed_folder_cannot_be_asked_for_by_any_name() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let mut closed = vec![
		"dat\u{e9}",
		"files/Old.sdlibrary",
		"files/Old.sdlibrary/inner",
		"files/to_old",
		"files/to_old/inner",
		"files/to_data",
		"files/plain/../Old.sdlibrary",
		"files/to_data/../files/Old.sdlibrary",
		"files/drive/.spacedrive/sources",
	];
	if cfg!(target_os = "macos") {
		closed.extend([
			"files/OLD.SDLIBRARY",
			"files/drive/.SpaceDrive/Sources",
			// The other Unicode form of the data directory's name.
			"date\u{301}",
			"DAT\u{c9}",
		]);
	}
	let mut paths: Vec<PathBuf> = closed.iter().map(|path| host.path(path)).collect();
	// The same folder without the `/private` that resolving adds.
	if let Ok(rest) = host.base.strip_prefix("/private") {
		paths.push(Path::new("/").join(rest).join("dat\u{e9}"));
	}
	// The spelling through the data volume, which the index may use.
	if cfg!(target_os = "macos") {
		if let Ok(rest) = host.base.strip_prefix("/") {
			paths.push(
				Path::new("/System/Volumes/Data")
					.join(rest)
					.join("files/Old.sdlibrary"),
			);
		}
	}
	let mut allowed = Vec::new();
	for path in &paths {
		for (method, input) in inputs(path) {
			let response = host.respond(method, input).await;
			if !refused(&response) {
				allowed.push(format!("{method} {}: {response:?}", path.display()));
			}
		}
	}
	assert!(allowed.is_empty(), "not refused: {allowed:#?}");

	let mut failed = Vec::new();
	for (method, input) in inputs(&host.path("files/plain")) {
		if let Err(error) = host.peer(method, input).await {
			failed.push(error.to_string());
		}
	}
	assert!(failed.is_empty(), "an ordinary folder: {failed:#?}");
	Ok(())
}

fn names(listing: &Value) -> Vec<String> {
	let name = |file: &Value| match file["extension"].as_str() {
		Some(extension) => format!("{}.{extension}", file["name"].as_str().unwrap_or_default()),
		None => file["name"].as_str().unwrap_or_default().to_string(),
	};
	listing["files"]
		.as_array()
		.expect("files")
		.iter()
		.map(name)
		.collect()
}

fn size_of(listing: &Value, name: &str) -> u64 {
	listing["files"]
		.as_array()
		.expect("files")
		.iter()
		.find(|file| file["name"] == name)
		.and_then(|file| file["size"].as_u64())
		.unwrap_or_else(|| panic!("no {name} in {listing}"))
}

#[tokio::test]
async fn listings_and_their_counts_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let files = host.path("files");
	let (local, peer) = host
		.left_out("query:files.directory_listing", listing(&files, 100, None))
		.await?;
	let open: Vec<String> = names(&local)
		.into_iter()
		.filter(|name| name != "Old.sdlibrary")
		.collect();
	assert_eq!(names(&peer), open);
	assert_eq!(peer["total_count"].as_u64(), Some(open.len() as u64));
	assert_eq!(peer["has_more"], false);

	// What a closed folder holds is in neither the size of the folder above
	// it nor its rows.
	assert!(size_of(&local, "shelf") > size_of(&peer, "shelf"));
	assert_eq!(size_of(&peer, "shelf"), "on a shelf".len() as u64);
	assert_eq!(size_of(&local, "plain"), size_of(&peer, "plain"));

	// Page by page, every page is full until the last.
	let (mut paged, mut after) = (Vec::new(), None::<String>);
	loop {
		let page = host
			.peer(
				"query:files.directory_listing",
				listing(&files, 1, after.as_deref()),
			)
			.await?;
		assert_eq!(names(&page).len(), 1, "{page}");
		assert_eq!(page["total_count"].as_u64(), Some(open.len() as u64));
		paged.extend(names(&page));
		after = page["next"].as_str().map(str::to_string);
		assert_eq!(page["has_more"], after.is_some());
		if after.is_none() {
			break;
		}
	}
	assert_eq!(paged, open);

	// The media and size queries take the path as the index spells it, which
	// the listing reports.
	let first = local["files"][0]["sd_path"]["Physical"]["path"]
		.as_str()
		.expect("a path");
	let files = Path::new(first).parent().expect("a parent").to_path_buf();

	let (local, peer) = host
		.left_out("query:files.media_listing", media(&files))
		.await?;
	assert_eq!(names(&peer), ["open.jpg"]);
	assert_eq!(peer["total_count"], 1);
	assert_eq!(local["total_count"], 2);

	let (local, peer) = host
		.left_out(
			"query:files.size_tree",
			json!({ "path": files, "depth": 5, "top": 64 }),
		)
		.await?;
	let closed = local["root"]["size"].as_u64().expect("a size")
		- peer["root"]["size"].as_u64().expect("a size");
	assert!(closed > 1100, "{closed}");
	assert_eq!(
		local["root"]["child_count"].as_u64(),
		peer["root"]["child_count"].as_u64().map(|n| n + 1)
	);
	assert!(local["root"]["file_count"].as_u64() > peer["root"]["file_count"].as_u64());
	Ok(())
}

#[tokio::test]
async fn searches_and_lookups_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let library = json!("Library");
	let (_, peer) = host
		.left_out("query:search.files", search(MARK, library.clone()))
		.await?;
	assert_eq!(peer["total_found"], 0, "{peer}");
	let (_, peer) = host
		.left_out(
			"query:search.files",
			search(
				MARK,
				json!({ "Path": { "path": physical(host.path("files")) } }),
			),
		)
		.await?;
	assert_eq!(peer["total_found"], 0, "{peer}");
	let open = host
		.peer("query:search.files", search("open", library.clone()))
		.await?;
	assert!(open.to_string().contains("open.txt") || open["total_found"] != 0);

	let (_, peer) = host
		.left_out("query:search.media", media_search(library))
		.await?;
	assert_eq!(names(&peer), ["open.jpg"]);

	// A record's id answers nothing either.
	let owned = host
		.local(
			"query:files.directory_listing",
			listing(&host.path("files/Old.sdlibrary"), 100, None),
		)
		.await?;
	for file in owned["files"].as_array().expect("files") {
		let id = file["id"].clone();
		assert!(!host
			.local("query:files.by_id", json!({ "file_id": id }))
			.await?
			.is_null());
		let found = host
			.peer("query:files.by_id", json!({ "file_id": id }))
			.await?;
		assert!(found.is_null(), "{found}");
		let found = host
			.peer(
				"query:files.alternate_instances",
				json!({ "entry_uuid": id }),
			)
			.await?;
		assert_eq!(found["total_count"], 0, "{found}");
	}

	host.left_out(
		"query:files.collection_listing",
		json!({ "slug": "recent" }),
	)
	.await?;
	// A page of recent files is cut after the closed ones are left out.
	let recent = host
		.peer(
			"query:files.collection_listing",
			json!({ "slug": "recent", "limit": 3 }),
		)
		.await?;
	assert_eq!(names(&recent).len(), 3, "{recent}");

	let source = host.source.clone();
	let page =
		|offset: u32, limit: u32| json!({ "source_id": source, "limit": limit, "offset": offset });
	for method in ["query:sources.list_items", "query:sources.list_records"] {
		let (local, peer) = host.left_out(method, page(0, 100)).await?;
		let open = peer.as_array().expect("rows").len();
		assert!(open > 2 && open < local.as_array().expect("rows").len());
		// Each page is full until the rows run out.
		for offset in 0..open as u32 {
			let one = host.peer(method, page(offset, 1)).await?;
			assert_eq!(one.as_array().map(Vec::len), Some(1), "{method} {offset}");
			assert!(!one.to_string().contains(MARK), "{one}");
		}
		let past = host.peer(method, page(open as u32, 1)).await?;
		assert_eq!(past.as_array().map(Vec::len), Some(0), "{past}");
	}
	Ok(())
}

#[tokio::test]
async fn source_totals_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let input = json!({ "data_type": null });
	let local = host.local("query:sources.list", input.clone()).await?;
	let peer = host.peer("query:sources.list", input).await?;
	assert_eq!(local[0]["root"], peer[0]["root"]);
	for total in ["item_count", "total_bytes"] {
		assert!(
			local[0][total].as_i64() > peer[0][total].as_i64(),
			"{total}: {local} {peer}"
		);
	}
	assert!(peer[0]["store_path"].is_null(), "{peer}");

	let one = host
		.peer("query:sources.get", json!({ "source_id": host.source }))
		.await?;
	assert_eq!(one["item_count"], peer[0]["item_count"]);

	// A source inside a closed folder is not listed.
	let nested = host
		.local(
			"action:sources.track.input",
			json!({ "path": host.path("files/Old.sdlibrary/inner") }),
		)
		.await?;
	host.settle().await?;
	let (_, peer) = host
		.left_out("query:sources.list", json!({ "data_type": null }))
		.await?;
	assert_eq!(peer.as_array().map(Vec::len), Some(1), "{peer}");
	let response = host
		.respond("query:sources.get", json!({ "source_id": nested["id"] }))
		.await;
	assert!(matches!(response, RemoteOpResponse::Err(_)), "{response:?}");
	Ok(())
}

#[tokio::test]
async fn pins_focus_and_spaces_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;

	host.local(
		"action:navigation.set_focus.input",
		json!({
			"path": physical(host.path("files/Old.sdlibrary")),
			"search": null,
			"library_id": null,
			"origin": null,
		}),
	)
	.await?;
	host.left_out("query:navigation.focus", json!({})).await?;

	let created = host
		.local(
			"action:spaces.create.input",
			json!({ "kind": "folder", "path": host.path("files") }),
		)
		.await?;
	let space = created["space"]["id"].clone();
	let closed = host.path(&format!("files/Old.sdlibrary/{MARK}.jpg"));
	for (source, dest) in [
		(closed, "taken.jpg"),
		(host.path("files/plain/open.txt"), "kept.txt"),
	] {
		host.local(
			"action:spaces.copy_in.input",
			json!({ "id": space, "source": source, "dest": dest }),
		)
		.await?;
	}
	let (local, peer) = host
		.left_out("query:spaces.provenance", json!({ "id": space }))
		.await?;
	assert_eq!(local["copies"].as_array().map(Vec::len), Some(2), "{local}");
	assert_eq!(peer["copies"].as_array().map(Vec::len), Some(1), "{peer}");
	// The older copy is the one left out, and a page of one still holds one.
	let page = host
		.peer(
			"query:spaces.provenance",
			json!({ "id": space, "limit": 1 }),
		)
		.await?;
	assert_eq!(page["copies"][0]["path"], "kept.txt", "{page}");
	Ok(())
}

#[tokio::test]
async fn answers_that_cannot_be_filtered_are_refused() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let job = json!({ "job_id": Uuid::now_v7() });
	for (method, input) in [
		("query:core.index_status", json!({ "detailed": false })),
		("query:files.content_kind_stats", json!({})),
		("query:jobs.journal", job.clone()),
		("query:jobs.get_copy_metadata", job),
		(
			"query:backup.read.list",
			json!({ "space_id": Uuid::now_v7() }),
		),
		(
			"query:backup.read.stat",
			json!({ "space_id": Uuid::now_v7(), "path": "a" }),
		),
		("query:files.unlisted", json!({})),
	] {
		let response = host.respond(method, input).await;
		assert!(refused(&response), "{method}: {response:?}");
	}
	Ok(())
}

/// Nothing changes for the person at this device.
#[tokio::test]
async fn a_local_listing_shows_everything() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let local = host
		.local(
			"query:files.directory_listing",
			listing(&host.path("files"), 100, None),
		)
		.await?;
	assert!(
		names(&local).contains(&"Old.sdlibrary".to_string()),
		"{local}"
	);
	let inside = host
		.local(
			"query:files.directory_listing",
			listing(&host.path("files/Old.sdlibrary"), 100, None),
		)
		.await?;
	assert!(inside.to_string().contains(MARK), "{inside}");
	Ok(())
}

#[tokio::test]
async fn tags_duplicates_and_totals_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;

	let mut tagged = Vec::new();
	for (folder, name) in [("files/plain", "open"), ("files/Old.sdlibrary", MARK)] {
		let listed = host
			.local(
				"query:files.directory_listing",
				listing(&host.path(folder), 100, None),
			)
			.await?;
		let files = listed["files"].as_array().expect("files");
		let file = files
			.iter()
			.find(|file| file["name"] == name && file["extension"] == "jpg")
			.expect("the picture");
		tagged.push(file["id"].clone());
	}
	let tag = host
		.local(
			"action:tags.create.input",
			json!({ "path": "Kept", "color": null, "icon": null }),
		)
		.await?["tag"]["id"]
		.clone();
	host.local(
		"action:tags.apply.input",
		json!({ "targets": { "type": "File", "ids": tagged }, "tag_ids": [tag] }),
	)
	.await?;
	let (_, peer) = host
		.left_out(
			"query:files.by_tag",
			json!({ "tag_id": tag, "include_children": true }),
		)
		.await?;
	assert_eq!(names(&peer), ["open.jpg"]);

	// The one duplicate of an open file is closed, so there is no group.
	let (local, peer) = host.left_out("query:files.duplicates", json!({})).await?;
	assert_eq!(local["groups"].as_array().map(Vec::len), Some(1), "{local}");
	assert_eq!(peer["groups"].as_array().map(Vec::len), Some(0), "{peer}");
	assert_eq!(peer["reclaimable"], 0);

	for (method, input, at) in [
		("query:libraries.info", json!(null), "/statistics"),
		(
			"query:libraries.list",
			json!({ "include_stats": true }),
			"/0/stats",
		),
		("query:core.status", json!(null), "/libraries/0/stats"),
	] {
		let peer = host.peer(method, input).await?;
		let statistics = peer.pointer(at).expect("statistics");
		for own in ["database_size", "sidecar_size", "sidecar_count"] {
			assert_eq!(statistics[own], 0, "{method} {own}");
		}
	}
	Ok(())
}

#[tokio::test]
async fn spaces_and_pins_leave_out_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let space = |path: PathBuf| json!({ "kind": "folder", "path": path });
	let whole = host
		.local("action:spaces.create.input", space(host.path("files")))
		.await?["space"]["id"]
		.clone();
	let inner = host
		.local(
			"action:spaces.create.input",
			space(host.path("files/Old.sdlibrary/inner")),
		)
		.await?["space"]["id"]
		.clone();

	let (local, peer) = host.left_out("query:spaces.list", json!({})).await?;
	assert_eq!(local["spaces"].as_array().map(Vec::len), Some(2), "{local}");
	assert_eq!(peer["spaces"].as_array().map(Vec::len), Some(1), "{peer}");
	host.peer("query:spaces.get", json!({ "id": whole }))
		.await?;
	for method in [
		"query:spaces.get",
		"query:spaces.changes",
		"query:spaces.history",
		"query:spaces.provenance",
		"query:spaces.snapshot.list",
	] {
		let response = host.respond(method, json!({ "id": inner })).await;
		assert!(
			matches!(response, RemoteOpResponse::Err(_)),
			"{method}: {response:?}"
		);
	}

	// A copy recorded inside a closed folder of an open space.
	for dest in ["kept.txt", &format!("Old.sdlibrary/{MARK}-copy.txt")] {
		host.local(
			"action:spaces.copy_in.input",
			json!({ "id": whole, "source": host.path("files/plain/open.txt"), "dest": dest }),
		)
		.await?;
	}
	host.settle().await?;
	let (_, peer) = host
		.left_out("query:spaces.changes", json!({ "id": whole }))
		.await?;
	assert!(peer.to_string().contains("kept.txt"), "{peer}");
	// The newest change is the closed one, and a page of one still holds one.
	let page = host
		.peer(
			"query:spaces.changes",
			json!({ "id": whole, "order": "newest", "limit": 1 }),
		)
		.await?;
	assert_eq!(page["changes"][0]["path"], "kept.txt", "{page}");

	let layout = host
		.local(
			"action:layouts.create.input",
			json!({ "name": "Pins", "icon": "folder", "color": "#000000" }),
		)
		.await?["layout"]["id"]
		.clone();
	for path in ["files/plain", "files/Old.sdlibrary"] {
		host.local(
			"action:layouts.add_item.input",
			json!({
				"layout_id": layout,
				"group_id": null,
				"item_type": { "Path": { "sd_path": physical(host.path(path)) } },
			}),
		)
		.await?;
	}
	let (_, peer) = host
		.left_out("query:layouts.get_sidebar", json!({ "layout_id": layout }))
		.await?;
	assert!(peer.to_string().contains("files/plain"), "{peer}");
	Ok(())
}

#[tokio::test]
async fn the_trash_list_leaves_out_what_was_in_closed_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	// Two journal entries, as deletes would leave them; nothing is moved.
	let trashed = |from: &str| {
		Effect::trashed(
			host.path(from),
			Some(host.path("files/drive/.spacedrive/trash/job/item")),
			None,
		)
	};
	host.library
		.jobs()
		.database()
		.append_journal(
			JobId(Uuid::now_v7()),
			&[
				trashed("files/plain/gone.txt"),
				trashed(&format!("files/Old.sdlibrary/{MARK}.txt")),
			],
		)
		.await?;
	let (local, peer) = host
		.left_out("query:files.trash_list", json!({ "limit": null }))
		.await?;
	assert_eq!(local["items"].as_array().map(Vec::len), Some(2), "{local}");
	assert_eq!(peer["items"].as_array().map(Vec::len), Some(1), "{peer}");
	// The closed entry is the newer one, and a list of one still holds one.
	let page = host
		.peer("query:files.trash_list", json!({ "limit": 1 }))
		.await?;
	assert_eq!(page["items"].as_array().map(Vec::len), Some(1), "{page}");
	Ok(())
}
