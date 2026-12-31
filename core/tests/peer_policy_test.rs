//! The remote-ops peer policy: a paired device cannot mint a grant on this
//! device or write through one unless the owner opted it in, and a write it
//! is allowed is recorded as that device's. Nor can it restore or delete a
//! library here, reset this device, change its settings or pairings,
//! supervise its processes or install software on it, which only a local
//! caller may do. Its file operations work on the user's files and not on
//! Spacedrive's own folders.
//!
//! The calls go through `RemoteOpsProtocolHandler::respond_call`, the same
//! entry an Iroh stream reaches after the pairing check, with one paired
//! device written straight into the pairing store.

#![cfg(unix)]

mod helpers;

use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
	sync::Arc,
	time::Duration,
};

use chrono::Utc;
use helpers::*;
use sd_client::{DaemonClient, DaemonRequest, DaemonResponse};
use sd_core::{
	domain::addressing::SdPath,
	infra::{
		action::LibraryAction,
		api::Caller,
		daemon::rpc::{execute_json_operation_with_context, RpcServer},
	},
	library::Library,
	ops::{
		files::{
			copy::input::FileCopyInput,
			delete::input::{DeleteTargets, FileDeleteInput},
		},
		grants::{
			create::{CreateGrantAction, CreateGrantInput},
			GrantCap,
		},
		libraries::backup::{LibraryBackupAction, LibraryBackupInput},
	},
	service::network::{
		device::{registry::DeviceRegistry, DeviceInfo, DeviceType, PairingType, SessionKeys},
		protocol::remote_ops::{RemoteOpResponse, RemoteOpsProtocolHandler, PEER_REFUSED},
		utils::{identity::NetworkFingerprint, logging::SilentLogger},
	},
	Core,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::RwLock;
use uuid::Uuid;

async fn grant(harness: &IndexingHarness, path: &Path) -> anyhow::Result<String> {
	Ok(CreateGrantAction::from_input(CreateGrantInput {
		path: path.to_path_buf(),
		caps: Some(GrantCap::ReadWrite),
		ttl_seconds: None,
		label: Some("peer policy".to_string()),
		kind: None,
		token_format: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), harness.core.context.clone())
	.await?
	.token)
}

fn device_info(device_id: Uuid) -> DeviceInfo {
	DeviceInfo {
		device_id,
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
	}
}

fn refused(response: &RemoteOpResponse) -> bool {
	matches!(response, RemoteOpResponse::Err(message) if message.contains("not allowed from a peer"))
}

#[tokio::test]
async fn peers_cannot_mint_grants_or_write_without_opt_in() -> anyhow::Result<()> {
	let harness = IndexingHarnessBuilder::new("peer_policy")
		.disable_watcher()
		.build()
		.await?;
	let tracked = harness.create_test_dir("tracked").await?;
	tracked.write_file("project/notes.md", "first").await?;
	tracked.track().await?;
	let project = std::fs::canonicalize(harness.temp_path())?.join("tracked/project");
	let token = grant(&harness, &project).await?;
	let context = harness.core.context.clone();
	let library_id = Some(harness.library.id());

	let registry = DeviceRegistry::new(
		context.device_manager.clone(),
		context.key_manager.clone(),
		Arc::new(SilentLogger),
	);
	let persistence = registry.persistence();
	let peer = Uuid::now_v7();
	persistence
		.add_paired_device(
			peer,
			device_info(peer),
			SessionKeys::from_shared_secret(vec![7; 32]),
			None,
			PairingType::Direct,
			None,
			None,
		)
		.await?;
	let handler = RemoteOpsProtocolHandler::new(context.clone(), Arc::new(RwLock::new(registry)));

	let write = |name: &str, content: &str| {
		json!({
			"token": token,
			"path": name,
			"content": content,
			"encoding": null,
			"offset": null,
			"expect": null,
		})
	};
	let mint = json!({
		"path": project,
		"caps": "read_write",
		"ttl_seconds": null,
		"label": "from a peer",
		"kind": null,
		"token_format": null,
	});

	// Without the opt-in every write op and every grant op is refused, and
	// nothing on disk changes.
	let response = handler
		.respond_call(
			peer,
			"action:agent.write_file.input".into(),
			library_id,
			write("peer.md", "peer"),
		)
		.await;
	assert!(refused(&response), "{response:?}");
	assert!(!project.join("peer.md").exists());
	for method in [
		"action:agent.make_dir.input",
		"action:agent.move.input",
		"action:agent.delete.input",
		"action:grants.create.input",
		"action:grants.extend.input",
		"action:grants.revoke.input",
		"action:files.undo.input",
		"action:spaces.restore.input",
	] {
		let response = handler
			.respond_call(peer, method.into(), library_id, json!({}))
			.await;
		assert!(refused(&response), "{method}: {response:?}");
	}
	let response = handler
		.respond_call(
			peer,
			"action:network.device.agent_writes.input".into(),
			None,
			json!({ "device_id": peer, "allow": true }),
		)
		.await;
	assert!(refused(&response), "{response:?}");
	assert!(!persistence.remote_agent_writes_allowed(peer).await?);

	// Reads stay open.
	let response = handler
		.respond_call(peer, "query:grants.list".into(), library_id, json!({}))
		.await;
	assert!(matches!(response, RemoteOpResponse::Ok(_)), "{response:?}");

	// With the opt-in a write lands, recorded as the peer's; minting still
	// does not.
	assert!(persistence.set_remote_agent_writes(peer, true).await?);
	let response = handler
		.respond_call(
			peer,
			"action:agent.write_file.input".into(),
			library_id,
			write("peer.md", "peer"),
		)
		.await;
	assert!(matches!(response, RemoteOpResponse::Ok(_)), "{response:?}");
	assert_eq!(std::fs::read_to_string(project.join("peer.md"))?, "peer");
	// A library folder inside the grant stays closed to the peer.
	std::fs::create_dir(project.join("Old.sdlibrary"))?;
	let response = handler
		.respond_call(
			peer,
			"action:agent.write_file.input".into(),
			library_id,
			write("Old.sdlibrary/note.md", "peer"),
		)
		.await;
	assert!(matches!(response, RemoteOpResponse::Err(_)), "{response:?}");
	assert!(!project.join("Old.sdlibrary/note.md").exists());
	std::fs::write(project.join("Old.sdlibrary/kept.md"), "kept")?;
	let stat = |path: &str| json!({ "token": token, "path": path });
	for (path, open) in [("peer.md", true), ("Old.sdlibrary/kept.md", false)] {
		let method = "query:agent.stat";
		let response = handler
			.respond_call(peer, method.into(), library_id, stat(path))
			.await;
		assert_eq!(
			matches!(response, RemoteOpResponse::Ok(_)),
			open,
			"{path}: {response:?}"
		);
		execute_json_operation_with_context(
			method,
			library_id,
			stat(path),
			&context,
			Caller::Local,
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
	}
	let response = handler
		.respond_call(
			peer,
			"action:grants.create.input".into(),
			library_id,
			mint.clone(),
		)
		.await;
	assert!(refused(&response), "{response:?}");

	// A device that is not paired gets no opt-in.
	let stranger = Uuid::now_v7();
	let response = handler
		.respond_call(
			stranger,
			"action:agent.write_file.input".into(),
			library_id,
			write("stranger.md", "x"),
		)
		.await;
	assert!(refused(&response), "{response:?}");

	let audit = execute_json_operation_with_context(
		"query:grants.audit",
		library_id,
		json!({ "grant_id": null, "limit": 10 }),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	let peer_write = audit["entries"]
		.as_array()
		.expect("entries")
		.iter()
		.find(|entry| entry["op"] == "agent.write_file" && entry["allowed"] == true)
		.expect("the peer's write is recorded");
	assert_eq!(peer_write["peer_device"], json!(peer));

	// The local socket still runs every op, including the ones peers lose.
	let local = execute_json_operation_with_context(
		"action:grants.create.input",
		library_id,
		mint,
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert!(local["token"].is_string(), "{local}");
	let local_write = execute_json_operation_with_context(
		"action:agent.write_file.input",
		library_id,
		write("local.md", "local"),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert!(local_write.is_object());
	let audit = execute_json_operation_with_context(
		"query:grants.audit",
		library_id,
		json!({ "grant_id": null, "limit": 1 }),
		&context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert_eq!(audit["entries"][0]["peer_device"], json!(null));

	Ok(())
}

/// A core on temporary data with one library, a backup of it, and some files
/// outside the data directory. Its background services are off, so nothing
/// but the call under test writes.
struct Host {
	temp: TempDir,
	core: Arc<Core>,
	library: Arc<Library>,
	backup: PathBuf,
}

impl Host {
	async fn new() -> anyhow::Result<Self> {
		let temp = TempDir::new()?;
		let data_dir = temp.path().join("data");
		std::fs::create_dir_all(&data_dir)?;
		std::fs::create_dir_all(temp.path().join("files/into"))?;
		for name in ["copied", "moved", "deleted", "renamed"] {
			std::fs::write(temp.path().join("files").join(name), name)?;
		}
		TestConfigBuilder::new(data_dir.clone()).build()?;
		let core = Core::new(data_dir)
			.await
			.map_err(|e| anyhow::anyhow!("{e}"))?;
		let library = core
			.libraries
			.create_library("Host", None, core.context.clone())
			.await?;
		let backup = temp.path().join("backup");
		LibraryBackupAction::from_input(LibraryBackupInput {
			library_id: library.id(),
			destination: backup.clone(),
			include_sidecars: true,
			include_replicas: false,
		})
		.map_err(anyhow::Error::msg)?
		.execute(library.clone(), core.context.clone())
		.await?;
		Ok(Self {
			temp,
			core: Arc::new(core),
			library,
			backup,
		})
	}

	/// An input that would run `name` here.
	fn input(&self, name: &str) -> Value {
		match name {
			"libraries.restore" => json!({
				"source": self.backup,
				"mode": "replace",
				"library_id": self.library.id(),
				"force": true,
			}),
			"libraries.delete" => json!({
				"library_id": self.library.id(),
				"delete_data": true,
			}),
			"core.reset" | "core.index_reset" => json!({ "confirm": true }),
			"config.app.update" => json!({ "theme": "dark" }),
			"device.update" => json!({ "name": "Renamed" }),
			"libraries.create" => json!({ "name": "Another" }),
			"libraries.backup" => json!({
				"library_id": self.library.id(),
				"destination": self.temp.path().join("files/second backup"),
			}),
			other => panic!("no input for {other}"),
		}
	}

	/// Run `method` as the person at this device.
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
		.map_err(anyhow::Error::msg)
	}

	/// The serving side of remote ops, with one device paired directly and
	/// one that it vouched for.
	async fn peers(&self) -> anyhow::Result<(RemoteOpsProtocolHandler, [(&'static str, Uuid); 2])> {
		let context = self.core.context.clone();
		let registry = DeviceRegistry::new(
			context.device_manager.clone(),
			context.key_manager.clone(),
			Arc::new(SilentLogger),
		);
		let (direct, vouched) = (Uuid::now_v7(), Uuid::now_v7());
		for (peer, pairing, voucher) in [
			(direct, PairingType::Direct, None),
			(vouched, PairingType::Proxied, Some(direct)),
		] {
			registry
				.persistence()
				.add_paired_device(
					peer,
					device_info(peer),
					SessionKeys::from_shared_secret(vec![7; 32]),
					None,
					pairing,
					voucher,
					voucher.map(|_| Utc::now()),
				)
				.await?;
		}
		let handler = RemoteOpsProtocolHandler::new(context, Arc::new(RwLock::new(registry)));
		Ok((handler, [("direct", direct), ("vouched", vouched)]))
	}

	/// Every file's bytes by path, logs aside: a refusal is logged.
	fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
		let mut files = BTreeMap::new();
		let mut folders = vec![self.temp.path().to_path_buf()];
		while let Some(folder) = folders.pop() {
			for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
				let path = entry.path();
				match entry.file_type() {
					Ok(kind) if kind.is_dir() && entry.file_name() != "logs" => folders.push(path),
					Ok(kind) if kind.is_file() => {
						let bytes = std::fs::read(&path).unwrap_or_default();
						files.insert(path, bytes);
					}
					_ => {}
				}
			}
		}
		files
	}

	/// The files once startup work has stopped changing them.
	async fn settled_files(&self) -> anyhow::Result<BTreeMap<PathBuf, Vec<u8>>> {
		self.library.sidecars_settled().await;
		wait_until(
			"the data directory to settle",
			Duration::from_secs(60),
			|| async {
				let before = self.files();
				tokio::time::sleep(Duration::from_secs(1)).await;
				(self.files() == before).then_some(before)
			},
		)
		.await
	}
}

/// `name` is refused from a paired and a vouched device, with and without a
/// library id, and changes no file.
async fn assert_closed_to_peers(name: &str) -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let before = host.settled_files().await?;
	assert!(before.keys().any(|path| path.ends_with("library.db")));

	let expected = format!("{name} is not allowed from a peer; run it on that device");
	let mut allowed = Vec::new();
	for (pairing, peer) in peers {
		for library_id in [None, Some(host.library.id())] {
			let response = handler
				.respond_call(
					peer,
					format!("action:{name}.input"),
					library_id,
					host.input(name),
				)
				.await;
			if !matches!(&response, RemoteOpResponse::Err(message) if *message == expected) {
				allowed.push(format!("{pairing}, library {library_id:?}: {response:?}"));
			}
		}
	}
	assert!(allowed.is_empty(), "{name} was not refused: {allowed:#?}");

	let after = host.files();
	let changed: Vec<_> = before
		.keys()
		.chain(after.keys())
		.filter(|path| before.get(*path) != after.get(*path))
		.collect();
	assert!(changed.is_empty(), "{name} changed {changed:?}");
	assert!(host
		.core
		.context
		.get_library(host.library.id())
		.await
		.is_some());
	Ok(())
}

#[tokio::test]
async fn peers_cannot_back_up_a_library() -> anyhow::Result<()> {
	assert_closed_to_peers("libraries.backup").await?;

	// The person at this device still can.
	let host = Host::new().await?;
	host.local(
		"action:libraries.backup.input",
		host.input("libraries.backup"),
	)
	.await?;
	let backup = host.temp.path().join("files/second backup");
	assert!(backup.join("manifest.json").is_file());
	assert!(backup.join("library/library.db").is_file());
	Ok(())
}

#[tokio::test]
async fn peers_cannot_restore_a_library() -> anyhow::Result<()> {
	assert_closed_to_peers("libraries.restore").await
}

#[tokio::test]
async fn peers_cannot_delete_a_library() -> anyhow::Result<()> {
	assert_closed_to_peers("libraries.delete").await
}

#[tokio::test]
async fn peers_cannot_reset_this_device() -> anyhow::Result<()> {
	assert_closed_to_peers("core.reset").await
}

#[tokio::test]
async fn peers_cannot_change_this_devices_settings() -> anyhow::Result<()> {
	assert_closed_to_peers("config.app.update").await?;
	assert_closed_to_peers("device.update").await
}

#[tokio::test]
async fn peers_cannot_create_a_library_or_clear_the_index() -> anyhow::Result<()> {
	assert_closed_to_peers("libraries.create").await?;
	assert_closed_to_peers("core.index_reset").await
}

/// Every refused action, with a payload that is not a valid input, so none
/// of them can run here whatever the policy says.
#[tokio::test]
async fn every_refused_action_is_refused_before_its_input_is_read() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	for name in PEER_REFUSED.iter().chain(&["backup.cloud.sign_out"]) {
		for (pairing, peer) in peers {
			let response = handler
				.respond_call(
					peer,
					format!("action:{name}.input"),
					Some(host.library.id()),
					json!("not an input"),
				)
				.await;
			assert!(refused(&response), "{name}, {pairing}: {response:?}");
		}
	}
	Ok(())
}

fn physical(path: impl AsRef<Path>) -> Value {
	json!({ "Physical": { "device_slug": "local", "path": path.as_ref() } })
}

/// Every file operation is refused when a path it names is, holds or leads
/// to one of Spacedrive's own folders, and changes no file.
#[tokio::test]
async fn peers_cannot_name_spacedrives_own_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let temp = host.temp.path().to_path_buf();
	let (data, files) = (temp.join("data"), temp.join("files"));
	let (file, into) = (files.join("copied"), files.join("into"));
	let library = host.library.path().to_path_buf();
	std::fs::create_dir_all(data.join("adapters/one"))?;
	std::fs::write(data.join("adapters/one/file"), "one")?;
	// A link to the data directory, alone and inside an ordinary folder.
	std::fs::create_dir(files.join("holder"))?;
	std::os::unix::fs::symlink(&data, files.join("own"))?;
	std::os::unix::fs::symlink(&data, files.join("holder/own"))?;
	let owned = data.join("adapters/one/file");
	// Two drives that each keep their catalog on themselves.
	let (drive, other) = (files.join("drive"), files.join("other"));
	for root in [&drive, &other] {
		std::fs::create_dir_all(root.join(".spacedrive/sources/one"))?;
		std::fs::write(root.join(".spacedrive/sources/one/data.db"), "db")?;
	}
	let catalog = drive.join(".spacedrive/sources");
	// A drive with trash and no catalog yet.
	let trash = files.join("plain/.spacedrive/trash");
	std::fs::create_dir_all(&trash)?;
	let id = Uuid::now_v7();

	let copy = |from: &Path, to: &Path| {
		serde_json::to_value(FileCopyInput::single_file(from, to)).expect("copy input")
	};
	let move_to = |from: &Path, to: &Path| {
		serde_json::to_value(FileCopyInput::single_file(from, to).with_move(true))
			.expect("move input")
	};
	let delete = |path: &Path| {
		json!({
			"targets": { "kind": "paths", "paths": [physical(path)] },
			"permanent": true,
			"recursive": true,
		})
	};
	let delete_set =
		|targets: Value| json!({ "targets": targets, "permanent": true, "recursive": true });
	let merge = |from: &Path, to: &Path| {
		json!({
			"sources": { "paths": [physical(from)] },
			"destination": physical(to),
			"on_conflict": "overwrite",
			"consume_sources": true,
		})
	};
	// No such file, so this cannot land in the default directory even if the
	// call were allowed.
	let default_dir = sd_core::config::default_data_dir()?;
	let mut unnamed_device = copy(&file, &data.join("adapters/new"));
	unnamed_device["destination"]["Physical"]["device_slug"] = json!("");

	let cases = vec![
		("files.copy", copy(&file, &data)),
		("files.copy", copy(&file, &data.join("adapters/new"))),
		("files.copy", copy(&file, &files.join("../data/adapters"))),
		("files.copy", copy(&file, &files.join("own/adapters"))),
		("files.copy", copy(&file, &library)),
		("files.copy", unnamed_device),
		("files.copy", copy(&files.join("missing"), &default_dir)),
		("files.copy", copy(&owned, &into)),
		("files.copy", copy(&temp, &into)),
		("files.copy", copy(&files.join("holder"), &into)),
		("files.copy", move_to(&data, &into)),
		("files.copy", move_to(&library, &into)),
		("files.copy", move_to(&temp, &into)),
		("files.copy", copy(&file, &catalog)),
		("files.copy", copy(&catalog.join("one/data.db"), &into)),
		("files.copy", move_to(&drive, &into)),
		("files.delete", delete(&catalog)),
		("files.delete", delete(&drive)),
		("files.merge", merge(&other, &drive)),
		(
			"files.rename",
			json!({ "target": physical(&drive), "new_name": "renamed drive" }),
		),
		(
			"files.rename_batch",
			json!({
				"targets": [physical(&trash)],
				"rules": [{ "kind": "template", "pattern": "sources" }],
			}),
		),
		("files.delete", delete(&owned)),
		("files.delete", delete(&data)),
		("files.delete", delete(&library)),
		("files.delete", delete(&temp)),
		("files.delete", delete(&files.join("own/adapters"))),
		(
			"files.delete",
			delete_set(json!({ "kind": "comparison", "comparison": {
				"a": physical(&data), "b": physical(&files), "by": "content", "show": "only_a",
			}})),
		),
		(
			"files.delete",
			delete_set(json!({ "kind": "duplicates", "duplicates": {
				"scope": physical(&data), "keep": { "kind": "first" },
			}})),
		),
		(
			"files.delete",
			delete_set(json!({ "kind": "duplicates", "duplicates": {
				"keep": { "kind": "these", "paths": [physical(&file)] },
			}})),
		),
		("files.merge", merge(&files, &data)),
		("files.merge", merge(&data, &into)),
		(
			"files.rename",
			json!({ "target": physical(&data), "new_name": "other" }),
		),
		(
			"files.rename",
			json!({ "target": physical(&owned), "new_name": "other" }),
		),
		(
			"files.rename_batch",
			json!({
				"targets": [physical(&owned)],
				"rules": [{ "kind": "affix", "prefix": "x" }],
			}),
		),
		(
			"files.organize",
			json!({ "scope": physical(&data), "rule": { "kind": "by_extension" } }),
		),
		(
			"files.flatten",
			json!({ "scope": physical(&temp), "on_conflict": "skip" }),
		),
		(
			"files.archive",
			json!({
				"sources": [physical(&data)],
				"destination": physical(into.join("a.zip")),
				"format": "zip",
			}),
		),
		(
			"files.archive",
			json!({
				"sources": [physical(&file)],
				"destination": physical(data.join("a.zip")),
				"format": "zip",
			}),
		),
		(
			"files.extract",
			json!({
				"archive": physical(files.join("a.zip")),
				"destination": physical(data.join("adapters")),
				"on_conflict": "overwrite",
			}),
		),
		(
			"files.set_attributes",
			json!({ "paths": [physical(&owned)], "attributes": { "mode": 0o700 } }),
		),
		(
			"files.link",
			json!({
				"at": physical(into.join("link")),
				"target": physical(&data),
				"kind": "symlink",
			}),
		),
		(
			"files.link",
			json!({
				"at": physical(data.join("link")),
				"target": physical(&file),
				"kind": "hardlink",
			}),
		),
		(
			"files.createFolder",
			json!({ "parent": physical(data.join("adapters")), "name": "new" }),
		),
		(
			"files.createFolder",
			json!({ "parent": physical(&into), "name": "new", "items": [physical(&owned)] }),
		),
		("sources.track", json!({ "path": data.join("adapters") })),
		("sources.relocate", json!({ "source_id": id, "root": data })),
		(
			"sources.delete",
			json!({ "source_id": id, "delete_catalog": true }),
		),
		(
			"spaces.create",
			json!({ "kind": "workspace", "path": data.join("adapters/new") }),
		),
		(
			"spaces.export",
			json!({ "id": id, "path": data.join("out.sdspace") }),
		),
		(
			"spaces.import",
			json!({ "path": files.join("in.sdspace"), "destination": data.join("in") }),
		),
		(
			"media.footage.export",
			json!({
				"paths": [physical(&file)],
				"destination": physical(&data),
				"name": "cut",
			}),
		),
	];

	let before = host.settled_files().await?;
	let mut allowed = Vec::new();
	for (name, input) in &cases {
		for (pairing, peer) in peers {
			let response = handler
				.respond_call(
					peer,
					format!("action:{name}.input"),
					Some(host.library.id()),
					input.clone(),
				)
				.await;
			let expected = format!("{name} is not allowed from a peer");
			if !matches!(&response, RemoteOpResponse::Err(message) if message.starts_with(&expected))
			{
				allowed.push(format!("{pairing}, {name} {input}: {response:?}"));
			}
		}
	}
	assert!(allowed.is_empty(), "not refused: {allowed:#?}");
	// Time for a job that was started to change something.
	tokio::time::sleep(Duration::from_millis(500)).await;
	let after = host.files();
	let changed: Vec<_> = before
		.keys()
		.chain(after.keys())
		.filter(|path| before.get(*path) != after.get(*path))
		.collect();
	assert!(changed.is_empty(), "changed {changed:?}");

	// The person at this device may still use the same paths.
	execute_json_operation_with_context(
		"action:files.createFolder.input",
		Some(host.library.id()),
		json!({ "parent": physical(data.join("adapters")), "name": "new" }),
		&host.core.context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert!(data.join("adapters/new").is_dir());
	Ok(())
}

const NEEDLE: &str = "needle-for-peer-search";

/// Track the folder that holds the data directory, and put the same text in
/// user files, in Spacedrive's own folders and behind links.
async fn searchable(host: &Host) -> anyhow::Result<PathBuf> {
	let temp = host.temp.path().canonicalize()?;
	for path in [
		"files/note.txt",
		"files/.hidden/note.txt",
		"data/spaces/one/note.md",
		"data/fake_key",
		"data/adapters/one/file",
		"data/spaces/loose.txt",
		"files/Old.sdlibrary/file",
		"files/drive/.spacedrive/sources/one/file",
	] {
		let path = temp.join(path);
		std::fs::create_dir_all(path.parent().expect("parent"))?;
		std::fs::write(path, NEEDLE)?;
	}
	std::fs::write(host.library.path().join("file"), NEEDLE)?;
	std::os::unix::fs::symlink(temp.join("data"), temp.join("files/own"))?;
	std::os::unix::fs::symlink(temp.join("data/fake_key"), temp.join("files/own_key"))?;
	execute_json_operation_with_context(
		"action:sources.track.input",
		Some(host.library.id()),
		json!({ "path": temp }),
		&host.core.context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	Ok(temp)
}

fn search_input(scope: &Path) -> Value {
	json!({ "scope": physical(scope), "pattern": NEEDLE, "include_hidden": true })
}

fn matched(output: &Value) -> Vec<String> {
	let matches = output["matches"].as_array().expect("matches");
	let path = |found: &Value| found["path"].as_str().expect("path").to_string();
	matches.iter().map(path).collect()
}

#[tokio::test]
async fn a_peers_search_leaves_out_spacedrives_own_folders() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let temp = searchable(&host).await?;
	let library = Some(host.library.id());
	let peer = |scope: PathBuf| {
		handler.respond_call(
			peers[0].1,
			"query:search.grep".into(),
			library,
			search_input(&scope),
		)
	};
	let local = |scope: PathBuf| {
		let context = &host.core.context;
		async move {
			execute_json_operation_with_context(
				"query:search.grep",
				library,
				search_input(&scope),
				context,
				Caller::Local,
				None,
			)
			.await
			.map_err(anyhow::Error::msg)
		}
	};

	let mut allowed = Vec::new();
	for scope in [
		"data",
		"data/fake_key",
		"data/adapters",
		"data/spaces",
		"files/own",
		"files/own_key",
		"files/own/adapters",
		"files/Old.sdlibrary",
		"files/drive/.spacedrive/sources",
	] {
		let response = peer(temp.join(scope)).await;
		if !refused(&response) {
			allowed.push(format!("{scope}: {response:?}"));
		}
		let output = local(temp.join(scope)).await?;
		assert!(!matched(&output).is_empty(), "{scope}: {output}");
	}
	assert!(allowed.is_empty(), "not refused: {allowed:#?}");

	let expect = |response: RemoteOpResponse| match response {
		RemoteOpResponse::Ok(output) => matched(&output),
		other => panic!("{other:?}"),
	};
	assert_eq!(
		expect(peer(temp.clone()).await),
		[
			"data/spaces/one/note.md",
			"files/.hidden/note.txt",
			"files/note.txt"
		]
	);
	assert_eq!(
		expect(peer(temp.join("data/spaces/one")).await),
		["note.md"]
	);

	let everything = matched(&local(temp.clone()).await?);
	for path in [
		"data/fake_key",
		"data/adapters/one/file",
		"files/Old.sdlibrary/file",
		"files/drive/.spacedrive/sources/one/file",
		"files/note.txt",
	] {
		assert!(everything.iter().any(|found| found == path), "{path}");
	}
	Ok(())
}

/// Preflights and the queries that open a file check paths as actions do.
#[tokio::test]
async fn a_peers_reads_of_a_named_path_are_checked() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let temp = host.temp.path().to_path_buf();
	let (own, ordinary) = (temp.join("data/fake_key.zip"), temp.join("files/copied"));
	std::fs::write(&own, "fake")?;
	let into = temp.join("files/into");
	let copy = |from: &Path| {
		serde_json::to_value(FileCopyInput::single_file(from, &into)).expect("copy input")
	};
	let call = |method: &str, input: Value| {
		handler.respond_call(peers[0].1, method.into(), Some(host.library.id()), input)
	};
	for (method, input) in [
		("validate:files.copy", copy(&own)),
		("preview:files.copy", copy(&own)),
		(
			"preview:files.extract",
			json!({
				"archive": physical(&own),
				"destination": physical(&into),
				"on_conflict": "overwrite",
			}),
		),
		("query:files.sidecars", json!({ "path": physical(&own) })),
		("query:media.sidecars", json!({ "path": physical(&own) })),
		("query:media.shots.list", json!({ "path": physical(&own) })),
		("query:decisions.get", json!({ "path": physical(&own) })),
		(
			"query:media.footage.status",
			json!({ "path": physical(&own) }),
		),
		(
			"query:libraries.backup.verify",
			json!({ "source": host.backup }),
		),
	] {
		let response = call(method, input).await;
		assert!(refused(&response), "{method}: {response:?}");
	}
	for (method, input) in [
		("validate:files.copy", copy(&ordinary)),
		("preview:files.copy", copy(&ordinary)),
		(
			"query:files.sidecars",
			json!({ "path": physical(&ordinary) }),
		),
		(
			"query:decisions.get",
			json!({ "path": physical(&ordinary) }),
		),
	] {
		let response = call(method, input).await;
		assert!(
			matches!(response, RemoteOpResponse::Ok(_)),
			"{method}: {response:?}"
		);
	}
	Ok(())
}

/// An export copies a space's files, so a peer cannot export a space that
/// holds one of Spacedrive's own folders.
#[tokio::test]
async fn a_peers_export_checks_what_the_space_holds() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let files = host.temp.path().join("files");
	std::fs::create_dir_all(files.join("holds/Old.sdlibrary"))?;
	std::fs::write(files.join("holds/Old.sdlibrary/file"), "fake")?;
	std::fs::create_dir(files.join("plain"))?;
	std::fs::write(files.join("plain/note.txt"), "note")?;
	for (name, open) in [("holds", false), ("plain", true)] {
		let created = host
			.local(
				"action:spaces.create.input",
				json!({ "kind": "folder", "path": files.join(name) }),
			)
			.await?;
		let export = |path: &Path| json!({ "id": created["space"]["id"], "path": path });
		let out = files.join(format!("{name}.sdspace"));
		let response = handler
			.respond_call(
				peers[0].1,
				"action:spaces.export.input".into(),
				Some(host.library.id()),
				export(&out),
			)
			.await;
		assert_eq!(refused(&response), !open, "{name}: {response:?}");
		assert_eq!(out.exists(), open, "{name}: {response:?}");
		let local = files.join(format!("{name} local.sdspace"));
		host.local("action:spaces.export.input", export(&local))
			.await?;
		assert!(local.exists(), "{name}");
	}
	Ok(())
}

/// Two libraries can hold a space with the same id. An export is checked
/// against the one it runs in.
#[tokio::test]
async fn a_peers_export_checks_the_library_it_names() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let context = &host.core.context;
	let other = host
		.core
		.libraries
		.create_library("Other", None, context.clone())
		.await?;
	let files = host.temp.path().join("files");
	std::fs::create_dir_all(files.join("holds/Old.sdlibrary"))?;
	std::fs::create_dir(files.join("plain"))?;
	std::fs::write(files.join("plain/note.txt"), "note")?;

	let mut spaces = Vec::new();
	for (library, name) in [(host.library.id(), "plain"), (other.id(), "holds")] {
		let created = execute_json_operation_with_context(
			"action:spaces.create.input",
			Some(library),
			json!({ "kind": "folder", "path": files.join(name) }),
			context,
			Caller::Local,
			None,
		)
		.await
		.map_err(anyhow::Error::msg)?;
		let id = |key: &str| Uuid::parse_str(created["space"][key].as_str().unwrap_or_default());
		spaces.push((id("id")?, id("source_id")?));
	}
	let shared = spaces[0].0;
	let index = context.volume_index();
	let root = index.source_root(spaces[1].1).expect("root");
	let store = index.store_for(&root).await.expect("store");
	let mut row = store.db().space(spaces[1].0).await?.expect("space");
	row.uuid = shared;
	assert!(store.db().put_space(&row).await?);

	for (library, name, open) in [
		(host.library.id(), "plain", true),
		(other.id(), "holds", false),
	] {
		let out = files.join(format!("{name}.sdspace"));
		let response = handler
			.respond_call(
				peers[0].1,
				"action:spaces.export.input".into(),
				Some(library),
				json!({ "id": shared, "path": out }),
			)
			.await;
		assert_eq!(refused(&response), !open, "{name}: {response:?}");
		assert_eq!(out.exists(), open, "{name}: {response:?}");
	}
	Ok(())
}

/// An export is refused when the space it names cannot be looked up.
#[tokio::test]
async fn a_peers_export_needs_a_library_it_can_check() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let files = host.temp.path().join("files");
	let export = |library: Uuid| {
		handler.respond_call(
			peers[0].1,
			"action:spaces.export.input".into(),
			Some(library),
			json!({ "id": Uuid::now_v7(), "path": files.join("out.sdspace") }),
		)
	};
	let response = export(Uuid::now_v7()).await;
	assert!(refused(&response), "not open: {response:?}");

	// A source with no store yet has nothing to read.
	let unread = files.join("unread");
	std::fs::create_dir(&unread)?;
	host.core
		.context
		.volume_index()
		.register_source_in(Some(host.library.id()), &unread, None)
		.await?;
	let response = export(host.library.id()).await;
	assert!(refused(&response), "unreadable: {response:?}");
	Ok(())
}

/// A source whose root holds the data directory is not moved by a peer.
#[tokio::test]
async fn a_peers_relocation_checks_the_current_root() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let temp = host.temp.path().canonicalize()?;
	let tracked = host
		.local("action:sources.track.input", json!({ "path": temp }))
		.await?;
	let response = handler
		.respond_call(
			peers[0].1,
			"action:sources.relocate.input".into(),
			Some(host.library.id()),
			json!({ "source_id": tracked["id"], "root": temp.join("files/into") }),
		)
		.await;
	assert!(refused(&response), "{response:?}");
	Ok(())
}

/// The library does not exist, so a call that is not refused fails before it
/// reaches any trash.
#[tokio::test]
async fn peers_cannot_empty_the_system_trash() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let empty = |os_trash: bool| {
		handler.respond_call(
			peers[0].1,
			"action:files.trash_empty.input".into(),
			Some(Uuid::now_v7()),
			json!({ "os_trash": os_trash }),
		)
	};
	let response = empty(true).await;
	assert!(refused(&response), "{response:?}");
	let response = empty(false).await;
	assert!(
		matches!(response, RemoteOpResponse::Err(_)) && !refused(&response),
		"{response:?}"
	);
	Ok(())
}

#[tokio::test]
async fn peers_can_still_work_on_ordinary_files() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let files = host.temp.path().join("files");
	let into = files.join("into");
	let copy = |name: &str| FileCopyInput::single_file(files.join(name), into.clone());
	let calls = [
		("files.copy", serde_json::to_value(copy("copied"))?),
		(
			"files.copy",
			serde_json::to_value(copy("moved").with_move(true))?,
		),
		(
			"files.delete",
			serde_json::to_value(FileDeleteInput {
				targets: DeleteTargets::Paths {
					paths: vec![SdPath::local(files.join("deleted"))],
				},
				permanent: true,
				recursive: false,
			})?,
		),
		(
			"files.rename",
			json!({ "target": physical(files.join("renamed")), "new_name": "new name" }),
		),
		(
			"files.createFolder",
			json!({ "parent": physical(&files), "name": "folder" }),
		),
	];
	for (name, input) in calls {
		let response = handler
			.respond_call(
				peers[0].1,
				format!("action:{name}.input"),
				Some(host.library.id()),
				input,
			)
			.await;
		assert!(
			matches!(response, RemoteOpResponse::Ok(_)),
			"{name}: {response:?}"
		);
	}
	let holds = |path: PathBuf, text: &str| std::fs::read_to_string(path).is_ok_and(|t| t == text);
	wait_until("the peer's file jobs", Duration::from_secs(60), || async {
		(holds(files.join("copied"), "copied")
			&& holds(into.join("copied"), "copied")
			&& holds(into.join("moved"), "moved")
			&& !files.join("moved").exists()
			&& holds(files.join("new name"), "renamed")
			&& files.join("folder").is_dir()
			&& !files.join("deleted").exists())
		.then_some(())
	})
	.await
}

/// A drive that keeps its catalog on itself still takes ordinary work from a
/// peer, and what the peer sends to the Trash can be put back here.
#[tokio::test]
async fn peers_can_work_beside_a_catalog() -> anyhow::Result<()> {
	let host = Host::new().await?;
	let (handler, peers) = host.peers().await?;
	let files = host.temp.path().join("files");
	let (drive, into) = (files.join("drive"), files.join("into"));
	let photo = drive.join("photos/a.txt");
	std::fs::create_dir_all(drive.join(".spacedrive/sources/one"))?;
	std::fs::write(drive.join(".spacedrive/sources/one/data.db"), "db")?;
	std::fs::create_dir_all(drive.join("photos"))?;
	std::fs::write(&photo, "a")?;
	let call = |name: &str, input: Value| {
		let method = format!("action:{name}.input");
		let answer = handler.respond_call(peers[0].1, method, Some(host.library.id()), input);
		async move {
			match answer.await {
				RemoteOpResponse::Ok(value) => Ok(value),
				other => Err(anyhow::anyhow!("{other:?}")),
			}
		}
	};
	let limit = Duration::from_secs(60);

	call(
		"files.copy",
		serde_json::to_value(FileCopyInput::single_file(&drive, &into))?,
	)
	.await?;
	wait_until("the copied folder", limit, || async {
		into.join("drive/photos/a.txt").exists().then_some(())
	})
	.await?;

	let receipt = call(
		"files.delete",
		json!({
			"targets": { "kind": "paths", "paths": [physical(&photo)] },
			"permanent": false,
			"recursive": false,
		}),
	)
	.await?;
	let job: Uuid = serde_json::from_value(receipt["id"].clone())?;
	wait_until("the delete to finish", limit, || async {
		let info = host.library.jobs().get_job_info(job).await.ok()??;
		(info.status == sd_core::infra::job::types::JobStatus::Completed).then_some(())
	})
	.await?;
	assert!(!photo.exists());
	execute_json_operation_with_context(
		"action:files.undo.input",
		Some(host.library.id()),
		json!({ "job": job }),
		&host.core.context,
		Caller::Local,
		None,
	)
	.await
	.map_err(anyhow::Error::msg)?;
	wait_until("the file to come back", limit, || async {
		photo.exists().then_some(())
	})
	.await?;
	assert!(drive.join(".spacedrive/sources/one/data.db").exists());
	Ok(())
}

/// Serve `core` over a socket. Another process can take the free port before
/// the daemon binds it, so a daemon that stops early is tried on another port.
async fn serve(
	core: &Arc<Core>,
	data_dir: &Path,
) -> anyhow::Result<(DaemonClient, tokio::task::JoinHandle<()>)> {
	for _ in 0..5 {
		let port = std::net::TcpListener::bind("127.0.0.1:0")?
			.local_addr()?
			.port();
		let address = format!("127.0.0.1:{port}");
		let mut server = RpcServer::new(address.clone(), core.clone());
		let serving = tokio::spawn(async move {
			if let Err(error) = server.start().await {
				eprintln!("daemon: {error}");
			}
		});
		let client = DaemonClient::new(address, data_dir.to_path_buf());
		let ours = wait_until("the daemon", Duration::from_secs(30), || async {
			if serving.is_finished() {
				return Some(false);
			}
			let ping = client.send::<Value, Value>(&DaemonRequest::Ping);
			let pong = tokio::time::timeout(Duration::from_secs(5), ping)
				.await
				.ok()?
				.ok()?;
			matches!(pong, DaemonResponse::Pong).then(|| !serving.is_finished())
		})
		.await?;
		if ours {
			return Ok((client, serving));
		}
	}
	anyhow::bail!("the daemon did not start on any of 5 ports")
}

/// All three run over the daemon socket when the request names no device and
/// when it names this one.
#[tokio::test]
async fn a_local_caller_still_restores_deletes_and_resets() -> anyhow::Result<()> {
	for names_this_device in [false, true] {
		let host = Host::new().await?;
		let data_dir = host.core.context.data_dir.clone();
		let device = names_this_device
			.then(|| host.core.context.device_manager.device_id())
			.transpose()?
			.map(|id| id.to_string());

		let (client, serving) = serve(&host.core, &data_dir).await?;

		let library_path = host.library.path().to_path_buf();
		for name in ["libraries.restore", "libraries.delete", "core.reset"] {
			let response = client
				.send::<Value, Value>(&DaemonRequest::Action {
					method: format!("action:{name}.input"),
					library_id: None,
					payload: host.input(name),
					device: device.clone(),
				})
				.await
				.map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
			let DaemonResponse::JsonOk(output) = response else {
				panic!("{name}, device {device:?}: {response:?}");
			};
			match name {
				"libraries.restore" => {
					assert!(output["replaced_state"].is_string(), "{output}");
					assert!(library_path.exists());
				}
				"libraries.delete" => assert!(!library_path.exists()),
				_ => {
					assert_eq!(output["success"], json!(true), "{output}");
					assert!(!data_dir.join("libraries").exists());
				}
			}
		}
		serving.abort();
	}
	Ok(())
}

/// A core with one service registered here and left stopped, and one
/// registered and started here. Each service writes its own marker file.
struct ServiceHost {
	host: Host,
	handler: RemoteOpsProtocolHandler,
	peers: [(&'static str, Uuid); 2],
}

impl ServiceHost {
	async fn new() -> anyhow::Result<Self> {
		let host = Host::new().await?;
		let (handler, peers) = host.peers().await?;
		let services = Self {
			host,
			handler,
			peers,
		};
		for name in ["idle", "running"] {
			services
				.local("action:processes.register.input", services.service(name))
				.await?;
		}
		services
			.local("action:processes.start.input", json!({ "name": "running" }))
			.await?;
		services.wait_for_marker("running").await?;
		Ok(services)
	}

	fn marker(&self, name: &str) -> PathBuf {
		self.host.temp.path().join(format!("{name}.marker"))
	}

	/// The definition of a service that writes its marker, then idles.
	fn service(&self, name: &str) -> Value {
		json!({
			"name": name,
			"type": "daemon",
			"command": ["sh", "-c", "echo started > \"$MARKER\"; exec sleep 60"],
			"cwd": self.host.temp.path(),
			"env": { "MARKER": self.marker(name) },
			"health": "http://127.0.0.1:1/",
		})
	}

	async fn wait_for_marker(&self, name: &str) -> anyhow::Result<()> {
		let marker = self.marker(name);
		wait_until("the service to start", Duration::from_secs(30), || async {
			marker.exists().then_some(())
		})
		.await
	}

	async fn local(&self, method: &str, payload: Value) -> anyhow::Result<Value> {
		execute_json_operation_with_context(
			method,
			None,
			payload,
			&self.host.core.context,
			Caller::Local,
			None,
		)
		.await
		.map_err(anyhow::Error::msg)
	}

	/// Every service's status, the persisted definitions, and which marker
	/// files exist.
	async fn state(&self) -> anyhow::Result<(Value, String, Vec<PathBuf>)> {
		let list = self.local("query:processes.list", json!({})).await?;
		let data_dir = &self.host.core.context.data_dir;
		let persisted = std::fs::read_to_string(data_dir.join("processes/services.json"))?;
		let mut markers: Vec<_> = std::fs::read_dir(self.host.temp.path())?
			.flatten()
			.map(|entry| entry.path())
			.filter(|path| path.extension().is_some_and(|ext| ext == "marker"))
			.collect();
		markers.sort();
		Ok((list, persisted, markers))
	}

	/// `method` is refused from a paired and a vouched device, with agent
	/// writes off and on, and leaves every service as it was.
	async fn assert_refused(
		&self,
		method: &str,
		input: impl Fn(&str) -> Value,
	) -> anyhow::Result<()> {
		let name = method
			.trim_start_matches("action:")
			.trim_start_matches("query:")
			.trim_end_matches(".input");
		let expected = format!("{name} is not allowed from a peer; run it on that device");
		let persistence = DeviceRegistry::new(
			self.host.core.context.device_manager.clone(),
			self.host.core.context.key_manager.clone(),
			Arc::new(SilentLogger),
		)
		.persistence();
		let before = self.state().await?;

		let mut allowed = Vec::new();
		for agent_writes in [false, true] {
			for (pairing, peer) in self.peers {
				assert!(
					persistence
						.set_remote_agent_writes(peer, agent_writes)
						.await?
				);
				let case = format!("{pairing}-{agent_writes}");
				let response = self
					.handler
					.respond_call(peer, method.into(), None, input(&case))
					.await;
				if !matches!(&response, RemoteOpResponse::Err(message) if *message == expected) {
					allowed.push(format!("{case}: {response:?}"));
				}
			}
		}
		// Time for a service that was started to write its marker.
		tokio::time::sleep(Duration::from_millis(500)).await;
		let after = self.state().await?;
		let held = allowed.is_empty() && before == after;
		if !held {
			// Leave no service running behind the panic.
			let _ = self.stop().await;
		}
		assert!(
			held,
			"{name} was not refused: {allowed:#?}\nbefore: {before:#?}\nafter: {after:#?}"
		);
		Ok(())
	}

	async fn stop(&self) -> anyhow::Result<()> {
		self.local("action:processes.stop.input", json!({ "name": "running" }))
			.await?;
		Ok(())
	}
}

#[tokio::test]
async fn registering_a_service_needs_a_local_caller() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	services
		.assert_refused("action:processes.register.input", |case| {
			services.service(case)
		})
		.await?;
	services.stop().await
}

#[tokio::test]
async fn starting_a_service_needs_a_local_caller() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	services
		.assert_refused(
			"action:processes.start.input",
			|_| json!({ "name": "idle" }),
		)
		.await?;
	services.stop().await
}

#[tokio::test]
async fn stopping_a_service_needs_a_local_caller() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	services
		.assert_refused(
			"action:processes.stop.input",
			|_| json!({ "name": "running" }),
		)
		.await?;
	services.stop().await
}

#[tokio::test]
async fn service_status_and_logs_need_a_local_caller() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	services
		.assert_refused("query:processes.list", |_| json!({}))
		.await?;
	services
		.assert_refused("query:processes.logs", |_| json!({ "name": "running" }))
		.await?;
	let response = services
		.handler
		.respond_call(
			services.peers[0].1,
			"query:processes.leases".into(),
			None,
			json!({}),
		)
		.await;
	assert!(matches!(response, RemoteOpResponse::Ok(_)), "{response:?}");
	services.stop().await
}

/// The payload is not a valid input for any of these, so none of them can run
/// here whatever the policy says.
#[tokio::test]
async fn installing_software_needs_a_local_caller() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	for name in [
		"tools.install",
		"adapters.update",
		"cli.install",
		"cli.uninstall",
	] {
		services
			.assert_refused(&format!("action:{name}.input"), |_| json!("not an input"))
			.await?;
	}
	services.stop().await
}

/// Services are registered, started, read and stopped over the daemon socket
/// when the request names no device and when it names this one.
#[tokio::test]
async fn a_local_caller_still_supervises_services() -> anyhow::Result<()> {
	let services = ServiceHost::new().await?;
	let core = &services.host.core;
	let this_device = core.context.device_manager.device_id()?.to_string();
	let (client, serving) = serve(core, &core.context.data_dir).await?;

	for (service, device) in [("unnamed", None), ("named", Some(this_device))] {
		let named = json!({ "name": service });
		for (method, payload) in [
			("action:processes.register.input", services.service(service)),
			("action:processes.start.input", named.clone()),
			("query:processes.list", json!({})),
			("query:processes.logs", named.clone()),
			("query:processes.leases", json!({})),
			("action:processes.stop.input", named),
		] {
			let (method_name, library_id, device) = (method.to_string(), None, device.clone());
			let request = if method.starts_with("action:") {
				DaemonRequest::Action {
					method: method_name,
					library_id,
					payload,
					device,
				}
			} else {
				DaemonRequest::Query {
					method: method_name,
					library_id,
					payload,
					device,
				}
			};
			let response = client
				.send::<Value, Value>(&request)
				.await
				.map_err(|e| anyhow::anyhow!("{method}: {e}"))?;
			assert!(
				matches!(response, DaemonResponse::JsonOk(_)),
				"{method} for {service}: {response:?}"
			);
			if method.contains("start") {
				services.wait_for_marker(service).await?;
			}
		}
		let (list, _, _) = services.state().await?;
		let listed = list["processes"]
			.as_array()
			.is_some_and(|all| all.iter().any(|process| process["name"] == service));
		assert!(listed, "{service} is not in {list}");
	}
	serving.abort();
	services.stop().await
}
