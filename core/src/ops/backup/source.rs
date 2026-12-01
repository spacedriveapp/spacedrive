//! A space as the backup engine reads it: the live files under the space's
//! folder, its change log and its authority epoch.

use std::{
	io::{self, Read},
	path::PathBuf,
	sync::Arc,
};

use async_trait::async_trait;
use sd_store::EventQuery;
use uuid::Uuid;

use sd_backup::{
	error::{BackupError, Result},
	upload::source::{
		excluded, stat_path, walk_dir, Change, ChangeOp, FileStat, LogBounds, SpaceSource,
	},
};

use crate::{
	context::CoreContext,
	library::Library,
	ops::spaces::{events, store},
};

pub struct CoreSpaceSource {
	pub library: Arc<Library>,
	pub context: Arc<CoreContext>,
	pub source_id: Uuid,
	pub space_id: Uuid,
	pub root: PathBuf,
	pub excludes: Vec<String>,
}

fn source_err(e: impl ToString) -> BackupError {
	BackupError::Source(e.to_string())
}

fn op_of(op: &str) -> Option<ChangeOp> {
	Some(match op {
		"create" => ChangeOp::Create,
		"mkdir" => ChangeOp::Mkdir,
		"modify" => ChangeOp::Modify,
		"move" => ChangeOp::Move,
		"delete" => ChangeOp::Delete,
		_ => return None,
	})
}

impl CoreSpaceSource {
	async fn log(&self) -> Option<Arc<sd_store::SpaceEventLog>> {
		events::log_of(&self.context, self.source_id, self.space_id).await
	}

	async fn edge(&self, newest: bool) -> Result<Option<i64>> {
		let Some(log) = self.log().await else {
			return Ok(None);
		};
		let rows = log
			.read(&EventQuery {
				cursor: None,
				newest,
				path: None,
				limit: 1,
			})
			.await
			.map_err(source_err)?;
		Ok(rows.first().map(|row| row.seq))
	}
}

#[async_trait]
impl SpaceSource for CoreSpaceSource {
	async fn authority_epoch(&self) -> Result<u64> {
		let space = store::find(&self.library, &self.context, self.space_id)
			.await
			.map_err(source_err)?;
		Ok(space.authority_epoch)
	}

	async fn walk(&self) -> Result<Vec<FileStat>> {
		let root = self.root.clone();
		let excludes = self.excludes.clone();
		tokio::task::spawn_blocking(move || walk_dir(&root, &excludes))
			.await
			.map_err(source_err)?
			.map_err(Into::into)
	}

	async fn stat(&self, path: &str) -> Result<Option<FileStat>> {
		if excluded(path, &self.excludes) {
			return Ok(None);
		}
		match stat_path(&self.root.join(path), path.to_owned()) {
			Ok(stat) => Ok(Some(stat)),
			Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
			Err(e) => Err(e.into()),
		}
	}

	fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
		Ok(Box::new(std::fs::File::open(self.root.join(path))?))
	}

	async fn changes(&self, since: i64, limit: u32) -> Result<Vec<Change>> {
		let Some(log) = self.log().await else {
			return Ok(Vec::new());
		};
		let rows = log
			.read(&EventQuery {
				cursor: Some(since),
				newest: false,
				path: None,
				limit,
			})
			.await
			.map_err(source_err)?;
		Ok(rows
			.into_iter()
			.filter_map(|row| {
				Some(Change {
					seq: row.seq,
					op: op_of(&row.op)?,
					path: row.path,
					to_path: row.to_path,
					authority_epoch: row.authority_epoch.max(0) as u64,
				})
			})
			.collect())
	}

	async fn log_bounds(&self) -> Result<LogBounds> {
		Ok(LogBounds {
			oldest: self.edge(false).await?,
			newest: self.edge(true).await?,
		})
	}
}
