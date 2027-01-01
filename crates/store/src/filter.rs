//! # Filtered copies
//!
//! Takes folders out of a copy of a filesystem store before the copy leaves
//! this device: their records, and every other row that names something in
//! them. Only a copy is ever filtered. The rows of a store itself include a
//! person's assertions, which nothing can rebuild.
//!
//! The file is vacuumed afterwards, since a deleted row stays readable in a
//! free page. Filtering the same copy the same way gives the same bytes, which
//! is what lets an interrupted transfer resume against a fresh copy.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteSynchronous};
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::error::Result;

/// What to leave out. Paths are `/`-separated and relative to the source
/// root, as the store holds them.
pub trait LeftOut: Sync {
	/// Whether `path` is left out. Everything in such a folder is too, unless
	/// this says otherwise of a folder deeper in it.
	fn path(&self, path: &str) -> bool;
	/// The same for a path on this device outside the source.
	fn elsewhere(&self, path: &Path) -> bool;
	/// The same for what a link in `folder` says it leads to.
	fn link(&self, folder: &str, target: &str) -> bool;
	/// An SQL `LIKE` pattern that matches every file name left out for the
	/// name alone.
	fn names_like(&self) -> &str;
}

/// Take `left_out` out of the store copy at `copy`. Returns whether anything
/// was; when not, the file is as it was.
///
/// A folder that is left out is kept, alone, when it leads to one that is not.
pub async fn filter_copy(copy: &Path, left_out: &dyn LeftOut) -> Result<bool> {
	let mut db = SqliteConnectOptions::new()
		.filename(copy)
		.create_if_missing(false)
		.foreign_keys(true)
		.journal_mode(SqliteJournalMode::Delete)
		// A copy that does not survive a crash is made again.
		.synchronous(SqliteSynchronous::Off)
		.pragma("temp_store", "MEMORY")
		.connect()
		.await?;
	let changed = filter(&mut db, left_out).await;
	if let Ok(true) = changed {
		sqlx::query("VACUUM").execute(&mut db).await?;
	}
	db.close().await?;
	changed
}

async fn filter(db: &mut SqliteConnection, left_out: &dyn LeftOut) -> Result<bool> {
	let tables: HashSet<String> =
		sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
			.fetch_all(&mut *db)
			.await?
			.into_iter()
			.collect();
	// An adapter's records are not files, whatever their keys look like.
	if !tables.contains("facet_file") {
		return Ok(false);
	}

	let mut tx = db.begin().await?;
	let revision: Option<i64> = match tables.contains("_revision") {
		true => {
			sqlx::query_scalar("SELECT value FROM _revision WHERE id = 1")
				.fetch_optional(&mut *tx)
				.await?
		}
		false => None,
	};
	for sql in [
		"CREATE TEMP TABLE closed_folder (uuid BLOB PRIMARY KEY)",
		"CREATE TEMP TABLE gone (uuid BLOB PRIMARY KEY)",
		"CREATE TEMP TABLE gone_content (uuid BLOB PRIMARY KEY)",
	] {
		sqlx::query(sql).execute(&mut *tx).await?;
	}
	let mut changed = false;

	// Folders.
	let folders: Vec<(Uuid, String)> =
		sqlx::query_as("SELECT record_uuid, path FROM directory_path ORDER BY path")
			.fetch_all(&mut *tx)
			.await?;
	let (closed, open): (Vec<_>, Vec<_>) =
		folders.iter().partition(|(_, path)| left_out.path(path));
	let mut gone: HashMap<&str, Uuid> = closed
		.iter()
		.map(|(uuid, path)| (path.as_str(), *uuid))
		.collect();
	if !gone.is_empty() {
		for (_, path) in open {
			for (end, _) in path.match_indices('/') {
				gone.remove(&path[..end]);
			}
		}
	}
	for (uuid, path) in closed {
		insert(&mut tx, "closed_folder", *uuid).await?;
		if gone.contains_key(path.as_str()) {
			insert(&mut tx, "gone", *uuid).await?;
		}
	}

	// Files: those in a closed folder, and those closed for their own name.
	sqlx::query(
		"INSERT OR IGNORE INTO gone SELECT uuid FROM record \
		 WHERE parent_uuid IN (SELECT uuid FROM closed_folder) \
		 AND uuid NOT IN (SELECT record_uuid FROM directory_path)",
	)
	.execute(&mut *tx)
	.await?;
	// What is directly in the source root has no parent record.
	if left_out.path("") {
		sqlx::query(
			"INSERT OR IGNORE INTO gone SELECT uuid FROM record WHERE parent_uuid IS NULL \
			 AND uuid NOT IN (SELECT record_uuid FROM directory_path)",
		)
		.execute(&mut *tx)
		.await?;
	}
	let named: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
		"SELECT r.uuid, d.path, r.title FROM record r \
		 LEFT JOIN directory_path d ON d.record_uuid = r.parent_uuid WHERE r.title LIKE ?",
	)
	.bind(left_out.names_like())
	.fetch_all(&mut *tx)
	.await?;
	for (uuid, folder, name) in named {
		// A folder with such a name was settled above.
		let is_folder = folders.iter().any(|(folder, _)| *folder == uuid);
		if !is_folder && left_out.path(&join(folder.as_deref(), &name)) {
			insert(&mut tx, "gone", uuid).await?;
		}
	}

	// Their contents, where nothing that stays has the same.
	sqlx::query(
		"INSERT OR IGNORE INTO gone_content SELECT c.uuid FROM content c \
		 JOIN record r ON r.content_id = c.id WHERE r.uuid IN (SELECT uuid FROM gone) \
		 UNION SELECT c.candidate_uuid FROM content c \
		 JOIN record r ON r.content_id = c.id WHERE r.uuid IN (SELECT uuid FROM gone) \
		 AND c.candidate_uuid IS NOT NULL",
	)
	.execute(&mut *tx)
	.await?;
	sqlx::query(
		"CREATE TEMP TABLE gone_content_row AS SELECT DISTINCT content_id AS id FROM record \
		 WHERE uuid IN (SELECT uuid FROM gone) AND content_id IS NOT NULL",
	)
	.execute(&mut *tx)
	.await?;

	// The facet tables and `edge` go with their records.
	for table in ["record_overlay", "tag_assertion", "directory_path"] {
		if tables.contains(table) {
			changed |= execute(
				&mut tx,
				&format!("DELETE FROM {table} WHERE record_uuid IN (SELECT uuid FROM gone)"),
			)
			.await?;
		}
	}
	changed |= execute(
		&mut tx,
		"DELETE FROM record WHERE uuid IN (SELECT uuid FROM gone)",
	)
	.await?;
	execute(
		&mut tx,
		"DELETE FROM content WHERE id IN (SELECT id FROM gone_content_row) \
		 AND id NOT IN (SELECT content_id FROM record WHERE content_id IS NOT NULL)",
	)
	.await?;
	if tables.contains("content_sidecar") {
		execute(
			&mut tx,
			"DELETE FROM content_sidecar WHERE content_uuid IN (SELECT uuid FROM gone_content) \
			 AND content_uuid NOT IN (SELECT uuid FROM content) AND content_uuid NOT IN \
			 (SELECT candidate_uuid FROM content WHERE candidate_uuid IS NOT NULL)",
		)
		.await?;
	}

	// Assertions outlive their records, so these are checked by path too.
	for table in ["record_overlay", "tag_assertion"] {
		if !tables.contains(table) {
			continue;
		}
		let paths: Vec<String> = sqlx::query_scalar(&format!(
			"SELECT DISTINCT external_id FROM {table} WHERE external_id IS NOT NULL"
		))
		.fetch_all(&mut *tx)
		.await?;
		for path in paths.iter().filter(|path| left_out.path(path)) {
			sqlx::query(&format!("DELETE FROM {table} WHERE external_id = ?"))
				.bind(path)
				.execute(&mut *tx)
				.await?;
			changed = true;
		}
	}
	changed |= spaces(&mut tx, &tables, left_out).await?;
	if tables.contains("deep_scope") {
		changed |= deep_scope(&mut tx, left_out).await?;
	}

	let links: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
		"SELECT r.uuid, d.path, f.link_target FROM facet_file f \
		 JOIN record r ON r.uuid = f.record_uuid \
		 LEFT JOIN directory_path d ON d.record_uuid = r.parent_uuid \
		 WHERE f.link_target IS NOT NULL",
	)
	.fetch_all(&mut *tx)
	.await?;
	for (uuid, folder, target) in links {
		if left_out.link(folder.as_deref().unwrap_or(""), &target) {
			sqlx::query("UPDATE facet_file SET link_target = NULL WHERE record_uuid = ?")
				.bind(uuid)
				.execute(&mut *tx)
				.await?;
			changed = true;
		}
	}

	if !changed {
		tx.rollback().await?;
		return Ok(false);
	}
	// The copy is still the store at the revision it was taken at.
	if let Some(revision) = revision {
		sqlx::query("UPDATE _revision SET value = ? WHERE id = 1")
			.bind(revision)
			.execute(&mut *tx)
			.await?;
	}
	tx.commit().await?;
	Ok(true)
}

/// Spaces in a folder that is left out, with their grants, grants on such a
/// folder in any other space, and records of copies that came from one or went
/// to one.
async fn spaces(
	tx: &mut SqliteConnection,
	tables: &HashSet<String>,
	left_out: &dyn LeftOut,
) -> Result<bool> {
	if !tables.contains("space") {
		return Ok(false);
	}
	let mut changed = false;
	let mut roots = HashMap::new();
	let spaces: Vec<(Uuid, String)> = sqlx::query_as("SELECT uuid, root FROM space")
		.fetch_all(&mut *tx)
		.await?;
	for (uuid, root) in spaces {
		if !left_out.path(&root) {
			roots.insert(uuid, root);
			continue;
		}
		for (table, column) in [
			("space", "uuid"),
			("space_grant", "space_uuid"),
			("space_provenance", "space_uuid"),
		] {
			if tables.contains(table) {
				sqlx::query(&format!("DELETE FROM {table} WHERE {column} = ?"))
					.bind(uuid)
					.execute(&mut *tx)
					.await?;
			}
		}
		changed = true;
	}
	if tables.contains("space_grant") {
		// An empty subtree is the whole space, which was settled above.
		let grants: Vec<(Uuid, Uuid, String)> =
			sqlx::query_as("SELECT uuid, space_uuid, subtree FROM space_grant WHERE subtree <> ''")
				.fetch_all(&mut *tx)
				.await?;
		for (uuid, space, subtree) in grants {
			let root = roots.get(&space).map(String::as_str);
			if left_out.path(&join(root, &subtree)) {
				sqlx::query("DELETE FROM space_grant WHERE uuid = ?")
					.bind(uuid)
					.execute(&mut *tx)
					.await?;
				changed = true;
			}
		}
	}
	if tables.contains("space_provenance") {
		let copies: Vec<(Uuid, Uuid, String, String)> =
			sqlx::query_as("SELECT uuid, space_uuid, path, from_path FROM space_provenance")
				.fetch_all(&mut *tx)
				.await?;
		for (uuid, space, path, from) in copies {
			let root = roots.get(&space).map(String::as_str);
			if left_out.elsewhere(Path::new(&from)) || left_out.path(&join(root, &path)) {
				sqlx::query("DELETE FROM space_provenance WHERE uuid = ?")
					.bind(uuid)
					.execute(&mut *tx)
					.await?;
				changed = true;
			}
		}
	}
	Ok(changed)
}

async fn deep_scope(tx: &mut SqliteConnection, left_out: &dyn LeftOut) -> Result<bool> {
	let Some(subtrees) =
		sqlx::query_scalar::<_, String>("SELECT subtrees FROM deep_scope WHERE id = 1")
			.fetch_optional(&mut *tx)
			.await?
	else {
		return Ok(false);
	};
	let mut subtrees: Vec<String> = serde_json::from_str(&subtrees)?;
	let before = subtrees.len();
	// An empty path is the whole source, which names nothing.
	subtrees.retain(|path| path.is_empty() || !left_out.path(path));
	if subtrees.len() == before {
		return Ok(false);
	}
	sqlx::query("UPDATE deep_scope SET subtrees = ? WHERE id = 1")
		.bind(serde_json::to_string(&subtrees)?)
		.execute(&mut *tx)
		.await?;
	Ok(true)
}

async fn insert(tx: &mut SqliteConnection, table: &str, uuid: Uuid) -> Result<()> {
	sqlx::query(&format!("INSERT OR IGNORE INTO {table} VALUES (?)"))
		.bind(uuid)
		.execute(&mut *tx)
		.await?;
	Ok(())
}

/// Whether `sql` changed any row.
async fn execute(tx: &mut SqliteConnection, sql: &str) -> Result<bool> {
	Ok(sqlx::query(sql).execute(&mut *tx).await?.rows_affected() > 0)
}

fn join(folder: Option<&str>, name: &str) -> String {
	match folder {
		Some(folder) if !folder.is_empty() => format!("{folder}/{name}"),
		_ => name.to_string(),
	}
}
