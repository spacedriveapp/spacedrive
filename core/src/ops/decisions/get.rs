//! `decisions.get`: every answer stored for one file.

use std::sync::Arc;

use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

use super::{
	backend::Answers,
	run::{local_path, relative_under},
};
use crate::{
	context::CoreContext,
	domain::SdPath,
	infra::{
		db::entities::source,
		query::{LibraryQuery, QueryError, QueryResult},
	},
};

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionGetInput {
	pub path: SdPath,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DecisionGetOutput {
	/// The file's record, or None when no source of this library records
	/// the file. `decisions` is empty then.
	pub record_uuid: Option<Uuid>,
	/// One entry per schema asked about the file, by schema id.
	pub decisions: Vec<FileDecision>,
}

/// One schema's answers for one file.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct FileDecision {
	pub schema: String,
	pub schema_version: u32,
	/// The backend and model that answered, such as `ollama/clef-flash`.
	pub model: String,
	/// Unix milliseconds.
	pub decided_at: i64,
	/// The file changed after it was decided, so the answers describe
	/// bytes it no longer holds.
	pub stale: bool,
	/// Why the file was not decided. The answers are empty then.
	pub skipped: Option<String>,
	/// Every question's answer with the probability of each option. For a
	/// duplicate group schema, each question holds the probability that
	/// this copy is the one to keep.
	pub answers: Answers,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionGetQuery {
	input: DecisionGetInput,
}

impl LibraryQuery for DecisionGetQuery {
	type Input = DecisionGetInput;
	type Output = DecisionGetOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		local_path(&input.path).map_err(QueryError::InvalidInput)?;
		Ok(Self { input })
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let path = local_path(&self.input.path).map_err(QueryError::InvalidInput)?;
		let library_id = session
			.current_library_id
			.ok_or_else(|| QueryError::Internal("No library in session".to_string()))?;
		let library = context
			.libraries()
			.await
			.get_library(library_id)
			.await
			.ok_or_else(|| QueryError::Internal("Library not found".to_string()))?;
		let not_found = DecisionGetOutput {
			record_uuid: None,
			decisions: Vec::new(),
		};
		let index = context.volume_index();
		let Some((source_id, path)) = index.source_reached_by(&path).await else {
			return Ok(not_found);
		};
		// Tracking refuses a path two libraries would share, so a source
		// another library registered never answers for this one.
		let registered = source::Entity::find()
			.filter(source::Column::Uuid.eq(source_id))
			.one(library.db().conn())
			.await
			.map_err(|e| QueryError::Internal(e.to_string()))?;
		if registered.is_none() {
			return Ok(not_found);
		}
		let Some(root) = index.source_root(source_id) else {
			return Ok(not_found);
		};
		let Some(store) = index.store_for(&root).await else {
			return Ok(not_found);
		};
		// Reading saved answers needs only the indexed path, so a file that
		// is gone or moved still finds the answers its record holds.
		let relative = match relative_under(&root, &path).await {
			Some(relative) => relative,
			None => match path.strip_prefix(&root) {
				Ok(relative) => relative
					.components()
					.map(|component| component.as_os_str().to_string_lossy())
					.collect::<Vec<_>>()
					.join("/"),
				Err(_) => return Ok(not_found),
			},
		};
		let internal = |e: &dyn std::fmt::Display| QueryError::Internal(e.to_string());
		let Some(record_uuid) = store
			.db()
			.resolve_path(&relative)
			.await
			.map_err(|e| internal(&e))?
		else {
			return Ok(not_found);
		};
		let stored = store
			.decision_index()
			.await
			.map_err(|e| internal(&e))?
			.for_record(record_uuid)
			.await
			.map_err(|e| internal(&e))?;
		let decisions = stored
			.into_iter()
			.map(|stored| {
				let row = stored.row;
				Ok(FileDecision {
					answers: serde_json::from_str(&row.answers).map_err(|e| internal(&e))?,
					schema: row.schema,
					schema_version: u32::try_from(row.schema_version).unwrap_or(0),
					model: row.model,
					decided_at: row.decided_at,
					stale: stored.stale,
					skipped: row.skipped,
				})
			})
			.collect::<QueryResult<Vec<_>>>()?;
		Ok(DecisionGetOutput {
			record_uuid: Some(record_uuid),
			decisions,
		})
	}
}

crate::register_library_query!(DecisionGetQuery, "decisions.get");
