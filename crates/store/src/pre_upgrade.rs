//! # The backup taken before a schema upgrade
//!
//! An upgrade that rewrites what a store holds is the one moment an older
//! build loses the ability to read it. So before [`crate::migrate`] writes
//! anything to a store below [`crate::migrate::SCHEMA_VERSION`], it takes a
//! copy here, proves the copy holds exactly what the store holds, and makes
//! it durable. Only then does the migration run, on the same connection,
//! inside the same write transaction that was open while the copy was
//! taken.
//!
//! The sequence, all while the migrating connection holds `BEGIN IMMEDIATE`:
//!
//! 1. Leftover temp files from a crashed attempt are removed. They are ours
//!    and never a published backup.
//! 2. The store is measured on the locked connection: every table's row
//!    count and an order-independent digest of its rows, the schema SQL,
//!    `user_version`, `_schema.schema_hash` and the revision. Nobody else can
//!    commit while the lock is held, so this is the state the copy must
//!    carry.
//! 3. Free space is checked against the store's size.
//! 4. An existing backup is reused only when its manifest verifies against
//!    the file and its measurement equals the one just taken. Anything else
//!    is renamed aside, never deleted and never overwritten.
//! 5. A second connection runs `VACUUM INTO` a unique temp sibling. In WAL
//!    mode that is a reader, so the write lock does not block it, and with no
//!    write pending its snapshot is step 2's state. The live database and its
//!    WAL are never copied as raw files.
//! 6. The copy is opened immutable and read-only, must pass
//!    `integrity_check`, and must measure exactly as step 2 did.
//! 7. The copy is fsynced, renamed into place and the directory fsynced;
//!    then the manifest is written the same way.
//!
//! Any failure returns [`Error::BackupFailed`]. The caller rolls back, so the
//! store keeps the version it started at, whatever that was.
//!
//! `decisions.db`, `text.db` and `vectors.db` sit beside `data.db` and are
//! not part of the copy. No migration writes them, and every row in them is
//! derived from bytes the origin holds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::error::{Error, Result};

/// The manifest layout this build writes and trusts.
pub const MANIFEST_FORMAT: u32 = 1;

/// The name shared by a backup, its manifest and its temp files.
pub fn backup_stem(target: i64) -> String {
	format!("data.pre-schema-{target}")
}

/// Where the published backup for an upgrade to `target` lives.
pub fn backup_path(dir: &Path, target: i64) -> PathBuf {
	dir.join(format!("{}.db", backup_stem(target)))
}

/// Where its manifest lives.
pub fn manifest_path(dir: &Path, target: i64) -> PathBuf {
	dir.join(format!("{}.manifest.json", backup_stem(target)))
}

/// Temp files start with a dot and the stem, so a crashed attempt's leftovers
/// are recognizable and never mistaken for a published file.
fn temp_prefix(target: i64) -> String {
	format!(".{}.", backup_stem(target))
}

/// One table's share of a measurement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMeasure {
	pub count: u64,
	/// An order-independent digest of the table's rows: the lane-wise sum of
	/// each row's blake3. `VACUUM` may renumber rowids and a collation may
	/// order equal-looking rows either way, so a digest over a sorted stream
	/// could differ between a store and a faithful copy of it.
	pub digest: String,
}

/// What a store holds, measured from inside one read snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
	pub user_version: i64,
	pub schema_hash: Option<String>,
	pub store_id: Option<Uuid>,
	pub revision: Option<i64>,
	/// blake3 over every `sqlite_master` row.
	pub schema_sql: String,
	pub tables: BTreeMap<String, TableMeasure>,
}

/// The record published beside a backup. A backup without one, or whose
/// file no longer matches it, is never trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
	pub format: u32,
	/// The version the store was about to be migrated to.
	pub target_version: i64,
	/// The store as it was copied, its starting `user_version` included.
	pub snapshot: Snapshot,
	pub file_blake3: String,
	pub file_len: u64,
	pub written_at_ms: i64,
}

fn quote_ident(name: &str) -> String {
	format!("\"{}\"", name.replace('"', "\"\""))
}

/// Measure the store `conn` reads. Run inside a transaction, every query
/// sees one snapshot.
pub async fn measure(conn: &mut SqliteConnection) -> Result<Snapshot> {
	let user_version: i64 = sqlx::query_scalar("PRAGMA user_version")
		.fetch_one(&mut *conn)
		.await?;

	let master: Vec<(String, String, String, Option<String>)> =
		sqlx::query_as("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
			.fetch_all(&mut *conn)
			.await?;
	let mut schema_sql = blake3::Hasher::new();
	for (kind, name, table, sql) in &master {
		for part in [kind.as_str(), name, table, sql.as_deref().unwrap_or("")] {
			schema_sql.update(part.as_bytes());
			schema_sql.update(&[0]);
		}
		schema_sql.update(b"\n");
	}

	// Virtual tables are measured through their shadow tables, which are
	// ordinary tables and listed here like any other.
	let names: Vec<(&str, bool)> = master
		.iter()
		.filter(|(kind, name, _, sql)| {
			kind == "table"
				&& !name.starts_with("sqlite_")
				&& !sql.as_deref().is_some_and(|sql| {
					sql.trim_start()
						.to_ascii_uppercase()
						.starts_with("CREATE VIRTUAL")
				})
		})
		.map(|(_, name, _, sql)| {
			let rowid = !sql
				.as_deref()
				.is_some_and(|sql| sql.to_ascii_uppercase().contains("WITHOUT ROWID"));
			(name.as_str(), rowid)
		})
		.collect();

	let mut tables = BTreeMap::new();
	for (name, rowid) in &names {
		tables.insert(name.to_string(), measure_table(conn, name, *rowid).await?);
	}
	let names: Vec<&str> = names.iter().map(|(name, _)| *name).collect();

	let schema_hash = if names.contains(&"_schema") {
		sqlx::query_scalar("SELECT schema_hash FROM _schema WHERE id = 1")
			.fetch_optional(&mut *conn)
			.await?
	} else {
		None
	};
	let (store_id, revision) = if names.contains(&"_revision") {
		let row: Option<(Uuid, i64)> =
			sqlx::query_as("SELECT store_id, value FROM _revision WHERE id = 1")
				.fetch_optional(&mut *conn)
				.await?;
		row.map_or((None, None), |(id, value)| (Some(id), Some(value)))
	} else {
		(None, None)
	};

	Ok(Snapshot {
		user_version,
		schema_hash,
		store_id,
		revision,
		schema_sql: schema_sql.finalize().to_hex().to_string(),
		tables,
	})
}

/// Rows read per page while measuring a rowid table.
const MEASURE_PAGE: i64 = 4096;

/// Rows are read in pages of `fetch_all` rather than through a stream: a
/// row stream held across awaits makes every caller's future lose `Send`
/// (sqlx's executor lifetimes do not generalize), and the open path is
/// spawned onto the runtime. A rowid table is paged by rowid, so memory
/// stays bounded; a `WITHOUT ROWID` table is read in one go.
async fn measure_table(
	conn: &mut SqliteConnection,
	table: &str,
	rowid: bool,
) -> Result<TableMeasure> {
	let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
		.bind(table)
		.fetch_all(&mut *conn)
		.await?;
	if columns.is_empty() {
		return Ok(TableMeasure {
			count: 0,
			digest: lanes_hex(&[0; 4]),
		});
	}
	// `quote` renders every value, blobs included, as SQL text that is exact
	// for the storage class it reads.
	let row = columns
		.iter()
		.map(|column| format!("quote({})", quote_ident(column)))
		.collect::<Vec<_>>()
		.join(" || ',' || ");
	let mut lanes = [0u64; 4];
	let mut count = 0u64;
	let mut fold = |text: &str| {
		let mut hasher = blake3::Hasher::new();
		hasher.update(table.as_bytes());
		hasher.update(&[0]);
		hasher.update(text.as_bytes());
		let hash = hasher.finalize();
		for (lane, chunk) in lanes.iter_mut().zip(hash.as_bytes().chunks_exact(8)) {
			let mut word = [0u8; 8];
			word.copy_from_slice(chunk);
			*lane = lane.wrapping_add(u64::from_le_bytes(word));
		}
		count += 1;
	};

	if rowid {
		let sql = format!(
			"SELECT _rowid_, {row} FROM {} WHERE _rowid_ > ? ORDER BY _rowid_ LIMIT ?",
			quote_ident(table)
		);
		let mut after = i64::MIN;
		loop {
			let page: Vec<(i64, String)> = sqlx::query_as(&sql)
				.bind(after)
				.bind(MEASURE_PAGE)
				.fetch_all(&mut *conn)
				.await?;
			for (_, text) in &page {
				fold(text);
			}
			match page.last() {
				Some((last, _)) if page.len() as i64 == MEASURE_PAGE => after = *last,
				_ => break,
			}
		}
	} else {
		let sql = format!("SELECT {row} FROM {}", quote_ident(table));
		let rows: Vec<String> = sqlx::query_scalar(&sql).fetch_all(&mut *conn).await?;
		for text in &rows {
			fold(text);
		}
	}
	Ok(TableMeasure {
		count,
		digest: lanes_hex(&lanes),
	})
}

fn lanes_hex(lanes: &[u64; 4]) -> String {
	lanes.iter().map(|lane| format!("{lane:016x}")).collect()
}

/// Make sure a verified backup of the store at `db_path` exists before it is
/// migrated from `start` to `target`. `conn` must hold the store's write
/// lock and stay inside the same transaction until the migration commits.
pub(crate) async fn secure(
	conn: &mut SqliteConnection,
	db_path: &Path,
	start: i64,
	target: i64,
) -> Result<()> {
	let dir = db_path
		.parent()
		.ok_or_else(|| Error::BackupFailed(format!("{} has no directory", db_path.display())))?;

	pre_clean(dir, target);

	let snapshot = measure(conn).await.map_err(backup_failed)?;
	if snapshot.user_version != start {
		return Err(Error::BackupFailed(format!(
			"store reads version {} inside the lock, expected {start}",
			snapshot.user_version
		)));
	}

	let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
		.fetch_one(&mut *conn)
		.await
		.map_err(|e| backup_failed(e.into()))?;
	let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
		.fetch_one(&mut *conn)
		.await
		.map_err(|e| backup_failed(e.into()))?;
	check_space(
		dir,
		u64::try_from(page_count.saturating_mul(page_size)).unwrap_or(0),
	)?;

	if reuse_existing(dir, target, &snapshot).await? {
		tracing::info!(dir = %dir.display(), start, target, "reusing verified pre-upgrade backup");
		return Ok(());
	}

	let temp = dir.join(format!("{}{}.tmp", temp_prefix(target), Uuid::new_v4()));
	let made = make(db_path, dir, &temp, &snapshot, target).await;
	if made.is_err() {
		remove_temp(&temp);
	}
	made
}

fn backup_failed(error: Error) -> Error {
	match error {
		Error::BackupFailed(_) => error,
		other => Error::BackupFailed(other.to_string()),
	}
}

fn io_failed(what: &str, error: std::io::Error) -> Error {
	Error::BackupFailed(format!("{what}: {error}"))
}

/// Remove a temp copy and whatever journal SQLite left beside it.
fn remove_temp(temp: &Path) {
	for suffix in ["", "-journal", "-wal", "-shm"] {
		let mut path = temp.as_os_str().to_owned();
		path.push(suffix);
		let _ = std::fs::remove_file(PathBuf::from(path));
	}
}

/// Delete temp files a crashed attempt left behind. Best effort: a file that
/// cannot be removed only costs space, and its name can never be confused
/// with a published backup.
fn pre_clean(dir: &Path, target: i64) {
	let prefix = temp_prefix(target);
	let Ok(entries) = std::fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let name = entry.file_name();
		let name = name.to_string_lossy();
		if name.starts_with(&prefix) && name.contains(".tmp") {
			match std::fs::remove_file(entry.path()) {
				Ok(()) => tracing::info!(file = %name, "removed a leftover pre-upgrade temp file"),
				Err(error) => {
					tracing::warn!(file = %name, %error, "could not remove a leftover pre-upgrade temp file")
				}
			}
		}
	}
}

/// Room for the copy: 1.2 times the store plus 64 MiB. Skipped where free
/// space cannot be read; the copy's own error handling still aborts.
fn check_space(dir: &Path, store_bytes: u64) -> Result<()> {
	let need = store_bytes
		.saturating_add(store_bytes / 5)
		.saturating_add(64 << 20);
	let have = testing::free_space_override(dir).or_else(|| free_bytes(dir));
	match have {
		Some(have) if have < need => Err(Error::BackupFailed(format!(
			"insufficient space: need {need}, have {have}"
		))),
		_ => Ok(()),
	}
}

#[cfg(unix)]
fn free_bytes(dir: &Path) -> Option<u64> {
	use std::os::unix::ffi::OsStrExt;
	let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
	let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
	// SAFETY: `path` is NUL-terminated and `stat` is a valid out pointer.
	if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
		return None;
	}
	#[allow(clippy::useless_conversion)]
	let (available, fragment) = (u64::from(stat.f_bavail), u64::from(stat.f_frsize));
	Some(available.saturating_mul(fragment))
}

#[cfg(not(unix))]
fn free_bytes(_dir: &Path) -> Option<u64> {
	None
}

enum Existing {
	Reusable,
	Stale,
	Unverified(String),
}

/// Decide what to do with a backup already in place. Returns whether it can
/// stand for this upgrade; any other file is renamed aside first.
async fn reuse_existing(dir: &Path, target: i64, snapshot: &Snapshot) -> Result<bool> {
	let file = backup_path(dir, target);
	let manifest = manifest_path(dir, target);
	let (has_file, has_manifest) = (file.exists(), manifest.exists());
	if !has_file && !has_manifest {
		return Ok(false);
	}

	let verdict = if has_file && has_manifest {
		judge(&file, &manifest, target, snapshot).await
	} else {
		Existing::Unverified("a backup and its manifest were not both published".into())
	};
	match verdict {
		Existing::Reusable => Ok(true),
		Existing::Stale => {
			tracing::info!(dir = %dir.display(), "pre-upgrade backup predates the store's current state; keeping it aside");
			set_aside(dir, target, "superseded")?;
			Ok(false)
		}
		Existing::Unverified(why) => {
			tracing::warn!(dir = %dir.display(), why, "pre-upgrade backup failed verification; keeping it aside");
			set_aside(dir, target, "unverified")?;
			Ok(false)
		}
	}
}

async fn judge(file: &Path, manifest: &Path, target: i64, snapshot: &Snapshot) -> Existing {
	let manifest: Manifest = match std::fs::read(manifest)
		.map_err(Error::from)
		.and_then(|bytes| serde_json::from_slice(&bytes).map_err(Error::from))
	{
		Ok(manifest) => manifest,
		Err(error) => return Existing::Unverified(format!("manifest unreadable: {error}")),
	};
	if manifest.format != MANIFEST_FORMAT || manifest.target_version != target {
		return Existing::Unverified("manifest names another format or target".into());
	}
	match hash_file(file) {
		Ok((hash, len)) if hash == manifest.file_blake3 && len == manifest.file_len => {}
		Ok(_) => return Existing::Unverified("file does not match its manifest".into()),
		Err(error) => return Existing::Unverified(format!("file unreadable: {error}")),
	}
	match integrity(file).await {
		Ok(true) => {}
		Ok(false) => return Existing::Unverified("integrity_check failed".into()),
		Err(error) => return Existing::Unverified(format!("integrity_check failed: {error}")),
	}
	if manifest.snapshot == *snapshot {
		Existing::Reusable
	} else {
		Existing::Stale
	}
}

/// Rename the published backup and its manifest out of the way under a name
/// no other file has. Nothing is deleted.
fn set_aside(dir: &Path, target: i64, kind: &str) -> Result<()> {
	let stem = backup_stem(target);
	let suffix = format!(
		"{kind}-{}-{}",
		now_ms(),
		&Uuid::new_v4().simple().to_string()[..8]
	);
	let moves = [
		(
			backup_path(dir, target),
			dir.join(format!("{stem}.{suffix}.db")),
		),
		(
			manifest_path(dir, target),
			dir.join(format!("{stem}.{suffix}.manifest.json")),
		),
	];
	for (from, to) in moves {
		if !from.exists() {
			continue;
		}
		if to.exists() {
			return Err(Error::BackupFailed(format!(
				"{} already exists; refusing to overwrite it",
				to.display()
			)));
		}
		std::fs::rename(&from, &to).map_err(|e| io_failed("setting a backup aside", e))?;
	}
	sync_dir(dir).map_err(|e| io_failed("syncing the directory", e))
}

async fn make(
	db_path: &Path,
	dir: &Path,
	temp: &Path,
	snapshot: &Snapshot,
	target: i64,
) -> Result<()> {
	testing::check(dir, testing::Fault::Copy)?;
	vacuum_into(db_path, temp).await?;

	testing::check(dir, testing::Fault::Verify)?;
	verify(temp, snapshot).await?;

	testing::check(dir, testing::Fault::Fsync)?;
	sync_file(temp).map_err(|e| io_failed("syncing the backup", e))?;

	testing::check(dir, testing::Fault::Rename)?;
	let file = backup_path(dir, target);
	publish(temp, &file, dir)?;

	let (file_blake3, file_len) =
		hash_file(&file).map_err(|e| io_failed("hashing the published backup", e))?;
	let manifest = Manifest {
		format: MANIFEST_FORMAT,
		target_version: target,
		snapshot: snapshot.clone(),
		file_blake3,
		file_len,
		written_at_ms: now_ms(),
	};
	testing::check(dir, testing::Fault::Manifest)?;
	let manifest_temp = dir.join(format!(
		"{}manifest.{}.tmp",
		temp_prefix(target),
		Uuid::new_v4()
	));
	let written = std::fs::write(&manifest_temp, serde_json::to_vec_pretty(&manifest)?)
		.and_then(|()| sync_file(&manifest_temp))
		.map_err(|e| io_failed("writing the manifest", e))
		.and_then(|()| publish(&manifest_temp, &manifest_path(dir, target), dir));
	if written.is_err() {
		let _ = std::fs::remove_file(&manifest_temp);
	}
	written?;

	tracing::info!(backup = %file.display(), user_version = snapshot.user_version, target, "pre-upgrade backup written and verified");
	Ok(())
}

/// Copy the store through SQLite on a connection of its own. The migrating
/// connection's write lock does not block it: in WAL mode `VACUUM INTO` is a
/// reader.
async fn vacuum_into(db_path: &Path, temp: &Path) -> Result<()> {
	let mut reader = SqliteConnectOptions::new()
		.filename(db_path)
		.read_only(true)
		.busy_timeout(std::time::Duration::from_secs(5))
		.connect()
		.await
		.map_err(|e| Error::BackupFailed(format!("opening the copy connection: {e}")))?;
	let target = temp
		.to_str()
		.ok_or_else(|| Error::BackupFailed(format!("{} is not UTF-8", temp.display())))?
		.to_string();
	let copied = sqlx::query("VACUUM INTO ?")
		.bind(target)
		.execute(&mut reader)
		.await
		.map_err(|e| Error::BackupFailed(format!("VACUUM INTO: {e}")));
	let _ = reader.close().await;
	copied.map(|_| ())
}

async fn open_immutable(path: &Path) -> Result<SqliteConnection> {
	Ok(SqliteConnectOptions::new()
		.filename(path)
		.read_only(true)
		.immutable(true)
		.connect()
		.await?)
}

async fn integrity(path: &Path) -> Result<bool> {
	let mut conn = open_immutable(path).await?;
	let result: Result<String> = sqlx::query_scalar("PRAGMA integrity_check")
		.fetch_one(&mut conn)
		.await
		.map_err(Error::from);
	let _ = conn.close().await;
	Ok(result? == "ok")
}

/// The copy must pass `integrity_check` and measure exactly as the store
/// did while it was locked.
async fn verify(temp: &Path, snapshot: &Snapshot) -> Result<()> {
	if !integrity(temp).await.map_err(backup_failed)? {
		return Err(Error::BackupFailed("copy failed integrity_check".into()));
	}
	let mut conn = open_immutable(temp).await.map_err(backup_failed)?;
	let measured = measure(&mut conn).await;
	let _ = conn.close().await;
	let measured = measured.map_err(backup_failed)?;
	if measured != *snapshot {
		let differing: Vec<&String> = snapshot
			.tables
			.iter()
			.filter(|(name, measure)| measured.tables.get(*name) != Some(*measure))
			.map(|(name, _)| name)
			.collect();
		return Err(Error::BackupFailed(format!(
			"copy does not match the locked store (tables differing: {differing:?})"
		)));
	}
	Ok(())
}

/// Rename `temp` to `published`, refusing to replace an existing file, then
/// make the rename durable.
fn publish(temp: &Path, published: &Path, dir: &Path) -> Result<()> {
	if published.exists() {
		return Err(Error::BackupFailed(format!(
			"{} already exists; refusing to overwrite it",
			published.display()
		)));
	}
	std::fs::rename(temp, published).map_err(|e| io_failed("publishing the backup", e))?;
	sync_dir(dir).map_err(|e| io_failed("syncing the directory", e))
}

fn sync_file(path: &Path) -> std::io::Result<()> {
	std::fs::OpenOptions::new()
		.read(true)
		.write(true)
		.open(path)?
		.sync_all()
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
	std::fs::File::open(dir)?.sync_all()
}

/// Windows has no handle to fsync a directory through; a rename is durable
/// once the volume flushes its metadata.
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
	Ok(())
}

fn hash_file(path: &Path) -> std::io::Result<(String, u64)> {
	let mut file = std::fs::File::open(path)?;
	let mut hasher = blake3::Hasher::new();
	let len = std::io::copy(&mut file, &mut hasher)?;
	Ok((hasher.finalize().to_hex().to_string(), len))
}

fn now_ms() -> i64 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
		.unwrap_or(0)
}

/// Seams for the upgrade tests: a fault at one step, a free-space reading,
/// and a pause while the write lock is held. Keyed by the store's directory,
/// so tests running side by side never see each other's settings. Nothing
/// outside tests sets them; unset, each check is one map lookup per upgrade.
#[doc(hidden)]
pub mod testing {
	use std::collections::HashMap;
	use std::path::{Path, PathBuf};
	use std::sync::{Mutex, OnceLock};

	use tokio::sync::oneshot;

	use crate::error::{Error, Result};

	/// A step that can be made to fail.
	#[derive(Debug, Clone, Copy, PartialEq, Eq)]
	pub enum Fault {
		Copy,
		Verify,
		Fsync,
		Rename,
		Manifest,
	}

	struct Pause {
		reached: oneshot::Sender<()>,
		release: oneshot::Receiver<()>,
	}

	#[derive(Default)]
	struct Seams {
		faults: HashMap<PathBuf, Fault>,
		free_space: HashMap<PathBuf, u64>,
		pauses: HashMap<PathBuf, Pause>,
	}

	fn seams() -> &'static Mutex<Seams> {
		static SEAMS: OnceLock<Mutex<Seams>> = OnceLock::new();
		SEAMS.get_or_init(Default::default)
	}

	fn with<T>(f: impl FnOnce(&mut Seams) -> T) -> T {
		let mut guard = seams()
			.lock()
			.unwrap_or_else(|poisoned| poisoned.into_inner());
		f(&mut guard)
	}

	/// Fail the next upgrade of the store in `dir` at `fault`.
	pub fn inject(dir: &Path, fault: Fault) {
		with(|s| s.faults.insert(dir.to_path_buf(), fault));
	}

	/// Report `bytes` free for `dir` instead of asking the volume.
	pub fn set_free_space(dir: &Path, bytes: u64) {
		with(|s| s.free_space.insert(dir.to_path_buf(), bytes));
	}

	/// Remove every seam set for `dir`.
	pub fn clear(dir: &Path) {
		with(|s| {
			s.faults.remove(dir);
			s.free_space.remove(dir);
			s.pauses.remove(dir);
		});
	}

	/// Stop the next upgrade of the store in `dir` right after it takes the
	/// write lock. The first receiver fires when it is there; sending on the
	/// returned sender lets it go on.
	pub fn pause_when_locked(dir: &Path) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
		let (reached_tx, reached_rx) = oneshot::channel();
		let (release_tx, release_rx) = oneshot::channel();
		with(|s| {
			s.pauses.insert(
				dir.to_path_buf(),
				Pause {
					reached: reached_tx,
					release: release_rx,
				},
			)
		});
		(reached_rx, release_tx)
	}

	pub(crate) fn check(dir: &Path, step: Fault) -> Result<()> {
		if with(|s| s.faults.get(dir) == Some(&step)) {
			return Err(Error::BackupFailed(format!("injected fault at {step:?}")));
		}
		Ok(())
	}

	pub(crate) fn free_space_override(dir: &Path) -> Option<u64> {
		with(|s| s.free_space.get(dir).copied())
	}

	pub(crate) async fn locked(dir: &Path) {
		let Some(pause) = with(|s| s.pauses.remove(dir)) else {
			return;
		};
		let _ = pause.reached.send(());
		let _ = pause.release.await;
	}
}
