//! One file or one group of copies, asked and turned into rows.
//!
//! Kept apart from the job so the same steps run under a test with a fixed
//! backend and a real decision index.

use std::path::Path;

use sd_store::{ContentTextIndex, DecisionFile, DecisionRow, DuplicateGroup};

use super::{
	backend::{Answer, Answers, BackendError, DecisionBackend, DecisionRequest},
	schema::DecisionSchema,
	state::{duplicate_state, file_state, FileState},
};

/// What asking about a file or a group came to.
pub enum Outcome {
	/// Rows to write: one for a file, one per copy for a group.
	Decided(Vec<DecisionRow>),
	/// The file cannot be read the way the schema needs. The row records
	/// why, so the file is not tried again until it changes.
	Skipped(DecisionRow),
	/// The model did not answer. Nothing is written, so the file stays
	/// pending.
	Failed(BackendError),
}

pub struct Decider<'a> {
	pub schema: &'a DecisionSchema,
	pub backend: &'a dyn DecisionBackend,
	/// `backend.model()`, kept so every row of a run names the same model.
	pub model: String,
}

impl<'a> Decider<'a> {
	pub fn new(schema: &'a DecisionSchema, backend: &'a dyn DecisionBackend) -> Self {
		Self {
			schema,
			backend,
			model: backend.model(),
		}
	}

	pub async fn file(
		&self,
		root: &Path,
		file: &DecisionFile,
		text: Option<&ContentTextIndex>,
	) -> anyhow::Result<Outcome> {
		let (state, images) = match file_state(self.schema, root, file, text).await? {
			FileState::Skipped(reason) => {
				return Ok(Outcome::Skipped(self.row(
					file,
					&Answers::new(),
					Some(reason),
				)?))
			}
			FileState::Ready { state, images } => (state, images),
		};
		let request = DecisionRequest {
			state,
			images,
			questions: self.schema.questions.clone(),
		};
		Ok(match self.backend.decide(request).await {
			Ok(answers) => Outcome::Decided(vec![self.row(file, &answers, None)?]),
			Err(error) => Outcome::Failed(error),
		})
	}

	/// Each copy's row holds, per question, the probability that this copy
	/// is the one to keep.
	pub async fn group(&self, group: &DuplicateGroup) -> anyhow::Result<Outcome> {
		let (state, questions) = duplicate_state(self.schema, group);
		let request = DecisionRequest {
			state,
			images: Vec::new(),
			questions,
		};
		let answers = match self.backend.decide(request).await {
			Ok(answers) => answers,
			Err(error) => return Ok(Outcome::Failed(error)),
		};
		let mut rows = Vec::with_capacity(group.copies.len());
		for (index, copy) in group.copies.iter().enumerate() {
			let option = format!("copy_{}", index + 1);
			let per_copy: Answers = answers
				.iter()
				.filter_map(|(question, answer)| match answer {
					Answer::Choice { probabilities, .. } => Some((
						question.clone(),
						Answer::Noul {
							noul: probabilities.get(&option).copied().unwrap_or(0.0),
						},
					)),
					_ => None,
				})
				.collect();
			rows.push(self.row(copy, &per_copy, None)?);
		}
		Ok(Outcome::Decided(rows))
	}

	fn row(
		&self,
		file: &DecisionFile,
		answers: &Answers,
		skipped: Option<String>,
	) -> anyhow::Result<DecisionRow> {
		Ok(DecisionRow {
			record_uuid: file.record_uuid,
			schema: self.schema.id.clone(),
			schema_version: i64::from(self.schema.version),
			model: self.model.clone(),
			size: file.size,
			mtime: file.mtime,
			extension: file.extension.clone(),
			answers: serde_json::to_string(answers)?,
			skipped,
			decided_at: chrono::Utc::now().timestamp_millis(),
		})
	}
}
