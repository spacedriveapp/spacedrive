//! # Library restore
//!
//! Puts a backup's library and source stores onto this data directory,
//! either in place of an existing library or as a new one. Nothing in the
//! data directory is touched until every file has matched its manifest hash
//! and the backup's schema is one this build knows. The files are staged
//! under the data directory first and renamed into place, so each swap is
//! one rename, and whatever a replace displaces is moved to
//! `restore-trash/` rather than deleted.
//!
//! An original only ever moves by rename. If that rename fails, for whatever
//! reason, the restore stops there: it never copies or removes the original
//! instead, so replacing a library on another filesystem is refused. A failed
//! restore says whether the original is unchanged, displaced or uncertain,
//! names what it moved, and removes nothing.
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

#[cfg(test)]
#[path = "restore_displacement_tests.rs"]
mod displacement_tests;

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
		let trash = free_trash_entry(
			&context.data_dir.join("restore-trash"),
			target_id,
			&chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string(),
		)
		.await
		.map_err(ActionError::Internal)?;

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
		let was_open = open.is_some();
		drop(open);
		// The hold keeps every store closed until the renames are done, so a
		// watcher event arriving mid-swap cannot reopen and cache the file
		// that is about to be moved to the trash.
		let (hold, snapshots_removed) = context
			.volume_index()
			.quiesce_stores(&quiesced, &quiesce_targets)
			.await;
		let sidecar_hold = context.thumbs.hold_sidecars(&quiesced).await;

		let mut ledger = SwapLedger::default();
		let swapped = swap_into_place(
			&mut ledger,
			manifest,
			stage,
			existing_path.as_deref(),
			&final_path,
			&source_dirs,
			&context.data_dir,
			&trash,
		)
		.await;
		drop(sidecar_hold);
		drop(hold);
		let (sources, on_source_catalogs) = match swapped {
			Ok(done) => done,
			Err(error) => {
				let mut report = vec![error, ledger.describe().await];
				if was_open {
					// Anything but an unchanged original could open a mix of
					// old and restored files.
					report.push(match &existing_path {
						Some(path) if ledger.state() == OriginalState::Unchanged => {
							match libraries.open_library(path, context.clone()).await {
								Ok(_) => "the original library was reopened".to_string(),
								Err(e) => format!(
									"reopening the original library at {} also failed: {e}",
									path.display()
								),
							}
						}
						_ => "the library was left closed".to_string(),
					});
				}
				// Other open libraries lost their maps to the quiesce too.
				let rebuilt = context
					.volume_index()
					.rebuild_quiesced(&quiesce_targets)
					.await;
				report.push(rebuilt_note(rebuilt));
				return Err(ActionError::Internal(report.join("; ")));
			}
		};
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

		let library = match opened {
			Ok(library) => library,
			Err(e) => {
				return Err(ActionError::Internal(format!(
					"open restored library: {e}; {}; {}",
					ledger.describe().await,
					rebuilt_note(rebuilt)
				)))
			}
		};
		let replaced = !ledger.displaced.is_empty();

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

/// What a restore has done to the files it replaces, taking the library, the
/// stores, the sidecars and the replicas together. The baseline is after the
/// library is closed and its stores are quiesced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OriginalState {
	/// No original was moved, removed or changed.
	Unchanged,
	/// Every move out that was attempted completed.
	Displaced,
	/// Anything else.
	Uncertain,
}

/// Every move a swap makes, so that a failure at any step can say what became
/// of the originals.
#[derive(Debug, Default)]
struct SwapLedger {
	/// Originals renamed out of the way: where each was, and where it is.
	displaced: Vec<(PathBuf, PathBuf)>,
	/// Destinations that hold a restored copy.
	placed: Vec<PathBuf>,
	/// A move out was attempted and did not complete.
	refused: bool,
	/// The OS reported the refused move as crossing filesystems.
	cross_device: bool,
	/// A refused move after which the original could not be confirmed to be
	/// where it was. A network filesystem can report a failure for a rename
	/// that happened.
	unconfirmed: Option<(PathBuf, PathBuf)>,
	/// The destination of a placement that failed.
	unplaced: Option<PathBuf>,
	/// Journals that did not follow their database to the trash.
	stranded: Vec<StrandedJournal>,
	/// The library folder, when it was gone before anything could move it.
	vanished: Option<PathBuf>,
	/// A journal whose next check in [`Self::note_stranded`] fails, once.
	#[cfg(test)]
	fail_check: Option<PathBuf>,
}

/// A journal whose database is in the trash without it.
#[derive(Debug)]
struct StrandedJournal {
	/// Beside where the database was.
	journal: PathBuf,
	found: JournalFound,
	/// Where the database was.
	original: PathBuf,
	/// Where the database is.
	parked: PathBuf,
}

/// What is known of a journal that did not follow its database.
#[derive(Debug)]
enum JournalFound {
	/// It is still beside where the database was.
	Left,
	/// It was not moved, and whether there is one could not be checked.
	Unchecked,
	/// Its move may have taken effect: it is where it was, or here.
	Either(PathBuf),
}

/// What SQLite keeps beside a database, in the order a swap moves them.
const JOURNALS: [&str; 2] = ["-wal", "-shm"];

impl SwapLedger {
	fn state(&self) -> OriginalState {
		if self.unconfirmed.is_some() || self.vanished.is_some() {
			OriginalState::Uncertain
		} else if self.displaced.is_empty() {
			OriginalState::Unchanged
		} else if self.refused {
			OriginalState::Uncertain
		} else {
			OriginalState::Displaced
		}
	}

	/// Rename the original at `from`, if there is one, to `to`.
	async fn displace(&mut self, from: &Path, to: &Path) -> Result<(), String> {
		// Holds until the move is known to have completed or not be needed.
		self.refused = true;
		let check = |path: &Path, e: std::io::Error| format!("check {}: {e}", path.display());
		if present(from).await.map_err(|e| check(from, e))? {
			if let Some(parent) = to.parent() {
				tokio::fs::create_dir_all(parent)
					.await
					.map_err(|e| format!("create {}: {e}", parent.display()))?;
			}
			// A rename replaces a file silently, and what is in the trash is
			// someone's way back.
			if present(to).await.map_err(|e| check(to, e))? {
				return Err(format!(
					"move {} out of the way: {} already exists",
					from.display(),
					to.display()
				));
			}
			if let Err(error) = snapshot::rename_only(from, to).await {
				if !matches!(
					(present(from).await, present(to).await),
					(Ok(true), Ok(false))
				) {
					self.unconfirmed = Some((from.to_path_buf(), to.to_path_buf()));
				}
				self.cross_device = error.kind() == std::io::ErrorKind::CrossesDevices;
				let reason = if self.cross_device {
					"; they are on different filesystems"
				} else {
					""
				};
				return Err(format!(
					"move {} to {}: {error}{reason}",
					from.display(),
					to.display()
				));
			}
			self.displaced.push((from.to_path_buf(), to.to_path_buf()));
		}
		self.refused = false;
		Ok(())
	}

	/// Put a staged copy at `to`. Anything already there was not displaced, and
	/// the copy fallback would write into it, so that is refused.
	async fn place(&mut self, staged: &Path, to: &Path) -> Result<(), String> {
		if present(to)
			.await
			.map_err(|e| format!("check {}: {e}", to.display()))?
		{
			return Err(format!(
				"place the restored copy at {}: something is already there",
				to.display()
			));
		}
		if let Err(error) = snapshot::move_path(staged, to).await {
			self.unplaced = Some(to.to_path_buf());
			return Err(error);
		}
		self.placed.push(to.to_path_buf());
		Ok(())
	}

	/// Displace the file at `dest` and its journals to `parked`, then put the
	/// staged copy in its place. A journal left beside the destination would
	/// be replayed into the restored database on its next open, so one that
	/// cannot be moved stops the swap. The journals are kept because they can
	/// hold writes the displaced database does not.
	async fn swap_file(&mut self, staged: &Path, dest: &Path, parked: &Path) -> Result<(), String> {
		self.displace(dest, parked).await?;
		for (at, suffix) in JOURNALS.iter().enumerate() {
			if let Err(error) = self
				.displace(&sidecar_of(dest, suffix), &sidecar_of(parked, suffix))
				.await
			{
				self.note_stranded(dest, parked, &JOURNALS[at..]).await;
				return Err(error);
			}
		}
		self.place(staged, dest).await
	}

	/// Record the journals left behind when moving the first of `suffixes`
	/// failed; the rest were not attempted. The first may not have been either,
	/// so the trash is offered only for a journal whose rename was tried and
	/// has an unconfirmed outcome. Looked up now, while the stores are still
	/// held closed, because a later open can delete a journal.
	async fn note_stranded(&mut self, dest: &Path, parked: &Path, suffixes: &[&str]) {
		if !self.displaced.iter().any(|(from, _)| from == dest) {
			return;
		}
		for suffix in suffixes {
			let journal = sidecar_of(dest, suffix);
			let maybe_moved = self
				.unconfirmed
				.as_ref()
				.filter(|(from, _)| *from == journal)
				.map(|(_, to)| to.clone());
			let found = match (self.check_journal(&journal).await, maybe_moved) {
				(Ok(true), _) => JournalFound::Left,
				(_, Some(to)) => JournalFound::Either(to),
				// Not moved and not there: it has no such journal.
				(Ok(false), None) => continue,
				(Err(_), None) => JournalFound::Unchecked,
			};
			self.stranded.push(StrandedJournal {
				journal,
				found,
				original: dest.to_path_buf(),
				parked: parked.to_path_buf(),
			});
		}
	}

	async fn check_journal(&mut self, journal: &Path) -> std::io::Result<bool> {
		#[cfg(test)]
		{
			if self.fail_check.as_deref() == Some(journal) {
				self.fail_check = None;
				return Err(std::io::ErrorKind::PermissionDenied.into());
			}
		}
		present(journal).await
	}

	/// The state of the originals and where everything is, for an error.
	async fn describe(&self) -> String {
		let mut parts = vec![match self.state() {
			OriginalState::Unchanged => {
				"original unchanged: no existing file was moved, removed or changed"
			}
			OriginalState::Displaced => "original displaced",
			OriginalState::Uncertain => "original uncertain or only partly displaced",
		}
		.to_string()];
		if self.cross_device && self.state() == OriginalState::Unchanged {
			parts.push(
				"restore it as a new library instead, under a different library id, or onto a fresh data directory if its source stores are already on this device"
					.to_string(),
			);
		}
		for (from, to) in &self.displaced {
			parts.push(match present(to).await {
				Ok(true) => format!("{} was moved to {}", from.display(), to.display()),
				_ => format!(
					"{} was moved to {}, but nothing could be found there",
					from.display(),
					to.display()
				),
			});
		}
		if let Some((from, to)) = &self.unconfirmed {
			parts.push(format!(
				"the failed move may have taken effect: check both {} and {}",
				from.display(),
				to.display()
			));
		}
		if let Some(path) = &self.unplaced {
			parts.push(format!(
				"placing the restored copy at {} failed; what is there is uncertain and was left as it is",
				path.display()
			));
		}
		if let Some(path) = &self.vanished {
			parts.push(format!(
				"{} disappeared before the restore could move it, and where it is now is unknown",
				path.display()
			));
		}
		for path in &self.placed {
			parts.push(format!("a restored copy was placed at {}", path.display()));
		}
		for stranded in &self.stranded {
			let journal = stranded.journal.display();
			let parked = stranded.parked.display();
			parts.push(match &stranded.found {
				JournalFound::Left => format!(
					"the journal {journal} was left behind; it belongs to the database now at {parked}"
				),
				JournalFound::Unchecked => format!(
					"{journal} could not be checked; any journal there belongs to the database now at {parked}"
				),
				JournalFound::Either(other) => format!(
					"a journal of the database now at {parked} could not be located: check both {journal} and {}",
					other.display()
				),
			});
		}
		if !self.displaced.is_empty() || self.unconfirmed.is_some() {
			parts.push(
				"WARNING: stop Spacedrive now, including its background daemon, and do not reopen this library or start Spacedrive again until these files have been recovered by hand"
					.to_string(),
			);
		}
		if let Some(stranded) = self.stranded.first() {
			let journal = if self
				.stranded
				.iter()
				.any(|stranded| matches!(stranded.found, JournalFound::Left))
			{
				"the journal left there"
			} else {
				"any journal there"
			};
			parts.push(format!(
				"opening a database at the original path {} may delete {journal} and the changes in it",
				stranded.original.display()
			));
		}
		parts.join("; ")
	}
}

/// A trash directory no earlier restore has used. The time in the name is to
/// the second, so a second replace within it takes a numbered name, which
/// still sorts after the first for [`trash::prune`].
async fn free_trash_entry(root: &Path, library: Uuid, time: &str) -> Result<PathBuf, String> {
	let name = format!("{}-{time}", library.simple());
	let mut entry = root.join(&name);
	let mut number = 1u32;
	while present(&entry)
		.await
		.map_err(|e| format!("check {}: {e}", entry.display()))?
	{
		number += 1;
		entry = root.join(format!("{name}-{number:03}"));
	}
	Ok(entry)
}

/// Whether anything is at `path`, a dangling link included. An error is not
/// an answer: taking it for "no" would place a restored file over an original.
async fn present(path: &Path) -> std::io::Result<bool> {
	match tokio::fs::symlink_metadata(path).await {
		Ok(_) => Ok(true),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
		Err(e) => Err(e),
	}
}

fn rebuilt_note(rebuilt: usize) -> String {
	format!("{rebuilt} source map(s) were rebuilt; the log names any that were not")
}

/// Every move of the swap, in order: the old library out, the staged library
/// in, then each store, sidecar and replica file. Stops at the first failure
/// and undoes nothing; `ledger` holds what had been done by then. Returns the
/// number of stores restored.
#[allow(clippy::too_many_arguments)]
async fn swap_into_place(
	ledger: &mut SwapLedger,
	manifest: &BackupManifest,
	stage: &Path,
	existing_path: Option<&Path>,
	final_path: &Path,
	source_dirs: &crate::infra::source_dirs::SourceDirs,
	data_dir: &Path,
	trash: &Path,
) -> Result<(u32, Vec<UnplacedCatalog>), String> {
	if let Some(old_path) = existing_path {
		ledger.displace(old_path, &trash.join("library")).await?;
		// Going on would put the restored library where the original was last
		// seen, with no idea where the original is.
		if ledger.displaced.is_empty() {
			ledger.vanished = Some(old_path.to_path_buf());
			return Err(format!("{} is no longer there", old_path.display()));
		}
	}
	ledger.place(&stage.join("library"), final_path).await?;

	let mut sources = 0u32;
	let mut unplaced = Vec::new();
	for source in &manifest.sources {
		let staged_dir = stage.join("sources").join(source.id.simple().to_string());
		let dest_dir = source_dirs
			.create_source_dir(source.id)
			.map_err(|e| format!("{e:#}"))?;
		let trash_dir = trash.join("sources").join(source.id.simple().to_string());
		if source.store.is_some() {
			ledger
				.swap_file(
					&staged_dir.join("data.db"),
					&dest_dir.join("data.db"),
					&trash_dir.join("data.db"),
				)
				.await?;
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
			ledger
				.swap_file(
					&staged_dir.join("sidecars.db"),
					&dest_dir.join("sidecars.db"),
					&trash_dir.join("sidecars.db"),
				)
				.await?;
		}
	}

	let staged_replicas = stage.join("replicas");
	if staged_replicas.is_dir() {
		let replicas = data_dir.join("mounts-remote");
		for relative in snapshot::files_under(&staged_replicas)? {
			ledger
				.swap_file(
					&staged_replicas.join(&relative),
					&replicas.join(&relative),
					&trash.join("replicas").join(&relative),
				)
				.await?;
		}
	}
	Ok((sources, unplaced))
}

fn sidecar_of(path: &Path, suffix: &str) -> PathBuf {
	let mut name = path.as_os_str().to_os_string();
	name.push(suffix);
	PathBuf::from(name)
}

crate::register_core_action!(LibraryRestoreAction, "libraries.restore");
