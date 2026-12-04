//! # Decision index
//!
//! What a decision model said about a source's files, kept beside the source
//! store in its own SQLite file, `decisions.db`. A decision is a schema of
//! typed questions answered with a probability for every allowed option, so
//! a row stores the whole distribution rather than a winner, along with the
//! schema version and model that produced it.
//!
//! The file belongs to the store's generation half. Every row is derived from
//! bytes the origin still holds and can be asked for again, so nothing here
//! is the only copy of anything, and it holds no assertion: a person
//! confirming a decision writes a tag or an overlay in the record store, not
//! a row here. It is a separate file for the same reasons `text.db` is: its
//! writes never hold the record store's lock, and a replica of the record
//! store does not carry it.
//!
//! A row is keyed by record uuid and schema, and stamped with the size,
//! mtime and extension the file had when it was decided. A file whose facet
//! no longer matches, or whose row came from another schema version or
//! model, is pending again. A rename keeps the record uuid, so it costs
//! nothing. A deleted record's row is removed by [`DecisionIndex::prune`].

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use sqlx::Row;
use uuid::Uuid;

use crate::content_text::RECORD_PATH;
use crate::error::{Error, Result};
use crate::file::address;

/// The sidecar's file name inside a source's directory.
pub const DECISION_INDEX_FILE: &str = "decisions.db";

const DECISION_SCHEMA: [&str; 2] = [
	"CREATE TABLE IF NOT EXISTS decision (
    id INTEGER PRIMARY KEY,
    record_uuid BLOB NOT NULL,
    schema TEXT NOT NULL,
    schema_version INTEGER NOT NULL,
    model TEXT NOT NULL,
    size INTEGER,
    mtime INTEGER,
    extension TEXT NOT NULL,
    answers TEXT NOT NULL,
    skipped TEXT,
    decided_at INTEGER NOT NULL,
    UNIQUE (record_uuid, schema)
)",
	"CREATE INDEX IF NOT EXISTS decision_schema ON decision (schema)",
];

/// A file a schema has not decided, or decided from other bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionFile {
	pub record_uuid: Uuid,
	/// Row id in the record store, the cursor a pass claims by.
	pub rowid: i64,
	/// Path relative to the source root.
	pub external_id: String,
	pub size: Option<i64>,
	pub mtime: Option<i64>,
	/// Lowercase, without the dot.
	pub extension: String,
	/// The bytes behind the file, once hashing has reached it.
	pub content_uuid: Option<Uuid>,
}

/// Files with the same bytes, at least one of them under the scope a pass
/// was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateGroup {
	/// The sampled hash the copies share, the cursor a pass claims by.
	pub hash: String,
	/// Every copy in the source, ordered by path.
	pub copies: Vec<DecisionFile>,
}

/// One schema's answers for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionRow {
	pub record_uuid: Uuid,
	pub schema: String,
	pub schema_version: i64,
	pub model: String,
	pub size: Option<i64>,
	pub mtime: Option<i64>,
	pub extension: String,
	/// The answers as JSON, one entry per question.
	pub answers: String,
	/// Why the file was not decided, such as an image no decoder reads.
	/// Answers are `{}` then, and the file is not tried again until it
	/// changes.
	pub skipped: Option<String>,
	/// Unix milliseconds.
	pub decided_at: i64,
}

/// A stored decision and whether the file has changed since.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDecision {
	pub row: DecisionRow,
	/// The file's size, mtime or extension no longer match the stamp, so the
	/// answers describe bytes the file no longer holds.
	pub stale: bool,
}

/// Which files a pass asks about.
#[derive(Debug, Clone, Copy)]
pub struct DecisionScope<'a> {
	pub schema: &'a str,
	pub schema_version: i64,
	pub model: &'a str,
	/// Lowercase extensions the schema reads. Empty reads every file.
	pub extensions: &'a [String],
	/// A file or directory relative to the source root. Empty is the whole
	/// source.
	pub under: &'a str,
}

/// The decision index of one source.
#[derive(Debug, Clone)]
pub struct DecisionIndex {
	pool: SqlitePool,
	path: PathBuf,
}

impl DecisionIndex {
	/// Open the index in `source_dir`, creating it on first use, with the
	/// record store at `source_dir/data.db` attached for reads.
	pub async fn open(source_dir: &Path) -> Result<Self> {
		let path = source_dir.join(DECISION_INDEX_FILE);
		let store = source_dir.join("data.db");
		if !store.exists() {
			return Err(Error::SourceNotFound(store.display().to_string()));
		}
		let store = store
			.to_str()
			.ok_or_else(|| Error::Other(format!("store path is not UTF-8: {}", store.display())))?
			.to_string();

		let options = SqliteConnectOptions::from_str(&format!("sqlite:{}", path.display()))
			.map_err(|e| Error::Other(format!("invalid database path: {e}")))?
			.create_if_missing(true)
			.journal_mode(SqliteJournalMode::Wal)
			.busy_timeout(Duration::from_secs(5));
		let pool = SqlitePoolOptions::new()
			.max_connections(2)
			.after_connect(move |conn, _meta| {
				let store = store.clone();
				Box::pin(async move {
					sqlx::query("ATTACH DATABASE ? AS src")
						.bind(store)
						.execute(&mut *conn)
						.await?;
					Ok(())
				})
			})
			.connect_with(options)
			.await?;
		let mut tx = pool.begin().await?;
		for statement in DECISION_SCHEMA {
			sqlx::query(statement).execute(&mut *tx).await?;
		}
		tx.commit().await?;
		Ok(Self { pool, path })
	}

	/// The sidecar's file.
	pub fn path(&self) -> &Path {
		&self.path
	}

	/// Files under the scope with no current answer, after record row
	/// `after`, in record order. Hidden files and files under hidden folders
	/// are never asked about.
	pub async fn pending(
		&self,
		scope: &DecisionScope<'_>,
		after: i64,
		limit: usize,
	) -> Result<Vec<DecisionFile>> {
		let mut sql = format!(
			"SELECT r.rowid, r.uuid, r.parent_uuid, p.path, r.title, f.size, f.mtime, \
			 lower(coalesce(f.extension, '')), COALESCE(c.candidate_uuid, c.uuid) \
			 FROM src.record r \
			 JOIN src.facet_file f ON f.record_uuid = r.uuid \
			 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid \
			 LEFT JOIN src.content c ON c.id = r.content_id \
			 LEFT JOIN decision d ON d.record_uuid = r.uuid AND d.schema = ? \
			 WHERE r.type = 'file' AND f.link_target IS NULL \
			 AND instr('/' || {RECORD_PATH}, '/.') = 0 \
			 AND (d.id IS NULL OR {}) AND r.rowid > ?",
			changed("d")
		);
		if !scope.extensions.is_empty() {
			sql.push_str(&format!(
				" AND lower(f.extension) IN ({})",
				vec!["?"; scope.extensions.len()].join(", ")
			));
		}
		let under = scope.under.trim_matches('/');
		if !under.is_empty() {
			sql.push_str(&format!(
				" AND ({RECORD_PATH} = ? OR substr({RECORD_PATH}, 1, ?) = ?)"
			));
		}
		sql.push_str(" ORDER BY r.rowid LIMIT ?");
		let mut query = sqlx::query(&sql)
			.bind(scope.schema)
			.bind(scope.schema_version)
			.bind(scope.model)
			.bind(after);
		for extension in scope.extensions {
			query = query.bind(extension.as_str());
		}
		if !under.is_empty() {
			let prefix = format!("{under}/");
			query = query
				.bind(under.to_string())
				.bind(prefix.chars().count() as i64)
				.bind(prefix);
		}
		let rows = query.bind(limit as i64).fetch_all(&self.pool).await?;
		Ok(rows.iter().filter_map(decision_file).collect())
	}

	/// Groups of copies with the same bytes where some copy is under the
	/// scope and some copy has no current answer, after sampled hash
	/// `after`, in hash order.
	///
	/// Copies group by sampled hash, the way the duplicates view groups them.
	/// That is candidate evidence, which is enough to suggest a keeper and
	/// never enough to delete one: a caller acting on the suggestion confirms
	/// the bytes first. A group holds every copy in this source, including
	/// copies outside the scope, since which copy to keep is a question about
	/// all of them.
	pub async fn pending_duplicates(
		&self,
		scope: &DecisionScope<'_>,
		after: &str,
		limit: usize,
	) -> Result<Vec<DuplicateGroup>> {
		let under = scope.under.trim_matches('/');
		let in_scope = if under.is_empty() {
			String::new()
		} else {
			format!(" AND ({RECORD_PATH} = ? OR substr({RECORD_PATH}, 1, ?) = ?)")
		};
		let copies = "src.record r JOIN src.facet_file f ON f.record_uuid = r.uuid \
			 JOIN src.content c ON c.id = r.content_id \
			 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid";
		let sql = format!(
			"SELECT c.sampled_hash FROM {copies} \
			 LEFT JOIN decision d ON d.record_uuid = r.uuid AND d.schema = ? \
			 WHERE r.type = 'file' AND f.link_target IS NULL \
			 AND c.sampled_hash IS NOT NULL AND c.sampled_hash > ? \
			 GROUP BY c.sampled_hash \
			 HAVING COUNT(*) > 1 AND SUM(d.id IS NULL OR {}) > 0 \
			 AND SUM(1{in_scope}) > 0 \
			 ORDER BY c.sampled_hash LIMIT ?",
			changed("d")
		);
		let mut query = sqlx::query_scalar::<_, String>(&sql)
			.bind(scope.schema)
			.bind(after)
			.bind(scope.schema_version)
			.bind(scope.model);
		if !under.is_empty() {
			let prefix = format!("{under}/");
			query = query
				.bind(under.to_string())
				.bind(prefix.chars().count() as i64)
				.bind(prefix);
		}
		let hashes = query.bind(limit as i64).fetch_all(&self.pool).await?;
		let mut groups = Vec::with_capacity(hashes.len());
		for hash in hashes {
			let rows = sqlx::query(&format!(
				"SELECT r.rowid, r.uuid, r.parent_uuid, p.path, r.title, f.size, f.mtime, \
				 lower(coalesce(f.extension, '')), c.uuid FROM {copies} \
				 WHERE c.sampled_hash = ? AND r.type = 'file' AND f.link_target IS NULL"
			))
			.bind(&hash)
			.fetch_all(&self.pool)
			.await?;
			let mut copies: Vec<DecisionFile> = rows.iter().filter_map(decision_file).collect();
			copies.sort_by(|a, b| a.external_id.cmp(&b.external_id));
			if copies.len() > 1 {
				groups.push(DuplicateGroup { hash, copies });
			}
		}
		Ok(groups)
	}

	/// Write answers, replacing any earlier row for the same file and schema.
	pub async fn write(&self, rows: &[DecisionRow]) -> Result<()> {
		let mut tx = self.pool.begin().await?;
		for row in rows {
			sqlx::query(
				"INSERT INTO decision (record_uuid, schema, schema_version, model, size, mtime, \
				 extension, answers, skipped, decided_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
				 ON CONFLICT (record_uuid, schema) DO UPDATE SET \
				 schema_version = excluded.schema_version, model = excluded.model, \
				 size = excluded.size, mtime = excluded.mtime, extension = excluded.extension, \
				 answers = excluded.answers, skipped = excluded.skipped, \
				 decided_at = excluded.decided_at",
			)
			.bind(row.record_uuid)
			.bind(&row.schema)
			.bind(row.schema_version)
			.bind(&row.model)
			.bind(row.size)
			.bind(row.mtime)
			.bind(&row.extension)
			.bind(&row.answers)
			.bind(&row.skipped)
			.bind(row.decided_at)
			.execute(&mut *tx)
			.await?;
		}
		tx.commit().await?;
		Ok(())
	}

	/// Every schema's answers for one file, each marked stale when the file
	/// changed after it was decided.
	pub async fn for_record(&self, record_uuid: Uuid) -> Result<Vec<StoredDecision>> {
		let rows = sqlx::query(
			"SELECT d.record_uuid, d.schema, d.schema_version, d.model, d.size, d.mtime, \
			 d.extension, d.answers, d.skipped, d.decided_at, \
			 (f.record_uuid IS NULL OR d.size IS NOT f.size OR d.mtime IS NOT f.mtime \
			  OR d.extension IS NOT lower(coalesce(f.extension, ''))) \
			 FROM decision d LEFT JOIN src.facet_file f ON f.record_uuid = d.record_uuid \
			 WHERE d.record_uuid = ? ORDER BY d.schema",
		)
		.bind(record_uuid)
		.fetch_all(&self.pool)
		.await?;
		Ok(rows
			.into_iter()
			.map(|row| StoredDecision {
				row: DecisionRow {
					record_uuid: row.get(0),
					schema: row.get(1),
					schema_version: row.get(2),
					model: row.get(3),
					size: row.get(4),
					mtime: row.get(5),
					extension: row.get(6),
					answers: row.get(7),
					skipped: row.get(8),
					decided_at: row.get(9),
				},
				stale: row.get(10),
			})
			.collect())
	}

	/// Drop one schema's answers at or under a path, so the next pass asks
	/// again. Returns how many rows went.
	pub async fn forget(&self, schema: &str, under: &str) -> Result<u64> {
		let under = under.trim_matches('/');
		let mut sql = String::from(
			"DELETE FROM decision WHERE schema = ? AND record_uuid IN (SELECT r.uuid \
			 FROM src.record r LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid",
		);
		if !under.is_empty() {
			sql.push_str(&format!(
				" WHERE {RECORD_PATH} = ? OR substr({RECORD_PATH}, 1, ?) = ?"
			));
		}
		sql.push(')');
		let mut query = sqlx::query(&sql).bind(schema);
		if !under.is_empty() {
			let prefix = format!("{under}/");
			query = query
				.bind(under.to_string())
				.bind(prefix.chars().count() as i64)
				.bind(prefix);
		}
		Ok(query.execute(&self.pool).await?.rows_affected())
	}

	/// Remove rows whose record is gone.
	pub async fn prune(&self) -> Result<u64> {
		Ok(sqlx::query(
			"DELETE FROM decision WHERE record_uuid NOT IN \
			 (SELECT uuid FROM src.record WHERE type = 'file')",
		)
		.execute(&self.pool)
		.await?
		.rows_affected())
	}
}

/// A condition over the decision row `alias` that holds when its answers no
/// longer describe the file: the bytes changed, or another schema version or
/// model wrote it. Binds the schema version and the model, in that order.
fn changed(alias: &str) -> String {
	format!(
		"{alias}.size IS NOT f.size OR {alias}.mtime IS NOT f.mtime \
		 OR {alias}.extension IS NOT lower(coalesce(f.extension, '')) \
		 OR {alias}.schema_version IS NOT ? OR {alias}.model IS NOT ?"
	)
}

fn decision_file(row: &sqlx::sqlite::SqliteRow) -> Option<DecisionFile> {
	Some(DecisionFile {
		rowid: row.get(0),
		record_uuid: row.get(1),
		external_id: address(row.get(2), row.get(3), row.get(4))?,
		size: row.get(5),
		mtime: row.get(6),
		extension: row.get(7),
		content_uuid: row.get(8),
	})
}
