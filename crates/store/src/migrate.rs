//! # Store schema version
//!
//! A source store carries its schema version in SQLite's `PRAGMA
//! user_version`. The number names the shape of the generation tables, not
//! the data type's facet columns, which [`crate::db::SourceDb::ensure_facet_columns`]
//! adds on their own.
//!
//! Only a writer migrates. It runs every migration between the store's version
//! and [`SCHEMA_VERSION`], in order, each in its own transaction that also
//! writes the new version, before the record DDL and before the revision
//! triggers are installed. A fresh store skips straight to the current version
//! because the DDL that follows creates the current shape.
//!
//! A replica is a `VACUUM INTO` copy of the owner's store and so carries the
//! owner's version. Readers of a replica cannot migrate it and must read
//! whichever shape its version names until the owner upgrades.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection, SqlitePool};
use uuid::Uuid;

use crate::content::uuid_for;
use crate::error::{Error, Result};

/// The version a writer brings a store to.
///
/// 1. `content` rebuilt so a row's integrity hash belongs to every record on
///    it: candidate rows keyed by sampled hash, confirmed rows by integrity
///    hash, `candidate_uuid` beside `uuid`.
/// 2. `content.kind_name` for the extension kind that identified the bytes,
///    nullable and never backfilled, and an index over the lowercase file
///    extension so a reidentification pass by extension does not walk the
///    facet table.
/// 3. `space.protected`, the JSON array of patterns an agent may not write
///    inside the space, `[]` for every space that predates it.
/// 4. `space.versioning`, off for every space that predates it.
/// 5. `space.authority_epoch`, the count of hand-overs a space has been
///    through, 0 for every space that predates it.
/// 6. `space.retention_days`, how long a space keeps its changes and
///    versions, 30 for every space that predates it.
/// 7. `space_provenance`, where each file copied into a space from outside
///    came from, empty for every store that predates it.
/// 8. `space.origin` and `space.visibility`, who asked for a space and
///    whether the library's views show it, `user` and `visible` for every
///    space that predates them.
/// 9. `identity_hold` and `identity_alias`: records held instead of deleted
///    when a likely twin with a pre-1970 mtime appears, and the uuids a
///    resolved merge retired. Empty for every store that predates them. The
///    upgrade to 9, like every upgrade, runs only after a verified backup
///    ([`crate::pre_upgrade`]).
pub const SCHEMA_VERSION: i64 = 9;

/// The version a store carries. `0` for a store written before versions
/// existed.
pub async fn version(pool: &SqlitePool) -> Result<i64> {
	Ok(sqlx::query_scalar("PRAGMA user_version")
		.fetch_one(pool)
		.await?)
}

/// Bring a store to [`SCHEMA_VERSION`].
///
/// Refuses a store written by a newer Spacedrive, because downgrading would
/// read rows through a shape they do not have.
///
/// A store below the current version is upgraded by [`upgrade`], on one
/// connection of its own that holds the write lock from before the backup
/// until the last migration commits.
pub(crate) async fn run(pool: &SqlitePool, db_path: &Path) -> Result<()> {
	let current = version(pool).await?;
	if current > SCHEMA_VERSION {
		return Err(Error::NewerSchema {
			found: current,
			supported: SCHEMA_VERSION,
		});
	}
	if current == SCHEMA_VERSION {
		return add_space_columns(&mut *pool.acquire().await?).await;
	}
	#[cfg(test)]
	tests::before_lock(db_path).await;
	upgrade(db_path).await
}

/// Upgrade the store at `db_path` from whatever version it carries.
///
/// 1. A dedicated connection takes `BEGIN IMMEDIATE`, the write lock every
///    other connection, in this process or another, has to wait for. sqlx's
///    `begin()` would be `BEGIN DEFERRED`, which takes no lock until the
///    first write, so another writer could commit between the version read
///    and the migration.
/// 2. The version is read again inside the transaction. Another opener may
///    have migrated first, or a newer build may have written the store.
/// 3. A store with records gets a verified, durable backup
///    ([`crate::pre_upgrade`]) before anything is written. The manifest
///    records the version the store actually started at.
/// 4. Every migration from that version on runs on the same connection,
///    inside the same transaction, and commits once.
///
/// Any failure rolls the whole transaction back, so a store keeps the
/// version it started at: never an intermediate one.
///
/// Foreign keys are off on this connection: migration 1 drops and rebuilds
/// `content`, which `record.content_id` references, and the pragma cannot be
/// changed once the transaction is open. No migration relies on a cascade.
async fn upgrade(db_path: &Path) -> Result<()> {
	let mut conn = SqliteConnectOptions::new()
		.filename(db_path)
		.foreign_keys(false)
		.busy_timeout(Duration::from_secs(5))
		.connect()
		.await?;
	let outcome = upgrade_locked(&mut conn, db_path).await;
	let _ = conn.close().await;
	outcome
}

async fn upgrade_locked(conn: &mut SqliteConnection, db_path: &Path) -> Result<()> {
	let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;

	let start: i64 = sqlx::query_scalar("PRAGMA user_version")
		.fetch_one(&mut *tx)
		.await?;
	if start > SCHEMA_VERSION {
		return Err(Error::NewerSchema {
			found: start,
			supported: SCHEMA_VERSION,
		});
	}
	if start == SCHEMA_VERSION {
		tx.commit().await?;
		return Ok(());
	}

	let has_record: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'record'")
			.fetch_optional(&mut *tx)
			.await?;
	if has_record.is_none() {
		// A fresh store: the DDL that follows creates the current shape and
		// there is nothing yet to protect.
		sqlx::query(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))
			.execute(&mut *tx)
			.await?;
		tx.commit().await?;
		return Ok(());
	}

	if let Some(dir) = db_path.parent() {
		crate::pre_upgrade::testing::locked(dir).await;
	}
	if let Err(error) = crate::pre_upgrade::secure(&mut tx, db_path, start, SCHEMA_VERSION).await {
		tracing::warn!(store = %db_path.display(), start, %error, "store left unmigrated");
		return Err(error);
	}

	for next in (start + 1)..=SCHEMA_VERSION {
		apply(&mut tx, next).await?;
	}
	tx.commit().await?;
	tracing::info!(from = start, to = SCHEMA_VERSION, "migrated source store");
	Ok(())
}

/// One migration, from `next - 1` to `next`, written with its version on the
/// upgrade's locked connection.
async fn apply(conn: &mut SqliteConnection, next: i64) -> Result<()> {
	match next {
		1 => content_rows_own_their_hash(conn).await,
		2 => content_rows_name_their_kind(conn).await,
		3 => spaces_name_protected_patterns(conn).await,
		4 => spaces_say_whether_they_keep_versions(conn).await,
		5 => spaces_carry_an_authority_epoch(conn).await,
		6 => spaces_keep_history_for_a_set_time(conn).await,
		7 => spaces_record_where_copies_came_from(conn).await,
		8 => spaces_say_who_asked_for_them(conn).await,
		9 => file_identities_can_be_held(conn).await,
		_ => Err(Error::Other(format!(
			"no migration defined for schema version {next}"
		))),
	}
}

/// Migration 9: `identity_hold` and `identity_alias`. A record a sweep
/// would have deleted while a likely twin of it exists is moved into a hold
/// instead, and a resolved merge leaves an alias from the twin's uuid to the
/// record's. Both start empty; [`crate::record::RECORD_SCHEMA`] creates the
/// same shape on a fresh store.
async fn file_identities_can_be_held(tx: &mut SqliteConnection) -> Result<()> {
	// One statement at a time: `raw_sql` on a borrowed connection makes the
	// upgrade future lose `Send` (sqlx's executor lifetimes do not
	// generalize), and every store open is spawned onto the runtime.
	for statement in crate::record::identity_statements() {
		sqlx::query(statement).execute(&mut *tx).await?;
	}
	sqlx::query("PRAGMA user_version = 9")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// The `content` table at schema version 1, as the migration creates it.
/// [`crate::record::RECORD_SCHEMA`] creates the same shape on a fresh store.
pub const CONTENT_V1: &str = "\
CREATE TABLE content (
    id INTEGER PRIMARY KEY,
    uuid BLOB NOT NULL,
    candidate_uuid BLOB,
    sampled_hash TEXT,
    integrity_hash TEXT UNIQUE,
    size INTEGER,
    kind INTEGER
)";

const CONTENT_V1_INDEXES: [&str; 4] = [
	"CREATE UNIQUE INDEX idx_content_candidate ON content(sampled_hash) \
	 WHERE integrity_hash IS NULL",
	"CREATE INDEX idx_content_sampled ON content(sampled_hash)",
	"CREATE INDEX idx_content_uuid ON content(uuid)",
	"CREATE INDEX idx_content_candidate_uuid ON content(candidate_uuid)",
];

/// The index a reidentification pass by extension needs. Lowercase because
/// the walk writes the extension as the name carries it and every lookup
/// compares lowercase. Created here for a store that predates it and by the
/// open path for a fresh one; `IF NOT EXISTS` makes both idempotent.
pub const FACET_FILE_EXTENSION_INDEX: &str =
	"CREATE INDEX IF NOT EXISTS idx_facet_file_extension ON facet_file(lower(extension))";

/// Migration 3: `space.protected`. A store from before spaces has no
/// `space` table yet, and the record DDL that follows creates it whole.
async fn spaces_name_protected_patterns(tx: &mut SqliteConnection) -> Result<()> {
	let has_space: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'space'")
			.fetch_optional(&mut *tx)
			.await?;
	if has_space.is_some() {
		sqlx::query("ALTER TABLE space ADD COLUMN protected TEXT NOT NULL DEFAULT '[]'")
			.execute(&mut *tx)
			.await?;
	}
	sqlx::query("PRAGMA user_version = 3")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 4: `space.versioning`, off by default.
async fn spaces_say_whether_they_keep_versions(tx: &mut SqliteConnection) -> Result<()> {
	add_space_versioning(&mut *tx).await?;
	sqlx::query("PRAGMA user_version = 4")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 5: `space.authority_epoch`, 0 by default.
///
/// It also adds `space.versioning` where it is missing: a development build
/// numbered the epoch 4, so a store at 4 can lack versioning.
async fn spaces_carry_an_authority_epoch(tx: &mut SqliteConnection) -> Result<()> {
	add_space_columns(&mut *tx).await?;
	sqlx::query("PRAGMA user_version = 5")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 6: `space.retention_days`, 30 by default.
async fn spaces_keep_history_for_a_set_time(tx: &mut SqliteConnection) -> Result<()> {
	add_space_columns(&mut *tx).await?;
	sqlx::query("PRAGMA user_version = 6")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 7: `space_provenance`. A replica of an owner below 7 has no
/// table, and its readers treat that as no copies recorded.
async fn spaces_record_where_copies_came_from(tx: &mut SqliteConnection) -> Result<()> {
	for sql in crate::provenance::PROVENANCE_SCHEMA {
		sqlx::query(sql).execute(&mut *tx).await?;
	}
	sqlx::query("PRAGMA user_version = 7")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 8: `space.origin` and `space.visibility`, so a space a client
/// declared can stay out of the library's views. Every older space was made
/// by a person and stays visible.
async fn spaces_say_who_asked_for_them(tx: &mut SqliteConnection) -> Result<()> {
	add_space_columns(&mut *tx).await?;
	sqlx::query("PRAGMA user_version = 8")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Add every column migrations 4, 5, 6 and 8 give `space` that the table
/// lacks.
/// This also runs on a store already at [`SCHEMA_VERSION`], because a
/// development store can carry another branch's migration under the same
/// number without these columns.
async fn add_space_columns(conn: &mut SqliteConnection) -> Result<()> {
	add_space_versioning(&mut *conn).await?;
	add_space_column(&mut *conn, "authority_epoch INTEGER NOT NULL DEFAULT 0").await?;
	add_space_column(&mut *conn, "retention_days INTEGER NOT NULL DEFAULT 30").await?;
	add_space_column(&mut *conn, "origin TEXT NOT NULL DEFAULT 'user'").await?;
	add_space_column(conn, "visibility TEXT NOT NULL DEFAULT 'visible'").await
}

async fn add_space_versioning(conn: &mut SqliteConnection) -> Result<()> {
	add_space_column(conn, "versioning INTEGER NOT NULL DEFAULT 0").await
}

/// Add a column to `space` unless the table already has it. A store from
/// before spaces has no table yet; the record DDL that follows creates it
/// with the column.
async fn add_space_column(conn: &mut SqliteConnection, column: &str) -> Result<()> {
	let name = column.split_whitespace().next().unwrap_or(column);
	let has_space: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'space'")
			.fetch_optional(&mut *conn)
			.await?;
	let present: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM pragma_table_info('space') WHERE name = ?")
			.bind(name)
			.fetch_optional(&mut *conn)
			.await?;
	if has_space.is_some() && present.is_none() {
		sqlx::query(&format!("ALTER TABLE space ADD COLUMN {column}"))
			.execute(&mut *conn)
			.await?;
	}
	Ok(())
}

/// Migration 2: `content.kind_name`, nullable, with no backfill. Before this
/// no row carried a kind at all; the kind was derived from the file name on
/// every read. Rows identified from here on get `kind` and `kind_name` at
/// the content identity phase, and an extension that loads with kinds runs
/// one reidentification update by extension over the rows it can name.
async fn content_rows_name_their_kind(tx: &mut SqliteConnection) -> Result<()> {
	let present: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM pragma_table_info('content') WHERE name = 'kind_name'")
			.fetch_optional(&mut *tx)
			.await?;
	if present.is_none() {
		sqlx::query("ALTER TABLE content ADD COLUMN kind_name TEXT")
			.execute(&mut *tx)
			.await?;
	}
	let has_facet_file: Option<i64> = sqlx::query_scalar(
		"SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'facet_file'",
	)
	.fetch_optional(&mut *tx)
	.await?;
	if has_facet_file.is_some() {
		sqlx::query(FACET_FILE_EXTENSION_INDEX)
			.execute(&mut *tx)
			.await?;
	}
	sqlx::query("PRAGMA user_version = 2")
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Migration 1: rebuild `content` so that no record carries an integrity
/// hash its own bytes were never read for.
///
/// Before this, `sampled_hash` was unique, so every record with one sampled
/// hash shared one row, and an integrity hash read for one of them stood for
/// all of them. The store cannot tell which of those hashes are wrong, so
/// every row holding both hashes is demoted to a candidate: its integrity
/// hash is cleared and its uuid returns to the sampled derivation. A row with
/// an integrity hash and no sampled hash was only ever reached by the record
/// whose bytes produced it, so it stays confirmed; two such rows with one
/// hash merge. Rows no record points at are dropped, and a row with neither
/// hash goes with its records' `content_id` cleared, which re-queues them.
///
/// Every kept row keeps its `id`, so `record.content_id` still resolves. Tag
/// and overlay assertions anchored on a record whose row was demoted have
/// their content key rewritten to the candidate uuid, since the confirmed
/// uuid no longer names any row. That is the only change to assertion rows.
///
/// Runs with foreign keys off because `record.content_id` references the
/// table being dropped; the revision triggers on `content` go with the table
/// and are reinstalled by the open that runs this.
async fn content_rows_own_their_hash(conn: &mut SqliteConnection) -> Result<()> {
	rebuild_content(conn).await
}

/// Rows per insert statement: seven binds each, well under SQLite's limit.
const INSERT_BATCH: usize = 1000;

struct NewContent {
	id: i64,
	uuid: Uuid,
	candidate_uuid: Option<Uuid>,
	sampled_hash: Option<String>,
	integrity_hash: Option<String>,
	size: Option<i64>,
	kind: Option<i64>,
}

async fn insert_batch(tx: &mut SqliteConnection, batch: &[NewContent]) -> Result<()> {
	if batch.is_empty() {
		return Ok(());
	}
	let sql = format!(
		"INSERT INTO content_new (id, uuid, candidate_uuid, sampled_hash, integrity_hash, size, kind) VALUES {}",
		vec!["(?, ?, ?, ?, ?, ?, ?)"; batch.len()].join(", ")
	);
	let mut query = sqlx::query(&sql);
	for row in batch {
		query = query
			.bind(row.id)
			.bind(row.uuid)
			.bind(row.candidate_uuid)
			.bind(&row.sampled_hash)
			.bind(&row.integrity_hash)
			.bind(row.size)
			.bind(row.kind);
	}
	query.execute(tx).await?;
	Ok(())
}

#[derive(sqlx::FromRow)]
struct OldContent {
	id: i64,
	uuid: Uuid,
	sampled_hash: Option<String>,
	integrity_hash: Option<String>,
	size: Option<i64>,
	kind: Option<i64>,
}

async fn rebuild_content(tx: &mut SqliteConnection) -> Result<()> {
	let present: Option<i64> =
		sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'content'")
			.fetch_optional(&mut *tx)
			.await?;
	if present.is_none() {
		sqlx::query("PRAGMA user_version = 1")
			.execute(&mut *tx)
			.await?;
		return Ok(());
	}

	let rows: Vec<OldContent> = sqlx::query_as(
		"SELECT id, uuid, sampled_hash, integrity_hash, size, kind FROM content
		 WHERE id IN (SELECT content_id FROM record WHERE content_id IS NOT NULL)
		 ORDER BY id",
	)
	.fetch_all(&mut *tx)
	.await?;

	sqlx::query(&CONTENT_V1.replace("CREATE TABLE content", "CREATE TABLE content_new"))
		.execute(&mut *tx)
		.await?;

	// Rows are rewritten in batches of multi-row inserts: one statement per
	// row made a million-record store take about a minute, batched it takes
	// seconds. Merges and hashless rows are rare and handled one at a time.
	let mut confirmed: HashMap<String, i64> = HashMap::new();
	let mut batch: Vec<NewContent> = Vec::with_capacity(INSERT_BATCH);
	let mut kept = 0usize;
	let mut demoted = 0usize;
	let mut merged = 0usize;
	for row in &rows {
		let (uuid, candidate_uuid, integrity_hash) =
			match (row.sampled_hash.as_deref(), row.integrity_hash.as_deref()) {
				(Some(sampled), _) => (uuid_for(sampled), Some(uuid_for(sampled)), None),
				(None, Some(integrity)) => {
					if let Some(keep) = confirmed.get(integrity) {
						sqlx::query("UPDATE record SET content_id = ? WHERE content_id = ?")
							.bind(keep)
							.bind(row.id)
							.execute(&mut *tx)
							.await?;
						merged += 1;
						continue;
					}
					confirmed.insert(integrity.to_string(), row.id);
					(uuid_for(integrity), None, Some(integrity.to_string()))
				}
				(None, None) => {
					sqlx::query("UPDATE record SET content_id = NULL WHERE content_id = ?")
						.bind(row.id)
						.execute(&mut *tx)
						.await?;
					continue;
				}
			};
		kept += 1;
		if uuid != row.uuid {
			demoted += 1;
		}
		batch.push(NewContent {
			id: row.id,
			uuid,
			candidate_uuid,
			sampled_hash: row.sampled_hash.clone(),
			integrity_hash,
			size: row.size,
			kind: row.kind,
		});
		if batch.len() == INSERT_BATCH {
			insert_batch(&mut *tx, &batch).await?;
			batch.clear();
		}
	}
	insert_batch(&mut *tx, &batch).await?;

	// Assertions keyed by a uuid their record's row no longer carries take
	// the row's new uuid. Rows keep their ids, so old and new join on id.
	for table in ["tag_assertion", "record_overlay"] {
		sqlx::query(&format!(
			"UPDATE {table} SET content_uuid = (
				 SELECT cn.uuid FROM record r JOIN content_new cn ON cn.id = r.content_id
				 WHERE r.uuid = {table}.record_uuid)
			 WHERE content_uuid IS NOT NULL AND EXISTS (
				 SELECT 1 FROM record r
				 JOIN content c ON c.id = r.content_id
				 JOIN content_new cn ON cn.id = c.id
				 WHERE r.uuid = {table}.record_uuid
				 AND c.uuid = {table}.content_uuid AND cn.uuid IS NOT c.uuid)"
		))
		.execute(&mut *tx)
		.await?;
	}

	sqlx::query("DROP TABLE content").execute(&mut *tx).await?;
	sqlx::query("ALTER TABLE content_new RENAME TO content")
		.execute(&mut *tx)
		.await?;
	for sql in CONTENT_V1_INDEXES {
		sqlx::query(sql).execute(&mut *tx).await?;
	}
	sqlx::query("PRAGMA user_version = 1")
		.execute(&mut *tx)
		.await?;

	tracing::info!(
		kept,
		demoted,
		merged,
		"rebuilt content rows to carry their own integrity hash"
	);
	Ok(())
}

#[cfg(test)]
mod tests {
	//! Two opens that both read the old version before either takes the write
	//! lock. The hook that stops them there is compiled only for this crate's
	//! own unit tests, which is why this is not in `tests/backup.rs`.
	use std::collections::HashMap;
	use std::future::Future;
	use std::path::PathBuf;
	use std::sync::{Mutex, OnceLock};

	use tokio::sync::{mpsc, oneshot};
	use tokio::task::JoinHandle;

	use super::*;
	use crate::{filesystem_schema, pre_upgrade, SourceManager};

	const SOURCE: &str = "source-1";

	/// An open stopped before the write lock; sending lets it go on.
	type Stopped = oneshot::Sender<()>;

	fn gates() -> &'static Mutex<HashMap<PathBuf, mpsc::UnboundedSender<Stopped>>> {
		static GATES: OnceLock<Mutex<HashMap<PathBuf, mpsc::UnboundedSender<Stopped>>>> =
			OnceLock::new();
		GATES.get_or_init(Default::default)
	}

	/// Stop here if a test gates this store, until the test lets go.
	pub(super) async fn before_lock(db_path: &Path) {
		let gate = gates().lock().unwrap().get(db_path).cloned();
		if let Some(gate) = gate {
			let (release, released) = oneshot::channel();
			if gate.send(release).is_ok() {
				let _ = released.await;
			}
		}
	}

	/// Start an open and wait until it has read the old version and stopped.
	async fn start(
		stopped: &mut mpsc::UnboundedReceiver<Stopped>,
		open: impl Future<Output = Result<i64>> + Send + 'static,
	) -> (JoinHandle<Result<i64>>, Stopped) {
		let mut task = tokio::spawn(open);
		tokio::select! {
			release = stopped.recv() => (task, release.expect("gate")),
			ended = &mut task => panic!("the open ended before the write lock: {ended:?}"),
		}
	}

	async fn writer(sources: PathBuf) -> Result<i64> {
		let db = SourceManager::new(sources).open(SOURCE).await?;
		let version = db.schema_version();
		db.pool().close().await;
		Ok(version)
	}

	async fn reader(sources: PathBuf) -> Result<i64> {
		let db = SourceManager::new(sources).open_read_only(SOURCE).await?;
		let version = db.schema_version();
		db.pool().close().await;
		Ok(version)
	}

	/// T-BACKUP-CONCURRENT: a writer and a reader both find the store at 8.
	/// Whichever takes the lock first migrates it behind one backup; the other
	/// reads the version again under the lock, migrates nothing, and neither
	/// sees an error.
	#[tokio::test]
	async fn racing_opens_migrate_once() {
		for writer_first in [true, false] {
			let dir = tempfile::tempdir().expect("tempdir");
			let sources = dir.path().join("sources");
			let source_dir = sources.join(SOURCE);
			let db_path = source_dir.join("data.db");
			SourceManager::new(sources.clone())
				.create(SOURCE, &filesystem_schema())
				.await
				.expect("source created");
			let mut conn = SqliteConnectOptions::new()
				.filename(&db_path)
				.connect()
				.await
				.expect("raw connection");
			for sql in [
				"INSERT INTO record (uuid, type, title) VALUES (x'C0', 'file', 'a.bin')",
				"DROP TABLE identity_hold",
				"DROP TABLE identity_alias",
				"DROP TABLE identity_forward_pending",
				"PRAGMA user_version = 8",
			] {
				sqlx::query(sql).execute(&mut conn).await.expect(sql);
			}
			conn.close().await.expect("close");

			let (gate, mut stopped) = mpsc::unbounded_channel();
			gates().lock().unwrap().insert(db_path.clone(), gate);
			let (writing, release_writer) = start(&mut stopped, writer(sources.clone())).await;
			let (reading, release_reader) = start(&mut stopped, reader(sources.clone())).await;
			let ((first, release_first), (second, release_second)) = if writer_first {
				((writing, release_writer), (reading, release_reader))
			} else {
				((reading, release_reader), (writing, release_writer))
			};

			let manifest = pre_upgrade::manifest_path(&source_dir, SCHEMA_VERSION);
			assert!(!manifest.exists(), "neither open has taken the lock");
			release_first.send(()).expect("first is waiting");
			assert_eq!(first.await.unwrap().expect("first"), SCHEMA_VERSION);
			let backed_up = std::fs::read(&manifest).expect("the first open backed up");

			release_second.send(()).expect("second is waiting");
			assert_eq!(second.await.unwrap().expect("second"), SCHEMA_VERSION);
			gates().lock().unwrap().remove(&db_path);

			assert_eq!(
				std::fs::read(&manifest).expect("manifest"),
				backed_up,
				"the second open made no backup of its own"
			);
			let mut backups: Vec<String> = std::fs::read_dir(&source_dir)
				.expect("read dir")
				.flatten()
				.map(|entry| entry.file_name().to_string_lossy().to_string())
				.filter(|name| name.contains("pre-schema-") && !name.ends_with(".json"))
				.collect();
			backups.sort();
			assert_eq!(
				backups,
				vec![format!("data.pre-schema-{SCHEMA_VERSION}.db")]
			);
		}
	}
}
