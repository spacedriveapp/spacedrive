//! # Copy-in provenance
//!
//! A file copied into a space from outside every space keeps a record of
//! where it came from: the path and device it was read on, the size and
//! modification time it had, and who asked for the copy. One row per copy,
//! so copying the same file twice leaves two rows.
//!
//! Nothing can rebuild a row once the outside file changes or goes away, so
//! the table sits in the assertion half of the store with an HLC stamp and
//! no foreign key to any generation table. A row follows its file through
//! moves inside the space by path, and it stays when the file is deleted or
//! the copy is undone, marked with what happened, until the space's
//! retention passes.
//!
//! `from_path` is an absolute path on the device that made the copy and can
//! name a person. It is shown to the space's owner and nowhere else: never
//! logged, not carried in a `.sdspace` export, and blank in what a paired
//! device is sent ([`crate::filter`]) or asks for.

use uuid::Uuid;

use crate::db::{SourceDb, Stamp};
use crate::error::Result;

/// The table and its indexes. Migration 7 creates them on a store that
/// predates them and the open path on a fresh one; `IF NOT EXISTS` makes
/// both idempotent.
pub const PROVENANCE_SCHEMA: [&str; 4] = [
	"CREATE TABLE IF NOT EXISTS space_provenance (
    uuid BLOB PRIMARY KEY,
    space_uuid BLOB NOT NULL,
    path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    size INTEGER NOT NULL,
    kind TEXT NOT NULL,
    from_path TEXT NOT NULL,
    from_device BLOB NOT NULL,
    from_size INTEGER NOT NULL,
    from_modified_ns INTEGER,
    from_inode INTEGER,
    copied_at TEXT NOT NULL,
    actor_id BLOB NOT NULL,
    actor_label TEXT,
    consent TEXT NOT NULL,
    event_seq INTEGER,
    undo_id BLOB,
    state TEXT NOT NULL DEFAULT 'kept',
    updated_hlc TEXT NOT NULL,
    origin_device BLOB NOT NULL
)",
	"CREATE INDEX IF NOT EXISTS idx_space_provenance_path ON space_provenance(space_uuid, path)",
	"CREATE INDEX IF NOT EXISTS idx_space_provenance_hash ON space_provenance(space_uuid, content_hash)",
	"CREATE INDEX IF NOT EXISTS idx_space_provenance_copied ON space_provenance(space_uuid, copied_at)",
];

/// The file is in the space at `path`.
pub const KEPT: &str = "kept";
/// The file was deleted or moved out of the space.
pub const DELETED: &str = "deleted";
/// The copy was reversed with `files.undo`.
pub const UNDONE: &str = "undone";

/// One copy of an outside file into a space.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ProvenanceRow {
	pub uuid: Uuid,
	pub space_uuid: Uuid,
	/// Relative to the space root, `/`-separated, where the file is now.
	pub path: String,
	/// BLAKE3, hex, of the bytes that landed.
	pub content_hash: String,
	pub size: i64,
	/// `copy_in`.
	pub kind: String,
	/// The absolute path the bytes were read from.
	pub from_path: String,
	/// The device that read them.
	pub from_device: Uuid,
	pub from_size: i64,
	pub from_modified_ns: Option<i64>,
	/// Only meaningful on `from_device`.
	pub from_inode: Option<i64>,
	/// RFC 3339.
	pub copied_at: String,
	pub actor_id: Uuid,
	/// The caller's own label for who asked, stored as given.
	pub actor_label: Option<String>,
	/// What allowed reading the outside file: `user` for the owner.
	pub consent: String,
	/// The space event that recorded the copy.
	pub event_seq: Option<i64>,
	/// The `files.undo` job id that reverses the copy.
	pub undo_id: Option<Uuid>,
	/// [`KEPT`], [`DELETED`] or [`UNDONE`].
	pub state: String,
	pub updated_hlc: String,
	pub origin_device: Uuid,
}

/// Which rows [`SourceDb::provenance`] returns.
#[derive(Debug, Clone, Default)]
pub struct ProvenanceQuery {
	/// Rows whose file is at this path or inside it.
	pub path: Option<String>,
	pub content_hash: Option<String>,
	pub limit: u32,
}

const COLUMNS: &str = "uuid, space_uuid, path, content_hash, size, kind, from_path, from_device, \
	from_size, from_modified_ns, from_inode, copied_at, actor_id, actor_label, consent, event_seq, \
	undo_id, state, updated_hlc, origin_device";

impl SourceDb {
	/// Record one copy.
	pub async fn put_provenance(&self, row: &ProvenanceRow) -> Result<()> {
		sqlx::query(&format!(
			"INSERT INTO space_provenance ({COLUMNS})
			 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
		))
		.bind(row.uuid)
		.bind(row.space_uuid)
		.bind(&row.path)
		.bind(&row.content_hash)
		.bind(row.size)
		.bind(&row.kind)
		.bind(&row.from_path)
		.bind(row.from_device)
		.bind(row.from_size)
		.bind(row.from_modified_ns)
		.bind(row.from_inode)
		.bind(&row.copied_at)
		.bind(row.actor_id)
		.bind(&row.actor_label)
		.bind(&row.consent)
		.bind(row.event_seq)
		.bind(row.undo_id)
		.bind(&row.state)
		.bind(&row.updated_hlc)
		.bind(row.origin_device)
		.execute(self.pool())
		.await?;
		Ok(())
	}

	/// A space's copies, newest first.
	pub async fn provenance(
		&self,
		space: Uuid,
		query: &ProvenanceQuery,
	) -> Result<Vec<ProvenanceRow>> {
		let mut sql = format!("SELECT {COLUMNS} FROM space_provenance WHERE space_uuid = ?1");
		let path = query.path.as_deref().map(|path| path.trim_matches('/'));
		if path.is_some_and(|path| !path.is_empty()) {
			sql.push_str(" AND (path = ?2 OR substr(path, 1, length(?2) + 1) = ?2 || '/')");
		}
		if query.content_hash.is_some() {
			sql.push_str(" AND content_hash = ?3");
		}
		sql.push_str(" ORDER BY copied_at DESC, uuid DESC LIMIT ?4");
		let rows = sqlx::query_as(&sql)
			.bind(space)
			.bind(path.unwrap_or_default())
			.bind(query.content_hash.as_deref().unwrap_or_default())
			.bind(i64::from(query.limit.max(1)))
			.fetch_all(self.pool())
			.await;
		Ok(older_store_has_none(rows)?.unwrap_or_default())
	}

	/// Whether a space has any copies recorded, so a change elsewhere in it
	/// costs no write.
	pub async fn has_provenance(&self, space: Uuid) -> Result<bool> {
		let found: std::result::Result<Option<i64>, _> =
			sqlx::query_scalar("SELECT 1 FROM space_provenance WHERE space_uuid = ? LIMIT 1")
				.bind(space)
				.fetch_optional(self.pool())
				.await;
		Ok(older_store_has_none(found)?.flatten().is_some())
	}

	/// Follow a move inside a space: rows at `from` or inside it take the
	/// same place under `to`. Answers how many rows moved.
	pub async fn move_provenance(
		&self,
		space: Uuid,
		from: &str,
		to: &str,
		stamp: &Stamp,
	) -> Result<u64> {
		let moved = sqlx::query(
			"UPDATE space_provenance
			 SET path = ?3 || substr(path, length(?2) + 1), updated_hlc = ?4, origin_device = ?5
			 WHERE space_uuid = ?1 AND state = 'kept'
				AND (path = ?2 OR substr(path, 1, length(?2) + 1) = ?2 || '/')",
		)
		.bind(space)
		.bind(from)
		.bind(to)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.execute(self.pool())
		.await;
		Ok(older_store_has_none(moved)?.map_or(0, |done| done.rows_affected()))
	}

	/// Mark the rows at `path` or inside it as gone from the space.
	pub async fn delete_provenance(&self, space: Uuid, path: &str, stamp: &Stamp) -> Result<u64> {
		let marked = sqlx::query(
			"UPDATE space_provenance SET state = 'deleted', updated_hlc = ?3, origin_device = ?4
			 WHERE space_uuid = ?1 AND state = 'kept'
				AND (?2 = '' OR path = ?2 OR substr(path, 1, length(?2) + 1) = ?2 || '/')",
		)
		.bind(space)
		.bind(path)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.execute(self.pool())
		.await;
		Ok(older_store_has_none(marked)?.map_or(0, |done| done.rows_affected()))
	}

	/// Mark the copy `files.undo` reversed under `undo`.
	pub async fn undo_provenance(&self, undo: Uuid, stamp: &Stamp) -> Result<u64> {
		let marked = sqlx::query(
			"UPDATE space_provenance SET state = 'undone', updated_hlc = ?2, origin_device = ?3
			 WHERE undo_id = ?1",
		)
		.bind(undo)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.execute(self.pool())
		.await;
		Ok(older_store_has_none(marked)?.map_or(0, |done| done.rows_affected()))
	}

	/// Drop a space's rows copied before `cutoff`, RFC 3339.
	pub async fn prune_provenance(&self, space: Uuid, cutoff: &str) -> Result<u64> {
		let pruned =
			sqlx::query("DELETE FROM space_provenance WHERE space_uuid = ? AND copied_at < ?")
				.bind(space)
				.bind(cutoff)
				.execute(self.pool())
				.await;
		Ok(older_store_has_none(pruned)?.map_or(0, |done| done.rows_affected()))
	}

	/// Drop every row of a space, when the space is deleted.
	pub async fn discard_provenance(&self, space: Uuid) -> Result<u64> {
		let dropped = sqlx::query("DELETE FROM space_provenance WHERE space_uuid = ?")
			.bind(space)
			.execute(self.pool())
			.await;
		Ok(older_store_has_none(dropped)?.map_or(0, |done| done.rows_affected()))
	}
}

/// A replica copied from an owner below version 7 has no table, and reads as
/// having no copies.
fn older_store_has_none<T>(result: std::result::Result<T, sqlx::Error>) -> Result<Option<T>> {
	match result {
		Ok(value) => Ok(Some(value)),
		Err(sqlx::Error::Database(db)) if db.message().contains("no such table") => Ok(None),
		Err(error) => Err(error.into()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	async fn store() -> (tempfile::TempDir, SourceDb) {
		let dir = tempfile::tempdir().unwrap();
		let db = crate::SourceManager::new(dir.path().join("sources"))
			.ensure("drive-1", &crate::filesystem_schema())
			.await
			.unwrap();
		(dir, db)
	}

	fn stamp(hlc: &str) -> Stamp {
		Stamp {
			hlc: hlc.into(),
			device_uuid: Uuid::from_u128(9),
		}
	}

	fn row(id: u128, path: &str, copied_at: &str) -> ProvenanceRow {
		ProvenanceRow {
			uuid: Uuid::from_u128(id),
			space_uuid: Uuid::from_u128(1),
			path: path.into(),
			content_hash: format!("hash-{id}"),
			size: 4,
			kind: "copy_in".into(),
			from_path: "/home/someone/Downloads/report.pdf".into(),
			from_device: Uuid::from_u128(9),
			from_size: 4,
			from_modified_ns: Some(1),
			from_inode: Some(2),
			copied_at: copied_at.into(),
			actor_id: Uuid::from_u128(3),
			actor_label: None,
			consent: "user".into(),
			event_seq: Some(1),
			undo_id: Some(Uuid::from_u128(100 + id)),
			state: KEPT.into(),
			updated_hlc: "0001".into(),
			origin_device: Uuid::from_u128(9),
		}
	}

	fn query(path: Option<&str>, hash: Option<&str>) -> ProvenanceQuery {
		ProvenanceQuery {
			path: path.map(str::to_string),
			content_hash: hash.map(str::to_string),
			limit: 100,
		}
	}

	#[tokio::test]
	async fn rows_follow_moves_and_keep_their_history() {
		let (_dir, db) = store().await;
		let space = Uuid::from_u128(1);
		assert!(!db.has_provenance(space).await.unwrap());
		db.put_provenance(&row(1, "inbox/a.pdf", "2026-11-01T00:00:00Z"))
			.await
			.unwrap();
		db.put_provenance(&row(2, "inbox/sub/b.pdf", "2026-11-02T00:00:00Z"))
			.await
			.unwrap();
		db.put_provenance(&row(3, "inboxed.pdf", "2026-11-03T00:00:00Z"))
			.await
			.unwrap();
		assert!(db.has_provenance(space).await.unwrap());

		let inbox = db
			.provenance(space, &query(Some("inbox"), None))
			.await
			.unwrap();
		assert_eq!(inbox.len(), 2, "a sibling sharing the prefix is not inside");
		assert_eq!(inbox[0].uuid, Uuid::from_u128(2), "newest first");

		assert_eq!(
			db.move_provenance(space, "inbox", "papers", &stamp("0002"))
				.await
				.unwrap(),
			2
		);
		let moved = db
			.provenance(space, &query(Some("papers/sub/b.pdf"), None))
			.await
			.unwrap();
		assert_eq!(moved.len(), 1);
		assert_eq!(moved[0].updated_hlc, "0002");
		let by_hash = db
			.provenance(space, &query(None, Some("hash-3")))
			.await
			.unwrap();
		assert_eq!(by_hash[0].path, "inboxed.pdf");

		assert_eq!(
			db.delete_provenance(space, "papers/a.pdf", &stamp("0003"))
				.await
				.unwrap(),
			1
		);
		assert_eq!(
			db.undo_provenance(Uuid::from_u128(102), &stamp("0004"))
				.await
				.unwrap(),
			1
		);
		let all = db.provenance(space, &query(None, None)).await.unwrap();
		let state = |id: u128| {
			all.iter()
				.find(|r| r.uuid == Uuid::from_u128(id))
				.unwrap()
				.state
				.clone()
		};
		assert_eq!(state(1), DELETED);
		assert_eq!(state(2), UNDONE);
		assert_eq!(state(3), KEPT);
		assert_eq!(
			db.move_provenance(space, "papers/a.pdf", "elsewhere.pdf", &stamp("0005"))
				.await
				.unwrap(),
			0,
			"a deleted file's row stays where it was"
		);

		assert_eq!(
			db.prune_provenance(space, "2026-11-02T12:00:00Z")
				.await
				.unwrap(),
			2
		);
		assert_eq!(
			db.provenance(space, &query(None, None))
				.await
				.unwrap()
				.len(),
			1
		);
		assert_eq!(db.discard_provenance(space).await.unwrap(), 1);
		assert!(!db.has_provenance(space).await.unwrap());
	}

	#[tokio::test]
	async fn every_provenance_change_advances_the_revision() {
		let (_dir, db) = store().await;
		let space = Uuid::from_u128(1);
		let mut last = db.revision().await.unwrap().value;
		let mut advanced = |now: i64, what: &str| {
			assert!(now > last, "{what} advances the revision");
			last = now;
		};
		db.put_provenance(&row(1, "inbox/a.pdf", "2026-11-01T00:00:00Z"))
			.await
			.unwrap();
		advanced(db.revision().await.unwrap().value, "a copy");
		db.move_provenance(space, "inbox", "papers", &stamp("0002"))
			.await
			.unwrap();
		advanced(db.revision().await.unwrap().value, "a move");
		db.prune_provenance(space, "2026-12-01T00:00:00Z")
			.await
			.unwrap();
		advanced(db.revision().await.unwrap().value, "a prune");
	}

	#[tokio::test]
	async fn a_store_from_before_provenance_reads_as_having_none() {
		let (_dir, db) = store().await;
		sqlx::query("DROP TABLE space_provenance")
			.execute(db.pool())
			.await
			.unwrap();
		let space = Uuid::from_u128(1);
		assert!(!db.has_provenance(space).await.unwrap());
		assert!(db
			.provenance(space, &query(None, None))
			.await
			.unwrap()
			.is_empty());
		assert_eq!(
			db.move_provenance(space, "a", "b", &stamp("1"))
				.await
				.unwrap(),
			0
		);
		assert_eq!(
			db.delete_provenance(space, "a", &stamp("1")).await.unwrap(),
			0
		);
	}
}
