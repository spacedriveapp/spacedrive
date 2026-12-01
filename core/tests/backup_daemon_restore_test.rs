//! A space backed up and restored through the daemon's RPC socket on a real
//! S3-compatible service: `backup.create`, `backup.run`, `backup.read.list`,
//! `backup.read.stat` and `backup.restore`, as a client calls them.
//!
//! Uses the environment of `backup_bucket_test`. Without an endpoint it
//! skips with a reason unless `SD_REQUIRE_S3` is set. Keys and the device
//! list verifier are the public test providers.

#![cfg(unix)]

mod helpers;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use helpers::*;
use sd_backup::keys::MemKeyProvider;
use sd_backup::testing::chain::LinearChain;
use sd_backup_format::ids::DeviceId;
use sd_core::{
	config::AppConfig,
	domain::{
		volume::{MountType, Volume, VolumeFingerprint},
		SpaceKind,
	},
	infra::{
		action::LibraryAction,
		daemon::{
			client::DaemonClient,
			types::{DaemonRequest, DaemonResponse},
		},
	},
	ops::{
		backup::{drives, restore::set_device_list_verifier},
		spaces::{SpaceCreateAction, SpaceCreateInput},
	},
	volume::CloudBackend,
};
use serde_json::{json, Value};
use uuid::Uuid;

struct Live {
	backend: CloudBackend,
	bucket: String,
}

async fn live() -> Option<Live> {
	let Ok(endpoint) = std::env::var("SD_TEST_S3_ENDPOINT") else {
		let reason = "SD_TEST_S3_ENDPOINT is not set";
		if std::env::var_os("SD_REQUIRE_S3").is_some() {
			panic!("SD_REQUIRE_S3 is set but {reason}");
		}
		eprintln!("skipping: {reason}");
		return None;
	};
	let bucket = std::env::var("SD_TEST_S3_PLAIN_BUCKET")
		.or_else(|_| std::env::var("SD_TEST_S3_BUCKET"))
		.unwrap_or_else(|_| "spacedrive-test".into());
	let access = std::env::var("SD_TEST_S3_ACCESS_KEY").unwrap_or_else(|_| "test".into());
	let secret = std::env::var("SD_TEST_S3_SECRET_KEY").unwrap_or_else(|_| "test".into());
	let backend = CloudBackend::new_s3(&bucket, "us-east-1", &access, &secret, Some(endpoint))
		.await
		.expect("S3 backend");
	Some(Live { backend, bucket })
}

struct Rpc {
	client: DaemonClient,
	library: Uuid,
}

impl Rpc {
	async fn call(&self, request: DaemonRequest) -> Result<Value, String> {
		match self
			.client
			.send(&request)
			.await
			.map_err(|e| e.to_string())?
		{
			DaemonResponse::JsonOk(value) => Ok(value),
			DaemonResponse::Error(error) => Err(format!("{error:?}")),
			other => Err(format!("unexpected response {other:?}")),
		}
	}

	async fn action(&self, method: &str, payload: Value) -> Result<Value, String> {
		self.call(DaemonRequest::Action {
			method: format!("action:{method}.input"),
			library_id: Some(self.library),
			payload,
			device: None,
		})
		.await
	}

	async fn query(&self, method: &str, payload: Value) -> Result<Value, String> {
		self.call(DaemonRequest::Query {
			method: format!("query:{method}"),
			library_id: Some(self.library),
			payload,
			device: None,
		})
		.await
	}
}

fn pattern(len: usize, seed: u32) -> Vec<u8> {
	(0..len as u32)
		.map(|i| (i.wrapping_mul(2_654_435_761).wrapping_add(seed) >> 13) as u8)
		.collect()
}

async fn read(path: &Path) -> Vec<u8> {
	tokio::fs::read(path)
		.await
		.unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_space_backs_up_and_restores_through_the_daemon() -> anyhow::Result<()> {
	let Some(live) = live().await else {
		return Ok(());
	};
	let harness = IndexingHarnessBuilder::new("backup_daemon_restore")
		.disable_watcher()
		.enable_daemon()
		.build()
		.await?;
	let context = harness.core.context.clone();

	let data_dir = context.data_dir.clone();
	tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
		let mut config = AppConfig::load_from(&data_dir)?;
		config.backup.drives_enabled = true;
		config.save()
	})
	.await??;

	let keys = Arc::new(MemKeyProvider::new());
	keys.insert_device(
		DeviceId::new(drives::this_device(&context).map_err(anyhow::Error::msg)?)?,
		MemKeyProvider::test_device_keys("daemon"),
	);
	drives::set_key_provider(keys);

	let mut volume = Volume::new(
		sd_core::device::get_current_device_id(),
		VolumeFingerprint(format!("backup-daemon-{}", live.bucket)),
		"Backups".into(),
		PathBuf::from(format!("s3://{}", live.bucket)),
	);
	volume.mount_type = MountType::Network;
	volume.is_mounted = true;
	volume.cloud_identifier = Some(live.bucket.clone());
	volume.backend = Some(Arc::new(live.backend));
	harness.core.volumes.register_cloud_volume(volume).await;

	let big = pattern(3 * 1024 * 1024 + 17, 7);
	let home = harness.create_test_dir("home").await?;
	home.write_file("project/notes.md", "first").await?;
	home.write_file("project/empty.txt", "").await?;
	home.create_dir("project/media").await?;
	tokio::fs::write(home.path().join("project/media/clip.bin"), &big).await?;
	let tracked = home.track().await?;
	let project = tracked.root.join("project");
	let space = SpaceCreateAction::from_input(SpaceCreateInput {
		name: None,
		kind: SpaceKind::Folder,
		path: Some(project.clone()),
		content_indexing: None,
		protected: None,
	})
	.map_err(anyhow::Error::msg)?
	.execute(harness.library.clone(), context.clone())
	.await?
	.space;

	let rpc = Rpc {
		client: DaemonClient::new(
			harness
				.daemon_socket_addr()
				.expect("daemon enabled")
				.to_string(),
			context.data_dir.clone(),
		),
		library: harness.library.id(),
	};
	let target = format!(
		"s3://{}/daemon-restore/{}",
		live.bucket,
		Uuid::now_v7().simple()
	);
	rpc.action(
		"backup.create",
		json!({ "space_id": space.id, "target": target }),
	)
	.await
	.map_err(anyhow::Error::msg)?;
	let first = rpc
		.action(
			"backup.run",
			json!({ "space_id": space.id, "mode": "reconcile" }),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(first["committed"], json!(true), "{first}");
	let first_root = first["root_version"].as_u64().unwrap();

	// Without a device list verifier no root can be verified, so reads refuse.
	let refused = rpc
		.query("backup.read.list", json!({ "space_id": space.id }))
		.await
		.expect_err("reads need a device list verifier");
	assert!(refused.contains("device list verifier"), "{refused}");
	set_device_list_verifier(Arc::new(|store, keys| {
		Arc::new(LinearChain { store, keys })
	}));

	let listed = rpc
		.query("backup.read.list", json!({ "space_id": space.id }))
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(listed["root_version"].as_u64(), Some(first_root));
	let entries = listed["entries"].as_array().unwrap();
	let notes = entries
		.iter()
		.find(|e| e["name"] == "notes.md")
		.unwrap_or_else(|| panic!("notes.md listed: {listed}"));
	assert_eq!(notes["kind"], "file");
	assert_eq!(notes["size"], 5);
	let first_notes = notes["file_version"].as_str().unwrap().to_string();
	assert!(entries
		.iter()
		.any(|e| e["name"] == "media" && e["kind"] == "directory"));

	tokio::fs::write(project.join("notes.md"), "second").await?;
	let second = rpc
		.action(
			"backup.run",
			json!({ "space_id": space.id, "mode": "reconcile" }),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(second["committed"], json!(true), "{second}");
	let second_root = second["root_version"].as_u64().unwrap();
	assert!(second_root > first_root);

	let stat = rpc
		.query(
			"backup.read.stat",
			json!({ "space_id": space.id, "path": "media/clip.bin" }),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(stat["size"].as_u64(), Some(big.len() as u64));
	assert_eq!(
		stat["content_hash"].as_str(),
		Some(blake3::hash(&big).to_hex().as_str())
	);

	let out = harness.temp_path().join("restored");
	let report = rpc
		.action(
			"backup.restore",
			json!({ "space_id": space.id, "target": out }),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(report["root_version"].as_u64(), Some(second_root));
	assert_eq!(report["failed"], json!([]), "{report}");
	assert_eq!(read(&out.join("notes.md")).await, b"second");
	assert_eq!(read(&out.join("empty.txt")).await, b"");
	assert_eq!(read(&out.join("media/clip.bin")).await, big);

	let older = harness.temp_path().join("older");
	let report = rpc
		.action(
			"backup.restore",
			json!({
				"space_id": space.id,
				"from": { "root_version": first_root },
				"target": older,
			}),
		)
		.await
		.map_err(anyhow::Error::msg)?;
	assert_eq!(report["root_version"].as_u64(), Some(first_root));
	assert_eq!(read(&older.join("notes.md")).await, b"first");

	let one = harness.temp_path().join("one");
	rpc.action(
		"backup.restore",
		json!({
			"space_id": space.id,
			"from": { "file_version": first_notes },
			"path": "notes.md",
			"target": one,
		}),
	)
	.await
	.map_err(anyhow::Error::msg)?;
	assert_eq!(read(&one.join("notes.md")).await, b"first");

	let taken = rpc
		.action(
			"backup.restore",
			json!({ "space_id": space.id, "target": out }),
		)
		.await
		.expect_err("a target with files in it is refused");
	assert!(!taken.is_empty());
	Ok(())
}
