//! A replace never damages what it displaces: every original moves by one
//! rename or stays where it is, and a failure says which.
//!
//! The first half drives the swap over plain files, where each step can be
//! made to fail. The second runs whole restores against a core.

use super::super::{
	action::LibraryBackupAction,
	input::LibraryBackupInput,
	manifest::{LibraryEntry, SourceEntry, StoreEntry, MANIFEST_FORMAT},
	snapshot::faults::{self, inject, Step},
};
use super::*;
use crate::{
	infra::{action::LibraryAction, db::entities::volume, source_dirs::SourceDirs},
	ops::indexing::VolumeAnchor,
	Core,
};
use sd_store::file::{FileKind, FileWrite, Ledger, Observation};
use sea_orm::{ActiveModelTrait, Set};
use std::{collections::BTreeMap, io::ErrorKind};

/// Every file under `root` with its bytes; empty when `root` is absent.
fn contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
	if !root.exists() {
		return BTreeMap::new();
	}
	snapshot::files_under(root)
		.expect("files")
		.into_iter()
		.map(|relative| {
			let bytes = std::fs::read(root.join(&relative)).expect("read");
			(relative, bytes)
		})
		.collect()
}

fn write(path: &Path, bytes: &str) {
	std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
	std::fs::write(path, bytes).expect("write");
}

// ---- The swap over plain files ----

/// A data directory and a staged backup of one library with one source, its
/// sidecars and one replica. Nothing here is a real database: the swap only
/// moves files.
struct Files {
	_temp: tempfile::TempDir,
	data: PathBuf,
	stage: PathBuf,
	trash: PathBuf,
	source: Uuid,
	manifest: BackupManifest,
}

impl Files {
	fn new() -> Self {
		let temp = tempfile::tempdir().expect("tempdir");
		let source = Uuid::now_v7();
		let files = Self {
			data: temp.path().join("data"),
			stage: temp.path().join("data").join("stage"),
			trash: temp.path().join("data").join("restore-trash").join("entry"),
			source,
			manifest: BackupManifest {
				format: MANIFEST_FORMAT,
				created_at: chrono::Utc::now(),
				device_id: Uuid::now_v7(),
				build_sha: String::new(),
				core_version: String::new(),
				library: LibraryEntry {
					id: Uuid::now_v7(),
					name: "Fixture".to_string(),
					applied_migrations: Vec::new(),
					has_sync_db: false,
				},
				include_sidecars: true,
				include_replicas: true,
				sources: vec![SourceEntry {
					id: source,
					name: "source".to_string(),
					data_type: "filesystem".to_string(),
					root: None,
					store: Some(StoreEntry {
						store_id: Uuid::now_v7(),
						revision: 1,
						schema_hash: String::new(),
					}),
					has_sidecars: true,
					placement: StorePlacement::InLibrary,
					from_offline_copy: false,
				}],
				files: Vec::new(),
			},
			_temp: temp,
		};
		let staged = files
			.stage
			.join("sources")
			.join(source.simple().to_string());
		write(
			&files.stage.join("library").join("library.json"),
			"staged library",
		);
		write(&staged.join("data.db"), "staged store");
		write(&staged.join("sidecars.db"), "staged sidecars");
		write(
			&files.stage.join("replicas").join("peer").join("r.db"),
			"staged replica",
		);
		files
	}

	fn library(&self) -> PathBuf {
		self.data.join("libraries").join("Fixture.sdlibrary")
	}

	fn source_file(&self, name: &str) -> PathBuf {
		self.data
			.join("sources")
			.join(self.source.simple().to_string())
			.join(name)
	}

	fn replica(&self) -> PathBuf {
		self.data.join("mounts-remote").join("peer").join("r.db")
	}

	fn staged_store(&self) -> PathBuf {
		self.stage
			.join("sources")
			.join(self.source.simple().to_string())
			.join("data.db")
	}

	/// Where the swap parks the original at `path`.
	fn parked(&self, path: &Path) -> PathBuf {
		if path == self.library() {
			return self.trash.join("library");
		}
		if let Ok(relative) = path.strip_prefix(self.data.join("mounts-remote")) {
			return self.trash.join("replicas").join(relative);
		}
		self.trash.join(
			path.strip_prefix(&self.data)
				.expect("in the data directory"),
		)
	}

	/// Every original a full swap displaces, in the order it does so.
	fn originals(&self) -> Vec<PathBuf> {
		let mut all = vec![self.library()];
		for db in [
			self.source_file("data.db"),
			self.source_file("sidecars.db"),
			self.replica(),
		] {
			all.push(db.clone());
			all.push(sidecar_of(&db, "-wal"));
			all.push(sidecar_of(&db, "-shm"));
		}
		all
	}

	fn write_original(&self, path: &Path) {
		if path == self.library() {
			write(&path.join("library.json"), "original library");
			write(
				&path.join("nested").join("deep.bin"),
				"original nested file",
			);
		} else {
			write(path, &original_bytes(path));
		}
	}

	fn write_originals(&self) {
		for path in self.originals() {
			self.write_original(&path);
		}
	}

	/// The original once at `path` is, byte for byte, at `at`.
	fn assert_original(&self, path: &Path, at: &Path) {
		if path == self.library() {
			let expected: BTreeMap<PathBuf, Vec<u8>> = [
				(PathBuf::from("library.json"), b"original library".to_vec()),
				(
					Path::new("nested").join("deep.bin"),
					b"original nested file".to_vec(),
				),
			]
			.into();
			assert_eq!(contents(at), expected, "{}", at.display());
		} else {
			let bytes = std::fs::read(at).expect("the original is there");
			assert_eq!(bytes, original_bytes(path).into_bytes(), "{}", at.display());
		}
	}

	async fn swap(&self, replace: bool) -> (SwapLedger, Result<(), String>) {
		let mut ledger = SwapLedger::default();
		let library = self.library();
		let dirs = SourceDirs::new(self.data.join("sources")).expect("dirs");
		let result = swap_into_place(
			&mut ledger,
			&self.manifest,
			&self.stage,
			replace.then_some(library.as_path()),
			&library,
			&dirs,
			&self.data,
			&self.trash,
		)
		.await
		.map(|_| ());
		(ledger, result)
	}

	/// Exactly `moved` are displaced, listed at their real paths and intact.
	async fn assert_displaced(&self, ledger: &SwapLedger, moved: &[PathBuf]) {
		let expected: Vec<(PathBuf, PathBuf)> = moved
			.iter()
			.map(|path| (path.clone(), self.parked(path)))
			.collect();
		assert_eq!(ledger.displaced, expected);
		let report = ledger.describe().await;
		for (from, to) in &expected {
			self.assert_original(from, to);
			assert!(
				report.contains(&format!("{} was moved to {}", from.display(), to.display())),
				"{report}"
			);
		}
	}
}

fn original_bytes(path: &Path) -> String {
	let name = path.file_name().expect("name").to_string_lossy();
	format!("original {name}")
}

/// `target` cannot be moved, once as the first thing displaced and once after
/// everything before it was.
async fn refuses_to_displace(target: impl Fn(&Files) -> PathBuf) {
	let files = Files::new();
	let path = target(&files);
	files.write_original(&path);
	inject(Step::Displace, &path, ErrorKind::PermissionDenied);
	let (ledger, result) = files.swap(false).await;
	let error = result.expect_err("refused");
	assert!(error.contains(&path.display().to_string()), "{error}");
	assert!(!error.contains("different filesystems"), "{error}");
	assert_eq!(ledger.state(), OriginalState::Unchanged);
	assert!(ledger.describe().await.starts_with("original unchanged"));
	files.assert_original(&path, &path);
	assert!(contents(&files.trash).is_empty());

	let files = Files::new();
	files.write_originals();
	let path = target(&files);
	inject(Step::Displace, &path, ErrorKind::PermissionDenied);
	let (ledger, result) = files.swap(true).await;
	result.expect_err("refused");
	assert_eq!(ledger.state(), OriginalState::Uncertain);
	assert!(ledger.describe().await.starts_with("original uncertain"));
	let originals = files.originals();
	let at = originals.iter().position(|p| *p == path).expect("listed");
	assert!(at > 0);
	files.assert_displaced(&ledger, &originals[..at]).await;
	for untouched in &originals[at..] {
		files.assert_original(untouched, untouched);
	}
}

/// Windows refuses to rename a folder while a file in it is open.
#[cfg(windows)]
mod refused_by_windows {
	use super::*;

	const ACCESS_DENIED: i32 = 5;
	const SHARING_VIOLATION: i32 = 32;

	#[tokio::test]
	async fn a_refusal_that_clears_is_tried_again() {
		for code in [ACCESS_DENIED, SHARING_VIOLATION] {
			let files = Files::new();
			let library = files.library();
			files.write_original(&library);
			faults::refuse(&library, code, 2, || {});
			let (ledger, result) = files.swap(true).await;
			result.expect("replaced");

			assert_eq!(faults::tries(&library), 3);
			files.assert_displaced(&ledger, &[library]).await;
		}
	}

	#[tokio::test]
	async fn a_refusal_that_stays_leaves_the_original_intact() {
		let files = Files::new();
		let library = files.library();
		files.write_original(&library);
		faults::refuse(&library, SHARING_VIOLATION, u32::MAX, || {});
		let (ledger, result) = files.swap(true).await;
		let error = result.expect_err("refused");

		assert!(error.contains("os error 32"), "{error}");
		assert_eq!(faults::tries(&library), 6);
		assert_eq!(ledger.state(), OriginalState::Unchanged);
		files.assert_original(&library, &library);
		assert!(contents(&files.trash).is_empty());
	}

	#[tokio::test]
	async fn another_error_is_not_tried_again() {
		const DISK_FULL: i32 = 112;
		let files = Files::new();
		let library = files.library();
		files.write_original(&library);
		faults::refuse(&library, DISK_FULL, u32::MAX, || {});
		let (ledger, result) = files.swap(true).await;
		result.expect_err("refused");

		assert_eq!(faults::tries(&library), 1);
		assert_eq!(ledger.state(), OriginalState::Unchanged);
		files.assert_original(&library, &library);
	}

	#[tokio::test]
	async fn nothing_is_tried_again_once_the_original_is_gone() {
		let files = Files::new();
		let library = files.library();
		files.write_original(&library);
		let elsewhere = files.data.join("elsewhere");
		let (from, to) = (library.clone(), elsewhere.clone());
		faults::refuse(&library, ACCESS_DENIED, u32::MAX, move || {
			std::fs::rename(&from, &to).expect("moved");
		});
		let (ledger, result) = files.swap(true).await;
		let error = result.expect_err("refused");

		assert!(error.contains("os error 5"), "{error}");
		assert_eq!(faults::tries(&library), 1);
		assert_eq!(ledger.state(), OriginalState::Uncertain);
		files.assert_original(&library, &elsewhere);
	}

	#[tokio::test]
	async fn nothing_is_tried_again_once_the_destination_exists() {
		let files = Files::new();
		let library = files.library();
		files.write_original(&library);
		let parked = files.parked(&library);
		let taken = parked.join("someone-elses.bin");
		let put = taken.clone();
		faults::refuse(&library, ACCESS_DENIED, u32::MAX, move || {
			write(&put, "not ours");
		});
		let (ledger, result) = files.swap(true).await;
		let error = result.expect_err("refused");

		assert!(error.contains("os error 5"), "{error}");
		assert_eq!(faults::tries(&library), 1);
		assert_eq!(ledger.state(), OriginalState::Uncertain);
		files.assert_original(&library, &library);
		assert_eq!(std::fs::read(&taken).expect("kept"), b"not ours");
	}
}

#[tokio::test]
async fn a_store_that_cannot_be_moved_is_left_intact() {
	refuses_to_displace(|files| files.source_file("data.db")).await;
}

#[tokio::test]
async fn a_sidecar_database_that_cannot_be_moved_is_left_intact() {
	refuses_to_displace(|files| files.source_file("sidecars.db")).await;
}

#[tokio::test]
async fn a_replica_that_cannot_be_moved_is_left_intact() {
	refuses_to_displace(|files| files.replica()).await;
}

#[tokio::test]
async fn a_failed_placement_leaves_the_displaced_original_in_the_trash() {
	for target in [
		|files: &Files| files.library(),
		|files: &Files| files.source_file("data.db"),
		|files: &Files| files.source_file("sidecars.db"),
		|files: &Files| files.replica(),
	] {
		let files = Files::new();
		files.write_originals();
		let path = target(&files);
		inject(Step::Place, &path, ErrorKind::StorageFull);
		let (ledger, result) = files.swap(true).await;
		result.expect_err("not placed");

		assert_eq!(ledger.state(), OriginalState::Displaced);
		let report = ledger.describe().await;
		assert!(report.starts_with("original displaced"), "{report}");
		assert!(
			report.contains(&format!(
				"placing the restored copy at {} failed",
				path.display()
			)),
			"{report}"
		);
		// The library has no journals of its own; a database has two.
		let originals = files.originals();
		let at = originals.iter().position(|p| *p == path).expect("listed");
		let moved = if at == 0 { 1 } else { at + 3 };
		files.assert_displaced(&ledger, &originals[..moved]).await;
	}
}

#[tokio::test]
async fn a_journal_that_cannot_be_moved_stops_the_placement() {
	for target in [
		|files: &Files| files.source_file("data.db"),
		|files: &Files| files.source_file("sidecars.db"),
		|files: &Files| files.replica(),
	] {
		for suffix in ["-wal", "-shm"] {
			let files = Files::new();
			files.write_originals();
			let db = target(&files);
			let journal = sidecar_of(&db, suffix);
			inject(Step::Displace, &journal, ErrorKind::PermissionDenied);
			let (ledger, result) = files.swap(true).await;
			result.expect_err("refused");

			assert!(!db.exists(), "the restored database was placed");
			files.assert_original(&journal, &journal);
			assert_eq!(ledger.state(), OriginalState::Uncertain);
			let originals = files.originals();
			let at = originals.iter().position(|p| *p == journal);
			files
				.assert_displaced(&ledger, &originals[..at.expect("listed")])
				.await;
		}
	}
}

#[tokio::test]
async fn displaced_databases_keep_their_journals() {
	let files = Files::new();
	files.write_originals();
	let (ledger, result) = files.swap(true).await;
	result.expect("swapped");

	assert_eq!(ledger.state(), OriginalState::Displaced);
	files.assert_displaced(&ledger, &files.originals()).await;
	for (path, staged) in [
		(files.library().join("library.json"), "staged library"),
		(files.source_file("data.db"), "staged store"),
		(files.source_file("sidecars.db"), "staged sidecars"),
		(files.replica(), "staged replica"),
	] {
		assert_eq!(std::fs::read(&path).expect("placed"), staged.as_bytes());
		assert!(!sidecar_of(&path, "-wal").exists());
		assert!(!sidecar_of(&path, "-shm").exists());
	}
}

#[tokio::test]
async fn what_is_already_in_the_trash_is_never_overwritten() {
	let files = Files::new();
	let path = files.source_file("data.db");
	files.write_original(&path);
	let parked = files.parked(&path);
	write(&parked, "an earlier recovery copy");
	let (ledger, result) = files.swap(false).await;
	result.expect_err("refused");

	assert_eq!(ledger.state(), OriginalState::Unchanged);
	files.assert_original(&path, &path);
	assert_eq!(
		std::fs::read(&parked).expect("kept"),
		b"an earlier recovery copy"
	);
}

#[tokio::test]
async fn a_restored_copy_is_never_placed_over_an_original() {
	let files = Files::new();
	files.write_original(&files.library());
	// Not a replace, so nothing displaces the folder first.
	let (ledger, result) = files.swap(false).await;
	result.expect_err("refused");

	assert_eq!(ledger.state(), OriginalState::Unchanged);
	files.assert_original(&files.library(), &files.library());
}

#[tokio::test]
async fn a_library_that_vanished_stops_the_swap() {
	let files = Files::new();
	let (ledger, result) = files.swap(true).await;
	let error = result.expect_err("refused");

	assert!(error.contains("no longer there"), "{error}");
	assert!(ledger.placed.is_empty());
	assert!(!files.library().exists());
}

#[tokio::test]
async fn a_library_that_vanished_is_uncertain_not_unchanged() {
	let files = Files::new();
	let (ledger, result) = files.swap(true).await;
	result.expect_err("refused");

	assert_eq!(ledger.state(), OriginalState::Uncertain);
	let report = ledger.describe().await;
	assert!(report.starts_with("original uncertain"), "{report}");
	assert!(
		report.contains(&format!(
			"{} disappeared before the restore could move it",
			files.library().display()
		)),
		"{report}"
	);
	assert!(!report.contains("original unchanged"), "{report}");
}

/// What every failure after a displacement tells the user to do.
fn assert_warns(report: &str) {
	for part in [
		"stop Spacedrive now, including its background daemon",
		"do not reopen this library or start Spacedrive again",
		"recovered by hand",
	] {
		assert!(report.contains(part), "{part:?} is not in: {report}");
	}
}

#[tokio::test]
async fn a_failure_warns_only_once_something_was_displaced() {
	let files = Files::new();
	files.write_originals();
	inject(
		Step::Displace,
		&files.library(),
		ErrorKind::PermissionDenied,
	);
	let (ledger, result) = files.swap(true).await;
	result.expect_err("refused");
	let report = ledger.describe().await;
	assert!(!report.contains("WARNING"), "{report}");

	let files = Files::new();
	files.write_originals();
	inject(Step::Place, &files.library(), ErrorKind::StorageFull);
	let (ledger, result) = files.swap(true).await;
	result.expect_err("not placed");
	let report = ledger.describe().await;
	assert_warns(&report);
	assert!(!report.contains("may delete the journal"), "{report}");
}

#[tokio::test]
async fn a_stranded_journal_is_named_with_its_parked_database() {
	for target in [
		|files: &Files| files.source_file("data.db"),
		|files: &Files| files.source_file("sidecars.db"),
		|files: &Files| files.replica(),
	] {
		// A `-wal` that cannot be moved leaves the `-shm` behind it too.
		for (refused, left) in [("-wal", &["-wal", "-shm"][..]), ("-shm", &["-shm"][..])] {
			let files = Files::new();
			files.write_originals();
			let db = target(&files);
			inject(
				Step::Displace,
				&sidecar_of(&db, refused),
				ErrorKind::PermissionDenied,
			);
			let (ledger, result) = files.swap(true).await;
			result.expect_err("refused");

			let report = ledger.describe().await;
			assert_warns(&report);
			assert!(
				report.contains(&format!(
					"opening a database at the original path {} may delete the journal",
					db.display()
				)),
				"{report}"
			);
			assert_eq!(ledger.stranded.len(), left.len());
			for suffix in left {
				let journal = sidecar_of(&db, suffix);
				assert!(
					report.contains(&format!(
						"the journal {} was left behind; it belongs to the database now at {}",
						journal.display(),
						files.parked(&db).display()
					)),
					"{report}"
				);
				files.assert_original(&journal, &journal);
			}
			files.assert_original(&db, &files.parked(&db));
		}
	}
}

#[tokio::test]
async fn a_journal_that_cannot_be_located_is_named_at_both_paths() {
	let files = Files::new();
	let db = files.source_file("data.db");
	let parked = files.parked(&db);
	files.write_original(&db);
	let mut ledger = SwapLedger::default();
	ledger.displace(&db, &parked).await.expect("displaced");
	// The move of the `-wal` was tried and failed, and it is not where it was.
	ledger.unconfirmed = Some((sidecar_of(&db, "-wal"), sidecar_of(&parked, "-wal")));
	ledger.note_stranded(&db, &parked, &JOURNALS).await;

	let report = ledger.describe().await;
	assert!(
		report.contains(&format!(
			"a journal of the database now at {} could not be located: check both {} and {}",
			parked.display(),
			sidecar_of(&db, "-wal").display(),
			sidecar_of(&parked, "-wal").display()
		)),
		"{report}"
	);
	assert_eq!(ledger.stranded.len(), 1, "there never was a `-shm`");
	assert_warns(&report);
}

#[tokio::test]
async fn a_journal_after_the_failed_one_is_not_said_to_be_in_the_trash() {
	let files = Files::new();
	let db = files.source_file("data.db");
	let parked = files.parked(&db);
	let (wal, shm) = (sidecar_of(&db, "-wal"), sidecar_of(&db, "-shm"));
	for path in [&db, &wal, &shm] {
		files.write_original(path);
	}
	inject(Step::Displace, &wal, ErrorKind::PermissionDenied);
	let mut ledger = SwapLedger {
		fail_check: Some(shm.clone()),
		..Default::default()
	};
	let error = ledger
		.swap_file(&files.staged_store(), &db, &parked)
		.await
		.expect_err("refused");
	assert!(ledger.fail_check.is_none(), "the check never failed");

	let report = format!("{error}; {}", ledger.describe().await);
	assert_warns(&report);
	assert!(
		report.contains(&format!("the journal {} was left behind", wal.display())),
		"{report}"
	);
	assert!(
		report.contains(&format!("{} could not be checked", shm.display())),
		"{report}"
	);
	assert_eq!(report.matches(&shm.display().to_string()).count(), 1);
	let shm_parked = sidecar_of(&parked, "-shm").display().to_string();
	assert!(!report.contains(&shm_parked), "{report}");
	assert!(
		report.contains("may delete the journal left there"),
		"{report}"
	);
	assert!(!db.exists(), "the restored database was placed");
	files.assert_original(&wal, &wal);
	files.assert_original(&shm, &shm);
	files.assert_original(&db, &parked);
}

#[tokio::test]
async fn a_journal_whose_move_was_never_tried_is_not_said_to_be_in_the_trash() {
	let files = Files::new();
	let db = files.source_file("data.db");
	let parked = files.parked(&db);
	let (wal, wal_parked) = (sidecar_of(&db, "-wal"), sidecar_of(&parked, "-wal"));
	files.write_original(&db);
	files.write_original(&wal);
	// Stops the step before its rename.
	write(&wal_parked, "an earlier recovery copy");
	let mut ledger = SwapLedger {
		fail_check: Some(wal.clone()),
		..Default::default()
	};
	let error = ledger
		.swap_file(&files.staged_store(), &db, &parked)
		.await
		.expect_err("refused");
	assert!(error.contains("already exists"), "{error}");
	assert!(ledger.fail_check.is_none(), "the check never failed");

	// The error names the occupied trash path, so only the report is checked.
	let report = ledger.describe().await;
	assert_warns(&report);
	assert!(
		report.contains(&format!("{} could not be checked", wal.display())),
		"{report}"
	);
	assert_eq!(report.matches(&wal.display().to_string()).count(), 1);
	assert!(
		!report.contains(&wal_parked.display().to_string()),
		"{report}"
	);
	assert!(!report.contains("left behind"), "{report}");
	assert!(report.contains("may delete any journal there"), "{report}");
	assert!(!db.exists(), "the restored database was placed");
	files.assert_original(&wal, &wal);
	files.assert_original(&db, &parked);
	assert_eq!(
		std::fs::read(&wal_parked).expect("kept"),
		b"an earlier recovery copy"
	);
}

#[tokio::test]
async fn replaces_within_one_second_get_their_own_trash() {
	let temp = tempfile::tempdir().expect("tempdir");
	let library = Uuid::now_v7();
	let mut entries = Vec::new();
	for _ in 0..3 {
		let entry = free_trash_entry(temp.path(), library, "20261228T165318Z")
			.await
			.expect("entry");
		assert!(!entry.exists());
		write(&entry.join("library").join("library.json"), "displaced");
		entries.push(entry);
	}
	let later = free_trash_entry(temp.path(), library, "20261228T165319Z")
		.await
		.expect("entry");
	write(&later.join("library").join("library.json"), "displaced");
	entries.push(later);

	// Pruning takes name order for age and must drop the oldest first.
	let removed = trash::prune(temp.path(), library, 2, None).await;
	assert_eq!(removed, vec![entries[1].clone(), entries[0].clone()]);
	assert!(entries[2].exists());
	assert!(entries[3].exists());
}

// ---- Whole restores ----

/// A core with two open libraries whose sources sit on one drive, and a
/// backup of the first. Networking is off, so nothing opens `sync.db`.
struct Restorable {
	core: Core,
	id: Uuid,
	library: PathBuf,
	first: Uuid,
	second: Uuid,
	backup: PathBuf,
	_files: tempfile::TempDir,
	_data: tempfile::TempDir,
}

/// A file only the original library folder has.
const MARKER: &str = "only-in-the-original.bin";

impl Restorable {
	async fn new() -> Self {
		let data = tempfile::tempdir().expect("tempdir");
		let files = tempfile::tempdir().expect("tempdir");
		let mut config = crate::config::AppConfig::default_with_dir(data.path().to_path_buf());
		config.services.networking_enabled = false;
		config.services.volume_monitoring_enabled = false;
		config.services.fs_watcher_enabled = false;
		config.services.statistics_listener_enabled = false;
		config.save().expect("config");
		let core = Core::new(data.path().to_path_buf()).await.expect("core");
		// It reopens a library whose folder changes, and closing one changes
		// its folder.
		core.libraries.stop_watching().await.expect("stopped");

		let drive = VolumeAnchor {
			uuid: Uuid::now_v7(),
			mount_point: crate::common::utils::strip_windows_extended_prefix(
				files.path().canonicalize().expect("root"),
			),
		};
		let mut libraries = Vec::new();
		let mut sources = Vec::new();
		for name in ["First", "Second"] {
			let library = core
				.libraries
				.create_library(name, None, core.context.clone())
				.await
				.expect("library");
			// The drive's row is what a reopened library finds it by.
			volume::ActiveModel {
				uuid: Set(drive.uuid),
				device_id: Set(core.context.device_manager.device_id().expect("device")),
				fingerprint: Set(drive.uuid.to_string()),
				tracked_at: Set(chrono::Utc::now()),
				last_seen_at: Set(chrono::Utc::now()),
				is_online: Set(true),
				mount_point: Set(Some(drive.mount_point.to_string_lossy().into_owned())),
				..Default::default()
			}
			.insert(library.db().conn())
			.await
			.expect("volume");
			let root = drive.mount_point.join(name);
			std::fs::create_dir(&root).expect("folder");
			let index = core.context.volume_index();
			let source = index
				.register_source_in(Some(library.id()), &root, Some(drive.clone()))
				.await
				.expect("registered");
			add_file(&core, &index.source_root(source).expect("root")).await;
			assert_eq!(index.rebuild_from_store(source).await, Some(1));
			library.sidecars_settled().await;
			libraries.push(library);
			sources.push(source);
		}
		let index = core.context.volume_index();
		let slot = |source| {
			index
				.resolve(&index.source_root(source).expect("root"))
				.id()
		};
		assert_eq!(slot(sources[0]), slot(sources[1]), "one drive maps both");

		let backup = files.path().join("backup");
		LibraryBackupAction::from_input(LibraryBackupInput {
			library_id: libraries[0].id(),
			destination: backup.clone(),
			include_sidecars: true,
			include_replicas: false,
		})
		.expect("input")
		.execute(libraries[0].clone(), core.context.clone())
		.await
		.expect("backup");
		let library = libraries[0].path().to_path_buf();
		write(&library.join(MARKER), "original marker");

		let restorable = Self {
			id: libraries[0].id(),
			library,
			first: sources[0],
			second: sources[1],
			backup,
			core,
			_files: files,
			_data: data,
		};
		assert!(restorable.is_mapped(restorable.first).await);
		assert!(restorable.is_mapped(restorable.second).await);
		restorable
	}

	/// Close the library, so that any later change to it is the restore's.
	async fn close(&self) {
		let index = self.core.context.volume_index();
		let targets = index.quiesce_targets(&[self.first]);
		self.core
			.libraries
			.close_library(self.id)
			.await
			.expect("closed");
		drop(index.quiesce_stores(&[self.first], &targets).await);
	}

	async fn restore(&self) -> Result<LibraryRestoreOutput, ActionError> {
		LibraryRestoreAction::from_input(LibraryRestoreInput {
			source: self.backup.clone(),
			mode: RestoreMode::Replace,
			library_id: None,
			force: false,
		})
		.expect("input")
		.execute(self.core.context.clone())
		.await
	}

	async fn is_mapped(&self, source: Uuid) -> bool {
		let index = self.core.context.volume_index();
		let Some(root) = index.source_root(source) else {
			return false;
		};
		let arena = index.resolve_index(&root);
		let arena = arena.read().await;
		arena.get_entry_uuid(&root.join("a.bin")).is_some()
	}

	async fn is_open(&self) -> bool {
		self.core.libraries.get_library(self.id).await.is_some()
	}

	fn data_dir(&self) -> &Path {
		&self.core.context.data_dir
	}

	fn store(&self) -> PathBuf {
		self.data_dir()
			.join("sources")
			.join(self.first.simple().to_string())
			.join("data.db")
	}

	/// Every original byte of the closed library and its store. SQLite's
	/// `-shm` is left out: the restore reads the library before touching it,
	/// and a reader rebuilds that index.
	fn originals(&self) -> BTreeMap<PathBuf, Vec<u8>> {
		let mut all = contents(&self.library);
		all.retain(|path, _| !path.to_string_lossy().ends_with("-shm"));
		all.insert(self.store(), std::fs::read(self.store()).expect("store"));
		all
	}

	fn assert_originals(&self, before: &BTreeMap<PathBuf, Vec<u8>>) {
		assert!(before.contains_key(Path::new(MARKER)));
		assert!(before.contains_key(Path::new(LIBRARY_DB_FILENAME)));
		let after = self.originals();
		for (path, bytes) in before {
			assert!(
				after.get(path) == Some(bytes),
				"{} changed or is gone",
				path.display()
			);
		}
	}

	fn trashed(&self) -> BTreeMap<PathBuf, Vec<u8>> {
		contents(&self.data_dir().join("restore-trash"))
	}

	async fn shutdown(self) {
		self.core.shutdown().await.expect("shutdown");
	}
}

/// Record one file, `a.bin`, in the store of the source at `root`.
async fn add_file(core: &Core, root: &Path) {
	let store = core
		.context
		.volume_index()
		.store_for(root)
		.await
		.expect("store");
	let db = store.db();
	db.begin_sync().await.expect("epoch");
	let mut ledger = Ledger::load(db.pool()).await.expect("ledger");
	let observation = Observation {
		external_id: "a.bin".to_string(),
		kind: FileKind::File,
		name: "a.bin".to_string(),
		size: 4,
		mtime: 1_700_000_000_000,
		created: None,
		accessed: None,
		inode: None,
		mode: Some(0o644),
		uid: None,
		gid: None,
		link_target: None,
		extension: Some("bin".to_string()),
		is_hidden: false,
		identity: None,
	};
	let write = FileWrite {
		resolution: ledger.resolve(&observation),
		parent_uuid: None,
		observation,
	};
	db.apply_files(&[write], &[], &[], None)
		.await
		.expect("apply");
	store.flush().await.expect("flush");
}

#[cfg(windows)]
#[tokio::test]
async fn a_locked_file_in_the_library_refuses_the_replace() {
	use std::os::windows::fs::OpenOptionsExt;

	let restorable = Restorable::new().await;
	restorable.close().await;
	let before = restorable.originals();
	// Shared for reading only, as SQLite and most programs hold a file.
	let held = std::fs::OpenOptions::new()
		.read(true)
		.share_mode(1)
		.open(restorable.library.join(MARKER))
		.expect("held");
	let error = restorable.restore().await.expect_err("refused").to_string();

	assert!(error.contains("os error"), "{error}");
	assert!(error.contains("original unchanged"), "{error}");
	assert!(!error.contains("different filesystems"), "{error}");
	restorable.assert_originals(&before);
	assert!(restorable.trashed().is_empty());
	drop(held);
	restorable.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_without_write_permission_refuses_the_replace() {
	use std::{fs::Permissions, os::unix::fs::PermissionsExt};

	struct Restored(PathBuf, Permissions);
	impl Drop for Restored {
		fn drop(&mut self) {
			let _ = std::fs::set_permissions(&self.0, self.1.clone());
		}
	}

	// Root ignores directory permissions, and a pass there would prove
	// nothing.
	assert_ne!(
		unsafe { libc::geteuid() },
		0,
		"this test cannot run as root"
	);
	let restorable = Restorable::new().await;
	restorable.close().await;
	let before = restorable.originals();
	let parent = restorable.library.parent().expect("parent").to_path_buf();
	let permissions = std::fs::metadata(&parent).expect("metadata").permissions();
	let restored = Restored(parent.clone(), permissions);
	std::fs::set_permissions(&parent, Permissions::from_mode(0o555)).expect("read-only");
	let error = restorable.restore().await.expect_err("refused").to_string();
	drop(restored);

	assert!(
		error.contains(&format!("os error {}", libc::EACCES)),
		"{error}"
	);
	assert!(error.contains("original unchanged"), "{error}");
	assert!(!error.contains("different filesystems"), "{error}");
	restorable.assert_originals(&before);
	assert!(restorable.trashed().is_empty());
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_library_that_cannot_be_moved_is_reopened_and_every_map_is_back() {
	let restorable = Restorable::new().await;
	inject(
		Step::Displace,
		&restorable.library,
		ErrorKind::PermissionDenied,
	);
	let error = restorable.restore().await.expect_err("refused").to_string();

	assert!(error.contains("original unchanged"), "{error}");
	assert!(
		error.contains("the original library was reopened"),
		"{error}"
	);
	assert!(!error.contains("different filesystems"), "{error}");
	assert!(restorable.is_open().await);
	assert!(restorable.is_mapped(restorable.first).await);
	assert!(restorable.is_mapped(restorable.second).await);
	assert_eq!(
		std::fs::read(restorable.library.join(MARKER)).expect("marker"),
		b"original marker"
	);
	assert!(restorable.trashed().is_empty());
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_library_on_another_filesystem_is_refused_unchanged() {
	let restorable = Restorable::new().await;
	restorable.close().await;
	let before = restorable.originals();
	inject(
		Step::Displace,
		&restorable.library,
		ErrorKind::CrossesDevices,
	);
	let error = restorable.restore().await.expect_err("refused").to_string();

	assert!(error.contains("different filesystems"), "{error}");
	assert!(error.contains("original unchanged"), "{error}");
	assert!(error.contains("as a new library"), "{error}");
	restorable.assert_originals(&before);
	assert!(restorable.trashed().is_empty());
	assert!(!restorable.is_open().await, "it was closed before");
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_failed_reopen_is_reported_beside_the_refusal() {
	let restorable = Restorable::new().await;
	inject(
		Step::Displace,
		&restorable.library,
		ErrorKind::PermissionDenied,
	);
	// An open refuses a folder holding both database names.
	write(&restorable.library.join("database.db"), "legacy");
	let error = restorable.restore().await.expect_err("refused").to_string();

	assert!(
		error.contains(&format!("move {} to", restorable.library.display())),
		"{error}"
	);
	assert!(error.contains("original unchanged"), "{error}");
	assert!(
		error.contains("reopening the original library at"),
		"{error}"
	);
	assert!(error.contains("Both database.db and library.db"), "{error}");
	assert!(!restorable.is_open().await);
	assert!(restorable.is_mapped(restorable.second).await);
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_replace_that_stops_partway_lists_what_moved_and_stays_closed() {
	let restorable = Restorable::new().await;
	restorable.close().await;
	let before = restorable.originals();
	restorable
		.core
		.libraries
		.open_library(&restorable.library, restorable.core.context.clone())
		.await
		.expect("reopened")
		.sidecars_settled()
		.await;
	inject(
		Step::Displace,
		&restorable.store(),
		ErrorKind::PermissionDenied,
	);
	let error = restorable.restore().await.expect_err("refused").to_string();

	assert!(error.contains("original uncertain"), "{error}");
	assert!(error.contains("the library was left closed"), "{error}");
	assert!(!restorable.is_open().await);
	assert!(restorable.is_mapped(restorable.second).await);
	assert_eq!(
		std::fs::read(restorable.store()).expect("store"),
		before[&restorable.store()]
	);
	let trashed = restorable.trashed();
	let (marker, bytes) = trashed
		.iter()
		.find(|(path, _)| path.ends_with(MARKER))
		.expect("the library is in the trash");
	assert_eq!(bytes, b"original marker");
	let parked = restorable
		.data_dir()
		.join("restore-trash")
		.join(marker.parent().expect("library"));
	assert!(
		error.contains(&format!(
			"{} was moved to {}",
			restorable.library.display(),
			parked.display()
		)),
		"{error}"
	);
	restorable.shutdown().await;
}

/// Unix only, because on Windows `sync.db` may still be held after the close
/// (SD-200), and a folder with an open file in it cannot be moved.
#[cfg(unix)]
#[tokio::test]
async fn a_library_that_vanished_during_the_restore_stays_closed() {
	use crate::infra::event::Event;

	// Start no thumbnail job here: closing the library can wait 30 seconds for one.
	let restorable = Restorable::new().await;
	let context = &restorable.core.context;
	let mut events = context.events.subscribe();
	// The restore waits for this between closing the library and moving it.
	let hold = context.thumbs.hold_sidecars(&[]).await;
	let mut restore = Box::pin(restorable.restore());
	loop {
		tokio::select! {
			result = &mut restore => {
				panic!("the restore ended before the folder could be moved: {result:?}")
			}
			event = events.recv() => {
				match event.expect("the subscriber missed events") {
					Event::LibraryClosed { id, .. } if id == restorable.id => break,
					_ => {}
				}
			}
		}
	}
	let elsewhere = restorable.data_dir().join("moved-by-someone-else");
	std::fs::rename(&restorable.library, &elsewhere).expect("moved");
	drop(hold);
	let error = restore.await.expect_err("refused").to_string();

	assert!(error.contains("no longer there"), "{error}");
	assert!(error.contains("original uncertain"), "{error}");
	assert!(!error.contains("original unchanged"), "{error}");
	assert!(error.contains("the library was left closed"), "{error}");
	assert!(!restorable.is_open().await);
	assert!(!restorable.library.exists(), "nothing was put in its place");
	assert_eq!(
		std::fs::read(elsewhere.join(MARKER)).expect("marker"),
		b"original marker"
	);
	assert!(restorable.trashed().is_empty());
	assert!(restorable.is_mapped(restorable.second).await);
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_refused_replace_does_not_cost_an_earlier_recovery_copy() {
	let restorable = Restorable::new().await;
	let keep = crate::config::AppConfig::load_from(&restorable.data_dir().to_path_buf())
		.expect("config")
		.backup
		.restore_trash_keep;
	assert_eq!(keep, 2);
	std::fs::create_dir(restorable.library.join("empty")).expect("empty folder");

	// A succeeds.
	let a = restorable
		.restore()
		.await
		.expect("restored")
		.replaced_state
		.expect("listed");
	let copy = contents(&a);
	assert_eq!(copy[&Path::new("library").join(MARKER)], b"original marker");
	assert!(a.join("library").join("empty").is_dir());
	restorable
		.core
		.libraries
		.get_library(restorable.id)
		.await
		.expect("open")
		.sidecars_settled()
		.await;
	restorable.close().await;

	// B is refused, and the restore itself leaves its folder empty.
	inject(
		Step::Displace,
		&restorable.library,
		ErrorKind::PermissionDenied,
	);
	let error = restorable.restore().await.expect_err("refused").to_string();
	assert!(error.contains("original unchanged"), "{error}");
	let left: Vec<PathBuf> = std::fs::read_dir(restorable.data_dir().join("restore-trash"))
		.expect("trash")
		.map(|entry| entry.expect("entry").path())
		.filter(|path| *path != a)
		.collect();
	assert_eq!(left.len(), 1, "{left:?}");
	let b = &left[0];
	let is_empty = |dir: &Path| std::fs::read_dir(dir).expect("dir").next().is_none();
	assert!(is_empty(b));

	// C succeeds. The injected failure is tied to the library's path, so the
	// closed library moves to another name first.
	let moved = restorable.library.with_file_name("Moved.sdlibrary");
	std::fs::rename(&restorable.library, &moved).expect("renamed");
	let output = restorable.restore().await.expect("restored");
	assert_eq!(output.path, moved);
	let c = output.replaced_state.expect("listed");

	assert!(output.pruned_state.is_empty(), "{:?}", output.pruned_state);
	assert!(contents(&a) == copy, "the first recovery copy changed");
	assert!(a.join("library").join("empty").is_dir());
	assert!(is_empty(b));
	assert!(c.join("library").join(LIBRARY_DB_FILENAME).is_file());
	restorable.shutdown().await;
}

#[tokio::test]
async fn a_replace_on_one_filesystem_lists_what_it_displaced() {
	let restorable = Restorable::new().await;
	let output = restorable.restore().await.expect("restored");

	let trash = output.replaced_state.expect("listed");
	assert_eq!(
		std::fs::read(trash.join("library").join(MARKER)).expect("marker"),
		b"original marker"
	);
	assert!(trash.join("library").join(LIBRARY_DB_FILENAME).is_file());
	assert!(trash
		.join("sources")
		.join(restorable.first.simple().to_string())
		.join("data.db")
		.is_file());
	assert!(!restorable.library.join(MARKER).exists());
	assert!(restorable.is_open().await);
	assert!(restorable.is_mapped(restorable.first).await);
	assert!(restorable.is_mapped(restorable.second).await);
	restorable.shutdown().await;
}
