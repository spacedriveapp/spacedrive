//! Error types for the source store.

/// Everything that can go wrong opening or writing a source store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	#[error("database error: {0}")]
	Database(#[from] sqlx::Error),

	#[error("schema parse error: {0}")]
	SchemaParse(String),

	#[error("source not found: {0}")]
	SourceNotFound(String),

	#[error("source index uses an unsupported generation: {0}")]
	UnsupportedGeneration(String),

	/// The store was written by a newer build. Neither a writer nor a reader
	/// of this build may touch it; the remedy is upgrading this build.
	#[error(
		"store schema version {found} is newer than this build's {supported}; upgrade required"
	)]
	NewerSchema { found: i64, supported: i64 },

	/// The backup taken before a schema upgrade could not be made or could
	/// not be verified. Nothing was migrated: the store is still at the
	/// version it started at.
	#[error("pre-upgrade backup failed, store left unmigrated: {0}")]
	BackupFailed(String),

	/// An identity hold resolution was refused; nothing was written.
	#[error("{0}")]
	Hold(#[from] crate::hold::HoldRefusal),

	#[error("io error: {0}")]
	Io(#[from] std::io::Error),

	#[error("json error: {0}")]
	Json(#[from] serde_json::Error),

	#[error("{0}")]
	Other(String),
}

impl Error {
	/// Whether this failed because the volume holding the store is full.
	///
	/// Disk full is a property of the volume rather than of any row, so a
	/// caller that retries row by row only repeats the failure.
	pub fn is_disk_full(&self) -> bool {
		match self {
			Error::Database(error) => sqlx_disk_full(error),
			Error::Io(error) => io_disk_full(error),
			_ => false,
		}
	}

	/// Whether this failed because another connection held the write lock
	/// past the busy timeout.
	pub fn is_busy(&self) -> bool {
		const SQLITE_BUSY: i32 = 5;
		match self {
			Error::Database(sqlx::Error::Database(error)) => error
				.code()
				.and_then(|code| code.parse::<i32>().ok())
				.is_some_and(|code| code & 0xff == SQLITE_BUSY),
			_ => false,
		}
	}
}

/// SQLite reports a full disk, and a database grown past `max_page_count`,
/// as `SQLITE_FULL`. A connection that has to build the WAL index on a full
/// volume fails earlier, with `SQLITE_IOERR_SHMSIZE`, before it can write a
/// row.
pub fn sqlx_disk_full(error: &sqlx::Error) -> bool {
	const SQLITE_FULL: i32 = 13;
	const SQLITE_IOERR_SHMSIZE: i32 = 4874;
	match error {
		sqlx::Error::Database(error) => error
			.code()
			.and_then(|code| code.parse::<i32>().ok())
			.is_some_and(|code| code & 0xff == SQLITE_FULL || code == SQLITE_IOERR_SHMSIZE),
		sqlx::Error::Io(error) => io_disk_full(error),
		_ => false,
	}
}

pub fn io_disk_full(error: &std::io::Error) -> bool {
	error.kind() == std::io::ErrorKind::StorageFull
}

pub type Result<T> = std::result::Result<T, Error>;
