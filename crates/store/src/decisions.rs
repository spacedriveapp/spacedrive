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
//! nothing for a file schema. A duplicate group's answer also depends on
//! which copies there are and where they sit, so a group row records the
//! copy's path and the group's size, and the group is pending again when
//! either changes. A deleted record's row is removed by
//! [`DecisionIndex::prune`].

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
    group_path TEXT,
    group_size INTEGER,
    answers TEXT NOT NULL,
    skipped TEXT,
    decided_at INTEGER NOT NULL,
    refresh_mark INTEGER NOT NULL,
    UNIQUE (record_uuid, schema)
)",
	"CREATE INDEX IF NOT EXISTS decision_schema ON decision (schema)",
];

/// A file a pass may ask about: a regular file, not a link, and neither
/// hidden nor under a hidden folder. Needs the aliases `r`, `f` and `p`.
fn eligible() -> String {
	format!("r.type = 'file' AND f.link_target IS NULL AND instr('/' || {RECORD_PATH}, '/.') = 0")
}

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

/// What a group answer read besides the copy's own bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupStamp {
	/// The copy's path when the group was decided.
	pub path: String,
	/// How many copies the group held.
	pub size: i64,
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
	/// Set for a copy decided as part of a duplicate group.
	pub group: Option<GroupStamp>,
	/// The answers as JSON, one entry per question.
	pub answers: String,
	/// Why the file was not decided, such as an image no decoder reads.
	/// Answers are `{}` then, and the file is not tried again until it
	/// changes.
	pub skipped: Option<String>,
	/// Unix milliseconds.
	pub decided_at: i64,
	/// What a forced pass compares against its cutoff: `decided_at`, or
	/// the cutoff of the forced pass that wrote the row when that is later.
	/// Kept apart from `decided_at` so the decision time stays true.
	pub refresh_mark: i64,
}

/// A stored decision and whether the file has changed since.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredDecision {
	pub row: DecisionRow,
	/// The answers describe something that is no longer so: the file's
	/// size, mtime or extension changed, or for a group answer, the copies
	/// or their paths did.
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
	/// Unix milliseconds. A row written before this counts as pending, which
	/// is how a forced pass asks again while the answers it replaces stay
	/// readable until the new ones land. 0 asks nothing again.
	pub asked_before: i64,
}

/// A value bound into a query assembled from optional parts.
enum Arg {
	Text(String),
	Int(i64),
}

type SqliteQuery<'q> = sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>;

fn bind_all(mut query: SqliteQuery<'_>, args: Vec<Arg>) -> SqliteQuery<'_> {
	for arg in args {
		query = match arg {
			Arg::Text(text) => query.bind(text),
			Arg::Int(value) => query.bind(value),
		};
	}
	query
}

/// The condition that `path` is the scope's target or under it, pushing its
/// binds. Empty for a scope that is the whole source.
fn under_clause(path: &str, under: &str, args: &mut Vec<Arg>) -> String {
	let under = under.trim_matches('/');
	if under.is_empty() {
		return String::new();
	}
	let prefix = format!("{under}/");
	args.push(Arg::Text(under.to_string()));
	args.push(Arg::Int(prefix.chars().count() as i64));
	args.push(Arg::Text(prefix));
	format!("({path} = ? OR substr({path}, 1, ?) = ?)")
}

/// A condition over decision row `d` that holds when the file's bytes
/// changed since it was decided.
fn bytes_changed(size: &str, mtime: &str, extension: &str) -> String {
	format!("d.size IS NOT {size} OR d.mtime IS NOT {mtime} OR d.extension IS NOT {extension}")
}

/// A condition over decision row `d` that holds when its answers no longer
/// count: the bytes changed, another schema version or model wrote it, or
/// a forced pass wants it again. Pushes its binds.
fn outdated(scope: &DecisionScope<'_>, file: (&str, &str, &str), args: &mut Vec<Arg>) -> String {
	args.push(Arg::Int(scope.schema_version));
	args.push(Arg::Text(scope.model.to_string()));
	args.push(Arg::Int(scope.asked_before));
	format!(
		"{} OR d.schema_version IS NOT ? OR d.model IS NOT ? OR d.refresh_mark < ?",
		bytes_changed(file.0, file.1, file.2)
	)
}

const FILE_COLUMNS: (&str, &str, &str) = ("f.size", "f.mtime", "lower(coalesce(f.extension, ''))");
const COPY_COLUMNS: (&str, &str, &str) = ("k.size", "k.mtime", "k.extension");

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
		if !tokio::fs::try_exists(&store).await? {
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

	/// `FROM` and `WHERE` for the files under the scope with no current
	/// answer, pushing the binds.
	fn pending_files_from(scope: &DecisionScope<'_>, args: &mut Vec<Arg>) -> String {
		args.push(Arg::Text(scope.schema.to_string()));
		let mut sql = format!(
			"FROM src.record r \
			 JOIN src.facet_file f ON f.record_uuid = r.uuid \
			 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid \
			 LEFT JOIN src.content c ON c.id = r.content_id \
			 LEFT JOIN decision d ON d.record_uuid = r.uuid AND d.schema = ? \
			 WHERE {} AND (d.id IS NULL OR {})",
			eligible(),
			outdated(scope, FILE_COLUMNS, args)
		);
		if !scope.extensions.is_empty() {
			sql.push_str(&format!(
				" AND lower(f.extension) IN ({})",
				vec!["?"; scope.extensions.len()].join(", ")
			));
			args.extend(scope.extensions.iter().map(|e| Arg::Text(e.clone())));
		}
		let under = under_clause(RECORD_PATH, scope.under, args);
		if !under.is_empty() {
			sql.push_str(" AND ");
			sql.push_str(&under);
		}
		sql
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
		let mut args = Vec::new();
		let from = Self::pending_files_from(scope, &mut args);
		let sql = format!(
			"SELECT r.rowid, r.uuid, r.parent_uuid, p.path, r.title, f.size, f.mtime, \
			 lower(coalesce(f.extension, '')), COALESCE(c.candidate_uuid, c.uuid) \
			 {from} AND r.rowid > ? ORDER BY r.rowid LIMIT ?"
		);
		args.push(Arg::Int(after));
		args.push(Arg::Int(limit.min(i64::MAX as usize) as i64));
		let rows = bind_all(sqlx::query(&sql), args)
			.fetch_all(&self.pool)
			.await?;
		Ok(rows.iter().filter_map(decision_file).collect())
	}

	/// How many files [`Self::pending`] would return from the start.
	pub async fn pending_count(&self, scope: &DecisionScope<'_>) -> Result<u64> {
		let mut args = Vec::new();
		let sql = format!(
			"SELECT COUNT(*) {}",
			Self::pending_files_from(scope, &mut args)
		);
		let count: i64 = bind_all(sqlx::query(&sql), args)
			.fetch_one(&self.pool)
			.await?
			.get(0);
		Ok(count.max(0) as u64)
	}

	/// The sampled hashes of groups with a copy under the scope and a copy
	/// without a current answer, after `after`, pushing the binds.
	fn pending_groups_sql(scope: &DecisionScope<'_>, after: &str, args: &mut Vec<Arg>) -> String {
		args.push(Arg::Text(scope.schema.to_string()));
		args.push(Arg::Text(after.to_string()));
		let outdated = outdated(scope, COPY_COLUMNS, args);
		let in_scope = under_clause("k.path", scope.under, args);
		let in_scope = if in_scope.is_empty() {
			String::new()
		} else {
			format!(" AND SUM({in_scope}) > 0")
		};
		format!(
			"WITH k AS (SELECT r.uuid AS uuid, f.size AS size, f.mtime AS mtime, \
			 lower(coalesce(f.extension, '')) AS extension, c.sampled_hash AS hash, \
			 {RECORD_PATH} AS path, COUNT(*) OVER (PARTITION BY c.sampled_hash) AS copies \
			 FROM src.record r \
			 JOIN src.facet_file f ON f.record_uuid = r.uuid \
			 JOIN src.content c ON c.id = r.content_id \
			 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid \
			 WHERE {} AND c.sampled_hash IS NOT NULL) \
			 SELECT k.hash FROM k \
			 LEFT JOIN decision d ON d.record_uuid = k.uuid AND d.schema = ? \
			 WHERE k.copies > 1 AND k.hash > ? \
			 GROUP BY k.hash \
			 HAVING SUM(d.id IS NULL OR {outdated} \
			 OR d.group_size IS NOT k.copies OR d.group_path IS NOT k.path) > 0{in_scope}",
			eligible()
		)
	}

	/// Groups of copies with the same bytes where some copy is under the
	/// scope and some copy has no current answer, after sampled hash
	/// `after`, in hash order. A copy's answer stops being current when its
	/// bytes change, when it moves, and when a copy joins or leaves.
	///
	/// Copies group by sampled hash, the way the duplicates view groups them.
	/// That is candidate evidence, which is enough to suggest a keeper and
	/// never enough to delete one: a caller acting on the suggestion confirms
	/// the bytes first. A group holds every visible copy in this source,
	/// including copies outside the scope, since which copy to keep is a
	/// question about all of them. Hidden copies are left out, as they are
	/// for a file pass.
	pub async fn pending_duplicates(
		&self,
		scope: &DecisionScope<'_>,
		after: &str,
		limit: usize,
	) -> Result<Vec<DuplicateGroup>> {
		let mut args = Vec::new();
		let sql = format!(
			"{} ORDER BY k.hash LIMIT ?",
			Self::pending_groups_sql(scope, after, &mut args)
		);
		args.push(Arg::Int(limit.min(i64::MAX as usize) as i64));
		let hashes: Vec<String> = bind_all(sqlx::query(&sql), args)
			.fetch_all(&self.pool)
			.await?
			.iter()
			.map(|row| row.get(0))
			.collect();
		let mut groups = Vec::with_capacity(hashes.len());
		for hash in hashes {
			let rows = sqlx::query(&format!(
				"SELECT r.rowid, r.uuid, r.parent_uuid, p.path, r.title, f.size, f.mtime, \
				 lower(coalesce(f.extension, '')), c.uuid FROM src.record r \
				 JOIN src.facet_file f ON f.record_uuid = r.uuid \
				 JOIN src.content c ON c.id = r.content_id \
				 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid \
				 WHERE c.sampled_hash = ? AND {}",
				eligible()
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

	/// How many groups [`Self::pending_duplicates`] would return from the
	/// start.
	pub async fn pending_duplicate_count(&self, scope: &DecisionScope<'_>) -> Result<u64> {
		let mut args = Vec::new();
		let sql = format!(
			"SELECT COUNT(*) FROM ({})",
			Self::pending_groups_sql(scope, "", &mut args)
		);
		let count: i64 = bind_all(sqlx::query(&sql), args)
			.fetch_one(&self.pool)
			.await?
			.get(0);
		Ok(count.max(0) as u64)
	}

	/// Write answers, replacing any earlier row for the same file and schema.
	pub async fn write(&self, rows: &[DecisionRow]) -> Result<()> {
		let mut tx = self.pool.begin().await?;
		for row in rows {
			sqlx::query(
				"INSERT INTO decision (record_uuid, schema, schema_version, model, size, mtime, \
				 extension, group_path, group_size, answers, skipped, decided_at, refresh_mark) \
				 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
				 ON CONFLICT (record_uuid, schema) DO UPDATE SET \
				 schema_version = excluded.schema_version, model = excluded.model, \
				 size = excluded.size, mtime = excluded.mtime, extension = excluded.extension, \
				 group_path = excluded.group_path, group_size = excluded.group_size, \
				 answers = excluded.answers, skipped = excluded.skipped, \
				 decided_at = excluded.decided_at, refresh_mark = excluded.refresh_mark",
			)
			.bind(row.record_uuid)
			.bind(&row.schema)
			.bind(row.schema_version)
			.bind(&row.model)
			.bind(row.size)
			.bind(row.mtime)
			.bind(&row.extension)
			.bind(row.group.as_ref().map(|group| group.path.as_str()))
			.bind(row.group.as_ref().map(|group| group.size))
			.bind(&row.answers)
			.bind(&row.skipped)
			.bind(row.decided_at)
			.bind(row.refresh_mark)
			.execute(&mut *tx)
			.await?;
		}
		tx.commit().await?;
		Ok(())
	}

	/// Every schema's answers for one file, each marked stale when the file
	/// changed after it was decided, or for a group answer, when the group
	/// changed.
	pub async fn for_record(&self, record_uuid: Uuid) -> Result<Vec<StoredDecision>> {
		let rows = sqlx::query(&format!(
			"SELECT d.record_uuid, d.schema, d.schema_version, d.model, d.size, d.mtime, \
			 d.extension, d.group_path, d.group_size, d.answers, d.skipped, d.decided_at, d.refresh_mark, \
			 (f.record_uuid IS NULL OR {}) \
			 FROM decision d LEFT JOIN src.facet_file f ON f.record_uuid = d.record_uuid \
			 WHERE d.record_uuid = ? ORDER BY d.schema",
			bytes_changed(FILE_COLUMNS.0, FILE_COLUMNS.1, FILE_COLUMNS.2)
		))
		.bind(record_uuid)
		.fetch_all(&self.pool)
		.await?;
		let mut stored = Vec::with_capacity(rows.len());
		for row in rows {
			let group = match (
				row.get::<Option<String>, _>(7),
				row.get::<Option<i64>, _>(8),
			) {
				(Some(path), Some(size)) => Some(GroupStamp { path, size }),
				_ => None,
			};
			let mut decision = StoredDecision {
				row: DecisionRow {
					record_uuid: row.get(0),
					schema: row.get(1),
					schema_version: row.get(2),
					model: row.get(3),
					size: row.get(4),
					mtime: row.get(5),
					extension: row.get(6),
					group,
					answers: row.get(9),
					skipped: row.get(10),
					decided_at: row.get(11),
					refresh_mark: row.get(12),
				},
				stale: row.get(13),
			};
			if let (false, Some(group)) = (decision.stale, &decision.row.group) {
				decision.stale = self
					.group_changed(record_uuid, &decision.row.schema, group.size)
					.await?;
			}
			stored.push(decision);
		}
		Ok(stored)
	}

	/// Whether the copies sharing the record's bytes differ from the group a
	/// schema decided: a copy joined or left, moved, or changed.
	async fn group_changed(&self, record_uuid: Uuid, schema: &str, size: i64) -> Result<bool> {
		let row = sqlx::query(&format!(
			"SELECT COUNT(*), COALESCE(SUM(d.id IS NULL OR d.group_size IS NOT ? \
			 OR d.group_path IS NOT {RECORD_PATH} OR {}), 0) \
			 FROM src.record r \
			 JOIN src.facet_file f ON f.record_uuid = r.uuid \
			 JOIN src.content c ON c.id = r.content_id \
			 LEFT JOIN src.directory_path p ON p.record_uuid = r.parent_uuid \
			 LEFT JOIN decision d ON d.record_uuid = r.uuid AND d.schema = ? \
			 WHERE {} AND c.sampled_hash = (SELECT c2.sampled_hash FROM src.record r2 \
			 JOIN src.content c2 ON c2.id = r2.content_id WHERE r2.uuid = ?)",
			bytes_changed(FILE_COLUMNS.0, FILE_COLUMNS.1, FILE_COLUMNS.2),
			eligible()
		))
		.bind(size)
		.bind(schema)
		.bind(record_uuid)
		.fetch_one(&self.pool)
		.await?;
		let copies: i64 = row.get(0);
		let changed: i64 = row.get(1);
		Ok(copies != size || changed > 0)
	}

	/// The `asked_before` for a forced pass over a schema: later than now and
	/// than every row written so far, so the cutoff covers each answer even
	/// after the clock moved backward.
	pub async fn force_cutoff(&self, schema: &str) -> Result<i64> {
		let latest: Option<i64> =
			sqlx::query_scalar("SELECT MAX(refresh_mark) FROM decision WHERE schema = ?")
				.bind(schema)
				.fetch_one(&self.pool)
				.await?;
		let now = std::time::SystemTime::now()
			.duration_since(std::time::UNIX_EPOCH)
			.map(|elapsed| elapsed.as_millis() as i64)
			.unwrap_or(0);
		Ok(now.max(latest.map_or(0, |latest| latest.saturating_add(1))))
	}

	/// Remove rows whose record is gone.
	///
	/// A held record is not gone: it waits for a person to merge or discard
	/// it, and a merge brings its decisions back without asking the model
	/// again. Discarded and merged-away records are gone and pruned.
	pub async fn prune(&self) -> Result<u64> {
		let holds: Option<i64> = sqlx::query_scalar(
			"SELECT 1 FROM src.sqlite_master WHERE type = 'table' AND name = 'identity_hold'",
		)
		.fetch_optional(&self.pool)
		.await?;
		let keep_held = if holds.is_some() {
			" AND record_uuid NOT IN \
			 (SELECT record_uuid FROM src.identity_hold WHERE state = 'held')"
		} else {
			""
		};
		Ok(sqlx::query(&format!(
			"DELETE FROM decision WHERE record_uuid NOT IN \
			 (SELECT uuid FROM src.record WHERE type = 'file'){keep_held}"
		))
		.execute(&self.pool)
		.await?
		.rows_affected())
	}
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
