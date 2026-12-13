//! Local upload state, one SQLite file per drive.
//!
//! Nothing here is needed for correctness. Objects are named by their
//! bytes, so a run that lost this file recomputes names and the store's
//! existence checks skip what already landed. The state saves rereading and
//! resealing unchanged files, keeps a resumed file on the same file key so
//! its chunks keep their names, and carries the change-log cursor.
//!
//! The schema has its own version in `PRAGMA user_version`. It never shares
//! a number with the library or source store migrations.
//!
//! File keys are kept sealed under a local subkey of the drive key of their
//! epoch, so this file alone does not expose them. Confirmed hashes stay in
//! this file and never leave the device.

use std::{path::Path, str::FromStr};

use chacha20poly1305::{
	aead::{Aead, KeyInit, Payload},
	XChaCha20Poly1305, XNonce,
};
use sqlx::{
	sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
	Row, SqlitePool,
};
use zeroize::Zeroizing;

use sd_backup_format::{
	entropy::{random, OsEntropy},
	ids::{ContentHash, Epoch, FileVersionId, ObjectName, Version},
	keys::{FileKey, Keyring},
};

use crate::{
	drive::ListCheckpoint,
	error::{BackupError, Result},
};

/// The version of this file's schema.
pub const STATE_SCHEMA: i64 = 1;

/// Context string of the local subkey that seals file keys at rest. It is
/// local to this engine and never appears in the drive.
const LOCAL_FILE_KEY_CONTEXT: &str = "spacedrive backup local file-key-at-rest v1";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS backup_state (
	key   TEXT PRIMARY KEY,
	value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS backup_file (
	path            TEXT PRIMARY KEY,
	size            INTEGER NOT NULL,
	mtime_ns        INTEGER NOT NULL,
	mode            INTEGER NOT NULL,
	confirmed_hash  BLOB NOT NULL,
	file_version_id BLOB NOT NULL,
	file_key        BLOB NOT NULL,
	manifest_name   BLOB NOT NULL,
	epoch           INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_backup_file_hash ON backup_file(confirmed_hash);
CREATE TABLE IF NOT EXISTS backup_pending (
	path            TEXT PRIMARY KEY,
	size            INTEGER NOT NULL,
	mtime_ns        INTEGER NOT NULL,
	file_version_id BLOB NOT NULL,
	file_key        BLOB NOT NULL,
	epoch           INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS backup_upload (
	name        BLOB PRIMARY KEY,
	uploaded_ms INTEGER NOT NULL
);
";

/// One file as the last commit by this device left it.
#[derive(Clone)]
pub struct FileRow {
	pub path: String,
	pub size: u64,
	pub mtime_ns: i64,
	pub mode: u32,
	pub confirmed_hash: ContentHash,
	pub file_version_id: FileVersionId,
	pub file_key: FileKey,
	pub manifest: ObjectName,
	pub epoch: Epoch,
}

/// A file whose upload started and has not committed.
#[derive(Clone)]
pub struct PendingRow {
	pub size: u64,
	pub mtime_ns: i64,
	pub file_version_id: FileVersionId,
	pub file_key: FileKey,
	pub epoch: Epoch,
}

/// Run-level values kept between runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cursor {
	pub last_root_version: u32,
	pub last_root_name: Option<String>,
	pub last_event_seq: i64,
	pub authority_epoch_seen: u64,
	/// Unix milliseconds of the last full reconcile, 0 for never.
	pub last_reconcile_ms: i64,
}

pub struct State {
	pool: SqlitePool,
	keyring: Keyring,
}

fn state_err(what: &str) -> BackupError {
	BackupError::State(what.into())
}

fn arr<const N: usize>(bytes: Vec<u8>) -> Result<[u8; N]> {
	bytes
		.try_into()
		.map_err(|_| state_err("stored value has the wrong length"))
}

impl State {
	/// Opens or creates the state file at `path`.
	pub async fn open(path: &Path, keyring: Keyring) -> Result<Self> {
		if let Some(dir) = path.parent() {
			tokio::fs::create_dir_all(dir).await?;
		}
		let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))?
			.create_if_missing(true)
			.journal_mode(SqliteJournalMode::Wal)
			.pragma("journal_size_limit", "67108864")
			.pragma("wal_autocheckpoint", "1000");
		let pool = SqlitePoolOptions::new()
			.max_connections(1)
			.connect_with(options)
			.await?;
		Self::init(pool, keyring).await
	}

	/// A state that lives only in memory, for tests.
	pub async fn in_memory(keyring: Keyring) -> Result<Self> {
		let pool = SqlitePoolOptions::new()
			.max_connections(1)
			.connect("sqlite::memory:")
			.await?;
		Self::init(pool, keyring).await
	}

	async fn init(pool: SqlitePool, keyring: Keyring) -> Result<Self> {
		let version: i64 = sqlx::query_scalar("PRAGMA user_version")
			.fetch_one(&pool)
			.await?;
		if version > STATE_SCHEMA {
			return Err(state_err("state file is from a newer engine"));
		}
		sqlx::raw_sql(SCHEMA).execute(&pool).await?;
		sqlx::raw_sql(&format!("PRAGMA user_version = {STATE_SCHEMA}"))
			.execute(&pool)
			.await?;
		Ok(Self { pool, keyring })
	}

	/// Replaces the keyring used to seal file keys, after a rotation.
	pub fn set_keyring(&mut self, keyring: Keyring) {
		self.keyring = keyring;
	}

	fn seal_key(&self, epoch: Epoch, key: &FileKey) -> Result<Vec<u8>> {
		let local = local_key(&self.keyring, epoch)?;
		let nonce: [u8; 24] = random(&mut OsEntropy);
		let ct = XChaCha20Poly1305::new(local.as_ref().into())
			.encrypt(
				XNonce::from_slice(&nonce),
				Payload {
					msg: key.expose(),
					aad: &epoch.0.to_be_bytes(),
				},
			)
			.map_err(|_| state_err("sealing a file key"))?;
		Ok([nonce.as_slice(), &ct].concat())
	}

	fn open_key(&self, epoch: Epoch, sealed: &[u8]) -> Result<FileKey> {
		if sealed.len() < 24 + 16 {
			return Err(state_err("sealed file key is too short"));
		}
		let local = local_key(&self.keyring, epoch)?;
		let raw = Zeroizing::new(
			XChaCha20Poly1305::new(local.as_ref().into())
				.decrypt(
					XNonce::from_slice(&sealed[..24]),
					Payload {
						msg: &sealed[24..],
						aad: &epoch.0.to_be_bytes(),
					},
				)
				.map_err(|_| state_err("a sealed file key does not open"))?,
		);
		Ok(FileKey::from_bytes(arr(raw.to_vec())?))
	}

	pub async fn cursor(&self) -> Result<Cursor> {
		let rows = sqlx::query("SELECT key, value FROM backup_state")
			.fetch_all(&self.pool)
			.await?;
		let mut cursor = Cursor::default();
		for row in rows {
			let key: String = row.get(0);
			let value: String = row.get(1);
			let num = || value.parse::<i64>().unwrap_or(0);
			match key.as_str() {
				"last_root_version" => cursor.last_root_version = num() as u32,
				"last_root_name" => cursor.last_root_name = Some(value.clone()),
				"last_event_seq" => cursor.last_event_seq = num(),
				"authority_epoch_seen" => cursor.authority_epoch_seen = num() as u64,
				"last_reconcile_ms" => cursor.last_reconcile_ms = num(),
				_ => {}
			}
		}
		Ok(cursor)
	}

	pub async fn set_cursor(&self, cursor: &Cursor) -> Result<()> {
		let mut tx = self.pool.begin().await?;
		let mut pairs = vec![
			("last_root_version", cursor.last_root_version.to_string()),
			("last_event_seq", cursor.last_event_seq.to_string()),
			(
				"authority_epoch_seen",
				cursor.authority_epoch_seen.to_string(),
			),
			("last_reconcile_ms", cursor.last_reconcile_ms.to_string()),
		];
		if let Some(name) = &cursor.last_root_name {
			pairs.push(("last_root_name", name.clone()));
		}
		for (key, value) in pairs {
			sqlx::query("INSERT OR REPLACE INTO backup_state (key, value) VALUES (?, ?)")
				.bind(key)
				.bind(value)
				.execute(&mut *tx)
				.await?;
		}
		tx.commit().await?;
		Ok(())
	}

	/// The latest device list version this device verified, if any.
	pub async fn list_checkpoint(&self) -> Result<Option<ListCheckpoint>> {
		let rows = sqlx::query(
			"SELECT key, value FROM backup_state WHERE key IN ('list_version', 'list_name')",
		)
		.fetch_all(&self.pool)
		.await?;
		let (mut version, mut name) = (None, None);
		for row in rows {
			let key: String = row.get(0);
			let value: String = row.get(1);
			match key.as_str() {
				"list_version" => {
					version = Some(
						value
							.parse::<u32>()
							.map_err(|_| state_err("list_version"))?,
					)
				}
				_ => name = Some(ObjectName::parse(&value).map_err(|_| state_err("list_name"))?),
			}
		}
		match (version, name) {
			(Some(version), Some(name)) => Ok(Some(ListCheckpoint {
				version: Version(version),
				name,
			})),
			(None, None) => Ok(None),
			_ => Err(state_err("device list checkpoint")),
		}
	}

	/// Records a verified device list version. Callers pass only a version
	/// that descends from the stored one, so this never moves it back.
	pub async fn set_list_checkpoint(&self, checkpoint: &ListCheckpoint) -> Result<()> {
		if let Some(current) = self.list_checkpoint().await? {
			if current.version > checkpoint.version {
				return Ok(());
			}
		}
		let mut tx = self.pool.begin().await?;
		for (key, value) in [
			("list_version", checkpoint.version.0.to_string()),
			("list_name", checkpoint.name.to_string()),
		] {
			sqlx::query("INSERT OR REPLACE INTO backup_state (key, value) VALUES (?, ?)")
				.bind(key)
				.bind(value)
				.execute(&mut *tx)
				.await?;
		}
		tx.commit().await?;
		Ok(())
	}

	fn file_row(&self, row: &sqlx::sqlite::SqliteRow) -> Result<FileRow> {
		let epoch = Epoch(row.get::<i64, _>("epoch") as u32);
		Ok(FileRow {
			path: row.get("path"),
			size: row.get::<i64, _>("size") as u64,
			mtime_ns: row.get("mtime_ns"),
			mode: row.get::<i64, _>("mode") as u32,
			confirmed_hash: ContentHash(arr(row.get("confirmed_hash"))?),
			file_version_id: FileVersionId(arr(row.get("file_version_id"))?),
			file_key: self.open_key(epoch, &row.get::<Vec<u8>, _>("file_key"))?,
			manifest: ObjectName::from_bytes(arr(row.get("manifest_name"))?),
			epoch,
		})
	}

	pub async fn file(&self, path: &str) -> Result<Option<FileRow>> {
		let row = sqlx::query("SELECT * FROM backup_file WHERE path = ?")
			.bind(path)
			.fetch_optional(&self.pool)
			.await?;
		row.map(|r| self.file_row(&r)).transpose()
	}

	/// Every committed file, for a reconcile.
	pub async fn files(&self) -> Result<Vec<(String, u64, i64, u32)>> {
		let rows = sqlx::query("SELECT path, size, mtime_ns, mode FROM backup_file")
			.fetch_all(&self.pool)
			.await?;
		Ok(rows
			.into_iter()
			.map(|r| {
				(
					r.get::<String, _>(0),
					r.get::<i64, _>(1) as u64,
					r.get::<i64, _>(2),
					r.get::<i64, _>(3) as u32,
				)
			})
			.collect())
	}

	/// A committed file with this Confirmed hash, for copy by reference.
	pub async fn by_hash(&self, hash: &ContentHash) -> Result<Option<FileRow>> {
		let rows = sqlx::query("SELECT * FROM backup_file WHERE confirmed_hash = ?")
			.bind(hash.0.as_slice())
			.fetch_all(&self.pool)
			.await?;
		for row in rows {
			// A key sealed under an epoch this keyring lost cannot be reused.
			if let Ok(file) = self.file_row(&row) {
				return Ok(Some(file));
			}
		}
		Ok(None)
	}

	pub async fn put_file(&self, row: &FileRow) -> Result<()> {
		sqlx::query(
			"INSERT OR REPLACE INTO backup_file
			 (path, size, mtime_ns, mode, confirmed_hash, file_version_id, file_key, manifest_name, epoch)
			 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
		)
		.bind(&row.path)
		.bind(row.size as i64)
		.bind(row.mtime_ns)
		.bind(row.mode as i64)
		.bind(row.confirmed_hash.0.as_slice())
		.bind(row.file_version_id.0.as_slice())
		.bind(self.seal_key(row.epoch, &row.file_key)?)
		.bind(row.manifest.as_bytes().as_slice())
		.bind(row.epoch.0 as i64)
		.execute(&self.pool)
		.await?;
		sqlx::query("DELETE FROM backup_pending WHERE path = ?")
			.bind(&row.path)
			.execute(&self.pool)
			.await?;
		Ok(())
	}

	pub async fn remove_file(&self, path: &str) -> Result<()> {
		sqlx::query("DELETE FROM backup_file WHERE path = ?")
			.bind(path)
			.execute(&self.pool)
			.await?;
		Ok(())
	}

	pub async fn pending(&self, path: &str) -> Result<Option<PendingRow>> {
		let Some(row) = sqlx::query("SELECT * FROM backup_pending WHERE path = ?")
			.bind(path)
			.fetch_optional(&self.pool)
			.await?
		else {
			return Ok(None);
		};
		let epoch = Epoch(row.get::<i64, _>("epoch") as u32);
		Ok(Some(PendingRow {
			size: row.get::<i64, _>("size") as u64,
			mtime_ns: row.get("mtime_ns"),
			file_version_id: FileVersionId(arr(row.get("file_version_id"))?),
			file_key: self.open_key(epoch, &row.get::<Vec<u8>, _>("file_key"))?,
			epoch,
		}))
	}

	/// Records a file key before any chunk under it is uploaded, so a run
	/// that dies midway resumes with the same chunk names.
	pub async fn put_pending(&self, path: &str, row: &PendingRow) -> Result<()> {
		sqlx::query(
			"INSERT OR REPLACE INTO backup_pending
			 (path, size, mtime_ns, file_version_id, file_key, epoch) VALUES (?, ?, ?, ?, ?, ?)",
		)
		.bind(path)
		.bind(row.size as i64)
		.bind(row.mtime_ns)
		.bind(row.file_version_id.0.as_slice())
		.bind(self.seal_key(row.epoch, &row.file_key)?)
		.bind(row.epoch.0 as i64)
		.execute(&self.pool)
		.await?;
		Ok(())
	}

	/// Remembers an uploaded object and when, so a commit long after the
	/// first upload knows what to re-check.
	pub async fn note_uploads(&self, names: &[ObjectName], now_ms: i64) -> Result<()> {
		let mut tx = self.pool.begin().await?;
		for name in names {
			sqlx::query("INSERT OR IGNORE INTO backup_upload (name, uploaded_ms) VALUES (?, ?)")
				.bind(name.as_bytes().as_slice())
				.bind(now_ms)
				.execute(&mut *tx)
				.await?;
		}
		tx.commit().await?;
		Ok(())
	}

	/// The uploads not yet covered by a commit, and the oldest one's time.
	pub async fn uploads(&self) -> Result<(Vec<ObjectName>, Option<i64>)> {
		let rows = sqlx::query("SELECT name, uploaded_ms FROM backup_upload")
			.fetch_all(&self.pool)
			.await?;
		let mut oldest: Option<i64> = None;
		let mut names = Vec::with_capacity(rows.len());
		for row in rows {
			names.push(ObjectName::from_bytes(arr(row.get(0))?));
			let at: i64 = row.get(1);
			oldest = Some(oldest.map_or(at, |o| o.min(at)));
		}
		Ok((names, oldest))
	}

	pub async fn clear_uploads(&self) -> Result<()> {
		sqlx::query("DELETE FROM backup_upload")
			.execute(&self.pool)
			.await?;
		Ok(())
	}

	/// Drops every planning row, keeping nothing but the schema. Used when
	/// the drive's head no longer matches what this state describes.
	pub async fn reset(&self) -> Result<()> {
		sqlx::raw_sql(
			"DELETE FROM backup_file; DELETE FROM backup_pending; DELETE FROM backup_upload; DELETE FROM backup_state;",
		)
		.execute(&self.pool)
		.await?;
		Ok(())
	}
}

fn local_key(keyring: &Keyring, epoch: Epoch) -> Result<Zeroizing<[u8; 32]>> {
	let drive_key = keyring.get(epoch)?;
	Ok(Zeroizing::new(blake3::derive_key(
		LOCAL_FILE_KEY_CONTEXT,
		drive_key.expose(),
	)))
}

/// The upload state's file table is the persisted hash index the reader
/// asks for candidates. It holds the files of the last root this device
/// committed, which the reader checks against the root it pinned.
#[async_trait::async_trait]
impl crate::hash_index::HashIndex for State {
	async fn lookup(
		&self,
		_root: &crate::restore::VerifiedRoot,
		hash: &ContentHash,
	) -> std::result::Result<Vec<crate::hash_index::IndexedFile>, crate::restore::ReadError> {
		let local =
			|e: &dyn std::fmt::Display| crate::restore::ReadError::Io(format!("upload state: {e}"));
		let rows = sqlx::query(
			"SELECT path, file_version_id, manifest_name FROM backup_file WHERE confirmed_hash = ?",
		)
		.bind(hash.0.as_slice())
		.fetch_all(&self.pool)
		.await
		.map_err(|e| local(&e))?;
		rows.into_iter()
			.map(|row| {
				Ok(crate::hash_index::IndexedFile {
					path: row.get("path"),
					file_version_id: FileVersionId(
						arr(row.get("file_version_id")).map_err(|e| local(&e))?,
					),
					manifest: ObjectName::from_bytes(
						arr(row.get("manifest_name")).map_err(|e| local(&e))?,
					),
				})
			})
			.collect()
	}
}
