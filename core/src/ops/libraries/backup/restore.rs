//! # Library restore
//!
//! Puts a backup's library and source stores onto this data directory,
//! either in place of an existing library or as a new one. Nothing in the
//! data directory is touched until every file has matched its manifest hash
//! and this build knows the schema of the library and of every store. The
//! files are staged under the data directory first and renamed into place,
//! so each swap is one rename, and whatever a replace displaces is moved to
//! `restore-trash/` rather than deleted.
//!
//! Replacing a library other devices are members of is refused without
//! `force`. The library carries those devices' rows and the sync watermarks
//! recording what each peer has been sent; restoring an older copy rewinds
//! both, so peers would hold changes the library no longer remembers
//! sending and would never be offered the changes made since the backup.

use super::input::{LibraryRestoreInput, RestoreMode};
use super::manifest::BackupManifest;
use super::output::{LibraryRestoreOutput, UnplacedCatalog};
use super::snapshot;
use super::trash;
use super::verify::OpenedBackup;
use crate::ops::indexing::sources::StorePlacement;
use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, CoreAction},
		db::entities::device,
	},
	library::{LibraryConfig, LIBRARY_DB_FILENAME},
};
use sea_orm::EntityTrait;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRestoreAction {
	input: LibraryRestoreInput,
}

impl CoreAction for LibraryRestoreAction {
	type Input = LibraryRestoreInput;
	type Output = LibraryRestoreOutput;

	fn from_input(input: Self::Input) -> Result<Self, String> {
		if input.source.as_os_str().is_empty() {
			return Err("source cannot be empty".to_string());
		}
		Ok(Self { input })
	}

	async fn execute(self, context: Arc<CoreContext>) -> Result<Self::Output, ActionError> {
		let scratch = context.data_dir.join("restore-staging");
		tokio::fs::create_dir_all(&scratch)
			.await
			.map_err(|e| ActionError::Internal(format!("create {}: {e}", scratch.display())))?;
		let opened = OpenedBackup::open(&self.input.source, &scratch)
			.await
			.map_err(|e| ActionError::Validation {
				field: "source".to_string(),
				message: e,
			})?;

		// Staging is a copy of the backup, so the backup stays intact
		// whatever happens, and every move below is a rename inside the
		// data directory.
		let stage = match opened.unpacked.clone() {
			Some(dir) => dir,
			None => {
				let dir = scratch.join(format!("stage-{}", Uuid::now_v7().simple()));
				if let Err(error) = snapshot::copy_dir(&opened.root, &dir).await {
					let _ = tokio::fs::remove_dir_all(&dir).await;
					return Err(ActionError::Internal(error));
				}
				dir
			}
		};

		let result = self
			.restore(&context, &opened.manifest, &opened.root, &stage)
			.await;
		let _ = tokio::fs::remove_dir_all(&stage).await;
		result
	}

	fn action_kind(&self) -> &'static str {
		"library.restore"
	}
}

impl LibraryRestoreAction {
	async fn restore(
		&self,
		context: &Arc<CoreContext>,
		manifest: &BackupManifest,
		root: &Path,
		stage: &Path,
	) -> Result<LibraryRestoreOutput, ActionError> {
		let refuse = |message: String| ActionError::Validation {
			field: "source".to_string(),
			message,
		};

		let failures = manifest.verify(root).await;
		if !failures.is_empty() {
			let listed: Vec<String> = failures
				.iter()
				.map(|(path, reason)| format!("{path}: {reason}"))
				.collect();
			return Err(refuse(format!(
				"backup does not match its manifest; refusing to restore: {}",
				listed.join("; ")
			)));
		}
		let unknown = manifest.unknown_migrations();
		if !unknown.is_empty() {
			return Err(refuse(format!(
				"backup was written by a newer build: it applied migrations this build does not know ({}). Upgrade before restoring",
				unknown.join(", ")
			)));
		}
		let newer = newer_stores(manifest, stage).await.map_err(refuse)?;
		if !newer.is_empty() {
			return Err(refuse(format!(
				"backup holds source stores newer than schema {}, the newest this build supports: {}. Upgrade before restoring",
				sd_store::SCHEMA_VERSION,
				newer.join(", ")
			)));
		}

		let libraries = context.libraries().await;
		let libraries_dir = libraries
			.libraries_dir()
			.ok_or_else(|| ActionError::Internal("no libraries directory".to_string()))?
			.to_path_buf();
		let this_device = context
			.device_manager
			.device_id()
			.map_err(|e| ActionError::DeviceManager(e.to_string()))?;
		let target_id = self.input.library_id.unwrap_or(manifest.library.id);

		let open = libraries.get_library(target_id).await;
		let existing_path = match &open {
			Some(library) => Some(library.path().to_path_buf()),
			None => libraries
				.scan_for_libraries()
				.await
				.map_err(|e| ActionError::Internal(e.to_string()))?
				.into_iter()
				.find(|found| found.config.id == target_id)
				.map(|found| found.path),
		};

		let source_dirs =
			crate::infra::source_dirs::SourceDirs::new(context.data_dir.join("sources"))
				.map_err(|e| ActionError::Internal(e.to_string()))?;
		let restored_sources: Vec<Uuid> = manifest
			.sources
			.iter()
			.filter(|source| source.store.is_some() || source.has_sidecars)
			.map(|source| source.id)
			.collect();

		let final_path = match self.input.mode {
			RestoreMode::Replace => {
				let Some(path) = existing_path.clone() else {
					return Err(refuse(format!(
						"no library {target_id} to replace on this device; restore as new instead"
					)));
				};
				let members = match &open {
					Some(library) => device::Entity::find()
						.all(library.db().conn())
						.await
						.map_err(|e| ActionError::Database(e.to_string()))?
						.into_iter()
						.filter(|row| row.uuid != this_device)
						.map(|row| format!("{} ({})", row.name, row.uuid))
						.collect::<Vec<_>>(),
					None => {
						snapshot::other_member_devices(&path.join(LIBRARY_DB_FILENAME), this_device)
							.await
							.map_err(ActionError::Internal)?
					}
				};
				if !members.is_empty() && !self.input.force {
					return Err(refuse(format!(
						"library {target_id} has other member devices ({}); their device rows and sync watermarks live in it and would diverge from what those peers hold. Pass force to replace it anyway",
						members.join(", ")
					)));
				}
				path
			}
			RestoreMode::New => {
				if existing_path.is_some() {
					return Err(refuse(format!(
						"library {target_id} already exists on this device; replace it, or restore under a different library id"
					)));
				}
				let in_the_way: Vec<String> = restored_sources
					.iter()
					.filter(|id| source_dirs.source_dir(**id).join("data.db").exists())
					.map(|id| id.to_string())
					.collect();
				if !in_the_way.is_empty() {
					return Err(refuse(format!(
						"source stores already exist on this device for {}; a new library cannot adopt them. Restore in replace mode or onto a fresh data directory",
						in_the_way.join(", ")
					)));
				}
				let base = crate::library::sanitize_filename(&manifest.library.name);
				let mut path = libraries_dir.join(format!("{base}.sdlibrary"));
				if path.exists() {
					path = libraries_dir.join(format!("{base}-{}.sdlibrary", target_id.simple()));
				}
				path
			}
		};

		// The hash gate proves the copy is what was written; this proves
		// what was written is a config the reopen will accept, by loading it
		// the way the reopen does.
		let config_path = stage.join("library").join("library.json");
		let mut config = LibraryConfig::load(&config_path)
			.await
			.map_err(|e| refuse(format!("backup library.json will not load: {e}")))?;
		if target_id != manifest.library.id {
			config.id = target_id;
			let json = serde_json::to_vec_pretty(&config)?;
			tokio::fs::write(&config_path, json)
				.await
				.map_err(|e| ActionError::Internal(format!("write staged config: {e}")))?;
		}

		// From here on the data directory changes. Each step is a rename,
		// and what a replace displaces goes to the trash directory named in
		// the output rather than being deleted.
		let _creating = libraries.mark_creating(final_path.clone()).await;
		let trash = context.data_dir.join("restore-trash").join(format!(
			"{}-{}",
			target_id.simple(),
			chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
		));

		let mut quiesced: Vec<Uuid> = restored_sources.clone();
		if let Some(old_path) = &existing_path {
			quiesced.extend(
				snapshot::source_ids_of(&old_path.join(LIBRARY_DB_FILENAME))
					.await
					.unwrap_or_default(),
			);
		}
		// Resolved while the library is still open: closing it takes its
		// registrations out of the index, and the partitions and snapshots
		// to clear are found through them.
		let quiesce_targets = context.volume_index().quiesce_targets(&quiesced);
		if existing_path.is_some() {
			if open.is_some() {
				libraries
					.close_library(target_id)
					.await
					.map_err(|e| ActionError::Internal(format!("close library: {e}")))?;
			}
		}
		drop(open);
		// The hold keeps every store closed until the renames are done, so a
		// watcher event arriving mid-swap cannot reopen and cache the file
		// that is about to be moved to the trash.
		let (hold, snapshots_removed) = context
			.volume_index()
			.quiesce_stores(&quiesced, &quiesce_targets)
			.await;
		let sidecar_hold = context.thumbs.hold_sidecars(&quiesced).await;

		let swapped = swap_into_place(
			context,
			manifest,
			stage,
			existing_path.as_deref(),
			&final_path,
			&source_dirs,
			&trash,
		)
		.await;
		drop(sidecar_hold);
		drop(hold);
		let (sources, on_source_catalogs, replaced) = swapped.map_err(|(error, displaced)| {
			ActionError::Internal(if displaced {
				format!(
					"{error}; the data directory is partly swapped and the displaced state is under {}",
					trash.display()
				)
			} else {
				error
			})
		})?;
		tracing::debug!(
			snapshots = ?snapshots_removed,
			"drive snapshots removed so the arena rebuilds from the restored stores"
		);

		let opened = libraries.open_library(&final_path, context.clone()).await;

		// The swap dropped the drive arenas these sources lived in and the
		// snapshots that would refill them, so a change under a source root
		// has nowhere to land until its map is rebuilt: the handler files an
		// event only where the arena holds the parent. Every source on those
		// drives gets its map back from its own store, another open
		// library's included, which also re-arms the watch over it, without
		// a walk re-hashing what the store knows. This runs whether or not
		// the reopen succeeded: the other libraries on the drive were never
		// part of the restore and must not lose their maps to its failure.
		let rebuilt = context
			.volume_index()
			.rebuild_quiesced(&quiesce_targets)
			.await;
		tracing::debug!(rebuilt, "maps rebuilt from their stores after the swap");

		let library = opened.map_err(|e| {
			ActionError::Internal(format!(
				"open restored library: {e}; the displaced state is under {}",
				trash.display()
			))
		})?;

		// Only now, with the restored library open, is the parked state
		// surplus; a failure above leaves every entry for the undo.
		let keep = crate::config::AppConfig::load_from(&context.data_dir)
			.map(|config| config.backup.restore_trash_keep)
			.unwrap_or_else(|_| crate::config::BackupConfig::default().restore_trash_keep);
		let pruned_state = trash::prune(
			&context.data_dir.join("restore-trash"),
			target_id,
			keep,
			replaced.then_some(trash.as_path()),
		)
		.await;

		let output = LibraryRestoreOutput {
			library_id: library.id(),
			library_name: library.name().await,
			path: final_path,
			files: manifest.files.len() as u32,
			bytes: manifest.total_bytes(),
			sources,
			on_source_catalogs,
			replaced_state: replaced.then_some(trash),
			pruned_state,
		};
		tracing::info!(
			library = %output.library_id,
			path = %output.path.display(),
			sources = output.sources,
			replaced = ?output.replaced_state,
			pruned = ?output.pruned_state,
			"library restored"
		);
		Ok(output)
	}
}

/// The staged stores this build cannot open, each named with its version.
///
/// Covers every store the swap would place: a source's own, the copy of a
/// catalog kept on its drive, and replicas of other devices' sources.
async fn newer_stores(manifest: &BackupManifest, stage: &Path) -> Result<Vec<String>, String> {
	let mut stores = Vec::new();
	for source in manifest.sources.iter().filter(|s| s.store.is_some()) {
		let staged = stage
			.join("sources")
			.join(source.id.simple().to_string())
			.join("data.db");
		stores.push((format!("\"{}\" ({})", source.name, source.id), staged));
	}
	let replicas = stage.join("replicas");
	if replicas.is_dir() {
		for relative in snapshot::files_under(&replicas)? {
			let name = relative.to_string_lossy();
			// Thumbnail sidecars and replica manifests are not stores.
			if name.ends_with(".db") && !name.ends_with(".sidecars.db") {
				stores.push((format!("replica {name}"), replicas.join(&relative)));
			}
		}
	}

	let mut newer = Vec::new();
	for (label, path) in stores {
		let version = snapshot::schema_version(&path).await?;
		if version > sd_store::SCHEMA_VERSION {
			newer.push(format!("{label} is at schema {version}"));
		}
	}
	Ok(newer)
}

/// Every rename of the swap, in order: the old library out, the staged
/// library in, then each store, sidecar and replica file. Returns the
/// number of stores restored and whether anything was displaced; on error,
/// whether anything had been displaced by then.
async fn swap_into_place(
	context: &Arc<CoreContext>,
	manifest: &BackupManifest,
	stage: &Path,
	existing_path: Option<&Path>,
	final_path: &Path,
	source_dirs: &crate::infra::source_dirs::SourceDirs,
	trash: &Path,
) -> Result<(u32, Vec<UnplacedCatalog>, bool), (String, bool)> {
	let mut replaced = false;
	if let Some(old_path) = existing_path {
		snapshot::move_path(old_path, &trash.join("library"))
			.await
			.map_err(|e| (e, false))?;
		replaced = true;
	}
	snapshot::move_path(&stage.join("library"), final_path)
		.await
		.map_err(|e| (e, replaced))?;

	let mut sources = 0u32;
	let mut unplaced = Vec::new();
	for source in &manifest.sources {
		let staged_dir = stage.join("sources").join(source.id.simple().to_string());
		let dest_dir = source_dirs
			.create_source_dir(source.id)
			.map_err(|e| (e.to_string(), replaced))?;
		let trash_dir = trash.join("sources").join(source.id.simple().to_string());
		if source.store.is_some() {
			replaced |= swap_db(&staged_dir, &dest_dir, &trash_dir, "data.db")
				.await
				.map_err(|e| (e, replaced))?;
			// An on-source registration reads from its drive, not from here.
			// The copy is kept where relocation can pick it up and named in
			// the output rather than counted as a restored store.
			match source.placement {
				StorePlacement::InLibrary => sources += 1,
				StorePlacement::OnSource => unplaced.push(UnplacedCatalog {
					source_id: source.id,
					name: source.name.clone(),
					root: source.root.clone(),
					path: dest_dir.join("data.db"),
				}),
			}
		}
		if source.has_sidecars {
			replaced |= swap_db(&staged_dir, &dest_dir, &trash_dir, "sidecars.db")
				.await
				.map_err(|e| (e, replaced))?;
		}
	}

	let staged_replicas = stage.join("replicas");
	if staged_replicas.is_dir() {
		let replicas = context.data_dir.join("mounts-remote");
		for relative in snapshot::files_under(&staged_replicas).map_err(|e| (e, replaced))? {
			let dest = replicas.join(&relative);
			if dest.exists() {
				snapshot::move_path(&dest, &trash.join("replicas").join(&relative))
					.await
					.map_err(|e| (e, replaced))?;
				replaced = true;
			}
			for suffix in ["-wal", "-shm"] {
				let journal = sidecar_of(&dest, suffix);
				if journal.exists() {
					let _ = tokio::fs::remove_file(journal).await;
				}
			}
			snapshot::move_path(&staged_replicas.join(&relative), &dest)
				.await
				.map_err(|e| (e, replaced))?;
		}
	}
	Ok((sources, unplaced, replaced))
}

/// Move `name` from the staged source directory into place, parking the
/// file it displaces (and dropping its journal) in the trash directory.
/// Returns whether anything was displaced.
async fn swap_db(
	staged_dir: &Path,
	dest_dir: &Path,
	trash_dir: &Path,
	name: &str,
) -> Result<bool, String> {
	let dest = dest_dir.join(name);
	let mut replaced = false;
	if dest.exists() {
		snapshot::move_path(&dest, &trash_dir.join(name)).await?;
		replaced = true;
	}
	// A journal left beside a replaced database would be replayed into the
	// restored file on next open.
	for suffix in ["-wal", "-shm"] {
		let journal = sidecar_of(&dest, suffix);
		if journal.exists() {
			tokio::fs::remove_file(&journal)
				.await
				.map_err(|e| format!("remove {}: {e}", journal.display()))?;
		}
	}
	snapshot::move_path(&staged_dir.join(name), &dest).await?;
	Ok(replaced)
}

fn sidecar_of(path: &Path, suffix: &str) -> PathBuf {
	let mut name = path.as_os_str().to_os_string();
	name.push(suffix);
	PathBuf::from(name)
}

crate::register_core_action!(LibraryRestoreAction, "libraries.restore");

#[cfg(test)]
mod tests {
	//! Which backups a restore accepts by manifest format and store schema,
	//! and that a refusal leaves the library as it was.
	use super::super::{
		action::LibraryBackupAction,
		input::LibraryBackupInput,
		manifest::{MANIFEST_FILE, MANIFEST_FORMAT},
	};
	use super::*;
	use crate::{
		infra::action::LibraryAction,
		ops::files::fixture::{Fixture, T},
	};
	use sd_store::{file::FileKind, SCHEMA_VERSION};
	use sqlx::{sqlite::SqliteConnectOptions, ConnectOptions, Connection};
	use std::collections::BTreeMap;

	const NEWER: i64 = SCHEMA_VERSION + 1;

	/// A closed library whose `src` store holds one file, and its backup.
	struct BackedUp {
		fixture: Fixture,
		id: Uuid,
		source: Uuid,
		library_path: PathBuf,
		_out: tempfile::TempDir,
		backup: PathBuf,
	}

	impl BackedUp {
		async fn new(placement: StorePlacement) -> Self {
			let fixture = Fixture::new().await;
			let index = fixture.core.context.volume_index();
			let source = index.source_id_for(&fixture.source).expect("registered");
			let mut config = index.source_config(source).expect("config");
			config.placement = placement;
			index
				.set_source_config(source, config)
				.await
				.expect("placement");
			fixture
				.index(
					&fixture.source,
					&[("a.bin", FileKind::File, 4, T, None, None, None)],
				)
				.await;

			let out = tempfile::tempdir().expect("tempdir");
			let backup = out.path().join("backup");
			LibraryBackupAction::from_input(LibraryBackupInput {
				library_id: fixture.library.id(),
				destination: backup.clone(),
				include_sidecars: true,
				include_replicas: true,
			})
			.expect("input")
			.execute(fixture.library.clone(), fixture.core.context.clone())
			.await
			.expect("backup");

			// Nothing may write to the library or its stores from here on, so
			// that any change to them is the restore's.
			let id = fixture.library.id();
			let library_path = fixture.library.path().to_path_buf();
			let sources: Vec<Uuid> = index.sources_of(id).iter().map(|s| s.id).collect();
			let targets = index.quiesce_targets(&sources);
			fixture
				.core
				.libraries
				.close_library(id)
				.await
				.expect("closed");
			drop(index.quiesce_stores(&sources, &targets).await);
			// Windows refuses to move or copy a database another handle holds,
			// and the fixture still holds the library; close its pool outright.
			let _ = fixture.library.db().conn().clone().close().await;
			Self {
				fixture,
				id,
				source,
				library_path,
				_out: out,
				backup,
			}
		}

		async fn manifest(&self) -> BackupManifest {
			BackupManifest::load(&self.backup.join(MANIFEST_FILE))
				.await
				.expect("manifest")
		}

		async fn set_format(&self, format: u32) {
			let mut manifest = self.manifest().await;
			manifest.format = format;
			manifest
				.save(&self.backup.join(MANIFEST_FILE))
				.await
				.expect("save");
		}

		/// Run SQL on one of the backup's databases and record its new hash.
		async fn alter(&self, relative: &str, statements: &[String]) {
			let path = BackupManifest::file_path(&self.backup, relative);
			run(&path, statements).await;
			let (bytes, blake3) = snapshot::hash_file(&path).await.expect("hash");
			let mut manifest = self.manifest().await;
			let entry = manifest
				.files
				.iter_mut()
				.find(|file| file.path == relative)
				.expect("listed");
			entry.bytes = bytes;
			entry.blake3 = blake3;
			manifest
				.save(&self.backup.join(MANIFEST_FILE))
				.await
				.expect("save");
		}

		fn store(&self) -> String {
			format!("sources/{}/data.db", self.source.simple())
		}

		async fn restore(&self) -> Result<LibraryRestoreOutput, ActionError> {
			LibraryRestoreAction::from_input(LibraryRestoreInput {
				source: self.backup.clone(),
				mode: RestoreMode::Replace,
				library_id: Some(self.id),
				force: false,
			})
			.expect("input")
			.execute(self.fixture.core.context.clone())
			.await
		}

		fn data_dir(&self) -> &Path {
			&self.fixture.core.context.data_dir
		}

		/// Every byte of the library, its stores and the tracked folder.
		fn state(&self) -> BTreeMap<PathBuf, Vec<u8>> {
			[
				self.library_path.clone(),
				self.data_dir().join("sources"),
				self.fixture.source.clone(),
			]
			.iter()
			.flat_map(|root| contents(root))
			.collect()
		}

		/// The restore is refused, and nothing but its answer is new.
		async fn refused(&self) -> String {
			let before = self.state();
			assert!(!before.is_empty());
			let error = self.restore().await.expect_err("refused").to_string();
			let after = self.state();
			let changed: Vec<&PathBuf> = before
				.keys()
				.chain(after.keys())
				.filter(|path| before.get(*path) != after.get(*path))
				.collect();
			assert!(changed.is_empty(), "{changed:?} changed: {error}");
			assert!(!self.data_dir().join("restore-trash").exists());
			assert!(
				contents(&self.data_dir().join("restore-staging")).is_empty(),
				"the staged copy is gone"
			);
			error
		}
	}

	fn contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
		snapshot::files_under(root)
			.expect("files")
			.into_iter()
			.map(|relative| {
				let path = root.join(relative);
				let bytes = std::fs::read(&path).expect("read");
				(path, bytes)
			})
			.collect()
	}

	async fn run(path: &Path, statements: &[String]) {
		let mut conn = SqliteConnectOptions::new()
			.filename(path)
			.connect()
			.await
			.expect("open");
		for sql in statements {
			sqlx::query(sql).execute(&mut conn).await.expect(sql);
		}
		conn.close().await.expect("close");
	}

	/// A new database holding nothing but its schema version.
	async fn create_at(path: &Path, version: i64) {
		std::fs::File::create_new(path).expect("new file");
		run(path, &at_version(version)).await;
	}

	fn at_version(version: i64) -> Vec<String> {
		vec![format!("PRAGMA user_version = {version}")]
	}

	/// What a schema 8 store lacks.
	fn at_schema_8() -> Vec<String> {
		let mut statements: Vec<String> = [
			"identity_hold",
			"identity_alias",
			"identity_forward_pending",
		]
		.iter()
		.map(|table| format!("DROP TABLE {table}"))
		.collect();
		statements.extend(at_version(8));
		statements
	}

	#[tokio::test]
	async fn a_format_1_backup_with_an_older_store_restores() {
		let backed_up = BackedUp::new(StorePlacement::InLibrary).await;
		assert_eq!(backed_up.manifest().await.format, MANIFEST_FORMAT);
		backed_up.alter(&backed_up.store(), &at_schema_8()).await;
		backed_up.set_format(1).await;

		let output = backed_up.restore().await.expect("restored");
		assert_eq!(output.library_id, backed_up.id);
		let store = backed_up
			.fixture
			.core
			.context
			.volume_index()
			.store_for(&backed_up.fixture.source)
			.await
			.expect("store");
		assert_eq!(store.db().schema_version(), SCHEMA_VERSION);
		assert!(sd_store::read::entry_by_path(store.db().pool(), "a.bin")
			.await
			.expect("lookup")
			.is_some());
	}

	#[tokio::test]
	async fn an_unknown_newer_format_is_refused() {
		let backed_up = BackedUp::new(StorePlacement::InLibrary).await;
		backed_up.set_format(MANIFEST_FORMAT + 1).await;
		let error = backed_up.refused().await;
		assert!(error.contains("manifest format 3"), "{error}");
	}

	#[tokio::test]
	async fn a_store_from_a_newer_build_is_refused_before_anything_moves() {
		for placement in [StorePlacement::InLibrary, StorePlacement::OnSource] {
			let backed_up = BackedUp::new(placement).await;
			let manifest = backed_up.manifest().await;
			let entry = manifest
				.sources
				.iter()
				.find(|source| source.id == backed_up.source)
				.expect("source");
			assert_eq!(entry.placement, placement);
			backed_up
				.alter(&backed_up.store(), &at_version(NEWER))
				.await;

			let error = backed_up.refused().await;
			for part in [
				entry.name.clone(),
				backed_up.source.to_string(),
				format!("is at schema {NEWER}"),
				format!("newer than schema {SCHEMA_VERSION}"),
			] {
				assert!(error.contains(&part), "{part:?} is not in {error}");
			}
		}
	}

	#[tokio::test]
	async fn the_preflight_reads_every_store_and_changes_none() {
		let backed_up = BackedUp::new(StorePlacement::InLibrary).await;
		backed_up.alter(&backed_up.store(), &at_schema_8()).await;
		let replicas = backed_up.backup.join("replicas").join("peer");
		std::fs::create_dir_all(&replicas).expect("dir");
		create_at(&replicas.join("current.db"), SCHEMA_VERSION).await;
		create_at(&replicas.join("thumbs.sidecars.db"), NEWER).await;

		let manifest = backed_up.manifest().await;
		let before = contents(&backed_up.backup);
		let newer = newer_stores(&manifest, &backed_up.backup).await;
		assert_eq!(newer.expect("read"), Vec::<String>::new());
		assert!(contents(&backed_up.backup) == before, "a store changed");

		create_at(&replicas.join("newer.db"), NEWER).await;
		let newer = newer_stores(&manifest, &backed_up.backup)
			.await
			.expect("read");
		assert_eq!(newer.len(), 1, "{newer:?}");
		assert!(newer[0].contains("newer.db"), "{newer:?}");
	}
}
