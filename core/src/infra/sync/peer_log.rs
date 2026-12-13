//! Per-peer sync log for shared resource changes
//!
//! Each device maintains a small, prunable log of its own changes to shared resources.
//! This log is ordered by HLC and pruned once all peers have acknowledged receiving changes.

use super::hlc::HLC;
use sea_orm::{
	entity::prelude::*, ConnectionTrait, Database, DatabaseConnection, DbBackend, Statement,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

/// Per-peer sync log
///
/// Manages a separate `sync.db` file per library that contains only
/// this device's changes to shared resources.
pub struct PeerLog {
	library_id: Uuid,
	device_id: Uuid,
	conn: DatabaseConnection,
	append_lock: tokio::sync::Mutex<()>,
}

impl PeerLog {
	/// Open or create peer sync log for a library
	pub async fn open(
		library_id: Uuid,
		device_id: Uuid,
		library_path: &Path,
	) -> Result<Self, PeerLogError> {
		use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
		use std::str::FromStr;
		use std::time::Duration;

		let sync_db_path = library_path.join("sync.db");

		let database_url = format!("sqlite://{}?mode=rwc", sync_db_path.display());
		let opts = SqliteConnectOptions::from_str(&database_url)
			.map_err(|e| PeerLogError::ConnectionError(e.to_string()))?
			.busy_timeout(Duration::from_millis(5000))
			.journal_mode(SqliteJournalMode::Wal)
			.synchronous(SqliteSynchronous::Normal)
			.pragma("journal_size_limit", "67108864")
			.pragma("wal_autocheckpoint", "1000");

		let pool = sqlx::pool::PoolOptions::<sqlx::Sqlite>::new()
			.max_connections(1)
			.min_connections(1)
			.acquire_timeout(Duration::from_secs(30))
			.idle_timeout(Duration::from_secs(30))
			.max_lifetime(Duration::from_secs(30))
			.connect_with(opts)
			.await
			.map_err(|e| PeerLogError::ConnectionError(e.to_string()))?;

		let conn = sea_orm::SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);

		// Create tables if they don't exist
		Self::create_tables(&conn).await?;

		Ok(Self {
			library_id,
			device_id,
			conn,
			append_lock: tokio::sync::Mutex::new(()),
		})
	}

	/// Create sync.db tables
	async fn create_tables(conn: &DatabaseConnection) -> Result<(), PeerLogError> {
		// shared_changes table
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			r#"
			CREATE TABLE IF NOT EXISTS shared_changes (
				hlc TEXT PRIMARY KEY,
				model_type TEXT NOT NULL,
				record_uuid TEXT NOT NULL,
				change_type TEXT NOT NULL,
				data TEXT NOT NULL,
				created_at TEXT NOT NULL
			)
			"#
			.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// Indexes for efficient queries
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_shared_changes_hlc ON shared_changes(hlc)".to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_shared_changes_model ON shared_changes(model_type)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// Changes logged before the sidebar's spaces became layouts still name the
		// old models, which no longer resolve; rewrite them so peers can apply them.
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			r#"UPDATE shared_changes SET model_type = 'layout' || substr(model_type, 6),
				data = replace(data, '"space_uuid":', '"layout_uuid":')
			 WHERE model_type IN ('space', 'space_group', 'space_item')"#
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// peer_acks table
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			r#"
			CREATE TABLE IF NOT EXISTS peer_acks (
				peer_device_id TEXT PRIMARY KEY,
				last_acked_hlc TEXT NOT NULL,
				acked_at TEXT NOT NULL
			)
			"#
			.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// device_resource_watermarks table (per-resource sync tracking)
		super::watermarks::ResourceWatermarkStore::init_table(conn)
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// peer_received_watermarks table (shared resource incremental sync)
		super::peer_watermarks::PeerWatermarkStore::init_table(conn)
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// sync_state and peer_catch_up tables (first-backfill and per-peer catch-up markers)
		super::sync_state::SyncStateStore::init_table(conn)
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// backfill_checkpoints table (resumable backfill)
		super::checkpoints::BackfillCheckpointStore::init_table(conn)
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// sync_event_log table (persistent event logging)
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			r#"
			CREATE TABLE IF NOT EXISTS sync_event_log (
				id INTEGER PRIMARY KEY AUTOINCREMENT,
				timestamp TEXT NOT NULL,
				device_id TEXT NOT NULL,
				event_type TEXT NOT NULL,
				category TEXT NOT NULL,
				severity TEXT NOT NULL,
				summary TEXT NOT NULL,
				details TEXT,
				correlation_id TEXT,
				peer_device_id TEXT,
				model_types TEXT,
				record_count INTEGER,
				duration_ms INTEGER
			)
			"#
			.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// Indexes for efficient event queries
		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_sync_event_log_timestamp ON sync_event_log(timestamp)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_sync_event_log_device ON sync_event_log(device_id)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_sync_event_log_type ON sync_event_log(event_type)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_sync_event_log_correlation ON sync_event_log(correlation_id)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		conn.execute(Statement::from_string(
			DbBackend::Sqlite,
			"CREATE INDEX IF NOT EXISTS idx_sync_event_log_peer ON sync_event_log(peer_device_id)"
				.to_string(),
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		Ok(())
	}

	/// Append a shared change entry to the log
	pub async fn append(&self, entry: SharedChangeEntry) -> Result<(), PeerLogError> {
		let _guard = self.append_lock.lock().await;

		let hlc_str = entry.hlc.to_string();
		let change_type_str = entry.change_type.to_string();
		let record_uuid_str = entry.record_uuid.to_string();
		let data_json = serde_json::to_string(&entry.data)
			.map_err(|e| PeerLogError::SerializationError(e.to_string()))?;
		let created_at = chrono::Utc::now().to_rfc3339();

		use sea_orm::TransactionTrait;

		let txn = self
			.conn
			.begin()
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		// Compare against any retained delete tombstones for this UUID by parsed HLC order so
		// out-of-order stale updates or deletes never erase a newer deletion tombstone.
		let delete_rows = txn
			.query_all(Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT hlc FROM shared_changes WHERE record_uuid = ? AND change_type = 'delete'",
				vec![record_uuid_str.clone().into()],
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		for row in delete_rows {
			let existing_hlc_str: String = row
				.try_get("", "hlc")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
			if let Ok(existing_hlc) = HLC::from_string(&existing_hlc_str) {
				if existing_hlc >= entry.hlc {
					return Ok(());
				}
			}
		}

		// Delete + insert atomically inside txn so a failed INSERT never strips an older tombstone.
		txn.execute(Statement::from_sql_and_values(
			DbBackend::Sqlite,
			"DELETE FROM shared_changes WHERE record_uuid = ? AND change_type = 'delete' AND hlc < ?",
			vec![record_uuid_str.clone().into(), hlc_str.clone().into()],
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		txn.execute(Statement::from_sql_and_values(
			DbBackend::Sqlite,
			r#"
			INSERT INTO shared_changes (hlc, model_type, record_uuid, change_type, data, created_at)
			SELECT ?, ?, ?, ?, ?, ?
			WHERE NOT EXISTS (
				SELECT 1 FROM shared_changes
				WHERE record_uuid = ? AND change_type = 'delete' AND hlc >= ?
			)
			"#,
			vec![
				hlc_str.clone().into(),
				entry.model_type.into(),
				record_uuid_str.clone().into(),
				change_type_str.into(),
				data_json.into(),
				created_at.into(),
				record_uuid_str.into(),
				hlc_str.into(),
			],
		))
		.await
		.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		txn.commit()
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		Ok(())
	}

	/// Get changes since a given HLC, up to an optional limit
	///
	/// Passing `limit = Some(N)` pushes `LIMIT N` into SQL so the sender never
	/// materializes the whole log when only a batch is needed. `None` returns
	/// every row (used by tests and bulk maintenance paths only).
	pub async fn get_since(
		&self,
		since: Option<HLC>,
		limit: Option<usize>,
	) -> Result<Vec<SharedChangeEntry>, PeerLogError> {
		// Clamp to i64::MAX so a ludicrously large usize never wraps into a
		// negative value when SQLite binds the parameter.
		let sql_limit = limit.map(|lim| i64::try_from(lim).unwrap_or(i64::MAX));
		let query = match (since, sql_limit) {
			(Some(hlc), Some(lim)) => Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT hlc, model_type, record_uuid, change_type, data FROM shared_changes WHERE hlc > ? ORDER BY hlc ASC LIMIT ?",
				vec![hlc.to_string().into(), lim.into()],
			),
			(Some(hlc), None) => Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT hlc, model_type, record_uuid, change_type, data FROM shared_changes WHERE hlc > ? ORDER BY hlc ASC",
				vec![hlc.to_string().into()],
			),
			(None, Some(lim)) => Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT hlc, model_type, record_uuid, change_type, data FROM shared_changes ORDER BY hlc ASC LIMIT ?",
				vec![lim.into()],
			),
			(None, None) => Statement::from_string(
				DbBackend::Sqlite,
				"SELECT hlc, model_type, record_uuid, change_type, data FROM shared_changes ORDER BY hlc ASC".to_string(),
			),
		};

		let rows = self
			.conn
			.query_all(query)
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		let mut entries = Vec::new();
		for row in rows {
			let hlc_str: String = row
				.try_get("", "hlc")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
			let hlc =
				HLC::from_string(&hlc_str).map_err(|e| PeerLogError::ParseError(e.to_string()))?;

			let model_type: String = row
				.try_get("", "model_type")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

			let record_uuid_str: String = row
				.try_get("", "record_uuid")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
			let record_uuid = Uuid::parse_str(&record_uuid_str)
				.map_err(|e| PeerLogError::ParseError(e.to_string()))?;

			let change_type_str: String = row
				.try_get("", "change_type")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
			let change_type = ChangeType::from_string(&change_type_str)?;

			let data_json: String = row
				.try_get("", "data")
				.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
			let data: serde_json::Value = serde_json::from_str(&data_json)
				.map_err(|e| PeerLogError::SerializationError(e.to_string()))?;

			entries.push(SharedChangeEntry {
				hlc,
				model_type,
				record_uuid,
				change_type,
				data,
			});
		}

		Ok(entries)
	}

	/// Get the maximum HLC from the peer log
	///
	/// Returns the most recent HLC across all shared changes.
	/// This represents the current shared watermark for this device.
	pub async fn get_max_hlc(&self) -> Result<Option<HLC>, PeerLogError> {
		let result = self
			.conn
			.query_one(Statement::from_string(
				DbBackend::Sqlite,
				"SELECT MAX(hlc) as max_hlc FROM shared_changes".to_string(),
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		match result {
			Some(row) => {
				let hlc_str: Option<String> = row.try_get("", "max_hlc").ok();

				if let Some(hlc_s) = hlc_str {
					let hlc = HLC::from_string(&hlc_s)
						.map_err(|e| PeerLogError::ParseError(e.to_string()))?;
					Ok(Some(hlc))
				} else {
					Ok(None)
				}
			}
			None => Ok(None),
		}
	}

	/// Record peer acknowledgment of changes up to an HLC
	pub async fn record_ack(&self, peer_id: Uuid, up_to_hlc: HLC) -> Result<(), PeerLogError> {
		let hlc_str = up_to_hlc.to_string();
		let acked_at = chrono::Utc::now().to_rfc3339();

		self.conn
			.execute(Statement::from_sql_and_values(
				DbBackend::Sqlite,
				r#"
				INSERT OR REPLACE INTO peer_acks (peer_device_id, last_acked_hlc, acked_at)
				VALUES (?, ?, ?)
				"#,
				vec![peer_id.to_string().into(), hlc_str.into(), acked_at.into()],
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		Ok(())
	}

	/// Get the minimum HLC that all peers have acknowledged
	///
	/// Excludes self-ACKs (where peer_device_id == our device_id) from calculation.
	/// Self-ACKs should never exist, but filtering them defensively prevents stale
	/// self-ACKs from blocking pruning.
	async fn get_min_acked_hlc(&self) -> Result<Option<HLC>, PeerLogError> {
		let result = self
			.conn
			.query_one(Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT MIN(last_acked_hlc) as min_hlc FROM peer_acks WHERE peer_device_id != ?",
				vec![self.device_id.to_string().into()],
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		match result {
			Some(row) => {
				let hlc_str: Option<String> = row
					.try_get("", "min_hlc")
					.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

				match hlc_str {
					Some(s) => Ok(Some(
						HLC::from_string(&s)
							.map_err(|e| PeerLogError::ParseError(e.to_string()))?,
					)),
					None => Ok(None),
				}
			}
			None => Ok(None),
		}
	}

	/// Prune acknowledged non-delete entries from the shared log.
	///
	/// Delete tombstones stay retained so newly joining or long-offline peers
	/// still learn that a shared record was deleted.
	pub async fn prune_acked(&self) -> Result<usize, PeerLogError> {
		let min_hlc = self.get_min_acked_hlc().await?;

		match min_hlc {
			Some(hlc) => {
				let hlc_str = hlc.to_string();
				let result = self
					.conn
					.execute(Statement::from_sql_and_values(
						DbBackend::Sqlite,
						"DELETE FROM shared_changes WHERE hlc <= ? AND change_type != 'delete'",
						vec![hlc_str.into()],
					))
					.await
					.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

				Ok(result.rows_affected() as usize)
			}
			None => Ok(0),
		}
	}

	/// Count total entries in log
	pub async fn count(&self) -> Result<usize, PeerLogError> {
		let result = self
			.conn
			.query_one(Statement::from_string(
				DbBackend::Sqlite,
				"SELECT COUNT(*) as count FROM shared_changes".to_string(),
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		match result {
			Some(row) => {
				let count: i64 = row
					.try_get("", "count")
					.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
				Ok(count as usize)
			}
			None => Ok(0),
		}
	}

	/// Get the latest HLC for a specific record UUID
	///
	/// Used for conflict resolution - returns the most recent HLC that was logged
	/// for this record, so we can compare incoming changes against what we've already seen.
	pub async fn get_latest_hlc_for_record(
		&self,
		record_uuid: Uuid,
	) -> Result<Option<HLC>, PeerLogError> {
		let result = self
			.conn
			.query_one(Statement::from_sql_and_values(
				DbBackend::Sqlite,
				"SELECT hlc FROM shared_changes WHERE record_uuid = ? ORDER BY hlc DESC LIMIT 1",
				vec![record_uuid.to_string().into()],
			))
			.await
			.map_err(|e| PeerLogError::QueryError(e.to_string()))?;

		match result {
			Some(row) => {
				let hlc_str: String = row
					.try_get("", "hlc")
					.map_err(|e| PeerLogError::QueryError(e.to_string()))?;
				let hlc = HLC::from_string(&hlc_str)
					.map_err(|e| PeerLogError::ParseError(e.to_string()))?;
				Ok(Some(hlc))
			}
			None => Ok(None),
		}
	}

	/// Get database connection (for advanced queries)
	pub fn conn(&self) -> &DatabaseConnection {
		&self.conn
	}
}

/// Entry in the shared changes log
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
pub struct SharedChangeEntry {
	pub hlc: HLC,
	pub model_type: String,
	pub record_uuid: Uuid,
	pub change_type: ChangeType,
	pub data: serde_json::Value,
}

/// Type of database change
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq)]
pub enum ChangeType {
	Insert,
	Update,
	Delete,
}

impl ChangeType {
	pub fn to_string(&self) -> String {
		match self {
			ChangeType::Insert => "insert".to_string(),
			ChangeType::Update => "update".to_string(),
			ChangeType::Delete => "delete".to_string(),
		}
	}

	pub fn from_string(s: &str) -> Result<Self, PeerLogError> {
		match s {
			"insert" => Ok(ChangeType::Insert),
			"update" => Ok(ChangeType::Update),
			"delete" => Ok(ChangeType::Delete),
			_ => Err(PeerLogError::ParseError(format!(
				"Invalid change type: {}",
				s
			))),
		}
	}
}

/// PeerLog errors
#[derive(Debug, thiserror::Error)]
pub enum PeerLogError {
	#[error("Database connection error: {0}")]
	ConnectionError(String),

	#[error("Database query error: {0}")]
	QueryError(String),

	#[error("Serialization error: {0}")]
	SerializationError(String),

	#[error("Parse error: {0}")]
	ParseError(String),
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::infra::sync::time_source::SystemTimeSource;
	use tempfile::TempDir;

	async fn create_test_peer_log() -> (PeerLog, TempDir) {
		let temp_dir = TempDir::new().unwrap();
		let library_id = Uuid::new_v4();
		let device_id = Uuid::new_v4();

		let peer_log = PeerLog::open(library_id, device_id, temp_dir.path())
			.await
			.unwrap();

		(peer_log, temp_dir)
	}

	#[tokio::test]
	async fn changes_logged_before_the_layout_rename_still_apply() {
		let (peer_log, temp) = create_test_peer_log().await;
		let time = SystemTimeSource;
		let entry = SharedChangeEntry {
			hlc: HLC::now(peer_log.device_id, &time),
			model_type: "space_item".to_string(),
			record_uuid: Uuid::new_v4(),
			change_type: ChangeType::Insert,
			data: serde_json::json!({"space_uuid": "a", "group_uuid": "b"}),
		};
		peer_log.append(entry).await.unwrap();
		let (library_id, device_id) = (peer_log.library_id, peer_log.device_id);
		drop(peer_log);

		let reopened = PeerLog::open(library_id, device_id, temp.path())
			.await
			.unwrap();
		let changes = reopened.get_since(None, None).await.unwrap();
		assert_eq!(changes[0].model_type, "layout_item");
		assert_eq!(
			changes[0].data,
			serde_json::json!({"layout_uuid": "a", "group_uuid": "b"})
		);
	}

	#[tokio::test]
	async fn test_append_and_retrieve() {
		let (peer_log, _temp) = create_test_peer_log().await;
		let time = SystemTimeSource;

		let entry = SharedChangeEntry {
			hlc: HLC::now(peer_log.device_id, &time),
			model_type: "tag".to_string(),
			record_uuid: Uuid::new_v4(),
			change_type: ChangeType::Insert,
			data: serde_json::json!({"name": "test"}),
		};

		peer_log.append(entry.clone()).await.unwrap();

		let entries = peer_log.get_since(None, None).await.unwrap();
		assert_eq!(entries.len(), 1);
		assert_eq!(entries[0].model_type, "tag");
	}

	#[tokio::test]
	async fn test_ack_and_prune() {
		let (peer_log, _temp) = create_test_peer_log().await;
		let time = SystemTimeSource;

		// Add 3 entries
		for i in 0..3 {
			let entry = SharedChangeEntry {
				hlc: HLC::generate(None, peer_log.device_id, &time),
				model_type: "tag".to_string(),
				record_uuid: Uuid::new_v4(),
				change_type: ChangeType::Insert,
				data: serde_json::json!({"name": format!("tag{}", i)}),
			};
			peer_log.append(entry).await.unwrap();
			tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
		}

		let entries = peer_log.get_since(None, None).await.unwrap();
		assert_eq!(entries.len(), 3);

		// Peer A acks first 2
		let peer_a = Uuid::new_v4();
		peer_log.record_ack(peer_a, entries[1].hlc).await.unwrap();

		// Peer B acks all 3
		let peer_b = Uuid::new_v4();
		peer_log.record_ack(peer_b, entries[2].hlc).await.unwrap();

		// Prune - should remove first 2 (min ack)
		let pruned = peer_log.prune_acked().await.unwrap();
		assert_eq!(pruned, 2);

		let remaining = peer_log.get_since(None, None).await.unwrap();
		assert_eq!(remaining.len(), 1);
	}

	#[tokio::test]
	async fn concurrent_delete_and_older_update_never_drop_tombstone() {
		let (peer_log, _temp) = create_test_peer_log().await;
		let peer_log = Arc::new(peer_log);

		for i in 0..64u64 {
			let record_uuid = Uuid::new_v4();
			let older_hlc = HLC {
				timestamp: 1000 + i,
				counter: 0,
				device_id: peer_log.device_id,
			};
			let newer_delete_hlc = HLC {
				timestamp: 2000 + i,
				counter: 0,
				device_id: peer_log.device_id,
			};

			let update = SharedChangeEntry {
				hlc: older_hlc,
				model_type: "layout_item".to_string(),
				record_uuid,
				change_type: ChangeType::Update,
				data: serde_json::json!({"uuid": record_uuid}),
			};
			let delete = SharedChangeEntry {
				hlc: newer_delete_hlc,
				model_type: "layout_item".to_string(),
				record_uuid,
				change_type: ChangeType::Delete,
				data: serde_json::json!({"uuid": record_uuid}),
			};

			let log_a = Arc::clone(&peer_log);
			let log_b = Arc::clone(&peer_log);
			let (res_a, res_b) = tokio::join!(
				tokio::spawn(async move { log_a.append(delete).await }),
				tokio::spawn(async move { log_b.append(update).await })
			);
			res_a.unwrap().unwrap();
			res_b.unwrap().unwrap();
		}

		let entries = peer_log.get_since(None, None).await.unwrap();
		let delete_count = entries
			.iter()
			.filter(|entry| entry.change_type == ChangeType::Delete)
			.count();
		assert_eq!(delete_count, 64);
	}

	#[tokio::test]
	async fn failed_newer_insert_preserves_existing_delete_tombstone() {
		let (peer_log, _temp) = create_test_peer_log().await;
		let record_uuid = Uuid::new_v4();

		let delete_hlc = HLC {
			timestamp: 1000,
			counter: 0,
			device_id: peer_log.device_id,
		};
		let delete = SharedChangeEntry {
			hlc: delete_hlc,
			model_type: "layout_item".to_string(),
			record_uuid,
			change_type: ChangeType::Delete,
			data: serde_json::json!({"uuid": record_uuid}),
		};
		peer_log.append(delete).await.unwrap();

		peer_log
			.conn
			.execute(Statement::from_string(
				DbBackend::Sqlite,
				"CREATE TRIGGER fail_insert_test BEFORE INSERT ON shared_changes BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END;".to_string(),
			))
			.await
			.unwrap();

		let newer_insert = SharedChangeEntry {
			hlc: HLC {
				timestamp: 2000,
				counter: 0,
				device_id: peer_log.device_id,
			},
			model_type: "layout_item".to_string(),
			record_uuid,
			change_type: ChangeType::Insert,
			data: serde_json::json!({"uuid": record_uuid}),
		};
		assert!(peer_log.append(newer_insert).await.is_err());

		let entries = peer_log.get_since(None, None).await.unwrap();
		assert_eq!(entries.len(), 1);
		assert_eq!(entries[0].change_type, ChangeType::Delete);
		assert_eq!(entries[0].hlc, delete_hlc);
	}
}
