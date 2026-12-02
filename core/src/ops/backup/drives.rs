//! # Backup drives
//!
//! Where each space's drive lives and how the daemon opens it. A space is
//! backed up into a prefix of a cloud volume the daemon already tracks, and
//! the drive id equals the space id. The choice is device-local: it is kept
//! in `drive.json` under the space's directory, beside the per-drive upload
//! state, and never synced.
//!
//! Keys come from one process-wide [`KeyProvider`]. No provider that keeps
//! keys on a real device exists yet, because who holds drive keys is still
//! an open decision. Until one is installed with [`set_key_provider`], every
//! backup op fails with a clear message instead of inventing keys.

use std::{
	collections::HashMap,
	path::PathBuf,
	sync::{Arc, LazyLock, Mutex, RwLock},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use sd_backup::{
	devices::{ChainStore, FileChainStore},
	drive::Drive,
	keys::{KeyProvider, NoKeys},
	store::{bucket::BucketStore, BackupStore},
};
use sd_backup_format::ids::{DeviceId, Incarnation};

use crate::{
	context::CoreContext,
	domain::Space,
	library::Library,
	ops::{
		backup::bucket::VolumeBucket,
		grants::bucket::{backend, BucketUrl},
		spaces::{store, versioning::space_dir},
	},
};

static KEYS: LazyLock<RwLock<Arc<dyn KeyProvider>>> =
	LazyLock::new(|| RwLock::new(Arc::new(NoKeys)));

/// Installs the key provider every backup op uses.
pub fn set_key_provider(provider: Arc<dyn KeyProvider>) {
	*KEYS.write().expect("key provider lock") = provider;
}

pub fn key_provider() -> Arc<dyn KeyProvider> {
	KEYS.read().expect("key provider lock").clone()
}

/// Where a space's drive lives, as this device knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveConfig {
	pub space_id: Uuid,
	/// A bucket URL such as `s3://bucket/backups/notes`. The bucket must be
	/// a cloud volume on this device.
	pub target: String,
	/// This device's id in the drive's device list.
	pub device_id: String,
	pub incarnation: u32,
	/// Device-local exclude patterns, on top of the reserved worktree
	/// directory.
	pub excludes: Vec<String>,
	/// Whether this device collects the drive's garbage, and what it keeps.
	#[serde(default)]
	pub gc: GcSettings,
}

/// Garbage collection for one drive on this device. Off until turned on
/// with `backup.gc.configure`, since collection is the only thing that
/// deletes backup data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
pub struct GcSettings {
	pub enabled: bool,
	/// Root versions kept, counting the head. At least 1.
	pub keep_last: u32,
	/// Root versions created within this many days are kept as well.
	pub keep_days: u32,
}

impl Default for GcSettings {
	fn default() -> Self {
		let policy = sd_backup::gc::RetentionPolicy::default();
		Self {
			enabled: false,
			keep_last: policy.keep_last,
			keep_days: policy.keep_days,
		}
	}
}

/// Whether the daemon allows backup drives at all.
pub async fn enabled(context: &CoreContext) -> bool {
	let data_dir = context.data_dir.clone();
	tokio::task::spawn_blocking(move || {
		crate::config::AppConfig::load_from(&data_dir)
			.map(|config| config.backup.drives_enabled)
			.unwrap_or(false)
	})
	.await
	.unwrap_or(false)
}

pub async fn refuse_unless_enabled(context: &CoreContext) -> Result<(), String> {
	if enabled(context).await {
		Ok(())
	} else {
		Err("backup drives are off; set backup.drives_enabled in the daemon config".into())
	}
}

/// The directory holding a space's drive config and upload state.
pub fn backup_dir(context: &CoreContext, space: &Space) -> Result<PathBuf, String> {
	space_dir(context, space.source_id, space.id)
		.map(|dir| dir.join("backup"))
		.ok_or_else(|| "the space's source has no store on this device".to_string())
}

pub async fn load_config(
	context: &CoreContext,
	space: &Space,
) -> Result<Option<DriveConfig>, String> {
	let path = backup_dir(context, space)?.join("drive.json");
	match tokio::fs::read(&path).await {
		Ok(bytes) => serde_json::from_slice(&bytes)
			.map(Some)
			.map_err(|e| format!("drive config is unreadable: {e}")),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
		Err(e) => Err(e.to_string()),
	}
}

pub async fn save_config(
	context: &CoreContext,
	space: &Space,
	config: &DriveConfig,
) -> Result<(), String> {
	let dir = backup_dir(context, space)?;
	tokio::fs::create_dir_all(&dir)
		.await
		.map_err(|e| e.to_string())?;
	let tmp = dir.join("drive.json.tmp");
	let bytes = serde_json::to_vec_pretty(config).map_err(|e| e.to_string())?;
	tokio::fs::write(&tmp, bytes)
		.await
		.map_err(|e| e.to_string())?;
	tokio::fs::rename(&tmp, dir.join("drive.json"))
		.await
		.map_err(|e| e.to_string())
}

/// The store a bucket URL names, through the cloud volume that holds it.
pub async fn store_for(
	context: &CoreContext,
	target: &str,
) -> Result<Arc<dyn BackupStore>, String> {
	let url = BucketUrl::parse(std::path::Path::new(target))
		.ok_or_else(|| format!("{target} is not a bucket URL"))?;
	let volume = backend(&context.volume_manager, &url)
		.await
		.map_err(|e| e.to_string())?;
	Ok(Arc::new(BucketStore::new(
		VolumeBucket::new(volume),
		&url.key,
	)))
}

/// This device's id in a drive's device list.
pub fn this_device(context: &CoreContext) -> Result<String, String> {
	context
		.device_manager
		.device_id()
		.map(|id| id.to_string())
		.map_err(|e| e.to_string())
}

/// A space's drive, opened for an op.
pub struct OpenDrive {
	pub space: Space,
	pub config: DriveConfig,
	pub drive: Drive,
	/// The per-drive upload state file.
	pub state_path: PathBuf,
}

static CHAIN_STORES: LazyLock<Mutex<HashMap<PathBuf, Arc<FileChainStore>>>> =
	LazyLock::new(Default::default);

/// Where a space's drive keeps the device list chain it verified, so a
/// restart starts from it. One value per directory for the whole process,
/// because its lock is what keeps concurrent saves from dropping each
/// other's additions.
pub fn chain_store(context: &CoreContext, space: &Space) -> Result<Arc<dyn ChainStore>, String> {
	let dir = backup_dir(context, space)?.join("device-list");
	let store: Arc<FileChainStore> = CHAIN_STORES
		.lock()
		.unwrap_or_else(|e| e.into_inner())
		.entry(dir.clone())
		.or_insert_with(|| Arc::new(FileChainStore::new(dir)))
		.clone();
	Ok(store)
}

/// A space's drive handle, keeping its verified device list chain in
/// `chain`.
pub fn drive_for(
	store: Arc<dyn BackupStore>,
	config: &DriveConfig,
	chain: Arc<dyn ChainStore>,
) -> Result<Drive, String> {
	let device = DeviceId::new(config.device_id.clone()).map_err(|e| e.to_string())?;
	Drive::new(
		store,
		key_provider(),
		*config.space_id.as_bytes(),
		Incarnation(config.incarnation),
		device,
	)
	.map(|drive| drive.with_chain_store(chain))
	.map_err(|e| e.to_string())
}

/// Opens the drive of a space that has one configured on this device.
pub async fn open(
	library: &Library,
	context: &CoreContext,
	space_id: Uuid,
) -> Result<OpenDrive, String> {
	let space = store::find(library, context, space_id).await?;
	let config = load_config(context, &space)
		.await?
		.ok_or_else(|| format!("space {space_id} has no backup drive on this device"))?;
	let store = store_for(context, &config.target).await?;
	let drive = drive_for(store, &config, chain_store(context, &space)?)?;
	let state_path = backup_dir(context, &space)?.join(format!("{space_id}.db"));
	Ok(OpenDrive {
		space,
		config,
		drive,
		state_path,
	})
}
