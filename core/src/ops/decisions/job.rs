//! # Decision job
//!
//! Asks one schema about every file at or under a set of paths of one
//! source, or about every group of copies there, and writes the answers to
//! the source's decision index.
//!
//! The work queue is the index itself: a file is pending until a row for the
//! schema exists stamped with its current size, mtime and extension, the
//! schema's version and the model. That makes the job resumable for free, an
//! edited file is decided again on the next run, and a renamed one is not.
//! A forced run asks again about every row written before it started,
//! replacing each answer only once the new one arrives, so a model that is
//! down leaves the earlier answers in place.

use std::path::PathBuf;

use sd_store::{DecisionIndex, DecisionScope};
use serde::{Deserialize, Serialize};

use super::{
	backend,
	decide::{Decider, Outcome},
	schema::{find_schema, DecisionReads, DecisionSubject},
	state::TextSource,
};
use crate::infra::job::{generic_progress::GenericProgress, prelude::*};

/// Files or groups claimed per round.
const BATCH_SIZE: usize = 16;

/// Decides one schema over paths of one source.
#[derive(Debug, Serialize, Deserialize, Job)]
pub struct DecisionJob {
	/// The source's root, which is how its store is found.
	root: PathBuf,
	/// Files and directories relative to `root`. An empty string is the
	/// whole source.
	targets: Vec<String>,
	schema: String,
	/// Unix milliseconds. Rows written before this are asked again, which
	/// is how a forced run works; 0 for a normal run.
	#[serde(default)]
	asked_before: i64,
	/// The target the pass has reached.
	#[serde(default)]
	target: usize,
	/// The record row the pass has reached within the target. A file that
	/// failed is not tried again in the same run.
	#[serde(default)]
	cursor: i64,
	/// The sampled hash a duplicate pass has reached within the target.
	#[serde(default)]
	hash_cursor: String,
}

impl DecisionJob {
	pub fn new(root: PathBuf, targets: Vec<String>, schema: String, asked_before: i64) -> Self {
		Self {
			root,
			targets,
			schema,
			asked_before,
			target: 0,
			cursor: 0,
			hash_cursor: String::new(),
		}
	}
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionJobOutput {
	pub schema: String,
	pub model: String,
	/// Files or groups the model answered.
	pub decided: u64,
	/// Files that could not be read, such as an image no codec decodes.
	pub skipped: u64,
	/// Files the model refused. Left pending.
	pub failed: u64,
	/// Files whose text the text pass has not read yet. Left pending.
	#[serde(default)]
	pub waiting: u64,
	/// Rows removed because their file is gone.
	pub pruned: u64,
}

impl From<DecisionJobOutput> for JobOutput {
	fn from(output: DecisionJobOutput) -> Self {
		JobOutput::custom(output)
	}
}

impl Job for DecisionJob {
	const NAME: &'static str = "decisions";
	const RESUMABLE: bool = true;
	const DESCRIPTION: Option<&'static str> = Some("Ask a decision model about files");
}

impl crate::infra::job::traits::DynJob for DecisionJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}

	fn dedup_key(&self) -> Option<String> {
		Some(format!(
			"decisions:{}:{}:{}",
			self.schema,
			self.root.display(),
			self.targets.join("\n")
		))
	}
}

#[async_trait::async_trait]
impl JobHandler for DecisionJob {
	type Output = DecisionJobOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		let core = ctx.library().core_context();
		let volume_index = core.volume_index();
		if let Some(reason) = volume_index.dispatch_refusal(&self.root) {
			return Err(JobError::execution(reason));
		}
		let Some(store) = volume_index.store_for(&self.root).await else {
			return Err(JobError::execution(format!(
				"no source store at {}",
				self.root.display()
			)));
		};
		store.flush().await.map_err(|e| e.to_string())?;
		let schema = find_schema(&core.data_dir, &self.schema)
			.await
			.ok_or_else(|| JobError::execution(format!("no decision schema {}", self.schema)))?;
		let settings = ctx.library().config().await.settings.ai.decisions;
		let backend = backend::from_settings(&settings).map_err(|e| e.to_string())?;
		let index = store.decision_index().await.map_err(|e| e.to_string())?;
		let text_index = match schema.reads {
			DecisionReads::Text => Some(store.text_index().await.map_err(|e| e.to_string())?),
			_ => None,
		};
		let text = match &text_index {
			Some(index) => {
				let reads_content = volume_index
					.source_config_at(&self.root)
					.is_some_and(|config| config.identify_content);
				let catching_up = reads_content
					&& index
						.pending_count(
							&crate::ops::indexing::content_text::text_filter(&store)
								.await
								.map_err(|e| e.to_string())?,
						)
						.await
						.map_err(|e| e.to_string())?
						> 0;
				Some(TextSource { index, catching_up })
			}
			None => None,
		};

		let decider = Decider::new(&schema, backend.as_ref());
		let mut output = DecisionJobOutput {
			schema: schema.id.clone(),
			model: decider.model.clone(),
			pruned: index.prune().await.map_err(|e| e.to_string())?,
			..Default::default()
		};
		let mut pass = Pass {
			decider,
			index: &index,
			text: text.as_ref(),
			outstanding: 0,
			asked_before: self.asked_before,
			done: 0,
		};
		pass.outstanding = pass.outstanding(self).await?;
		ctx.log(format!(
			"{} to decide with {} using {}",
			pass.outstanding, schema.id, pass.decider.model
		));
		while self.target < self.targets.len() {
			ctx.check_interrupt().await?;
			let target = self.targets[self.target].clone();
			let progressed = match schema.subject {
				DecisionSubject::File => {
					self.file_round(&ctx, &mut pass, &target, &mut output)
						.await?
				}
				DecisionSubject::DuplicateGroup => {
					self.duplicate_round(&ctx, &mut pass, &target, &mut output)
						.await?
				}
			};
			if !progressed {
				self.target += 1;
				self.cursor = 0;
				self.hash_cursor.clear();
			}
			ctx.checkpoint().await?;
		}

		ctx.progress(Progress::generic(GenericProgress::new(
			1.0,
			"Deciding",
			format!("{} of {}", pass.done, pass.outstanding),
		)));
		ctx.log(format!(
			"Decided {}, skipped {}, {} failed",
			output.decided, output.skipped, output.failed
		));
		if output.waiting > 0 {
			ctx.log(format!(
				"{} files wait for the text index; run again once it finishes",
				output.waiting
			));
		}
		Ok(output)
	}
}

/// What one run shares across rounds.
struct Pass<'a> {
	decider: Decider<'a>,
	index: &'a DecisionIndex,
	text: Option<&'a TextSource<'a>>,
	/// Pending at the start, for progress.
	outstanding: u64,
	asked_before: i64,
	done: u64,
}

impl Pass<'_> {
	fn scope<'s>(&'s self, under: &'s str) -> DecisionScope<'s> {
		let schema = self.decider.schema;
		DecisionScope {
			schema: &schema.id,
			schema_version: i64::from(schema.version),
			model: &self.decider.model,
			extensions: &schema.extensions,
			under,
			asked_before: self.asked_before,
		}
	}

	async fn outstanding(&self, job: &DecisionJob) -> JobResult<u64> {
		let mut total = 0;
		for target in job.targets.iter().skip(job.target) {
			let scope = self.scope(target);
			total += match self.decider.schema.subject {
				DecisionSubject::File => self.index.pending_count(&scope).await,
				DecisionSubject::DuplicateGroup => self.index.pending_duplicate_count(&scope).await,
			}
			.map_err(|e| e.to_string())?;
		}
		Ok(total)
	}

	fn report(&self, ctx: &JobContext<'_>, name: &str) {
		let total = self.outstanding.max(self.done + 1);
		ctx.progress(Progress::generic(GenericProgress::new(
			(self.done as f32 / total as f32).min(1.0),
			"Deciding",
			format!("{name}, {} of {total}", self.done + 1),
		)));
	}

	/// Writes what an outcome produced and counts it. A backend error that
	/// every later file would hit too fails the job instead.
	async fn land(
		&mut self,
		ctx: &JobContext<'_>,
		outcome: Outcome,
		what: &str,
		output: &mut DecisionJobOutput,
	) -> JobResult<()> {
		self.done += 1;
		let rows = match outcome {
			Outcome::Decided(rows) => {
				output.decided += 1;
				rows
			}
			Outcome::Skipped(row) => {
				output.skipped += 1;
				vec![row]
			}
			Outcome::Waiting => {
				output.waiting += 1;
				return Ok(());
			}
			Outcome::Failed(error) if error.is_fatal() => {
				return Err(JobError::execution(error.to_string()))
			}
			Outcome::Failed(error) => {
				ctx.log(format!("Could not decide {what}: {error}"));
				output.failed += 1;
				return Ok(());
			}
		};
		self.index.write(&rows).await.map_err(|e| e.to_string())?;
		Ok(())
	}
}

impl DecisionJob {
	/// One batch of files. False when the target has none left.
	async fn file_round(
		&mut self,
		ctx: &JobContext<'_>,
		pass: &mut Pass<'_>,
		target: &str,
		output: &mut DecisionJobOutput,
	) -> JobResult<bool> {
		let claimed = pass
			.index
			.pending(&pass.scope(target), self.cursor, BATCH_SIZE)
			.await
			.map_err(|e| e.to_string())?;
		if claimed.is_empty() {
			return Ok(false);
		}
		for file in claimed {
			ctx.check_interrupt().await?;
			pass.report(ctx, &file.external_id);
			let outcome = pass
				.decider
				.file(&self.root, &file, pass.text)
				.await
				.map_err(|e| e.to_string())?;
			// An interruption returns before the cursor moves, so a resumed
			// run starts with the file it was in the middle of.
			pass.land(ctx, outcome, &file.external_id, output).await?;
			self.cursor = file.rowid;
		}
		Ok(true)
	}

	/// One batch of duplicate groups. False when the target has none left.
	async fn duplicate_round(
		&mut self,
		ctx: &JobContext<'_>,
		pass: &mut Pass<'_>,
		target: &str,
		output: &mut DecisionJobOutput,
	) -> JobResult<bool> {
		let claimed = pass
			.index
			.pending_duplicates(&pass.scope(target), &self.hash_cursor, BATCH_SIZE)
			.await
			.map_err(|e| e.to_string())?;
		if claimed.is_empty() {
			return Ok(false);
		}
		for group in claimed {
			ctx.check_interrupt().await?;
			let first = group.copies[0].external_id.clone();
			pass.report(ctx, &first);
			let outcome = pass
				.decider
				.group(&group)
				.await
				.map_err(|e| e.to_string())?;
			pass.land(ctx, outcome, &first, output).await?;
			self.hash_cursor = group.hash.clone();
		}
		Ok(true)
	}
}
