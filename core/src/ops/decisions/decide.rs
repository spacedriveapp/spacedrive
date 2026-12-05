//! One file or one group of copies, asked and turned into rows.
//!
//! Kept apart from the job so the same steps run under a test with a fixed
//! backend and a real decision index.

use std::path::Path;

use sd_store::{DecisionFile, DecisionRow, DuplicateGroup, GroupStamp};

use super::{
	backend::{check_answers, Answer, Answers, BackendError, DecisionBackend, DecisionRequest},
	schema::DecisionSchema,
	state::{duplicate_state, file_state, FileState, TextSource},
};

/// What asking about a file or a group came to.
pub enum Outcome {
	/// Rows to write: one for a file, one per copy for a group.
	Decided(Vec<DecisionRow>),
	/// The file cannot be read the way the schema needs. The row records
	/// why, so the file is not tried again until it changes.
	Skipped(DecisionRow),
	/// The file's text is not extracted yet. Nothing is written, so the
	/// file stays pending for the next run.
	Waiting,
	/// The model did not answer, or answered in a shape that does not fit
	/// the questions. Nothing is written, so the file stays pending.
	Failed(BackendError),
}

pub struct Decider<'a> {
	pub schema: &'a DecisionSchema,
	pub backend: &'a dyn DecisionBackend,
	/// `backend.model()`, kept so every row of a run names the same model.
	pub model: String,
	/// The forced run's cutoff, the least `refresh_mark` a row it writes
	/// carries, so the row never counts as pending again however the clock
	/// moves.
	pub not_before: i64,
}

impl<'a> Decider<'a> {
	pub fn new(schema: &'a DecisionSchema, backend: &'a dyn DecisionBackend) -> Self {
		Self {
			schema,
			backend,
			model: backend.model(),
			not_before: 0,
		}
	}

	pub async fn file(
		&self,
		root: &Path,
		file: &DecisionFile,
		text: Option<&TextSource<'_>>,
	) -> anyhow::Result<Outcome> {
		let (state, images) = match file_state(self.schema, root, file, text).await? {
			FileState::Skipped(reason) => {
				return Ok(Outcome::Skipped(self.row(
					file,
					&Answers::new(),
					Some(reason),
					None,
				)?))
			}
			FileState::Waiting => return Ok(Outcome::Waiting),
			FileState::Ready { state, images } => (state, images),
		};
		let request = DecisionRequest {
			state,
			images,
			questions: self.schema.questions.clone(),
		};
		Ok(match self.ask(request).await {
			Ok(answers) => Outcome::Decided(vec![self.row(file, &answers, None, None)?]),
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
		let answers = match self.ask(request).await {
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
			let group = GroupStamp {
				path: copy.external_id.clone(),
				size: group.copies.len() as i64,
			};
			rows.push(self.row(copy, &per_copy, None, Some(group))?);
		}
		Ok(Outcome::Decided(rows))
	}

	/// The backend's answers, checked against the questions whichever
	/// backend gave them, so a partial distribution is never stored.
	async fn ask(&self, request: DecisionRequest) -> Result<Answers, BackendError> {
		let questions = request.questions.clone();
		let answers = self.backend.decide(request).await?;
		check_answers(&questions, &answers)?;
		Ok(answers)
	}

	fn row(
		&self,
		file: &DecisionFile,
		answers: &Answers,
		skipped: Option<String>,
		group: Option<GroupStamp>,
	) -> anyhow::Result<DecisionRow> {
		let now = chrono::Utc::now().timestamp_millis();
		Ok(DecisionRow {
			record_uuid: file.record_uuid,
			schema: self.schema.id.clone(),
			schema_version: i64::from(self.schema.version),
			model: self.model.clone(),
			size: file.size,
			mtime: file.mtime,
			extension: file.extension.clone(),
			group,
			answers: serde_json::to_string(answers)?,
			skipped,
			decided_at: now,
			refresh_mark: now.max(self.not_before),
		})
	}
}
