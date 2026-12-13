//! Job database schema and operations
//! This is the database for the job manager, not the global library database.
//! It is used to store the job history and checkpoints with serializable data for resuming jobs.
//! The job database is not synced between devices.
//! Jobs must be dispatched by the action system if initiated by the user.

use super::{
	error::{JobError, JobResult},
	progress::Progress,
	types::{JobId, JobMetrics, JobStatus},
};
use chrono::{DateTime, Utc};
use sea_orm::{
	entity::prelude::*,
	sea_query::{Expr, Query},
	ActiveModelTrait,
	ActiveValue::Set,
	ColumnTrait, ConnectionTrait, DatabaseConnection, DbBackend, DbErr, EntityTrait, QueryFilter,
	QueryOrder, QuerySelect, Schema, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::Path;

pub mod jobs {
	use super::*;

	/// Job record in the database
	#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
	#[sea_orm(table_name = "jobs")]
	pub struct Model {
		#[sea_orm(primary_key, auto_increment = false)]
		pub id: String,
		pub name: String,
		pub state: Vec<u8>,
		pub status: String,
		pub priority: i32,

		// Progress tracking
		pub progress_type: Option<String>,
		pub progress_data: Option<Vec<u8>>,

		// Relationships
		pub parent_job_id: Option<String>,

		// Timestamps
		pub created_at: DateTime<Utc>,
		pub started_at: Option<DateTime<Utc>>,
		pub completed_at: Option<DateTime<Utc>>,
		pub paused_at: Option<DateTime<Utc>>,

		// Error tracking
		pub error_message: Option<String>,
		pub warnings: Option<JsonValue>,
		pub non_critical_errors: Option<JsonValue>,

		// Metrics
		pub metrics: Option<Vec<u8>>,

		// Action context
		/// Serialized ActionContext that spawned this job
		pub action_context: Option<Vec<u8>>,

		/// Action type for efficient querying
		pub action_type: Option<String>,
	}

	#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
	pub enum Relation {}

	impl ActiveModelBehavior for ActiveModel {}

	/// The columns a job listing needs. `state` is left out on purpose: an
	/// indexer over millions of files persists its seen-path set there, so
	/// listing a hundred jobs through the full row reads gigabytes.
	#[derive(Clone, Debug, DerivePartialModel, sea_orm::FromQueryResult)]
	#[sea_orm(entity = "Entity")]
	pub struct ListRow {
		pub id: String,
		pub name: String,
		pub status: String,
		pub progress_data: Option<Vec<u8>>,
		pub parent_job_id: Option<String>,
		pub created_at: DateTime<Utc>,
		pub started_at: Option<DateTime<Utc>>,
		pub completed_at: Option<DateTime<Utc>>,
		pub error_message: Option<String>,
		pub action_context: Option<Vec<u8>>,
		pub action_type: Option<String>,
	}
}

pub mod history {
	use super::*;

	/// Job history record
	#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
	#[sea_orm(table_name = "job_history")]
	pub struct Model {
		#[sea_orm(primary_key, auto_increment = false)]
		pub id: String,
		pub name: String,
		pub status: String,
		pub started_at: DateTime<Utc>,
		pub completed_at: DateTime<Utc>,
		pub duration_ms: i64,
		pub output: Option<Vec<u8>>,
		pub metrics: Option<Vec<u8>>,
	}

	#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
	pub enum Relation {}

	impl ActiveModelBehavior for ActiveModel {}
}

pub mod checkpoint {
	use super::*;

	/// Job checkpoint record
	#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
	#[sea_orm(table_name = "job_checkpoints")]
	pub struct Model {
		#[sea_orm(primary_key, auto_increment = false)]
		pub job_id: String,
		pub checkpoint_data: Vec<u8>,
		pub created_at: DateTime<Utc>,
	}

	#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
	pub enum Relation {}

	impl ActiveModelBehavior for ActiveModel {}
}

pub mod journal {
	use super::*;

	/// One effect a job had on the filesystem, in the order it happened.
	#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
	#[sea_orm(table_name = "job_journal")]
	pub struct Model {
		#[sea_orm(primary_key, auto_increment = false)]
		pub job_id: String,
		#[sea_orm(primary_key, auto_increment = false)]
		pub sequence: i64,
		/// The effect, as MessagePack.
		pub effect: Vec<u8>,
		pub recorded_at: DateTime<Utc>,
		/// The grant behind an agent write, so its change can be attributed
		/// to the agent. `None` for jobs.
		pub grant_id: Option<String>,
	}

	#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
	pub enum Relation {}

	impl ActiveModelBehavior for ActiveModel {}
}

/// Initialize job database
pub async fn init_database(db_file_path: &Path) -> JobResult<DatabaseConnection> {
	use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
	use std::str::FromStr;
	use std::time::Duration;

	// Ensure the parent directory exists
	if let Some(parent) = db_file_path.parent() {
		tokio::fs::create_dir_all(parent).await?;
	}

	let db_url = format!("sqlite://{}?mode=rwc", db_file_path.display());
	let opts = SqliteConnectOptions::from_str(&db_url)
		.map_err(|e| DbErr::Custom(format!("Invalid job DB URL: {}", e)))?
		.busy_timeout(Duration::from_millis(5000))
		.journal_mode(SqliteJournalMode::Wal)
		.synchronous(SqliteSynchronous::Normal)
		.pragma("journal_size_limit", "67108864")
		.pragma("wal_autocheckpoint", "1000");

	let pool = sqlx::pool::PoolOptions::<sqlx::Sqlite>::new()
		.max_connections(10)
		.min_connections(1)
		.acquire_timeout(Duration::from_secs(30))
		.idle_timeout(Duration::from_secs(30))
		.max_lifetime(Duration::from_secs(30))
		.connect_with(opts)
		.await
		.map_err(|e| DbErr::Custom(format!("Failed to connect job database: {}", e)))?;

	let db = sea_orm::SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);

	// Create tables
	create_tables(&db).await?;

	Ok(db)
}

/// Create job tables
async fn create_tables(db: &DatabaseConnection) -> JobResult<()> {
	let schema = Schema::new(DbBackend::Sqlite);

	// Create jobs table if not exists
	let mut jobs_statement = schema.create_table_from_entity(jobs::Entity);
	jobs_statement.if_not_exists();
	db.execute(db.get_database_backend().build(&jobs_statement))
		.await?;

	// Create history table if not exists
	let mut history_statement = schema.create_table_from_entity(history::Entity);
	history_statement.if_not_exists();
	db.execute(db.get_database_backend().build(&history_statement))
		.await?;

	// Create checkpoint table if not exists
	let mut checkpoint_statement = schema.create_table_from_entity(checkpoint::Entity);
	checkpoint_statement.if_not_exists();
	db.execute(db.get_database_backend().build(&checkpoint_statement))
		.await?;

	let mut journal_statement = schema.create_table_from_entity(journal::Entity);
	journal_statement.if_not_exists();
	db.execute(db.get_database_backend().build(&journal_statement))
		.await?;

	// Journals written before agent writes recorded their grant lack the column.
	let columns = db
		.query_all(sea_orm::Statement::from_string(
			DbBackend::Sqlite,
			"SELECT name FROM pragma_table_info('job_journal')",
		))
		.await?;
	let has_grant = columns.iter().any(|row| {
		row.try_get::<String>("", "name")
			.is_ok_and(|name| name == "grant_id")
	});
	if !has_grant {
		db.execute_unprepared("ALTER TABLE job_journal ADD COLUMN grant_id TEXT")
			.await?;
	}
	// The activity feed reads the newest rows first and stops at a cap.
	db.execute_unprepared(
		"CREATE INDEX IF NOT EXISTS job_journal_recorded_at ON job_journal (recorded_at DESC, sequence DESC)",
	)
	.await?;

	Ok(())
}

/// Job database operations
pub struct JobDb {
	conn: DatabaseConnection,
	/// Outcomes of finished jobs whose row could not be written, keyed by job
	/// id. The jobs database lives in the data directory, so a full disk that
	/// fails a job also refuses the row that says so; without this the job
	/// would read as running until the process exits.
	unsettled: parking_lot::Mutex<HashMap<String, Unsettled>>,
}

/// A finished job's outcome that is waiting for its row to be written.
#[derive(Debug, Clone)]
pub struct Unsettled {
	pub status: JobStatus,
	pub error_message: Option<String>,
	pub completed_at: DateTime<Utc>,
}

impl JobDb {
	pub fn new(conn: DatabaseConnection) -> Self {
		Self {
			conn,
			unsettled: Default::default(),
		}
	}

	/// The outcome of a finished job that its row does not hold yet.
	pub fn unsettled(&self, id: &str) -> Option<Unsettled> {
		self.unsettled.lock().get(id).cloned()
	}

	/// Whether any finished job's outcome is waiting for its row.
	pub fn has_unsettled(&self) -> bool {
		!self.unsettled.lock().is_empty()
	}

	/// Write the outcomes that could not be written before, now that a write
	/// is being attempted anyway.
	async fn settle(&self) {
		let pending: Vec<(String, Unsettled)> = self
			.unsettled
			.lock()
			.iter()
			.map(|(id, outcome)| (id.clone(), outcome.clone()))
			.collect();
		for (id, outcome) in pending {
			let Ok(uuid) = id.parse::<uuid::Uuid>() else {
				continue;
			};
			if self
				.write_status(JobId(uuid), outcome.status, None, outcome.error_message)
				.await
				.is_ok()
			{
				self.unsettled.lock().remove(&id);
			}
		}
	}

	pub fn conn(&self) -> &DatabaseConnection {
		&self.conn
	}

	/// Get all queued jobs
	pub async fn get_queued_jobs(&self) -> JobResult<Vec<jobs::Model>> {
		jobs::Entity::find()
			.filter(jobs::Column::Status.eq(JobStatus::Queued.to_string()))
			.all(&self.conn)
			.await
			.map_err(Into::into)
	}

	/// Get a job by ID
	pub async fn get_job(&self, id: JobId) -> JobResult<Option<jobs::Model>> {
		jobs::Entity::find_by_id(id.to_string())
			.one(&self.conn)
			.await
			.map_err(Into::into)
	}

	/// Update job status
	pub async fn update_status(&self, id: JobId, status: JobStatus) -> JobResult<()> {
		let mut job = jobs::ActiveModel {
			id: Set(id.to_string()),
			status: Set(status.to_string()),
			..Default::default()
		};

		// Update timestamps based on status
		match status {
			JobStatus::Running => {
				job.started_at = Set(Some(Utc::now()));
			}
			JobStatus::Paused => {
				job.paused_at = Set(Some(Utc::now()));
			}
			JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled => {
				job.completed_at = Set(Some(Utc::now()));
			}
			_ => {}
		}

		job.update(&self.conn).await?;
		Ok(())
	}

	/// Close a row the process cannot continue: failed, with the reason.
	pub async fn mark_failed(&self, id: JobId, reason: &str) -> JobResult<()> {
		let job = jobs::ActiveModel {
			id: Set(id.to_string()),
			status: Set(JobStatus::Failed.to_string()),
			error_message: Set(Some(
				crate::common::redact::redact_url_credentials(reason).into_owned(),
			)),
			completed_at: Set(Some(Utc::now())),
			..Default::default()
		};
		job.update(&self.conn).await?;
		Ok(())
	}

	/// Update job progress in database
	pub async fn update_progress(&self, job_id: JobId, progress: &Progress) -> JobResult<()> {
		let progress_data = rmp_serde::to_vec(progress).map_err(|e| JobError::serialization(e))?;

		let mut job = jobs::ActiveModel {
			id: Set(job_id.to_string()),
			progress_data: Set(Some(progress_data)),
			..Default::default()
		};

		job.update(&self.conn).await?;
		Ok(())
	}

	/// Update job status and optionally progress atomically.
	///
	/// A finished job's outcome that cannot be written is held in memory,
	/// where listings read it, and written with the next status update.
	pub async fn update_status_and_progress(
		&self,
		job_id: JobId,
		status: JobStatus,
		progress: Option<&Progress>,
		error_message: Option<String>,
	) -> JobResult<()> {
		self.settle().await;
		let error_message = error_message
			.map(|message| crate::common::redact::redact_url_credentials(&message).into_owned());
		let result = self
			.write_status(job_id, status, progress, error_message.clone())
			.await;
		if result.is_err() && status.is_terminal() {
			self.unsettled.lock().insert(
				job_id.to_string(),
				Unsettled {
					status,
					error_message,
					completed_at: Utc::now(),
				},
			);
		}
		result
	}

	async fn write_status(
		&self,
		job_id: JobId,
		status: JobStatus,
		progress: Option<&Progress>,
		error_message: Option<String>,
	) -> JobResult<()> {
		// Use update query builder for partial updates
		let mut update = jobs::Entity::update_many()
			.filter(jobs::Column::Id.eq(job_id.to_string()))
			.col_expr(jobs::Column::Status, Expr::value(status.to_string()));

		// Update progress if provided
		if let Some(prog) = progress {
			let progress_data = rmp_serde::to_vec(prog).map_err(|e| JobError::serialization(e))?;
			update = update.col_expr(jobs::Column::ProgressData, Expr::value(progress_data));
		}

		// Update error message if provided
		if let Some(err_msg) = error_message {
			update = update.col_expr(jobs::Column::ErrorMessage, Expr::value(err_msg));
		}

		// Update timestamps based on status
		let now = Utc::now();
		match status {
			JobStatus::Running => {
				update = update.col_expr(jobs::Column::StartedAt, Expr::value(now));
			}
			JobStatus::Paused => {
				update = update.col_expr(jobs::Column::PausedAt, Expr::value(now));
			}
			JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled => {
				update = update.col_expr(jobs::Column::CompletedAt, Expr::value(now));
			}
			_ => {}
		}

		let result = update.exec(&self.conn).await?;

		if result.rows_affected == 0 {
			return Err(JobError::NotFound(format!(
				"Job {} not found or update failed",
				job_id
			)));
		}

		Ok(())
	}

	/// Append effects to a job's journal, in order after what it holds.
	pub async fn append_journal(
		&self,
		job_id: JobId,
		effects: &[super::journal::Effect],
	) -> JobResult<()> {
		self.append_journal_for(job_id, None, effects).await
	}

	/// [`Self::append_journal`] for an agent write, recording the grant that
	/// made it.
	pub async fn append_journal_for(
		&self,
		job_id: JobId,
		grant_id: Option<uuid::Uuid>,
		effects: &[super::journal::Effect],
	) -> JobResult<()> {
		if effects.is_empty() {
			return Ok(());
		}
		let transaction = self.conn.begin().await?;
		let last: Option<i64> = journal::Entity::find()
			.filter(journal::Column::JobId.eq(job_id.to_string()))
			.select_only()
			.column_as(journal::Column::Sequence.max(), "last")
			.into_tuple()
			.one(&transaction)
			.await?
			.flatten();
		let mut sequence = last.unwrap_or(0);
		let now = Utc::now();
		let rows: Vec<journal::ActiveModel> = effects
			.iter()
			.map(|effect| {
				sequence += 1;
				Ok(journal::ActiveModel {
					job_id: Set(job_id.to_string()),
					sequence: Set(sequence),
					effect: Set(
						rmp_serde::to_vec_named(effect).map_err(|e| JobError::serialization(e))?
					),
					recorded_at: Set(now),
					grant_id: Set(grant_id.map(|id| id.to_string())),
				})
			})
			.collect::<JobResult<_>>()?;
		journal::Entity::insert_many(rows)
			.exec(&transaction)
			.await?;
		transaction.commit().await?;
		Ok(())
	}

	/// A job's journal, in the order it was written.
	pub async fn journal(&self, job_id: JobId) -> JobResult<Vec<super::journal::Recorded>> {
		let rows = journal::Entity::find()
			.filter(journal::Column::JobId.eq(job_id.to_string()))
			.order_by_asc(journal::Column::Sequence)
			.all(&self.conn)
			.await?;
		rows.into_iter()
			.map(|row| {
				Ok(super::journal::Recorded {
					sequence: row.sequence,
					effect: rmp_serde::from_slice(&row.effect)
						.map_err(|e| JobError::serialization(e))?,
					recorded_at: row.recorded_at,
				})
			})
			.collect()
	}

	/// What each job's journal amounts to, for the jobs that have one.
	pub async fn journal_summaries(
		&self,
	) -> JobResult<std::collections::HashMap<String, super::journal::JournalSummary>> {
		let rows = journal::Entity::find().all(&self.conn).await?;
		let mut summaries: std::collections::HashMap<String, super::journal::JournalSummary> =
			std::collections::HashMap::new();
		for row in rows {
			let effect: super::journal::Effect = match rmp_serde::from_slice(&row.effect) {
				Ok(effect) => effect,
				Err(_) => continue,
			};
			let summary = summaries.entry(row.job_id).or_default();
			summary.effects += 1;
			if effect.reversible() {
				summary.reversible += 1;
			}
		}
		Ok(summaries)
	}

	/// Every trashed effect with a known location, newest first, with the
	/// job it belongs to.
	pub async fn trashed(&self) -> JobResult<Vec<(String, super::journal::Recorded)>> {
		let rows = journal::Entity::find()
			.order_by_desc(journal::Column::RecordedAt)
			.order_by_desc(journal::Column::Sequence)
			.all(&self.conn)
			.await?;
		let mut trashed = Vec::new();
		for row in rows {
			let effect: super::journal::Effect = match rmp_serde::from_slice(&row.effect) {
				Ok(effect) => effect,
				Err(_) => continue,
			};
			if matches!(effect, super::journal::Effect::Trashed { to: Some(_), .. }) {
				trashed.push((
					row.job_id,
					super::journal::Recorded {
						sequence: row.sequence,
						effect,
						recorded_at: row.recorded_at,
					},
				));
			}
		}
		Ok(trashed)
	}

	/// Drop the trashed effects whose items are gone, after the trash was
	/// emptied.
	pub async fn forget_trashed(&self, job_id: JobId, sequences: &[i64]) -> JobResult<()> {
		if sequences.is_empty() {
			return Ok(());
		}
		journal::Entity::delete_many()
			.filter(journal::Column::JobId.eq(job_id.to_string()))
			.filter(journal::Column::Sequence.is_in(sequences.iter().copied()))
			.exec(&self.conn)
			.await?;
		Ok(())
	}

	/// Remove a finished job's row, for a run that left nothing worth keeping.
	pub async fn forget(&self, id: JobId) -> JobResult<()> {
		self.unsettled.lock().remove(&id.to_string());
		jobs::Entity::delete_by_id(id.to_string())
			.exec(&self.conn)
			.await?;
		Ok(())
	}

	/// Keep the `keep` newest finished rows named `name` and remove the
	/// rest, returning the ids removed. Unfinished rows are never touched, so
	/// a paused or queued job keeps its state for resume.
	pub async fn prune_finished(&self, name: &str, keep: u64) -> JobResult<Vec<String>> {
		let finished = [
			JobStatus::Completed,
			JobStatus::Failed,
			JobStatus::Cancelled,
		]
		.map(|status| status.to_string());
		let ids: Vec<String> = jobs::Entity::find()
			.select_only()
			.column(jobs::Column::Id)
			.filter(jobs::Column::Name.eq(name))
			.filter(jobs::Column::Status.is_in(finished))
			.order_by_desc(jobs::Column::CompletedAt)
			.order_by_desc(jobs::Column::CreatedAt)
			.limit(i64::MAX as u64)
			.offset(keep)
			.into_tuple()
			.all(&self.conn)
			.await?;
		for chunk in ids.chunks(500) {
			jobs::Entity::delete_many()
				.filter(jobs::Column::Id.is_in(chunk.iter().cloned()))
				.exec(&self.conn)
				.await?;
		}
		Ok(ids)
	}

	/// Clean up old job history
	pub async fn cleanup_history(&self, older_than: DateTime<Utc>) -> JobResult<u64> {
		let result = history::Entity::delete_many()
			.filter(history::Column::CompletedAt.lt(older_than))
			.exec(&self.conn)
			.await?;

		Ok(result.rows_affected)
	}
}
