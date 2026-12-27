//! The upgrade guard and the backup taken before it, against real files.
//!
//! Every test builds a store with this build, turns it back into an older
//! version by hand, and then opens it through the manager the way the daemon
//! would. Evidence that nothing was written is logical: the same
//! connection's `PRAGMA data_version`, `user_version`, the revision and every
//! table's measurement. File bytes are not compared, because SQLite may
//! checkpoint or recreate the WAL without any row changing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sd_store::pre_upgrade::testing::{self, Fault};
use sd_store::pre_upgrade::{self, Manifest};
use sd_store::{filesystem_schema, SourceManager, SCHEMA_VERSION};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

const SOURCE: &str = "source-1";

struct Fixture {
	dir: tempfile::TempDir,
	manager: SourceManager,
}

impl Fixture {
	/// A store at `version`, with a record, a tag assertion and an overlay.
	async fn at(version: i64) -> Self {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = SourceManager::new(dir.path().join("sources"));
		manager
			.create(SOURCE, &filesystem_schema())
			.await
			.expect("source created");
		let fixture = Self { dir, manager };
		fixture.populate().await;
		fixture.downgrade(version).await;
		fixture
	}

	fn source_dir(&self) -> PathBuf {
		self.dir.path().join("sources").join(SOURCE)
	}

	fn db_path(&self) -> PathBuf {
		self.source_dir().join("data.db")
	}

	/// A writable connection that waits out short locks, for setup.
	async fn raw(&self) -> SqliteConnection {
		self.raw_with(Duration::from_secs(5)).await
	}

	/// A writable connection that fails busy at once, for probing a lock
	/// someone else holds.
	async fn raw_nowait(&self) -> SqliteConnection {
		self.raw_with(Duration::from_millis(0)).await
	}

	async fn raw_with(&self, busy: Duration) -> SqliteConnection {
		SqliteConnectOptions::new()
			.filename(self.db_path())
			.busy_timeout(busy)
			.connect()
			.await
			.expect("raw connection")
	}

	async fn populate(&self) {
		let mut conn = self.raw().await;
		let record = Uuid::from_u128(0xC0);
		sqlx::query("INSERT INTO record (uuid, type, title) VALUES (?, 'file', 'a.bin')")
			.bind(record)
			.execute(&mut conn)
			.await
			.expect("record");
		sqlx::query(
			"INSERT INTO tag_assertion (tag_uuid, record_uuid, external_id, asserted, hlc, device_uuid)
			 VALUES (?, ?, 'a.bin', 1, '0001', ?)",
		)
		.bind(Uuid::from_u128(0x7A))
		.bind(record)
		.bind(Uuid::from_u128(0xD1))
		.execute(&mut conn)
		.await
		.expect("tag");
		sqlx::query(
			"INSERT INTO record_overlay (record_uuid, type, external_id, fields, hlc, device_uuid)
			 VALUES (?, 'file', 'a.bin', '{\"rating\":5}', '0001', ?)",
		)
		.bind(record)
		.bind(Uuid::from_u128(0xD1))
		.execute(&mut conn)
		.await
		.expect("overlay");
		conn.close().await.expect("close");
	}

	/// Put the store back to the shape `version` had. Only 7 and 8 are
	/// needed: 8 lacks the identity tables, 7 also lacks the space columns
	/// migration 8 adds.
	async fn downgrade(&self, version: i64) {
		let mut conn = self.raw().await;
		let mut statements = vec![
			"DROP TABLE identity_hold".to_string(),
			"DROP TABLE identity_alias".to_string(),
			"DROP TABLE identity_forward_pending".to_string(),
		];
		if version <= 7 {
			statements.push("ALTER TABLE space DROP COLUMN origin".into());
			statements.push("ALTER TABLE space DROP COLUMN visibility".into());
		}
		statements.push(format!("PRAGMA user_version = {version}"));
		for sql in &statements {
			sqlx::query(sql).execute(&mut conn).await.expect(sql);
		}
		conn.close().await.expect("close");
	}

	fn backup(&self) -> PathBuf {
		pre_upgrade::backup_path(&self.source_dir(), SCHEMA_VERSION)
	}

	fn manifest(&self) -> PathBuf {
		pre_upgrade::manifest_path(&self.source_dir(), SCHEMA_VERSION)
	}

	fn files(&self) -> Vec<String> {
		let mut names: Vec<String> = std::fs::read_dir(self.source_dir())
			.expect("read dir")
			.flatten()
			.map(|entry| entry.file_name().to_string_lossy().to_string())
			.collect();
		names.sort();
		names
	}

	fn temp_files(&self) -> Vec<String> {
		self.files()
			.into_iter()
			.filter(|name| name.starts_with(".data.pre-schema-"))
			.collect()
	}
}

impl Drop for Fixture {
	fn drop(&mut self) {
		testing::clear(&self.source_dir());
	}
}

/// A connection that watches the store from outside: what it reads before
/// and after an open is the evidence of whether anything committed.
struct Sentinel {
	conn: SqliteConnection,
}

#[derive(Debug, PartialEq, Eq)]
struct Seen {
	data_version: i64,
	snapshot: pre_upgrade::Snapshot,
}

impl Sentinel {
	async fn open(path: &Path) -> Self {
		let conn = SqliteConnectOptions::new()
			.filename(path)
			.read_only(true)
			.connect()
			.await
			.expect("sentinel");
		Self { conn }
	}

	async fn read(&mut self) -> Seen {
		let data_version: i64 = sqlx::query_scalar("PRAGMA data_version")
			.fetch_one(&mut self.conn)
			.await
			.expect("data_version");
		let snapshot = pre_upgrade::measure(&mut self.conn).await.expect("measure");
		Seen {
			data_version,
			snapshot,
		}
	}
}

async fn user_version(path: &Path) -> i64 {
	let mut conn = SqliteConnectOptions::new()
		.filename(path)
		.read_only(true)
		.connect()
		.await
		.expect("open");
	let version = sqlx::query_scalar("PRAGMA user_version")
		.fetch_one(&mut conn)
		.await
		.expect("version");
	conn.close().await.expect("close");
	version
}

async fn measure_file(path: &Path) -> pre_upgrade::Snapshot {
	let mut conn = SqliteConnectOptions::new()
		.filename(path)
		.read_only(true)
		.immutable(true)
		.connect()
		.await
		.expect("open");
	let snapshot = pre_upgrade::measure(&mut conn).await.expect("measure");
	conn.close().await.expect("close");
	snapshot
}

fn read_manifest(path: &Path) -> Manifest {
	serde_json::from_slice(&std::fs::read(path).expect("manifest")).expect("manifest json")
}

/// The feasibility gate the guard rests on: while one connection holds
/// `BEGIN IMMEDIATE` on a WAL store, a second connection can still run
/// `VACUUM INTO`, and a third cannot write. Pinned through sqlx and the
/// SQLite it bundles, since that is what ships.
#[tokio::test]
async fn vacuum_into_runs_beside_a_held_write_lock() {
	let fixture = Fixture::at(8).await;
	let mut holder = fixture.raw().await;
	sqlx::query("PRAGMA journal_mode = WAL")
		.execute(&mut holder)
		.await
		.expect("wal");
	let mut tx = holder
		.begin_with("BEGIN IMMEDIATE")
		.await
		.expect("immediate");
	sqlx::query("UPDATE record SET title = 'renamed.bin'")
		.execute(&mut *tx)
		.await
		.expect("pending write under the lock");

	let mut writer = fixture.raw_nowait().await;
	let refused = sqlx::query("INSERT INTO record (uuid, type) VALUES (?, 'file')")
		.bind(Uuid::from_u128(0xBB))
		.execute(&mut writer)
		.await;
	let busy = sd_store::Error::from(refused.expect_err("a second writer must wait"));
	assert!(busy.is_busy(), "expected SQLITE_BUSY, got {busy}");

	let copy = fixture.dir.path().join("copy.db");
	let mut copier = SqliteConnectOptions::new()
		.filename(fixture.db_path())
		.read_only(true)
		.connect()
		.await
		.expect("copier");
	sqlx::query("VACUUM INTO ?")
		.bind(copy.to_string_lossy().to_string())
		.execute(&mut copier)
		.await
		.expect("VACUUM INTO under another connection's write lock");
	tx.rollback().await.expect("rollback");

	// The copy is the committed state, not the uncommitted write.
	let mut copied = SqliteConnectOptions::new()
		.filename(&copy)
		.read_only(true)
		.connect()
		.await
		.expect("open copy");
	let title: String = sqlx::query_scalar("SELECT title FROM record")
		.fetch_one(&mut copied)
		.await
		.expect("title");
	assert_eq!(title, "a.bin");
	assert_eq!(user_version(&copy).await, 8);
}

/// T-BACKUP-OK, from 8 and from an older store: a verified backup at the
/// starting version, a manifest that records it, and then the store at the
/// current version.
#[tokio::test]
async fn an_upgrade_writes_a_verified_backup_first() {
	for start in [8, 7] {
		let fixture = Fixture::at(start).await;
		let before = Sentinel::open(&fixture.db_path()).await.read().await;

		let db = fixture.manager.open(SOURCE).await.expect("open upgrades");
		assert_eq!(db.schema_version(), SCHEMA_VERSION);
		db.pool().close().await;
		assert_eq!(user_version(&fixture.db_path()).await, SCHEMA_VERSION);

		let backup = measure_file(&fixture.backup()).await;
		assert_eq!(
			backup, before.snapshot,
			"the backup holds the store as it was"
		);
		assert_eq!(backup.user_version, start);

		let manifest = read_manifest(&fixture.manifest());
		assert_eq!(
			manifest.snapshot.user_version, start,
			"the manifest names the real start"
		);
		assert_eq!(manifest.target_version, SCHEMA_VERSION);
		assert_eq!(manifest.snapshot, before.snapshot);
		assert_eq!(
			manifest.file_len,
			std::fs::metadata(fixture.backup()).unwrap().len()
		);
		assert!(fixture.temp_files().is_empty(), "{:?}", fixture.files());
	}
}

/// The guard takes an explicit `BEGIN IMMEDIATE` before the backup: paused
/// with the lock held, another writer is refused busy and no data has
/// changed yet. sqlx's deferred `begin()` would take no lock until a write.
#[tokio::test]
async fn the_upgrade_holds_the_write_lock_from_before_the_backup() {
	let fixture = Fixture::at(8).await;
	let (reached, release) = testing::pause_when_locked(&fixture.source_dir());
	let manager = SourceManager::new(fixture.dir.path().join("sources"));
	let opening = async { manager.open(SOURCE).await.map(|db| db.schema_version()) };
	let probing = async {
		tokio::time::timeout(Duration::from_secs(60), reached)
			.await
			.expect("upgrade reached the lock")
			.expect("pause signal");

		assert!(
			!fixture.backup().exists(),
			"no backup before the lock is used"
		);
		let mut writer = fixture.raw_nowait().await;
		let refused = sqlx::query("UPDATE record SET title = 'raced.bin'")
			.execute(&mut writer)
			.await;
		let busy =
			sd_store::Error::from(refused.expect_err("the upgrade must hold the write lock"));
		assert!(busy.is_busy(), "expected SQLITE_BUSY, got {busy}");
		// Readers still read the committed version.
		assert_eq!(user_version(&fixture.db_path()).await, 8);
		writer.close().await.expect("close");

		release.send(()).expect("release");
	};
	let (version, ()) = tokio::join!(opening, probing);
	assert_eq!(version.expect("open"), SCHEMA_VERSION);

	// The refused write never happened; the backup and the store agree.
	let mut conn = fixture.raw().await;
	let title: String = sqlx::query_scalar("SELECT title FROM record")
		.fetch_one(&mut conn)
		.await
		.expect("title");
	assert_eq!(title, "a.bin");
	assert_eq!(read_manifest(&fixture.manifest()).snapshot.user_version, 8);
}

/// T-BACKUP-FAIL: a failure at any step leaves the store at the version it
/// started at, with nothing committed, no published backup and no temp file.
/// Run against an older store too, so a failure never leaves it at 8.
#[tokio::test]
async fn a_failed_backup_migrates_nothing() {
	for start in [8, 7] {
		for fault in [
			Fault::Copy,
			Fault::Verify,
			Fault::Fsync,
			Fault::Rename,
			Fault::Manifest,
		] {
			let fixture = Fixture::at(start).await;
			let mut sentinel = Sentinel::open(&fixture.db_path()).await;
			let before = sentinel.read().await;

			testing::inject(&fixture.source_dir(), fault);
			let opened = fixture.manager.open(SOURCE).await;
			assert!(
				matches!(opened, Err(sd_store::Error::BackupFailed(_))),
				"{start} {fault:?}: expected BackupFailed, got {:?}",
				opened.map(|db| db.schema_version())
			);

			assert_eq!(
				sentinel.read().await,
				before,
				"{start} {fault:?}: nothing committed"
			);
			assert_eq!(user_version(&fixture.db_path()).await, start);
			assert!(
				fixture.temp_files().is_empty(),
				"{start} {fault:?}: {:?}",
				fixture.files()
			);
			if fault == Fault::Manifest {
				// The file was published but never its manifest, so it can
				// never be trusted; the next attempt sets it aside.
				assert!(!fixture.manifest().exists());
			} else {
				assert!(!fixture.backup().exists(), "{start} {fault:?}");
				assert!(!fixture.manifest().exists(), "{start} {fault:?}");
			}

			// With the fault gone the same store upgrades, and a file left
			// without its manifest is kept aside rather than trusted.
			testing::clear(&fixture.source_dir());
			let db = fixture.manager.open(SOURCE).await.expect("retry");
			db.pool().close().await;
			assert_eq!(
				read_manifest(&fixture.manifest()).snapshot.user_version,
				start
			);
			if fault == Fault::Manifest {
				assert!(
					fixture
						.files()
						.iter()
						.any(|name| name.contains(".unverified-")),
					"{:?}",
					fixture.files()
				);
			}
		}
	}
}

/// T-BACKUP-SPACE.
#[tokio::test]
async fn too_little_space_migrates_nothing() {
	let fixture = Fixture::at(8).await;
	let mut sentinel = Sentinel::open(&fixture.db_path()).await;
	let before = sentinel.read().await;
	testing::set_free_space(&fixture.source_dir(), 1024);

	match fixture.manager.open(SOURCE).await {
		Err(sd_store::Error::BackupFailed(message)) => {
			assert!(message.contains("insufficient space"), "{message}")
		}
		other => panic!(
			"expected BackupFailed, got {:?}",
			other.map(|db| db.schema_version())
		),
	}
	assert_eq!(sentinel.read().await, before);
	assert!(!fixture.backup().exists());
	assert!(fixture.temp_files().is_empty());
}

/// The read path treats a failed backup as "read at the old version": the
/// store is intact and this build reads every version up to its own.
#[tokio::test]
async fn a_reader_falls_back_to_the_old_version_when_the_backup_fails() {
	let fixture = Fixture::at(8).await;
	testing::inject(&fixture.source_dir(), Fault::Copy);
	let reader = fixture
		.manager
		.open_read_only(SOURCE)
		.await
		.expect("read-only");
	assert_eq!(reader.schema_version(), 8);
	assert_eq!(user_version(&fixture.db_path()).await, 8);
}

/// T-BACKUP-PARTIAL: a temp file a crashed attempt left is removed.
#[tokio::test]
async fn a_leftover_temp_file_is_cleaned_up() {
	let fixture = Fixture::at(8).await;
	let leftover = fixture.source_dir().join(format!(
		".data.pre-schema-{SCHEMA_VERSION}.{}.tmp",
		Uuid::from_u128(1)
	));
	std::fs::write(&leftover, b"truncated garbage").expect("leftover");

	let db = fixture.manager.open(SOURCE).await.expect("open");
	db.pool().close().await;
	assert!(!leftover.exists());
	assert!(fixture.temp_files().is_empty());
	assert_eq!(read_manifest(&fixture.manifest()).snapshot.user_version, 8);
}

/// Copy a store's database through SQLite, which is how a test produces a
/// fresh v8 store to upgrade again without copying a live WAL.
async fn vacuum_copy(from: &Path, to: &Path) {
	let mut conn = SqliteConnectOptions::new()
		.filename(from)
		.read_only(true)
		.connect()
		.await
		.expect("open");
	sqlx::query("VACUUM INTO ?")
		.bind(to.to_string_lossy().to_string())
		.execute(&mut conn)
		.await
		.expect("vacuum");
	conn.close().await.expect("close");
}

/// T-BACKUP-REUSE: a backup is reused only when its manifest verifies and
/// the store measures exactly as it did. Anything else is set aside and a
/// new backup made; nothing is deleted.
#[tokio::test]
async fn an_existing_backup_is_reused_only_when_it_matches() {
	let fixture = Fixture::at(8).await;
	let pristine = fixture.dir.path().join("pristine.db");
	vacuum_copy(&fixture.db_path(), &pristine).await;

	let db = fixture.manager.open(SOURCE).await.expect("first upgrade");
	db.pool().close().await;
	let first = std::fs::read(fixture.manifest()).expect("manifest");

	// The same v8 state again: reused, no copy.
	let restore = |fixture: &Fixture| {
		for suffix in ["", "-wal", "-shm"] {
			let mut path = fixture.db_path().into_os_string();
			path.push(suffix);
			let _ = std::fs::remove_file(PathBuf::from(path));
		}
	};
	restore(&fixture);
	std::fs::copy(&pristine, fixture.db_path()).expect("restore");
	let db = fixture.manager.open(SOURCE).await.expect("second upgrade");
	db.pool().close().await;
	assert_eq!(
		std::fs::read(fixture.manifest()).unwrap(),
		first,
		"reused, not rewritten"
	);
	assert!(!fixture
		.files()
		.iter()
		.any(|name| name.contains("superseded") || name.contains("unverified")));

	// A store with the same revision but different rows is not the same
	// state: `_revision` alone never decides.
	restore(&fixture);
	std::fs::copy(&pristine, fixture.db_path()).expect("restore");
	{
		let mut conn = fixture.raw().await;
		// Present only if a writer has opened the store; either way the
		// edit below leaves `_revision` where it was.
		sqlx::query("DROP TRIGGER IF EXISTS record_revision_update")
			.execute(&mut conn)
			.await
			.expect("drop trigger");
		sqlx::query("UPDATE record SET title = 'edited.bin'")
			.execute(&mut conn)
			.await
			.expect("edit");
		conn.close().await.unwrap();
	}
	let db = fixture.manager.open(SOURCE).await.expect("third upgrade");
	db.pool().close().await;
	assert_ne!(std::fs::read(fixture.manifest()).unwrap(), first);
	let superseded: Vec<String> = fixture
		.files()
		.into_iter()
		.filter(|name| name.contains(".superseded-"))
		.collect();
	assert_eq!(
		superseded.len(),
		2,
		"old backup and manifest kept aside: {:?}",
		fixture.files()
	);

	// A manifest whose hash does not match its file: set aside as
	// unverified, a new backup made, and nothing deleted.
	restore(&fixture);
	std::fs::copy(&pristine, fixture.db_path()).expect("restore");
	let mut manifest = read_manifest(&fixture.manifest());
	manifest.file_blake3 = "0".repeat(64);
	std::fs::write(fixture.manifest(), serde_json::to_vec(&manifest).unwrap()).unwrap();
	let count_before = fixture.files().len();
	let db = fixture.manager.open(SOURCE).await.expect("fourth upgrade");
	db.pool().close().await;
	assert!(fixture
		.files()
		.iter()
		.any(|name| name.contains(".unverified-")));
	assert!(
		fixture.files().len() >= count_before + 2,
		"{:?}",
		fixture.files()
	);
	assert!(fixture.backup().exists() && fixture.manifest().exists());
}

/// T-BACKUP-CORRUPT: a final file with a damaged page is detected even
/// when its manifest was rewritten to match it.
#[tokio::test]
async fn a_corrupt_backup_is_never_trusted() {
	let fixture = Fixture::at(8).await;
	let pristine = fixture.dir.path().join("pristine.db");
	vacuum_copy(&fixture.db_path(), &pristine).await;
	let db = fixture.manager.open(SOURCE).await.expect("upgrade");
	db.pool().close().await;

	// Damage a page past the header and rewrite the manifest's file hash,
	// so only integrity_check can catch it.
	let mut bytes = std::fs::read(fixture.backup()).unwrap();
	let page = 4096.min(bytes.len() / 2);
	for byte in &mut bytes[page..page + 512] {
		*byte = 0xAB;
	}
	std::fs::write(fixture.backup(), &bytes).unwrap();
	let mut manifest = read_manifest(&fixture.manifest());
	manifest.file_blake3 = blake3::hash(&bytes).to_hex().to_string();
	manifest.file_len = bytes.len() as u64;
	std::fs::write(fixture.manifest(), serde_json::to_vec(&manifest).unwrap()).unwrap();

	for suffix in ["", "-wal", "-shm"] {
		let mut path = fixture.db_path().into_os_string();
		path.push(suffix);
		let _ = std::fs::remove_file(PathBuf::from(path));
	}
	std::fs::copy(&pristine, fixture.db_path()).unwrap();
	let db = fixture.manager.open(SOURCE).await.expect("upgrade again");
	db.pool().close().await;

	assert!(fixture
		.files()
		.iter()
		.any(|name| name.contains(".unverified-")));
	let fresh = measure_file(&fixture.backup()).await;
	assert_eq!(fresh.user_version, 8);
}

/// T-BACKUP-CONCURRENT: two opens race, one of them a reader. Exactly one
/// migrates, there is one backup, and the only error either sees is none.
#[tokio::test]
async fn racing_opens_migrate_once() {
	let fixture = Fixture::at(8).await;
	let sources = fixture.dir.path().join("sources");
	let (a, b) = (
		SourceManager::new(sources.clone()),
		SourceManager::new(sources),
	);
	let (writer, reader) = tokio::join!(
		async move { a.open(SOURCE).await.map(|db| db.schema_version()) },
		async move { b.open_read_only(SOURCE).await.map(|db| db.schema_version()) },
	);
	assert_eq!(writer.expect("writer"), SCHEMA_VERSION);
	let reader = reader.expect("reader");
	assert!(
		reader == SCHEMA_VERSION || reader == 8,
		"reader saw {reader}"
	);
	assert_eq!(user_version(&fixture.db_path()).await, SCHEMA_VERSION);
	let backups: Vec<String> = fixture
		.files()
		.into_iter()
		.filter(|name| name.starts_with("data.pre-schema-") && name.ends_with(".db"))
		.collect();
	assert_eq!(
		backups,
		vec![format!("data.pre-schema-{SCHEMA_VERSION}.db")]
	);
}

/// T-ROLLBACK, following the documented steps: the upgraded store is
/// renamed aside and stays readable, and the restored store reads as it did
/// before the upgrade.
#[tokio::test]
async fn the_documented_rollback_keeps_the_upgraded_store() {
	let fixture = Fixture::at(8).await;
	let before = Sentinel::open(&fixture.db_path()).await.read().await;
	let db = fixture.manager.open(SOURCE).await.expect("upgrade");
	db.pool().close().await;

	// 2. Rename data.db and its companions aside.
	let kept = fixture.source_dir().join("data.schema-9.1000.db");
	for suffix in ["", "-wal", "-shm"] {
		let mut from = fixture.db_path().into_os_string();
		from.push(suffix);
		let mut to = kept.clone().into_os_string();
		to.push(suffix);
		let from = PathBuf::from(from);
		if from.exists() {
			std::fs::rename(&from, PathBuf::from(to)).expect("rename aside");
		}
	}
	// 3. Verify the backup against its manifest.
	let manifest = read_manifest(&fixture.manifest());
	let bytes = std::fs::read(fixture.backup()).unwrap();
	assert_eq!(
		blake3::hash(&bytes).to_hex().to_string(),
		manifest.file_blake3
	);
	// 4. Copy, never move, the backup into place.
	std::fs::copy(fixture.backup(), fixture.db_path()).expect("restore");

	assert_eq!(
		user_version(&kept).await,
		SCHEMA_VERSION,
		"the upgraded store is intact"
	);
	assert_eq!(user_version(&fixture.db_path()).await, 8);
	assert_eq!(measure_file(&fixture.db_path()).await, before.snapshot);
	assert!(fixture.backup().exists(), "the backup stays");
}

/// T-DOWNGRADE: every open path of this build refuses a store from a newer
/// one, and the same watching connection sees nothing committed.
#[tokio::test]
async fn a_newer_store_is_refused_without_writing() {
	let fixture = Fixture::at(8).await;
	let db = fixture.manager.open(SOURCE).await.expect("upgrade");
	db.pool().close().await;
	{
		let mut conn = fixture.raw().await;
		sqlx::query(
			"INSERT INTO identity_hold (record_uuid, type, old_path, title, facet, reason, candidates, held_at)
			 VALUES (?, 'file', 'a.bin', 'a.bin', '{}', 'pre_epoch_mtime_upgrade', '[]', 1000)",
		)
		.bind(Uuid::from_u128(0xC1))
		.execute(&mut conn)
		.await
		.expect("hold");
		sqlx::query(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
			.execute(&mut conn)
			.await
			.expect("newer");
		conn.close().await.unwrap();
	}

	let mut sentinel = Sentinel::open(&fixture.db_path()).await;
	let before = sentinel.read().await;
	assert!(before.snapshot.tables.contains_key("identity_hold"));

	let newer = |result: Result<i64, sd_store::Error>| {
		matches!(result, Err(sd_store::Error::NewerSchema { found, supported })
			if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION)
	};
	assert!(newer(
		fixture
			.manager
			.open(SOURCE)
			.await
			.map(|db| db.schema_version())
	));
	assert!(newer(
		fixture
			.manager
			.open_read_only(SOURCE)
			.await
			.map(|db| db.schema_version())
	));
	assert!(newer(
		SourceManager::open_file_read_only(&fixture.db_path())
			.await
			.map(|db| db.schema_version())
	));
	assert!(newer(
		fixture
			.manager
			.open_with_migration(SOURCE, &filesystem_schema())
			.await
			.map(|(db, _)| db.schema_version())
	));

	assert_eq!(
		sentinel.read().await,
		before,
		"data_version, version, revision and every table unchanged"
	);
}
