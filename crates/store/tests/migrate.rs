//! The store schema version against real files: who writes it, who reads it,
//! and that a `VACUUM INTO` copy keeps it.

use std::path::Path;

use sd_store::{filesystem_schema, migrate, uuid_for, SourceManager, SCHEMA_VERSION};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use uuid::Uuid;

struct Fixture {
	dir: tempfile::TempDir,
	manager: SourceManager,
}

impl Fixture {
	async fn new() -> Self {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = SourceManager::new(dir.path().join("sources"));
		manager
			.create("source-1", &filesystem_schema())
			.await
			.expect("source created");
		Self { dir, manager }
	}

	fn db_path(&self) -> std::path::PathBuf {
		self.dir.path().join("sources/source-1/data.db")
	}
}

/// A raw writable connection to a store file, outside the manager, for
/// setting up shapes the manager would never produce.
async fn raw(path: &Path) -> SqlitePool {
	SqlitePoolOptions::new()
		.max_connections(1)
		.connect_with(
			SqliteConnectOptions::new()
				.filename(path)
				.create_if_missing(true),
		)
		.await
		.expect("raw pool")
}

#[tokio::test]
async fn a_fresh_store_carries_the_current_version() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	assert_eq!(
		migrate::version(&pool).await.expect("version"),
		SCHEMA_VERSION
	);

	let db = fixture.manager.open("source-1").await.expect("open");
	assert_eq!(db.schema_version(), SCHEMA_VERSION);
	let reader = fixture
		.manager
		.open_read_only("source-1")
		.await
		.expect("open read-only");
	assert_eq!(reader.schema_version(), SCHEMA_VERSION);
}

#[tokio::test]
async fn vacuum_into_keeps_the_owners_version() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	// A value no build writes, so the copy cannot have arrived at it on its own.
	sqlx::query("PRAGMA user_version = 1000")
		.execute(&pool)
		.await
		.expect("set version");

	let copy = fixture.dir.path().join("replica.db");
	sqlx::query("VACUUM INTO ?")
		.bind(copy.to_string_lossy().to_string())
		.execute(&pool)
		.await
		.expect("vacuum into");

	let replica = raw(&copy).await;
	assert_eq!(migrate::version(&replica).await.expect("version"), 1000);
}

#[tokio::test]
async fn a_store_from_a_newer_build_is_refused() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	sqlx::query(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
		.execute(&pool)
		.await
		.expect("set version");
	pool.close().await;

	let writer = fixture.manager.open("source-1").await;
	assert!(
		matches!(writer, Err(sd_store::Error::NewerSchema { found, supported })
			if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION),
		"a writer must not downgrade a store"
	);
	let reader = SourceManager::open_file_read_only(&fixture.db_path()).await;
	assert!(
		matches!(reader, Err(sd_store::Error::NewerSchema { found, supported })
			if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION),
		"a reader cannot know a shape newer than its own"
	);
}

/// The `content` table as every store wrote it before schema version 1:
/// one row per sampled hash, shared by every record carrying that hash.
const CONTENT_V0: &str = "\
CREATE TABLE content (
    id INTEGER PRIMARY KEY,
    uuid BLOB NOT NULL,
    sampled_hash TEXT UNIQUE,
    integrity_hash TEXT,
    size INTEGER,
    kind INTEGER
)";

/// Turn a fresh store into one written before schema version 1: the old
/// content table, and `user_version` 0. The record table did not change.
async fn downgrade_to_v0(path: &Path) -> SqlitePool {
	let pool = raw(path).await;
	for sql in [
		"DROP TABLE content",
		CONTENT_V0,
		"CREATE INDEX idx_content_uuid ON content(uuid)",
		"CREATE INDEX idx_content_integrity ON content(integrity_hash)",
		"ALTER TABLE space DROP COLUMN protected",
		"ALTER TABLE space DROP COLUMN authority_epoch",
		"PRAGMA user_version = 0",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool
}

async fn insert_record(pool: &SqlitePool, title: &str, content_id: Option<i64>) -> Uuid {
	let uuid = Uuid::now_v7();
	sqlx::query(
		"INSERT INTO record (uuid, type, title, content_id, scan_epoch) VALUES (?, 'file', ?, ?, 1)",
	)
	.bind(uuid)
	.bind(title)
	.bind(content_id)
	.execute(pool)
	.await
	.expect("record");
	uuid
}

async fn insert_v0_content(
	pool: &SqlitePool,
	id: i64,
	sampled: Option<&str>,
	integrity: Option<&str>,
) {
	let uuid = match (integrity, sampled) {
		(Some(hash), _) | (None, Some(hash)) => uuid_for(hash),
		(None, None) => Uuid::nil(),
	};
	sqlx::query(
		"INSERT INTO content (id, uuid, sampled_hash, integrity_hash, size) VALUES (?, ?, ?, ?, 10)",
	)
	.bind(id)
	.bind(uuid)
	.bind(sampled)
	.bind(integrity)
	.execute(pool)
	.await
	.expect("content row");
}

async fn insert_assertion(pool: &SqlitePool, record: Uuid, content: Option<Uuid>, hlc: &str) {
	sqlx::query(
		"INSERT INTO tag_assertion (tag_uuid, record_uuid, content_uuid, asserted, hlc, device_uuid)
		 VALUES (?, ?, ?, 1, ?, ?)",
	)
	.bind(Uuid::nil())
	.bind(record)
	.bind(content)
	.bind(hlc)
	.bind(Uuid::nil())
	.execute(pool)
	.await
	.expect("assertion");
	sqlx::query(
		"INSERT INTO record_overlay (record_uuid, type, external_id, content_uuid, fields, hlc, device_uuid)
		 VALUES (?, 'file', ?, ?, '{}', ?, ?)",
	)
	.bind(record)
	.bind(record.to_string())
	.bind(content)
	.bind(hlc)
	.bind(Uuid::nil())
	.execute(pool)
	.await
	.expect("overlay");
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct ContentRow {
	id: i64,
	uuid: Uuid,
	candidate_uuid: Option<Uuid>,
	sampled_hash: Option<String>,
	integrity_hash: Option<String>,
}

async fn content_rows(pool: &SqlitePool) -> Vec<ContentRow> {
	sqlx::query_as(
		"SELECT id, uuid, candidate_uuid, sampled_hash, integrity_hash FROM content ORDER BY id",
	)
	.fetch_all(pool)
	.await
	.expect("content rows")
}

/// Migration 1 against a store in the pre-version shape, holding every case
/// the plan names: a shared row carrying both hashes, two integrity-only
/// rows for one hash, a row nothing references, and a row with no hash.
#[tokio::test]
async fn migration_1_rebuilds_content_and_keeps_every_content_id() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v0(&fixture.db_path()).await;

	// Row 1: two records share it, and one of them was read in full. The
	// store cannot say which, so neither keeps the integrity hash.
	insert_v0_content(&pool, 1, Some("s1"), Some("i1")).await;
	let a = insert_record(&pool, "a.bin", Some(1)).await;
	let b = insert_record(&pool, "b.bin", Some(1)).await;
	// Row 2: sampled only, already a candidate.
	insert_v0_content(&pool, 2, Some("s2"), None).await;
	let c = insert_record(&pool, "c.bin", Some(2)).await;
	// Rows 3 and 4: integrity only, the same hash twice. Each was reached by
	// its own record, so both stay confirmed and merge into one row.
	insert_v0_content(&pool, 3, None, Some("i3")).await;
	insert_v0_content(&pool, 4, None, Some("i3")).await;
	let d = insert_record(&pool, "d.bin", Some(3)).await;
	let e = insert_record(&pool, "e.bin", Some(4)).await;
	// Row 5: nothing points at it.
	insert_v0_content(&pool, 5, Some("s5"), Some("i5")).await;
	// Row 6: no hash at all. Its record goes back to the hashing queue.
	insert_v0_content(&pool, 6, None, None).await;
	let f = insert_record(&pool, "f.bin", Some(6)).await;
	let unhashed = insert_record(&pool, "g.bin", None).await;

	// Assertions: one anchored on a demoted record and keyed by its old
	// confirmed uuid, one keyed by the candidate's uuid, one record-only, and
	// one on a record whose row is not demoted.
	insert_assertion(&pool, a, Some(uuid_for("i1")), "1").await;
	insert_assertion(&pool, c, Some(uuid_for("s2")), "2").await;
	insert_assertion(&pool, b, None, "3").await;
	insert_assertion(&pool, d, Some(uuid_for("i3")), "4").await;
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(db.schema_version(), SCHEMA_VERSION);
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);

	let rows = content_rows(db.pool()).await;
	assert_eq!(
		rows,
		vec![
			ContentRow {
				id: 1,
				uuid: uuid_for("s1"),
				candidate_uuid: Some(uuid_for("s1")),
				sampled_hash: Some("s1".into()),
				integrity_hash: None,
			},
			ContentRow {
				id: 2,
				uuid: uuid_for("s2"),
				candidate_uuid: Some(uuid_for("s2")),
				sampled_hash: Some("s2".into()),
				integrity_hash: None,
			},
			ContentRow {
				id: 3,
				uuid: uuid_for("i3"),
				candidate_uuid: None,
				sampled_hash: None,
				integrity_hash: Some("i3".into()),
			},
		],
		"demoted, kept, merged; orphan and hashless rows gone"
	);

	// Every record's content_id still resolves to a row, or was cleared
	// because its row held nothing a hash job could not redo.
	let pointed: Vec<(Uuid, Option<i64>)> =
		sqlx::query_as("SELECT uuid, content_id FROM record ORDER BY title")
			.fetch_all(db.pool())
			.await
			.expect("records");
	assert_eq!(
		pointed,
		vec![
			(a, Some(1)),
			(b, Some(1)),
			(c, Some(2)),
			(d, Some(3)),
			(e, Some(3)),
			(f, None),
			(unhashed, None),
		]
	);
	let dangling: i64 = sqlx::query_scalar(
		"SELECT COUNT(*) FROM record r WHERE r.content_id IS NOT NULL
		 AND NOT EXISTS (SELECT 1 FROM content c WHERE c.id = r.content_id)",
	)
	.fetch_one(db.pool())
	.await
	.expect("dangling");
	assert_eq!(dangling, 0);

	// Assertion rows: only the content key of rows anchored on a demoted
	// record changed, and only when it named the demoted uuid.
	for table in ["tag_assertion", "record_overlay"] {
		let keys: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(&format!(
			"SELECT record_uuid, content_uuid, hlc FROM {table} ORDER BY hlc"
		))
		.fetch_all(db.pool())
		.await
		.expect("assertions");
		assert_eq!(
			keys,
			vec![
				(a, Some(uuid_for("s1")), "1".into()),
				(c, Some(uuid_for("s2")), "2".into()),
				(b, None, "3".into()),
				(d, Some(uuid_for("i3")), "4".into()),
			],
			"{table}"
		);
	}

	// The rebuilt table is written through, and the revision triggers came
	// back with it.
	let before = db.revision().await.expect("revision");
	db.set_content_identity(
		unhashed,
		&sd_store::ContentIdentity {
			sampled_hash: Some("s7".into()),
			size: Some(1),
			..Default::default()
		},
	)
	.await
	.expect("write through the new table");
	assert!(db.revision().await.expect("revision").value > before.value);

	// Reopening is a no-op.
	drop(db);
	let again = fixture.manager.open("source-1").await.expect("reopen");
	assert_eq!(content_rows(again.pool()).await.len(), 4);
}

#[tokio::test]
async fn a_read_only_open_of_an_old_local_store_migrates_it_first() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v0(&fixture.db_path()).await;
	insert_v0_content(&pool, 1, Some("s1"), Some("i1")).await;
	insert_record(&pool, "a.bin", Some(1)).await;
	pool.close().await;

	let reader = fixture
		.manager
		.open_read_only("source-1")
		.await
		.expect("read-only open");
	assert_eq!(reader.schema_version(), SCHEMA_VERSION);
	let rows = content_rows(reader.pool()).await;
	assert_eq!(rows[0].candidate_uuid, Some(uuid_for("s1")));
	assert_eq!(rows[0].integrity_hash, None);
}

#[tokio::test]
async fn a_replica_below_the_current_version_is_read_in_its_own_shape() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v0(&fixture.db_path()).await;
	insert_v0_content(&pool, 1, Some("s1"), Some("i1")).await;
	let a = insert_record(&pool, "a.bin", Some(1)).await;
	let replica_path = fixture.dir.path().join("replica.db");
	sqlx::query("VACUUM INTO ?")
		.bind(replica_path.to_string_lossy().to_string())
		.execute(&pool)
		.await
		.expect("vacuum into");
	pool.close().await;

	let replica = SourceManager::open_file_read_only(&replica_path)
		.await
		.expect("replica opens");
	assert_eq!(replica.schema_version(), 0, "the owner's version travels");
	assert_eq!(
		migrate::version(replica.pool()).await.expect("version"),
		0,
		"nothing migrated a file the owner has not"
	);

	let copies = sd_store::copies_of_content(&replica, uuid_for("i1"))
		.await
		.expect("lookup by the uuid the old shape holds");
	assert_eq!(copies.len(), 1);
	assert_eq!(copies[0].record_uuid, a);
	let tags = replica.tags_for_records(&[a]).await.expect("tags read");
	assert!(tags.is_empty());
}

/// Migration 1 on a store the size of a laptop's home folder: one million
/// records, half on shared both-hash rows and half on their own. Run with
/// `cargo test -p sd-store --test migrate -- --ignored migration_1_timing
/// --nocapture`; the elapsed time is printed.
#[tokio::test]
#[ignore]
async fn migration_1_timing_on_a_million_records() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v0(&fixture.db_path()).await;
	let rows: i64 = std::env::var("SD_MIGRATE_ROWS")
		.ok()
		.and_then(|v| v.parse().ok())
		.unwrap_or(1_000_000);
	let mut tx = pool.begin().await.expect("tx");
	for id in 1..=rows {
		let sampled = format!("s{id}");
		let integrity = if id % 2 == 0 {
			Some(format!("i{id}"))
		} else {
			None
		};
		let uuid = uuid_for(integrity.as_deref().unwrap_or(&sampled));
		sqlx::query("INSERT INTO content (id, uuid, sampled_hash, integrity_hash, size) VALUES (?, ?, ?, ?, 10)")
			.bind(id).bind(uuid).bind(&sampled).bind(&integrity)
			.execute(&mut *tx).await.expect("content");
		sqlx::query("INSERT INTO record (uuid, type, title, content_id, scan_epoch) VALUES (?, 'file', ?, ?, 1)")
			.bind(Uuid::now_v7()).bind(format!("f{id}.bin")).bind(id)
			.execute(&mut *tx).await.expect("record");
		if id % 1000 == 0 {
			let record: Uuid = sqlx::query_scalar("SELECT uuid FROM record WHERE content_id = ?")
				.bind(id)
				.fetch_one(&mut *tx)
				.await
				.expect("record");
			sqlx::query("INSERT INTO tag_assertion (tag_uuid, record_uuid, content_uuid, asserted, hlc, device_uuid) VALUES (?, ?, ?, 1, ?, ?)")
				.bind(Uuid::nil()).bind(record).bind(uuid).bind(id.to_string()).bind(Uuid::nil())
				.execute(&mut *tx).await.expect("assertion");
		}
	}
	tx.commit().await.expect("commit");
	pool.close().await;

	let started = std::time::Instant::now();
	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	let elapsed = started.elapsed();
	assert_eq!(db.schema_version(), SCHEMA_VERSION);
	let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM content")
		.fetch_one(db.pool())
		.await
		.expect("count");
	assert_eq!(count, rows);
	println!("migration 1 over {rows} content rows and records: {elapsed:?}");
}

/// Turn a fresh store into one written at schema version 1: the content
/// table without `kind_name`, no extension index, `user_version` 1.
async fn downgrade_to_v1(path: &Path) -> SqlitePool {
	let pool = raw(path).await;
	for sql in [
		"DROP TABLE content",
		migrate::CONTENT_V1,
		"CREATE UNIQUE INDEX idx_content_candidate ON content(sampled_hash) WHERE integrity_hash IS NULL",
		"CREATE INDEX idx_content_sampled ON content(sampled_hash)",
		"CREATE INDEX idx_content_uuid ON content(uuid)",
		"CREATE INDEX idx_content_candidate_uuid ON content(candidate_uuid)",
		"DROP INDEX IF EXISTS idx_facet_file_extension",
		"ALTER TABLE space DROP COLUMN protected",
		"ALTER TABLE space DROP COLUMN authority_epoch",
		"PRAGMA user_version = 1",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool
}

async fn insert_v1_content(pool: &SqlitePool, id: i64, sampled: &str, kind: Option<i64>) {
	sqlx::query(
		"INSERT INTO content (id, uuid, candidate_uuid, sampled_hash, size, kind) VALUES (?, ?, ?, ?, 10, ?)",
	)
	.bind(id)
	.bind(uuid_for(sampled))
	.bind(uuid_for(sampled))
	.bind(sampled)
	.bind(kind)
	.execute(pool)
	.await
	.expect("content row");
}

async fn insert_file_facet(pool: &SqlitePool, record: Uuid, extension: &str) {
	sqlx::query("INSERT INTO facet_file (record_uuid, size, extension) VALUES (?, 10, ?)")
		.bind(record)
		.bind(extension)
		.execute(pool)
		.await
		.expect("facet row");
}

async fn kind_columns(pool: &SqlitePool) -> Vec<(i64, Option<i64>, Option<String>)> {
	sqlx::query_as("SELECT id, kind, kind_name FROM content ORDER BY id")
		.fetch_all(pool)
		.await
		.expect("kind columns")
}

/// Migration 2 on a version 1 store: the column arrives empty, the
/// extension index exists, every row and its kind survive, and the
/// reidentification statement names rows by extension without touching a
/// row already named.
#[tokio::test]
async fn migration_2_adds_kind_name_without_a_backfill() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v1(&fixture.db_path()).await;
	insert_v1_content(&pool, 1, "s1", Some(1)).await;
	insert_v1_content(&pool, 2, "s2", None).await;
	insert_v1_content(&pool, 3, "s3", Some(4)).await;
	let cr2 = insert_record(&pool, "shot.CR2", Some(1)).await;
	let nef = insert_record(&pool, "shot.nef", Some(2)).await;
	let pdf = insert_record(&pool, "paper.pdf", Some(3)).await;
	insert_file_facet(&pool, cr2, "CR2").await;
	insert_file_facet(&pool, nef, "nef").await;
	insert_file_facet(&pool, pdf, "pdf").await;
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(db.schema_version(), SCHEMA_VERSION);
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION,
		"the file carries the new version"
	);
	assert_eq!(
		kind_columns(db.pool()).await,
		vec![(1, Some(1), None), (2, None, None), (3, Some(4), None)],
		"rows keep their kind and gain an empty kind_name"
	);
	let index: Option<String> = sqlx::query_scalar(
		"SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'idx_facet_file_extension'",
	)
	.fetch_optional(db.pool())
	.await
	.expect("index lookup");
	assert_eq!(index.as_deref(), Some("idx_facet_file_extension"));

	let named = sd_store::name_content_kind_by_extension(
		db.pool(),
		"photos:raw",
		1,
		&["cr2".to_string(), "nef".to_string()],
	)
	.await
	.expect("reidentify");
	assert_eq!(named, 2, "the uppercase CR2 and the nef row are both named");
	let again =
		sd_store::name_content_kind_by_extension(db.pool(), "other:raw", 1, &["cr2".to_string()])
			.await
			.expect("reidentify again");
	assert_eq!(again, 0, "a named row keeps its name");
	assert_eq!(
		kind_columns(db.pool()).await,
		vec![
			(1, Some(1), Some("photos:raw".into())),
			(2, Some(1), Some("photos:raw".into())),
			(3, Some(4), None),
		]
	);
	let entry = db.entry_by_uuid(nef).await.expect("read").expect("row");
	assert_eq!(entry.content_kind_name.as_deref(), Some("photos:raw"));
	assert_eq!(entry.content_kind, Some(1));

	// Reopening is a no-op.
	drop(db);
	let reopened = fixture.manager.open("source-1").await.expect("reopen");
	assert_eq!(reopened.schema_version(), SCHEMA_VERSION);
	assert_eq!(kind_columns(reopened.pool()).await.len(), 3);
}

/// A replica still at version 1 is read through the current entry shape:
/// its rows report no kind name rather than failing on a column the owner
/// has not written yet.
#[tokio::test]
async fn a_version_1_replica_reads_with_an_empty_kind_name() {
	let fixture = Fixture::new().await;
	let pool = downgrade_to_v1(&fixture.db_path()).await;
	insert_v1_content(&pool, 1, "s1", Some(1)).await;
	let a = insert_record(&pool, "a.cr2", Some(1)).await;
	insert_file_facet(&pool, a, "cr2").await;
	let replica_path = fixture.dir.path().join("replica.db");
	sqlx::query("VACUUM INTO ?")
		.bind(replica_path.to_string_lossy().to_string())
		.execute(&pool)
		.await
		.expect("vacuum into");
	pool.close().await;

	let replica = SourceManager::open_file_read_only(&replica_path)
		.await
		.expect("replica opens");
	assert_eq!(replica.schema_version(), 1);
	let entry = replica.entry_by_uuid(a).await.expect("read").expect("row");
	assert_eq!(entry.content_kind, Some(1));
	assert_eq!(entry.content_kind_name, None);
	let (entries, _) = sd_store::read::all_entries_page(replica.pool(), 0, 10)
		.await
		.expect("page");
	assert_eq!(entries.len(), 1);
	assert_eq!(
		migrate::version(replica.pool()).await.expect("version"),
		1,
		"nothing migrated the replica"
	);
}

/// Migration 4 on a version 3 store that already holds a space: the space
/// gains the versioning column, off.
#[tokio::test]
async fn migration_4_adds_versioning_to_spaces_off() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN versioning",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 3",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let versioning: Vec<bool> = sqlx::query_scalar("SELECT versioning FROM space")
		.fetch_all(db.pool())
		.await
		.expect("the column");
	assert_eq!(versioning, [false]);
}

/// A store already at this version whose `space` table lacks the versioning
/// column, as a development store can after another branch's migration
/// took the same number, gains it on open.
#[tokio::test]
async fn a_current_store_without_versioning_gains_it() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN versioning",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	assert_eq!(
		migrate::version(&pool).await.expect("version"),
		SCHEMA_VERSION
	);
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open repairs");
	let versioning: Vec<bool> = sqlx::query_scalar("SELECT versioning FROM space")
		.fetch_all(db.pool())
		.await
		.expect("the column");
	assert_eq!(versioning, [false]);
}

/// Migrations 3 to 5 on a version 2 store: every space gains an empty
/// protected list, versioning off and authority epoch 0, and keeps the rest
/// of its row.
#[tokio::test]
async fn migrations_3_to_5_give_every_space_no_protected_patterns_and_epoch_0() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN protected",
		"ALTER TABLE space DROP COLUMN versioning",
		"ALTER TABLE space DROP COLUMN authority_epoch",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 2",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let row: (String, String, String, bool, i64) =
		sqlx::query_as("SELECT name, root, protected, versioning, authority_epoch FROM space")
			.fetch_one(db.pool())
			.await
			.expect("space row");
	assert_eq!(
		row,
		("Docs".into(), "Documents".into(), "[]".into(), false, 0)
	);
}

/// Migration 5 on a version 4 store, as versioning left it: every space
/// gains epoch 0 and keeps its patterns and versioning.
#[tokio::test]
async fn migration_5_gives_every_space_epoch_0_and_keeps_the_rest() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN authority_epoch",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, protected, versioning, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '[\"*.pem\"]', 1, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 4",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let row: (String, bool, i64) =
		sqlx::query_as("SELECT protected, versioning, authority_epoch FROM space")
			.fetch_one(db.pool())
			.await
			.expect("space row");
	assert_eq!(row, (r#"["*.pem"]"#.into(), true, 0));
}

/// A version 4 store from the build that numbered the epoch 4 has the epoch
/// and no versioning. Migration 5 keeps the epoch and adds versioning, off.
#[tokio::test]
async fn a_version_4_store_with_the_epoch_gains_versioning() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN versioning",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, protected, authority_epoch, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '[]', 3, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 4",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let row: (bool, i64) = sqlx::query_as("SELECT versioning, authority_epoch FROM space")
		.fetch_one(db.pool())
		.await
		.expect("space row");
	assert_eq!(row, (false, 3));
}

/// Migration 6 on a version 5 store: every space keeps its history the
/// default 30 days and keeps the rest of its row.
#[tokio::test]
async fn migration_6_gives_every_space_30_days_and_keeps_the_rest() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN retention_days",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, protected, versioning, authority_epoch, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '[\"*.pem\"]', 1, 2, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 5",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let row: (String, bool, i64, i64) =
		sqlx::query_as("SELECT protected, versioning, authority_epoch, retention_days FROM space")
			.fetch_one(db.pool())
			.await
			.expect("space row");
	assert_eq!(row, (r#"["*.pem"]"#.into(), true, 2, 30));
}

/// Migration 7 on a version 6 store: the provenance table appears empty and
/// every space keeps its row.
#[tokio::test]
async fn migration_7_adds_an_empty_provenance_table_and_keeps_spaces() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"DROP TABLE space_provenance",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, protected, versioning, authority_epoch, retention_days, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '[]', 1, 2, 90, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
		"PRAGMA user_version = 6",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let replica = fixture.dir.path().join("replica-v6.db");
	let owner = raw(&fixture.db_path()).await;
	sqlx::query("VACUUM INTO ?")
		.bind(replica.to_string_lossy().to_string())
		.execute(&owner)
		.await
		.expect("vacuum into");
	owner.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_provenance")
		.fetch_one(db.pool())
		.await
		.expect("the table");
	assert_eq!(rows, 0);
	let row: (bool, i64, i64) =
		sqlx::query_as("SELECT versioning, authority_epoch, retention_days FROM space")
			.fetch_one(db.pool())
			.await
			.expect("space row");
	assert_eq!(row, (true, 2, 90));

	let reader = SourceManager::open_file_read_only(&replica)
		.await
		.expect("replica opens");
	assert_eq!(reader.schema_version(), 6, "the owner's version travels");
	assert!(reader
		.provenance(
			uuid::Uuid::from_u128(1),
			&sd_store::ProvenanceQuery::default()
		)
		.await
		.expect("a replica without the table reads")
		.is_empty());
}

/// A store already at this version whose `space` table lacks the retention
/// column gains it on open, as one does without versioning.
#[tokio::test]
async fn a_current_store_without_retention_gains_it() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN retention_days",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'01', 'Docs', 'folder', 'Documents', 1, '2026-11-27T00:00:00Z', 0, '0001', X'09')",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	assert_eq!(
		migrate::version(&pool).await.expect("version"),
		SCHEMA_VERSION
	);
	pool.close().await;

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open repairs");
	let days: Vec<i64> = sqlx::query_scalar("SELECT retention_days FROM space")
		.fetch_all(db.pool())
		.await
		.expect("the column");
	assert_eq!(days, [30]);
}

/// Migration 8 on a version 7 store: every space reads as one a person
/// made and the library shows, and keeps the rest of its row. A replica of
/// the owner before it reads the same way.
#[tokio::test]
async fn migration_8_reads_every_older_space_as_the_users_and_visible() {
	let fixture = Fixture::new().await;
	let pool = raw(&fixture.db_path()).await;
	for sql in [
		"ALTER TABLE space DROP COLUMN origin",
		"ALTER TABLE space DROP COLUMN visibility",
		"INSERT INTO space (uuid, name, kind, root, content_indexing, protected, versioning, authority_epoch, retention_days, created_at, deleted, updated_hlc, origin_device) \
		 VALUES (X'00000000000000000000000000000001', 'Docs', 'folder', 'Documents', 1, '[]', 1, 2, 90, '2026-11-27T00:00:00Z', 0, '0001', X'00000000000000000000000000000009')",
		"PRAGMA user_version = 7",
	] {
		sqlx::query(sql).execute(&pool).await.expect(sql);
	}
	pool.close().await;

	let replica = fixture.dir.path().join("replica-v7.db");
	let owner = raw(&fixture.db_path()).await;
	sqlx::query("VACUUM INTO ?")
		.bind(replica.to_string_lossy().to_string())
		.execute(&owner)
		.await
		.expect("vacuum into");
	owner.close().await;

	let reader = SourceManager::open_file_read_only(&replica)
		.await
		.expect("replica opens");
	assert_eq!(reader.schema_version(), 7, "the owner's version travels");
	let spaces = reader
		.spaces()
		.await
		.expect("a replica without the columns reads");
	assert_eq!(spaces.len(), 1);
	assert_eq!(
		(spaces[0].origin.as_str(), spaces[0].visibility.as_str()),
		("user", "visible")
	);

	let db = fixture
		.manager
		.open("source-1")
		.await
		.expect("open migrates");
	assert_eq!(
		migrate::version(db.pool()).await.expect("version"),
		SCHEMA_VERSION
	);
	let row: (String, String, bool, i64, i64) = sqlx::query_as(
		"SELECT origin, visibility, versioning, authority_epoch, retention_days FROM space",
	)
	.fetch_one(db.pool())
	.await
	.expect("space row");
	assert_eq!(row, ("user".into(), "visible".into(), true, 2, 90));
	let spaces = db.spaces().await.expect("spaces");
	assert_eq!(spaces[0].origin, "user");
	assert_eq!(spaces[0].visibility, "visible");
}
