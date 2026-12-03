//! `backup.restore` and `backup.read.*`: read a space's backup drive.
//!
//! [`DaemonReaders`] opens the drive a space has configured on this device,
//! with keys from the backup key provider and the verified root checkpoint
//! kept beside the drive config. It is also what restores into an existing
//! space (`spaces.restore` with a backup) and version restores use to reach
//! a backup.
//!
//! Every root a reader accepts must be signed by a device its cited device
//! list holds, so a reader needs a device list verifier. None ships with the
//! daemon yet; until one is installed with [`set_device_list_verifier`],
//! reads and restores refuse with a clear message.

use std::{
	collections::HashMap,
	path::PathBuf,
	sync::{Arc, LazyLock, Mutex, RwLock},
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use sd_backup::{
	devices::ChainStore,
	format::b64,
	lease::{Lease, LeaseKind, LeaseTiming},
	restore::{
		open_reader, restore_to_directory, DirectoryRestore, DriveContext, DriveReader, EntryKind,
		FileCheckpoint, KeyringSource, MembershipSource, ProviderKeys, ReaderDeps, RestoreOptions,
		RootSelector, StoreHandle,
	},
	store::{memory::SystemClock, BackupStore},
};

use super::drives;
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		api::SessionContext,
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::Library,
	ops::spaces::{
		restore::backup::{readers, BackupReaders, OpenedBackup},
		store, BackupRestoreRef, RestoreFailure,
	},
};

/// Builds the device list verifier for one drive's store.
pub type DeviceListVerifier = dyn Fn(StoreHandle, Arc<dyn KeyringSource>, Arc<dyn ChainStore>) -> Arc<dyn MembershipSource>
	+ Send
	+ Sync;

static VERIFIER: RwLock<Option<Arc<DeviceListVerifier>>> = RwLock::new(None);

/// Installs the device list verifier every backup reader uses.
pub fn set_device_list_verifier(verifier: Arc<DeviceListVerifier>) {
	*VERIFIER.write().unwrap_or_else(|e| e.into_inner()) = Some(verifier);
}

fn device_list_verifier() -> Option<Arc<DeviceListVerifier>> {
	VERIFIER.read().unwrap_or_else(|e| e.into_inner()).clone()
}

static CHECKPOINTS: LazyLock<Mutex<HashMap<PathBuf, Arc<FileCheckpoint>>>> =
	LazyLock::new(Default::default);

/// One checkpoint per directory for the whole process, so readers opened at
/// the same time take turns raising it and none lowers another's write.
fn checkpoint_at(dir: PathBuf) -> Arc<FileCheckpoint> {
	CHECKPOINTS
		.lock()
		.unwrap_or_else(|e| e.into_inner())
		.entry(dir.clone())
		.or_insert_with(|| Arc::new(FileCheckpoint::new(dir)))
		.clone()
}

/// The daemon's backup readers: the one drive a space has configured on
/// this device.
pub struct DaemonReaders;

#[async_trait]
impl BackupReaders for DaemonReaders {
	async fn open(
		&self,
		context: &Arc<CoreContext>,
		library: &Arc<Library>,
		space: Uuid,
		drive: Option<Uuid>,
		at: RootSelector,
	) -> Result<Option<OpenedBackup>, String> {
		if !drives::enabled(context).await {
			return Ok(None);
		}
		let space = store::find(library, context, space).await?;
		let Some(config) = drives::load_config(context, &space).await? else {
			return Ok(None);
		};
		if drive.is_some_and(|drive| drive != config.space_id) {
			return Ok(None);
		}
		let verifier = device_list_verifier().ok_or(
			"no device list verifier is installed, so this device cannot verify backup roots",
		)?;
		let store = drives::store_for(context, &config.target).await?;
		let lease = read_lease(store.clone()).await?;
		let chain = drives::chain_store(context, &space)?;
		let opened = drives::drive_for(store.clone(), &config, chain.clone())?;
		let keys: Arc<dyn KeyringSource> = Arc::new(ProviderKeys(drives::key_provider()));
		let deps = ReaderDeps {
			store: store.clone(),
			keys: keys.clone(),
			membership: verifier(store, keys, chain),
			checkpoint: checkpoint_at(drives::backup_dir(context, &space)?.join("verified")),
			hash_index: None,
		};
		let cx = DriveContext {
			drive: opened.drive,
			incarnation: opened.incarnation,
		};
		let reader = open_reader(&deps, &cx, at)
			.await
			.map_err(|e| e.to_string())?;
		Ok(Some(OpenedBackup {
			deps,
			reader,
			lease,
		}))
	}
}

/// A read lease, taken and fenced before the reader pins its root, so a
/// collector already deleting finishes first and later ones defer to it.
/// Writing the lease is best effort: a reader that cannot write one still
/// reads, and at worst finds a root past retention collected under it,
/// which it reports as missing. A collector that keeps running past the
/// wait fails the open.
async fn read_lease(store: Arc<dyn BackupStore>) -> Result<Option<Arc<Lease>>, String> {
	let timing = LeaseTiming::default().with_wait(
		std::time::Duration::from_secs(60),
		LeaseTiming::default().poll,
	);
	match Lease::take(store, LeaseKind::Read, timing, Arc::new(SystemClock)).await {
		Ok(Some(mut lease)) => {
			lease.fence().await.map_err(|e| e.to_string())?;
			lease.keep_renewed();
			Ok(Some(Arc::new(lease)))
		}
		Ok(None) => Ok(None),
		Err(e) => {
			tracing::warn!(error = %e, "could not take a read lease on the backup drive");
			Ok(None)
		}
	}
}

async fn open_backup(
	context: &Arc<CoreContext>,
	library: &Arc<Library>,
	space_id: Uuid,
	from: &BackupRestoreRef,
) -> Result<OpenedBackup, String> {
	drives::refuse_unless_enabled(context).await?;
	let selector = from.selector()?;
	readers()
		.open(context, library, space_id, from.drive, selector)
		.await?
		.ok_or_else(|| format!("space {space_id} has no backup drive on this device"))
}

async fn session_library(
	context: &CoreContext,
	session: &SessionContext,
) -> QueryResult<Arc<Library>> {
	let library_id = session
		.current_library_id
		.ok_or_else(|| QueryError::Internal("No library selected".to_string()))?;
	context
		.libraries()
		.await
		.get_library(library_id)
		.await
		.ok_or(QueryError::LibraryNotFound(library_id))
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRestoreInput {
	pub space_id: Uuid,
	/// Which root, and optionally which version of the file `path` names.
	/// The head by default.
	#[serde(default)]
	pub from: BackupRestoreRef,
	/// A file or folder in the drive, `/`-separated. The whole space by
	/// default.
	#[serde(default)]
	pub path: Option<String>,
	/// An absolute directory to restore into. It must be empty or missing.
	pub target: PathBuf,
	/// Also restore the worktree snapshots when restoring the whole space.
	#[serde(default)]
	pub include_worktrees: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupRestoreOutput {
	/// The root version the files came from.
	pub root_version: u32,
	pub files: u64,
	pub bytes: u64,
	pub directories: u64,
	pub symlinks: u64,
	pub failed: Vec<RestoreFailure>,
}

/// Restores a space, a folder or one file from its backup drive into a new
/// directory. Use `spaces.restore` with `backup` to restore into the space
/// itself through the write path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRestoreAction {
	input: BackupRestoreInput,
}

impl LibraryAction for BackupRestoreAction {
	type Input = BackupRestoreInput;
	type Output = BackupRestoreOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if !input.target.is_absolute() {
			return Err("the restore target must be an absolute path".into());
		}
		input.from.selector()?;
		input.from.file_version()?;
		Ok(Self { input })
	}

	async fn execute(
		self,
		library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let opened = open_backup(&context, &library, self.input.space_id, &self.input.from)
			.await
			.map_err(ActionError::InvalidInput)?;
		let request = DirectoryRestore {
			path: self.input.path.clone(),
			file_version: self
				.input
				.from
				.file_version()
				.map_err(ActionError::InvalidInput)?,
			target: self.input.target.clone(),
		};
		let options = RestoreOptions {
			include_worktrees: self.input.include_worktrees,
			..Default::default()
		};
		let report = restore_to_directory(&opened.deps, &opened.reader, &request, &options)
			.await
			.map_err(|e| ActionError::InvalidInput(e.to_string()))?;
		Ok(BackupRestoreOutput {
			root_version: report.root_version,
			files: report.files,
			bytes: report.bytes,
			directories: report.directories,
			symlinks: report.symlinks,
			failed: report
				.failed
				.into_iter()
				.map(|(path, error)| RestoreFailure { path, error })
				.collect(),
		})
	}

	fn action_kind(&self) -> &'static str {
		"backup.restore"
	}
}

crate::register_library_action!(BackupRestoreAction, "backup.restore");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupReadListInput {
	pub space_id: Uuid,
	/// A folder in the drive, `/`-separated. The top by default.
	#[serde(default)]
	pub path: Option<String>,
	/// Which root to list. The head by default; `file_version` is ignored.
	#[serde(default)]
	pub from: BackupRestoreRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackupEntryKind {
	File {
		size: u64,
		modified_at: String,
		mode: u32,
		/// Pass as `file_version` to restore this version.
		file_version: String,
		/// Some of its content is not uploaded yet.
		pending: bool,
	},
	Directory,
	Symlink {
		target: String,
	},
	/// Deleted, with the last version still in the history.
	Deleted {
		deleted_at: String,
		last_file_version: String,
	},
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupEntry {
	pub name: String,
	#[serde(flatten)]
	pub kind: BackupEntryKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupReadListOutput {
	pub root_version: u32,
	pub entries: Vec<BackupEntry>,
}

/// Lists one folder of a space's backup drive at a verified root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupReadListQuery {
	input: BackupReadListInput,
}

impl LibraryQuery for BackupReadListQuery {
	type Input = BackupReadListInput;
	type Output = BackupReadListOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		let library = session_library(&context, &session).await?;
		let opened = open_backup(&context, &library, self.input.space_id, &self.input.from)
			.await
			.map_err(QueryError::InvalidInput)?;
		let path = self.input.path.as_deref().unwrap_or("");
		let entries = opened
			.reader
			.list(path)
			.await
			.map_err(|e| QueryError::InvalidInput(e.to_string()))?
			.into_iter()
			.map(|entry| BackupEntry {
				name: entry.name,
				kind: match entry.kind {
					EntryKind::File {
						size,
						modified_at,
						mode,
						file_version_id,
						pending,
					} => BackupEntryKind::File {
						size,
						modified_at: modified_at.as_str().to_string(),
						mode,
						file_version: b64::encode(&file_version_id.0),
						pending,
					},
					EntryKind::Directory => BackupEntryKind::Directory,
					EntryKind::Symlink { target } => BackupEntryKind::Symlink { target },
					EntryKind::Tombstone {
						deleted_at,
						last_file_version_id,
					} => BackupEntryKind::Deleted {
						deleted_at: deleted_at.as_str().to_string(),
						last_file_version: b64::encode(&last_file_version_id.0),
					},
				},
			})
			.collect();
		Ok(BackupReadListOutput {
			root_version: opened.reader.root().version.0,
			entries,
		})
	}
}

crate::register_library_query!(BackupReadListQuery, "backup.read.list");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupReadStatInput {
	pub space_id: Uuid,
	/// A file in the drive, `/`-separated.
	pub path: String,
	/// Which root to read. The head by default; `file_version` is ignored.
	#[serde(default)]
	pub from: BackupRestoreRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct BackupReadStatOutput {
	pub root_version: u32,
	pub path: String,
	pub size: u64,
	pub modified_at: String,
	pub mode: u32,
	pub file_version: String,
	/// The BLAKE3 hash the file's author signed, in hex.
	pub content_hash: String,
}

/// Reads one file's manifest from a space's backup drive at a verified root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupReadStatQuery {
	input: BackupReadStatInput,
}

impl LibraryQuery for BackupReadStatQuery {
	type Input = BackupReadStatInput;
	type Output = BackupReadStatOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: SessionContext,
	) -> QueryResult<Self::Output> {
		let library = session_library(&context, &session).await?;
		let opened = open_backup(&context, &library, self.input.space_id, &self.input.from)
			.await
			.map_err(QueryError::InvalidInput)?;
		let view = opened
			.reader
			.stat(&self.input.path)
			.await
			.map_err(|e| QueryError::InvalidInput(e.to_string()))?;
		Ok(BackupReadStatOutput {
			root_version: opened.reader.root().version.0,
			path: view.path,
			size: view.size,
			modified_at: view.modified_at.as_str().to_string(),
			mode: view.mode,
			file_version: b64::encode(&view.file_version_id.0),
			content_hash: blake3::Hash::from_bytes(view.content_hash.0)
				.to_hex()
				.to_string(),
		})
	}
}

crate::register_library_query!(BackupReadStatQuery, "backup.read.stat");
