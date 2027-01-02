//! The merge itself, leaf by leaf.
//!
//! The job walks each source on disk in one deterministic order, sorted
//! names with a directory's children before its next sibling, and settles
//! every leaf against what the destination holds right then: copy what is
//! missing, merge into a directory both have, skip a file whose bytes are
//! proven identical, resolve a collision as the policy says, and leave a
//! conflict alone. Identity is settled by reading: equal sizes, then equal
//! integrity hashes computed here, since the plan could only call a
//! duplicate a candidate.
//!
//! The plan is read again from the index when the job starts, so each leaf's
//! outcome records whether it matched what the plan said; the filesystem is
//! live and a divergence is information, not a failure. A checkpoint holds
//! every outcome and the last leaf settled, by its name in the source, and
//! is written again as a run is interrupted. With `consume_sources` a settled
//! leaf is removed from its source and emptied directories are pruned from
//! the bottom up, so the source ends holding exactly what the merge left
//! unsettled; on one volume a consumed leaf is renamed into place rather
//! than copied and removed. A leaf is removed from its source only when it is
//! what it was before it was read, its copy or duplicate is still in place,
//! and the two are not one file; otherwise it stays and counts as failed. A
//! leaf whose destination is itself is left alone too. Nothing is written
//! through a link that is already at the destination when the merge gets
//! there, and a folder that cannot be read is named and left. A
//! replaced file's previous bytes go to the trash, and every effect is
//! journaled. The job writes no records; the watcher observes the results.
//!
//! The job takes every source it is given or none: one that is on another
//! device, missing or not a folder refuses the merge before anything is
//! touched.
//!
//! Each removal is checked right before it, by path. The filesystem can still
//! change between the check and the removal, and no check here closes that
//! window. A copy is checked by its size, not read again. A duplicate is also
//! checked for a new modification time, so a change that keeps both its size
//! and its time is missed, as is a folder swapped for a link and back while
//! the two files are read.
//!
//! A mirror removes extras only after the whole merge ran and no item failed.
//! A name conflict that is left alone is not a failure, so it does not keep
//! them. The mirror also knows each source folder by its file number, so one
//! that was replaced, as when a drive is unmounted and leaves an empty mount
//! point, stops the removal. The numbers are not saved, so a resumed mirror
//! removes nothing.
//!
//! A resumed merge that consumes goes by what is still in its sources: all of
//! it is merged except what the checkpoint says was left there. One that
//! copies passes everything up to the last leaf settled, whether or not that
//! leaf is still there. Under Keep both, a numbered copy that already holds a
//! leaf's bytes, and that no outcome accounts for, is taken for its copy.

use std::{
	collections::{HashMap, HashSet},
	ffi::OsString,
	path::{Path, PathBuf},
	time::Instant,
};

use serde::{Deserialize, Serialize};
use specta::Type;

use super::input::{FileMergeInput, MergeConflictPolicy};
use crate::{
	domain::{content_identity::ContentHashGenerator, SdPath},
	infra::{
		action::preflight::PreviewContext,
		api::SessionContext,
		job::{
			generic_progress::GenericProgress,
			journal::{Effect, Recorded},
			prelude::*,
		},
	},
	ops::{
		files::{
			copy::{
				across_volumes, before_reading, before_unlinking,
				input::CopyMethod,
				recreate_link, refuse_file_on_itself, refuse_folder_in_itself,
				refuse_mirror_over_source, refuse_replacing_own_target, remove_link,
				remove_settled,
				routing::CopyStrategyRouter,
				special_file,
				strategy::{partial_path, was_interrupted},
				Counterpart, OwnItems, Placing, Stamp, WhenTaken,
			},
			plan::{ChangeKind, ConflictKind, SkipReason},
			planner::{is_junk, Planner},
			trash,
		},
		paths::reach::stores_beneath,
	},
	service::network::protocol::staged_receive::identity,
};

/// Leaves settled between checkpoints.
const CHECKPOINT_EVERY: usize = 64;

/// A volume and file number.
type FileNumber = (u64, u64);

/// The source folders a merge went into, by source and relative path, with
/// the number each had right before it was listed.
type Walked = HashMap<(usize, PathBuf), Option<FileNumber>>;

#[derive(Debug, Serialize, Deserialize, Job)]
pub struct FolderMergeJob {
	pub input: FileMergeInput,
	/// The last leaf settled, by its path in the source.
	pub cursor: Option<Cursor>,
	pub outcomes: Vec<MergeOutcome>,

	#[serde(skip, default = "Instant::now")]
	started_at: Instant,
}

/// One leaf in walk order: which source, and its path relative to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
	pub source: usize,
	pub path: String,
}

/// What became of one leaf.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct MergeOutcome {
	/// Which source the leaf came from, by position in the input.
	pub source: usize,
	/// Where it was written or would have been, relative to the destination.
	pub path: String,
	pub result: MergeResult,
	/// What the plan said, when it knew the leaf.
	pub planned: Option<ChangeKind>,
	/// Whether the outcome differs from the plan, or the plan did not know
	/// the leaf at all.
	pub diverged: bool,
	/// The leaf was written at the destination, but its source could not be
	/// removed afterwards, so the result is a failure that still landed
	/// something. Carried here so nothing has to read it from the error text.
	#[serde(default)]
	pub copy_kept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MergeResult {
	Copied { bytes: u64 },
	CreatedDirectory,
	MergedInto,
	Replaced { bytes: u64 },
	Skipped { reason: SkipReason },
	Conflict { kind: ConflictKind },
	Failed { error: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, Type)]
pub struct MergeOutput {
	pub copied: u64,
	pub created_directories: u64,
	pub merged_into: u64,
	pub replaced: u64,
	pub skipped_duplicates: u64,
	pub skipped_policy: u64,
	pub junk: u64,
	pub conflicts: u64,
	pub failed: u64,
	/// Leaves removed from their source.
	pub consumed: u64,
	pub pruned_directories: u64,
	/// Files the destination held that no source did, trashed by a mirror.
	pub removed_extras: u64,
	/// Tag assertions still standing on records under the sources, which a
	/// consuming merge across volumes leaves behind.
	pub assertions_left: i64,
	pub bytes: u64,
	pub diverged: u64,
	pub outcomes: Vec<MergeOutcome>,
}

impl From<MergeOutput> for JobOutput {
	fn from(output: MergeOutput) -> Self {
		JobOutput::custom(output)
	}
}

impl Job for FolderMergeJob {
	const NAME: &'static str = "folder_merge";
	const RESUMABLE: bool = true;
	const DESCRIPTION: Option<&'static str> = Some("Merge folders");
}

impl crate::infra::job::traits::DynJob for FolderMergeJob {
	fn job_name(&self) -> &'static str {
		Self::NAME
	}

	/// One merge per source and destination pair at a time; an impatient
	/// second dispatch gets the live job.
	fn dedup_key(&self) -> Option<String> {
		let sources: Vec<String> = self
			.input
			.sources
			.paths
			.iter()
			.map(ToString::to_string)
			.collect();
		Some(format!(
			"{} -> {}",
			sources.join(","),
			self.input.destination
		))
	}
}

/// What a checkpoint carries, so an interrupted job picks up where it was.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Resume {
	pub(super) cursor: Option<Cursor>,
	pub(super) outcomes: Vec<MergeOutcome>,
}

impl FolderMergeJob {
	pub fn new(input: FileMergeInput) -> Self {
		Self {
			input,
			cursor: None,
			outcomes: Vec::new(),
			started_at: Instant::now(),
		}
	}
}

#[async_trait::async_trait]
impl JobHandler for FolderMergeJob {
	type Output = MergeOutput;

	async fn run(&mut self, ctx: JobContext<'_>) -> JobResult<Self::Output> {
		// The job can be dispatched without validation, so it refuses these
		// itself, before anything is read or written.
		if let Some(refusal) = self.input.mirror_refusal() {
			return Err(JobError::execution(refusal));
		}
		// A run before this one left a checkpoint, or, if it was saved by a
		// build that wrote none this early, a journal.
		let saved = ctx.load_state::<Resume>().await?;
		let journaled = ctx.library().jobs().database().journal(ctx.id()).await?;
		let resumed = saved.is_some() || self.cursor.is_some() || !journaled.is_empty();
		match saved {
			Some(saved) => {
				self.cursor = saved.cursor;
				self.outcomes = saved.outcomes;
			}
			// Written before anything changes, so that no later run takes
			// itself for the first.
			None => {
				ctx.save_state(&Resume {
					cursor: self.cursor.clone(),
					outcomes: self.outcomes.clone(),
				})
				.await?
			}
		}
		if resumed {
			ctx.log(match &self.cursor {
				Some(cursor) => format!("Resuming after {}", cursor.path),
				None => "Resuming".to_string(),
			});
		}
		let nothing = match resumed {
			true => "nothing more was merged or removed",
			false => "nothing was merged or removed",
		};

		let destination = self
			.input
			.destination
			.as_local_path()
			.ok_or_else(|| JobError::execution("the destination is not on this device"))?
			.to_path_buf();

		// A job can be dispatched without the action's checks. Every source
		// is taken or none is: one left out would not be merged, and a mirror
		// would remove from the destination what only it holds.
		self.input
			.validate()
			.map_err(|errors| JobError::execution(errors.join("; ")))?;
		let mut sources = Vec::with_capacity(self.input.sources.paths.len());
		for source in &self.input.sources.paths {
			let path = source.as_local_path().ok_or_else(|| {
				JobError::execution(format!("{source} is not on this device, so {nothing}"))
			})?;
			sources.push(path.to_path_buf());
		}
		for source in &sources {
			refuse_folder_in_itself(source, &destination)
				.await
				.map_err(JobError::execution)?;
			if !tokio::fs::metadata(source)
				.await
				.is_ok_and(|meta| meta.is_dir())
			{
				return Err(JobError::execution(format!(
					"{} is not a folder, so {nothing}",
					source.display()
				)));
			}
		}
		let mut mirror = match self.input.remove_extras {
			true => Some(
				Mirror::read(&sources, &destination)
					.await
					.map_err(JobError::execution)?,
			),
			false => None,
		};

		ctx.progress(Progress::Indeterminate("Planning".to_string()));
		let plan = self.plan(&ctx).await;
		let total = plan.len() as u64;
		ctx.log(format!("{total} planned changes from the index"));

		// A consuming merge on one volume renames each leaf into place.
		let moving = self.input.consume_sources
			&& !across_volumes(&destination)
			&& match ctx.volume_manager() {
				Some(volumes) => {
					let mut same = true;
					for source in &sources {
						same &= volumes.same_volume(source, &destination).await;
					}
					same
				}
				None => false,
			};

		let mut merge = Merge::new(
			&ctx,
			self.input.on_conflict,
			self.input.consume_sources,
			moving,
			plan,
		);
		if resumed {
			let (cursor, outcomes) = (self.cursor.take(), std::mem::take(&mut self.outcomes));
			merge.resume(&sources, &destination, cursor, outcomes).await;
		}
		merge.total = total;

		for (index, source) in sources.iter().enumerate() {
			if let Err(error) = merge.folder(index, source, &destination).await {
				if let Err(unsaved) = merge.save().await {
					ctx.log(format!("Could not save where the merge stopped: {unsaved}"));
				}
				return Err(error);
			}
		}
		let mut run = merge.finish().await?;

		// A run that was stopped while it removed extras had removed these.
		let removed_before = match mirror {
			Some(_) => trashed_extras(&journaled, &destination, &run.outcomes),
			None => 0,
		};
		let kept = mirror.as_ref().and_then(|_| {
			run.keeps_extras().or_else(|| {
				resumed.then(|| {
					"the merge was resumed, so it cannot tell whether a source changed while it was stopped; run it again to remove them".to_string()
				})
			})
		});
		let removed_extras = match &mut mirror {
			Some(_) if kept.is_some() => {
				let why = kept.as_deref().unwrap_or_default();
				ctx.log(match removed_before {
					0 => format!("No extras were removed from the destination: {why}"),
					_ => format!(
						"{removed_before} extras were removed from the destination before the merge was stopped, and no more since: {why}"
					),
				});
				for outcome in &mut run.outcomes {
					if let MergeResult::Failed { error } = &mut outcome.result {
						error.push_str(match removed_before {
							0 => "; because of this, no extras were removed from the destination",
							_ => "; because of this, no more extras were removed from the destination",
						});
					}
				}
				removed_before
			}
			Some(mirror) => {
				mirror.walked = std::mem::take(&mut run.walked);
				ctx.progress(Progress::Indeterminate(
					"Removing what no source holds".to_string(),
				));
				remove_extras(&ctx, mirror).await?
			}
			None => 0,
		};

		let assertions_left = if self.input.consume_sources {
			assertions_left(&ctx, &self.input.sources.paths).await
		} else {
			0
		};

		let mut output = MergeOutput {
			pruned_directories: run.pruned,
			removed_extras,
			assertions_left,
			bytes: run.bytes,
			..Default::default()
		};
		for outcome in &run.outcomes {
			match &outcome.result {
				MergeResult::Copied { .. } => output.copied += 1,
				MergeResult::CreatedDirectory => output.created_directories += 1,
				MergeResult::MergedInto => output.merged_into += 1,
				MergeResult::Replaced { .. } => output.replaced += 1,
				MergeResult::Skipped {
					reason: SkipReason::DuplicateCandidate | SkipReason::DuplicateConfirmed,
				} => output.skipped_duplicates += 1,
				MergeResult::Skipped {
					reason: SkipReason::Policy | SkipReason::InTrash,
				} => output.skipped_policy += 1,
				MergeResult::Skipped {
					reason: SkipReason::Junk,
				} => output.junk += 1,
				MergeResult::Conflict { .. } => output.conflicts += 1,
				MergeResult::Failed { .. } => output.failed += 1,
			}
			if outcome.diverged {
				output.diverged += 1;
			}
		}
		output.consumed = run.consumed;
		self.cursor = run.cursor;
		self.outcomes = run.outcomes;
		output.outcomes = self.outcomes.clone();

		ctx.progress(Progress::generic(
			GenericProgress::new(
				1.0,
				"Complete",
				format!(
					"{} copied, {} skipped, {} conflicts{}",
					output.copied,
					output.skipped_duplicates + output.skipped_policy + output.junk,
					output.conflicts,
					kept.map(|why| match removed_extras {
						0 => format!("; extras were kept because {why}"),
						_ => format!("; the remaining extras were kept because {why}"),
					})
					.unwrap_or_default()
				),
			)
			.with_completion(total, total)
			.with_bytes(output.bytes, output.bytes)
			.with_performance(0.0, None, Some(self.started_at.elapsed()))
			.with_errors(output.failed, output.conflicts + output.diverged),
		));
		ctx.log(format!(
			"Merge completed: {} copied, {} replaced, {} duplicates skipped, {} conflicts, {} diverged from the plan",
			output.copied, output.replaced, output.skipped_duplicates, output.conflicts, output.diverged
		));
		Ok(output)
	}
}

impl FolderMergeJob {
	/// The plan's decisions, read from the index as the job starts, so each
	/// outcome can say whether it matched. Empty when a root is untracked,
	/// in which case nothing diverges.
	async fn plan(&self, ctx: &JobContext<'_>) -> HashMap<String, ChangeKind> {
		let context = ctx.library().core_context();
		let Ok(device_id) = context.device_manager.device_id() else {
			return HashMap::new();
		};
		let session = SessionContext::device_session(device_id, "Core Device".to_string())
			.with_library(ctx.library().id());
		let preview = PreviewContext::new(context, ctx.library_arc(), session);
		let mut planner = Planner::new(&preview, self.input.on_conflict, true);
		for source in &self.input.sources.paths {
			if let Err(error) = planner
				.pair(source, &self.input.destination, self.input.consume_sources)
				.await
			{
				ctx.log(format!("No plan to check against: {error}"));
				return HashMap::new();
			}
		}
		planner.into_decisions()
	}
}

/// What a run of the merge amounts to.
pub(crate) struct MergeRun {
	pub(crate) outcomes: Vec<MergeOutcome>,
	pub(crate) cursor: Option<Cursor>,
	pub(crate) pruned: u64,
	pub(crate) bytes: u64,
	/// Leaves removed from their source: everything settled while
	/// consuming.
	pub(crate) consumed: u64,
	/// Whether something in a source could not be read.
	pub(crate) unread: bool,
	walked: Walked,
}

impl MergeRun {
	/// Why a mirror must leave what only the destination holds: the merge did
	/// not do all it should have, or what the sources hold is not known.
	fn keeps_extras(&self) -> Option<String> {
		let failed = self
			.outcomes
			.iter()
			.filter(|outcome| matches!(outcome.result, MergeResult::Failed { .. }))
			.count();
		match failed {
			_ if self.unread => Some("something in a source could not be read".to_string()),
			0 => None,
			1 => Some("1 item failed".to_string()),
			_ => Some(format!("{failed} items failed")),
		}
	}
}

/// One run of the merge over the live filesystem. The copy job runs one too,
/// for a folder copied onto a folder that is already there.
pub(crate) struct Merge<'a, 'c> {
	ctx: &'a JobContext<'c>,
	policy: MergeConflictPolicy,
	consume: bool,
	/// Rename each leaf into place rather than copy and remove it; only on
	/// one volume.
	moving: bool,
	/// How a file that is not renamed is copied.
	method: CopyMethod,
	/// Whether each copied file is read back and compared.
	verify: bool,
	/// What the job has put in place so far, which it never replaces.
	own: OwnItems,
	plan: HashMap<String, ChangeKind>,
	total: u64,
	/// Whether a run before this one did part of the merge.
	resumed: bool,
	/// Where a resumed merge that copies had stopped.
	stopped_at: Option<Cursor>,
	/// What an earlier run settled and is still in its source, each with
	/// whether it is a folder to stay out of.
	settled: HashMap<(usize, String), bool>,
	/// Where a resumed merge writes, and the copies its outcomes account for.
	destination: PathBuf,
	accounted: HashSet<String>,
	cursor: Option<Cursor>,
	outcomes: Vec<MergeOutcome>,
	since_checkpoint: usize,
	pruned: u64,
	bytes: u64,
	consumed: u64,
	unread: bool,
	walked: Walked,
	/// Effects not yet written to the journal.
	effects: Vec<Effect>,
}

/// What settling one leaf came to.
struct Settled {
	result: MergeResult,
	/// Where a leaf kept beside the existing file was written.
	written: Option<PathBuf>,
	/// Where a replaced file's previous bytes went.
	previous: Option<PathBuf>,
	/// What a confirmed duplicate was before the two were compared.
	compared: Option<Stamp>,
	/// Where a duplicate is, when not at the leaf's own name.
	held: Option<PathBuf>,
	/// Whether the leaf was renamed into place, so nothing is left to
	/// remove from the source.
	moved: bool,
	/// Whether a pause or a cancel stopped it, so it is not settled at all.
	interrupted: bool,
	/// Whether the leaf was written at the destination but could not be
	/// removed from its source afterwards.
	copy_kept: bool,
}

impl Settled {
	fn of(result: MergeResult) -> Self {
		Self {
			result,
			written: None,
			previous: None,
			compared: None,
			held: None,
			moved: false,
			interrupted: false,
			copy_kept: false,
		}
	}

	/// A leaf the destination already holds, which was `was` before that
	/// was established.
	fn duplicate(was: Stamp) -> Self {
		Self {
			compared: Some(was),
			..Self::of(MergeResult::Skipped {
				reason: SkipReason::DuplicateConfirmed,
			})
		}
	}
}

impl<'a, 'c> Merge<'a, 'c> {
	pub(crate) fn new(
		ctx: &'a JobContext<'c>,
		policy: MergeConflictPolicy,
		consume: bool,
		moving: bool,
		plan: HashMap<String, ChangeKind>,
	) -> Self {
		Self {
			ctx,
			policy,
			consume,
			moving,
			method: CopyMethod::Auto,
			verify: false,
			own: OwnItems::default(),
			total: plan.len() as u64,
			plan,
			resumed: false,
			stopped_at: None,
			settled: HashMap::new(),
			destination: PathBuf::new(),
			accounted: HashSet::new(),
			cursor: None,
			outcomes: Vec::new(),
			since_checkpoint: 0,
			pruned: 0,
			bytes: 0,
			consumed: 0,
			unread: false,
			walked: Walked::new(),
			effects: Vec::new(),
		}
	}

	/// Copy files with `method` where they are not renamed, and `verify` them.
	pub(crate) fn copying(mut self, method: CopyMethod, verify: bool) -> Self {
		self.method = method;
		self.verify = verify;
		self
	}

	/// Take up what an earlier run of this merge saved.
	async fn resume(
		&mut self,
		sources: &[PathBuf],
		destination: &Path,
		cursor: Option<Cursor>,
		outcomes: Vec<MergeOutcome>,
	) {
		self.resumed = true;
		self.destination = destination.to_path_buf();
		for outcome in &outcomes {
			let stays = matches!(
				outcome.result,
				MergeResult::Conflict { .. }
					| MergeResult::Failed { .. }
					| MergeResult::Skipped {
						reason: SkipReason::Policy
					}
			);
			let folder = matches!(
				outcome.result,
				MergeResult::CreatedDirectory | MergeResult::MergedInto
			);
			// Only a copy kept beside a file can have a name that is not
			// the one in the source.
			let named_as_source = self.policy != MergeConflictPolicy::KeepBoth
				|| !matches!(outcome.result, MergeResult::Copied { .. });
			// A merge that consumes removed the rest, so a file at such a
			// name now is one it has not seen.
			if stays || folder || (!self.consume && named_as_source) {
				let shut = matches!(
					outcome.result,
					MergeResult::Conflict { .. } | MergeResult::Failed { .. }
				);
				self.settled
					.insert((outcome.source, outcome.path.clone()), shut);
			}
			if let MergeResult::Copied { bytes } | MergeResult::Replaced { bytes } = outcome.result
			{
				self.bytes += bytes;
				// Not the folders: one stands for everything in it, and that
				// can include files the merge did not put there.
				self.own.add(&destination.join(&outcome.path)).await;
			}
			if !self.consume {
				continue;
			}
			if folder {
				let gone = match sources.get(outcome.source) {
					Some(source) => tokio::fs::symlink_metadata(source.join(&outcome.path))
						.await
						.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
					None => false,
				};
				self.pruned += u64::from(gone);
			} else if !stays {
				self.consumed += 1;
			}
		}
		if !self.consume {
			self.stopped_at = cursor.clone();
		}
		for outcome in &outcomes {
			if !matches!(outcome.result, MergeResult::Copied { .. }) {
				continue;
			}
			// A build that ended its cursor on a numbered name comes back to
			// the leaf it is the copy of, which may then claim it.
			let claimable = match (unnumbered(&outcome.path), sources.get(outcome.source)) {
				(Some(original), Some(source)) => {
					!self.done(outcome.source, &original)
						&& tokio::fs::symlink_metadata(source.join(&original))
							.await
							.is_ok() && tokio::fs::symlink_metadata(source.join(&outcome.path))
						.await
						.is_err()
				}
				_ => false,
			};
			if !claimable {
				self.accounted.insert(outcome.path.clone());
			}
		}
		self.cursor = cursor;
		self.outcomes = outcomes;
	}

	/// Share what the job has put in place outside this merge.
	pub(crate) fn sparing(mut self, own: &OwnItems) -> Self {
		self.own = own.clone();
		self
	}

	/// How a leaf takes its place. Only a merge that replaces files has to
	/// know which are its own.
	fn placing(&self, when_taken: WhenTaken, asked: &Path) -> Placing {
		let placing = Placing::new(when_taken, asked);
		match self.policy {
			MergeConflictPolicy::Overwrite | MergeConflictPolicy::KeepNewer => {
				placing.sparing(&self.own)
			}
			MergeConflictPolicy::Skip | MergeConflictPolicy::KeepBoth => placing,
		}
	}

	/// Write what is pending to the journal and checkpoint, then hand back
	/// the run.
	pub(crate) async fn finish(mut self) -> JobResult<MergeRun> {
		self.checkpoint().await?;
		Ok(self.into_run())
	}

	/// Like [`Self::finish`], but a pause or a cancel does not stop it, for a
	/// caller that still has its own state to save.
	pub(crate) async fn settle(mut self) -> JobResult<MergeRun> {
		self.save().await?;
		Ok(self.into_run())
	}

	fn into_run(self) -> MergeRun {
		MergeRun {
			outcomes: self.outcomes,
			cursor: self.cursor,
			pruned: self.pruned,
			bytes: self.bytes,
			consumed: self.consumed,
			unread: self.unread,
			walked: self.walked,
		}
	}

	/// Write the effects so far to the journal, for a run that stops early.
	pub(crate) async fn journal(&mut self) {
		self.ctx.record(std::mem::take(&mut self.effects)).await;
	}

	/// The journal first, so a checkpoint never claims a leaf whose effects
	/// are not written. Saved even when the job has been told to stop.
	async fn save(&mut self) -> JobResult<()> {
		self.since_checkpoint = 0;
		self.journal().await;
		self.ctx
			.save_state(&Resume {
				cursor: self.cursor.clone(),
				outcomes: self.outcomes.clone(),
			})
			.await
	}

	/// Merge one source folder into `destination`.
	pub(crate) async fn folder(
		&mut self,
		source: usize,
		from: &Path,
		destination: &Path,
	) -> JobResult<()> {
		refuse_folder_in_itself(from, destination)
			.await
			.map_err(JobError::execution)?;
		let names = names_in(from)
			.await
			.map_err(|e| JobError::execution(format!("read {}: {e}", from.display())))?;
		self.directory(source, names, from, destination, "").await
	}

	/// Settle every entry of one source directory, which are `names`,
	/// children of a directory before its next sibling, and prune the
	/// directory afterward when the merge consumes.
	fn directory<'s>(
		&'s mut self,
		source: usize,
		names: Vec<OsString>,
		directory: &'s Path,
		destination: &'s Path,
		relative: &'s str,
	) -> std::pin::Pin<Box<dyn std::future::Future<Output = JobResult<()>> + Send + 's>> {
		Box::pin(async move {
			for name in names {
				self.ctx.check_interrupt().await?;
				let name = name.to_string_lossy().into_owned();
				let relative = if relative.is_empty() {
					name.clone()
				} else {
					format!("{relative}/{name}")
				};
				let from = directory.join(&name);
				let to = destination.join(&relative);
				#[cfg(test)]
				hold::reached(self.ctx, &from).await?;
				let meta = match tokio::fs::symlink_metadata(&from).await {
					Ok(meta) => meta,
					// Named rather than passed over: the source still has it,
					// for one when its name is not valid Unicode.
					Err(error) => {
						self.unread = true;
						if !self.done(source, &relative) {
							let result = MergeResult::Failed {
								error: error.to_string(),
							};
							// Not a place to resume from: the name may not be
							// the one the walk sorted.
							self.record(source, relative, None, result).await?;
						}
						continue;
					}
				};

				// A folder is claimed only where the merge creates it, since one
				// already there holds files the merge may not touch; each leaf
				// below is held on its own. A merge that copies only reads its
				// source.
				let _held = (!meta.is_dir()).then(|| {
					if self.consume {
						crate::ops::spaces::events::hold(&[&from, &to])
					} else {
						crate::ops::spaces::events::hold(&[&to])
					}
				});
				if meta.is_dir() {
					// Left as it was by an earlier run, with all that is in it.
					if self.settled.get(&(source, relative.clone())) == Some(&true) {
						continue;
					}
					let done = self.done(source, &relative);
					self.walked
						.insert((source, PathBuf::from(&relative)), identity(&from));
					// Read before anything is made for it at the destination.
					let names = match names_in(&from).await {
						Ok(names) => names,
						Err(error) => {
							self.unread = true;
							if !done {
								let result = MergeResult::Failed {
									error: format!(
										"the folder could not be read, so it was left as it is: {error}"
									),
								};
								let at = Some(relative.clone());
								self.record(source, relative, at, result).await?;
							}
							continue;
						}
					};
					crate::ops::spaces::events::claim_missing(&to).await;
					// A resumed job does not settle a folder again, but still
					// never follows a link there.
					let result = if done {
						link_in_the_way(&to).await
					} else {
						Some(self.settle_directory(&to).await)
					};
					// Without a folder to go into, everything in it stays, and
					// so does the folder itself, even when it is empty.
					let descend = !matches!(
						result,
						Some(MergeResult::Conflict { .. } | MergeResult::Failed { .. })
					);
					if let Some(result) = result {
						// A move does not journal the folder: undo would trash it
						// with everything in it, and once a retry has moved what
						// failed now, that is the only copy.
						if result == MergeResult::CreatedDirectory && !self.consume {
							let subject = tokio::fs::symlink_metadata(&to).await.ok();
							self.effects
								.push(Effect::created(to.clone(), subject.as_ref()));
						}
						let at = Some(relative.clone());
						self.record(source, relative.clone(), at, result).await?;
					}
					if descend {
						self.directory(source, names, &from, destination, &relative)
							.await?;
						if self.consume {
							crate::ops::spaces::events::claim(&[&from]);
						}
						if self.consume && tokio::fs::remove_dir(&from).await.is_ok() {
							self.pruned += 1;
							self.effects.push(Effect::removed(from.clone()));
						}
					}
					continue;
				}

				if self.done(source, &relative) {
					continue;
				}
				// Taken before the first read, so a later change shows.
				let was = if self.consume {
					Stamp::read(&from).await.ok()
				} else {
					None
				};
				// A mount or a link may lead back to the source, and a file
				// would then be its own duplicate and be removed as one.
				let on_itself = match tokio::fs::symlink_metadata(&to).await {
					Ok(_) => refuse_file_on_itself(&from, &to).await,
					Err(_) => Ok(()),
				};
				let mut settled = if let Err(error) = on_itself {
					Settled::of(MergeResult::Failed { error })
				} else if meta.file_type().is_symlink() {
					self.settle_link(&from, &to).await
				} else if !meta.is_file()
					&& (!self.moving || tokio::fs::symlink_metadata(&to).await.is_ok())
				{
					// It can be renamed to a free name, but never read.
					Settled::of(MergeResult::Failed {
						error: special_file().to_string(),
					})
				} else {
					self.settle_file(&from, &to, meta.len()).await
				};
				if settled.interrupted {
					self.put_back(settled.previous, &to).await;
					return Err(JobError::Interrupted);
				}
				let landed = (settled.written.clone())
					.or_else(|| settled.held.clone())
					.unwrap_or_else(|| to.clone());
				let consumed = self.consume
					&& matches!(
						settled.result,
						MergeResult::Copied { .. }
							| MergeResult::Replaced { .. }
							| MergeResult::Skipped {
								reason: SkipReason::DuplicateConfirmed | SkipReason::Junk
							}
					);
				let mut removed = settled.moved;
				if consumed && !settled.moved {
					let junk = MergeResult::Skipped {
						reason: SkipReason::Junk,
					};
					let there = if settled.result == junk {
						Counterpart::None
					} else {
						match settled.compared.take() {
							Some(was) => Counterpart::Found(landed.clone(), was),
							None => Counterpart::Written(landed.clone()),
						}
					};
					let gone = match was {
						Some(was) => remove_settled(&from, was, there).await,
						None => Err(std::io::Error::other("it could not be checked")),
					};
					removed = match &gone {
						Ok(()) => true,
						// Something else removed it, or the removal worked and
						// still answered with an error.
						Err(_) => tokio::fs::symlink_metadata(&from)
							.await
							.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
					};
					if let (Err(error), false) = (gone, removed) {
						let done = match (&settled.result, &settled.written) {
							(MergeResult::Skipped { .. }, _) => String::new(),
							(_, None) => "copied, but ".to_string(),
							(_, Some(at)) => format!("copied to {}, but ", at.display()),
						};
						// Recorded under the name that is still in the source.
						settled.copy_kept = !matches!(settled.result, MergeResult::Skipped { .. });
						settled.written = None;
						settled.result = MergeResult::Failed {
							error: format!(
								"{done}the source {} was not removed: {error}",
								from.display()
							),
						};
					}
				}
				if consumed && removed {
					self.consumed += 1;
				}
				self.journal_leaf(&from, &landed, &settled, removed).await;

				// A leaf kept beside the existing file is recorded where it
				// was written, which is where the plan put it too.
				let written = settled
					.written
					.as_deref()
					.and_then(|path| path.strip_prefix(destination).ok())
					.map(|path| {
						path.to_string_lossy()
							.replace(std::path::MAIN_SEPARATOR, "/")
					})
					.unwrap_or_else(|| relative.clone());
				self.record_leaf(
					source,
					written,
					Some(relative),
					settled.result,
					settled.copy_kept,
				)
				.await?;
			}
			Ok(())
		})
	}

	/// The effects one settled leaf had, for the journal.
	async fn journal_leaf(&mut self, from: &Path, landed: &Path, settled: &Settled, removed: bool) {
		let subject = tokio::fs::symlink_metadata(landed).await.ok();
		match &settled.result {
			MergeResult::Copied { .. } => {
				if removed {
					self.effects.push(Effect::moved(
						from.to_path_buf(),
						landed.to_path_buf(),
						subject.as_ref(),
					));
				} else {
					self.effects
						.push(Effect::created(landed.to_path_buf(), subject.as_ref()));
				}
			}
			MergeResult::Replaced { .. } => {
				self.effects.push(Effect::replaced(
					landed.to_path_buf(),
					settled.previous.clone(),
					subject.as_ref(),
				));
				if removed {
					self.effects.push(Effect::moved(
						from.to_path_buf(),
						landed.to_path_buf(),
						subject.as_ref(),
					));
				}
			}
			MergeResult::Skipped { .. } if removed => {
				self.effects.push(Effect::removed(from.to_path_buf()));
			}
			// The file set aside for a replacement that then failed.
			_ => {
				if let Some(previous) = &settled.previous {
					self.effects.push(Effect::trashed(
						landed.to_path_buf(),
						Some(previous.clone()),
						None,
					));
				}
			}
		}
	}

	/// Whether an earlier run has already settled this leaf.
	fn done(&self, source: usize, relative: &str) -> bool {
		self.settled.contains_key(&(source, relative.to_string()))
			|| self.stopped_at.as_ref().is_some_and(|at| {
				// The walk's order: by source, then name by name.
				(source, Path::new(relative)) <= (at.source, Path::new(&at.path))
			})
	}

	/// A leaf of a resumed Keep both merge whose numbered copy is already
	/// there, made by a run that did not get to record it.
	async fn kept_already(&self, from: &Path, to: &Path) -> Option<Settled> {
		if !self.resumed {
			return None;
		}
		let meta = tokio::fs::symlink_metadata(from).await.ok()?;
		let target = tokio::fs::read_link(from).await.ok();
		for counter in 1.. {
			let candidate = numbered_name(to, counter);
			let there = tokio::fs::symlink_metadata(&candidate).await.ok()?;
			let relative = candidate
				.strip_prefix(&self.destination)
				.ok()?
				.to_string_lossy()
				.replace(std::path::MAIN_SEPARATOR, "/");
			if self.accounted.contains(&relative) {
				continue;
			}
			let was = if let Some(target) = &target {
				(tokio::fs::read_link(&candidate).await.ok().as_ref() == Some(target))
					.then(|| Stamp::Link(target.clone()))
			} else if there.is_file()
				&& there.len() == meta.len()
				&& identical(from, &candidate).await == Ok(true)
			{
				Some(Stamp::of_file(&there))
			} else {
				None
			};
			if let Some(was) = was {
				return Some(Settled {
					held: Some(candidate),
					..Settled::duplicate(was)
				});
			}
		}
		None
	}

	async fn settle_directory(&self, to: &Path) -> MergeResult {
		if let Some(refused) = link_in_the_way(to).await {
			return refused;
		}
		match tokio::fs::metadata(to).await {
			Ok(meta) if meta.is_dir() => MergeResult::MergedInto,
			Ok(_) => MergeResult::Conflict {
				kind: ConflictKind::FileVsDirectory,
			},
			Err(_) => match tokio::fs::create_dir(to).await {
				Ok(()) => MergeResult::CreatedDirectory,
				Err(error) => MergeResult::Failed {
					error: error.to_string(),
				},
			},
		}
	}

	/// Settle a symlink.
	async fn settle_link(&mut self, from: &Path, to: &Path) -> Settled {
		let target = match tokio::fs::read_link(from).await {
			Ok(target) => target,
			Err(error) => {
				return Settled::of(MergeResult::Failed {
					error: error.to_string(),
				})
			}
		};
		match tokio::fs::symlink_metadata(to).await {
			Err(_) => self.place_link(from, to, to, self.when_taken()).await,
			Ok(meta) if meta.file_type().is_symlink() => {
				if tokio::fs::read_link(to).await.ok().as_deref() == Some(target.as_path()) {
					return Settled::duplicate(Stamp::Link(target));
				}
				match self.resolve(from, to, None).await {
					Resolution::Replace => {
						if let Err(error) = refuse_replacing_own_target(from, to).await {
							return Settled::of(MergeResult::Failed { error });
						}
						let previous = match self.stash(to).await {
							Ok(previous) => previous,
							Err(error) => {
								return Settled::of(MergeResult::Failed {
									error: error.to_string(),
								})
							}
						};
						let mut settled = self.place_link(from, to, to, self.when_taken()).await;
						if let MergeResult::Copied { bytes } = settled.result {
							settled.result = MergeResult::Replaced { bytes };
						}
						settled.previous = previous;
						settled
					}
					Resolution::Own => Settled::of(MergeResult::Conflict {
						kind: ConflictKind::Sources,
					}),
					Resolution::KeepBoth(renamed) => match self.kept_already(from, to).await {
						Some(settled) => settled,
						None => self.place_link(from, &renamed, to, WhenTaken::Number).await,
					},
					Resolution::Skip => Settled::of(MergeResult::Skipped {
						reason: SkipReason::Policy,
					}),
				}
			}
			Ok(meta) if meta.is_dir() => Settled::of(MergeResult::Conflict {
				kind: ConflictKind::FileVsDirectory,
			}),
			Ok(_) => Settled::of(MergeResult::Conflict {
				kind: ConflictKind::LinkVsFile,
			}),
		}
	}

	/// What the policy makes of a name taken after the leaf was checked. Keep
	/// newer refuses: what just appeared was never compared, and is likely the
	/// newer one.
	fn when_taken(&self) -> WhenTaken {
		match self.policy {
			MergeConflictPolicy::Overwrite => WhenTaken::Trash,
			MergeConflictPolicy::KeepBoth => WhenTaken::Number,
			MergeConflictPolicy::Skip | MergeConflictPolicy::KeepNewer => WhenTaken::Refuse,
		}
	}

	/// A link at `at`, which is `asked` or a numbered name beside it:
	/// renamed from the source when moving, else made anew.
	async fn place_link(
		&self,
		from: &Path,
		at: &Path,
		asked: &Path,
		when_taken: WhenTaken,
	) -> Settled {
		let _held = crate::ops::spaces::events::hold(&[at]);
		let mut placing = self.placing(when_taken, asked);
		let placed = if self.moving {
			placing.put(self.ctx, from, at, Some(from)).await
		} else {
			let partial = partial_path(at);
			match recreate_link(from, &partial).await {
				Ok(()) => {
					let placed = placing.put(self.ctx, &partial, at, Some(from)).await;
					if placed.is_err() {
						let _ = remove_link(&partial).await;
					}
					placed
				}
				Err(error) => Err(error),
			}
		};
		self.placed(placed.map(|_| 0), &placing, at, asked)
	}

	/// Settle a file.
	async fn settle_file(&mut self, from: &Path, to: &Path, size: u64) -> Settled {
		let name = from
			.file_name()
			.map(|name| name.to_string_lossy().into_owned())
			.unwrap_or_default();
		if is_junk(&name) {
			return Settled::of(MergeResult::Skipped {
				reason: SkipReason::Junk,
			});
		}
		match tokio::fs::symlink_metadata(to).await {
			Err(_) => self.place(from, to, to, self.when_taken()).await,
			Ok(meta) if meta.is_dir() => Settled::of(MergeResult::Conflict {
				kind: ConflictKind::FileVsDirectory,
			}),
			Ok(meta) if meta.file_type().is_symlink() => Settled::of(MergeResult::Conflict {
				kind: ConflictKind::LinkVsFile,
			}),
			Ok(meta) => {
				if meta.len() == size {
					match identical(from, to).await {
						Ok(true) => return Settled::duplicate(Stamp::of_file(&meta)),
						Ok(false) => {}
						Err(error) => return Settled::of(MergeResult::Failed { error }),
					}
				}
				match self.resolve(from, to, Some(&meta)).await {
					Resolution::Replace => {
						// Asked again: a folder may have been swapped while the
						// files were read, and `to` could now be the source.
						let apart = match before_unlinking(to) {
							Ok(()) => refuse_file_on_itself(from, to).await,
							Err(error) => Err(error.to_string()),
						};
						if let Err(error) = apart {
							return Settled::of(MergeResult::Failed { error });
						}
						let previous = match self.stash(to).await {
							Ok(previous) => previous,
							Err(error) => {
								return Settled::of(MergeResult::Failed {
									error: error.to_string(),
								})
							}
						};
						let mut settled = self.place(from, to, to, self.when_taken()).await;
						if let MergeResult::Copied { bytes } = settled.result {
							settled.result = MergeResult::Replaced { bytes };
						}
						settled.previous = previous;
						settled
					}
					Resolution::Own => Settled::of(MergeResult::Conflict {
						kind: ConflictKind::Sources,
					}),
					Resolution::KeepBoth(renamed) => match self.kept_already(from, to).await {
						Some(settled) => settled,
						None => self.place(from, &renamed, to, WhenTaken::Number).await,
					},
					Resolution::Skip => Settled::of(MergeResult::Skipped {
						reason: SkipReason::Policy,
					}),
				}
			}
		}
	}

	/// The previous bytes at `to`, moved to the trash with their location
	/// recorded, so the replacement can be undone.
	async fn stash(&self, to: &Path) -> std::io::Result<Option<PathBuf>> {
		let location =
			trash::trash(to, self.ctx.volume_manager().as_deref(), self.ctx.id()).await?;
		self.ctx.log(format!("Moved {} to the trash", to.display()));
		Ok(location)
	}

	/// Return the file set aside for a copy that was then interrupted.
	async fn put_back(&mut self, previous: Option<PathBuf>, to: &Path) {
		let Some(previous) = previous else {
			return;
		};
		if let Err(error) = trash::restore(&previous, to).await {
			self.ctx.log(format!(
				"Could not put {} back after the merge was interrupted: {error}",
				to.display()
			));
			// Journaled, so it can still be put back from the trash.
			self.effects
				.push(Effect::trashed(to.to_path_buf(), Some(previous), None));
		}
	}

	/// A file at `to`, which is `asked` or a numbered name beside it:
	/// renamed from the source when moving, else copied with the strategy
	/// the router picks.
	async fn place(&self, from: &Path, to: &Path, asked: &Path, when_taken: WhenTaken) -> Settled {
		let _held = crate::ops::spaces::events::hold(&[to]);
		let mut placing = self.placing(when_taken, asked);
		let placed = if self.moving {
			let size = tokio::fs::symlink_metadata(from)
				.await
				.map(|meta| meta.len())
				.unwrap_or(0);
			placing
				.put(self.ctx, from, to, Some(from))
				.await
				.map(|_| size)
				.map_err(anyhow::Error::from)
		} else {
			self.copy(from, to, &mut placing).await
		};
		let interrupted = placed.as_ref().is_err_and(was_interrupted);
		Settled {
			interrupted,
			..self.placed(placed, &placing, to, asked)
		}
	}

	/// What putting a leaf in place came to.
	fn placed<E: std::fmt::Display>(
		&self,
		placed: Result<u64, E>,
		placing: &Placing,
		to: &Path,
		asked: &Path,
	) -> Settled {
		let landed = placing.landed().unwrap_or(to);
		let moved = self.moving && placed.is_ok();
		// A failure is recorded under the name in the source: a resumed merge
		// would take a numbered one for another item there.
		let written = (placed.is_ok() && landed != asked).then(|| landed.to_path_buf());
		Settled {
			result: match placed {
				Ok(bytes) => MergeResult::Copied { bytes },
				Err(_) if self.when_taken() == WhenTaken::Refuse && placing.refused(to) => {
					MergeResult::Skipped {
						reason: SkipReason::Policy,
					}
				}
				Err(error) => MergeResult::Failed {
					error: error.to_string(),
				},
			},
			written,
			previous: None,
			compared: None,
			held: None,
			moved,
			interrupted: false,
			copy_kept: false,
		}
	}

	/// What the policy makes of a collision at execution.
	async fn resolve(
		&self,
		from: &Path,
		to: &Path,
		existing: Option<&std::fs::Metadata>,
	) -> Resolution {
		let resolution = match self.policy {
			MergeConflictPolicy::Skip => Resolution::Skip,
			MergeConflictPolicy::Overwrite => Resolution::Replace,
			MergeConflictPolicy::KeepBoth => Resolution::KeepBoth(unique_name(to).await),
			MergeConflictPolicy::KeepNewer => {
				let incoming = tokio::fs::symlink_metadata(from)
					.await
					.ok()
					.and_then(|meta| meta.modified().ok());
				let existing = existing.and_then(|meta| meta.modified().ok());
				match (incoming, existing) {
					(Some(incoming), Some(existing)) if incoming > existing => Resolution::Replace,
					_ => Resolution::Skip,
				}
			}
		};
		if matches!(resolution, Resolution::Replace) && self.own.has(to).await {
			return Resolution::Own;
		}
		resolution
	}

	/// Copy one file with the strategy the router picks for it.
	async fn copy(&self, from: &Path, to: &Path, placing: &mut Placing) -> anyhow::Result<u64> {
		let here = |path: &Path| SdPath::physical("local".to_string(), path);
		let (source, destination) = (here(from), here(to));
		let (strategy, _) = CopyStrategyRouter::select_strategy_with_metadata(
			&source,
			&destination,
			false,
			&self.method,
			self.ctx.volume_manager().as_deref(),
		)
		.await;
		strategy
			.execute(self.ctx, &source, &destination, self.verify, placing, None)
			.await
	}

	/// Keep the outcome, move the cursor to `at`, the leaf's path in its
	/// source, and checkpoint every so often.
	async fn record(
		&mut self,
		source: usize,
		path: String,
		at: Option<String>,
		result: MergeResult,
	) -> JobResult<()> {
		self.record_leaf(source, path, at, result, false).await
	}

	/// `copy_kept` says the leaf was written at the destination though its
	/// source could not be removed.
	async fn record_leaf(
		&mut self,
		source: usize,
		path: String,
		at: Option<String>,
		result: MergeResult,
		copy_kept: bool,
	) -> JobResult<()> {
		if self.resumed && matches!(result, MergeResult::Copied { .. }) {
			self.accounted.insert(path.clone());
		}
		if let MergeResult::Copied { bytes } | MergeResult::Replaced { bytes } = &result {
			self.bytes += *bytes;
		}
		let planned = self.plan.get(&path).cloned();
		// Junk the index never held is not a surprise; anything else the
		// plan did not know is.
		let diverged = match &planned {
			Some(planned) => !agrees(planned, &result),
			None => {
				!self.plan.is_empty()
					&& !matches!(
						result,
						MergeResult::Skipped {
							reason: SkipReason::Junk
						}
					)
			}
		};
		if let MergeResult::Failed { error } = &result {
			self.ctx.log(format!("{path}: {error}"));
		}
		self.outcomes.push(MergeOutcome {
			source,
			path,
			result,
			planned,
			diverged,
			copy_kept,
		});
		if let Some(path) = at {
			self.cursor = Some(Cursor { source, path });
		}

		let done = self.outcomes.len() as u64;
		self.ctx.progress(Progress::generic(
			GenericProgress::new(
				(done as f32 / self.total.max(done).max(1) as f32).min(1.0),
				"Merging",
				format!("{done} of {} settled", self.total.max(done)),
			)
			.with_completion(done, self.total.max(done))
			.with_bytes(self.bytes, self.bytes),
		));

		self.since_checkpoint += 1;
		if self.since_checkpoint >= CHECKPOINT_EVERY {
			self.checkpoint().await?;
		}
		Ok(())
	}

	async fn checkpoint(&mut self) -> JobResult<()> {
		self.save().await?;
		self.ctx.check_interrupt().await
	}
}

/// The names in a folder, in the order the merge takes them.
async fn names_in(folder: &Path) -> std::io::Result<Vec<OsString>> {
	let mut names = Vec::new();
	let mut entries = tokio::fs::read_dir(folder).await?;
	while let Some(entry) = entries.next_entry().await? {
		names.push(entry.file_name());
	}
	names.sort();
	Ok(names)
}

/// The refusal of a folder whose name a link has at the destination. What the
/// link points at may be outside the folder the person chose.
async fn link_in_the_way(to: &Path) -> Option<MergeResult> {
	let meta = tokio::fs::symlink_metadata(to).await.ok()?;
	meta.is_symlink().then(|| MergeResult::Failed {
		error: format!(
			"{} is a link, and a merge does not write through links; merge into the folder it points at instead",
			to.display()
		),
	})
}

enum Resolution {
	Replace,
	/// Another source item has the name, so there is nothing to choose.
	Own,
	KeepBoth(PathBuf),
	Skip,
}

/// Whether two files hold the same bytes, by integrity hash computed now.
pub(crate) async fn identical(a: &Path, b: &Path) -> Result<bool, String> {
	before_reading(a);
	let ours = ContentHashGenerator::generate_integrity_hash(a)
		.await
		.map_err(|e| e.to_string())?;
	let theirs = ContentHashGenerator::generate_integrity_hash(b)
		.await
		.map_err(|e| e.to_string())?;
	Ok(ours == theirs)
}

/// A numbered name beside `path` that nothing holds, in the convention copy
/// uses.
pub(crate) async fn unique_name(path: &Path) -> PathBuf {
	for counter in 1.. {
		let candidate = numbered_name(path, counter);
		if tokio::fs::symlink_metadata(&candidate).await.is_err() {
			return candidate;
		}
	}
	unreachable!("the counter never runs out")
}

fn numbered_name(path: &Path, counter: u32) -> PathBuf {
	let parent = path.parent().unwrap_or(Path::new(""));
	let name = path
		.file_name()
		.map(|name| name.to_string_lossy().into_owned())
		.unwrap_or_default();
	let (stem, extension) = match name.rsplit_once('.') {
		Some((stem, extension)) => (stem.to_string(), format!(".{extension}")),
		None => (name.clone(), String::new()),
	};
	parent.join(format!("{stem} ({counter}){extension}"))
}

/// The name a numbered name was made from.
fn unnumbered(path: &str) -> Option<String> {
	let (stem, extension) = match path.rsplit_once('.') {
		Some((stem, extension)) if !extension.contains(['/', ')']) => {
			(stem, format!(".{extension}"))
		}
		_ => (path, String::new()),
	};
	let (stem, counter) = stem.strip_suffix(')')?.rsplit_once(" (")?;
	counter.parse::<u32>().ok()?;
	Some(format!("{stem}{extension}"))
}

/// Whether an outcome is what the plan said. A candidate duplicate the job
/// confirmed is agreement: the plan said the same thing with less proof.
fn agrees(planned: &ChangeKind, result: &MergeResult) -> bool {
	match (planned, result) {
		(ChangeKind::Create { .. }, MergeResult::Copied { .. }) => true,
		(ChangeKind::CreateDirectory, MergeResult::CreatedDirectory) => true,
		(ChangeKind::Replace { .. }, MergeResult::Replaced { .. }) => true,
		(ChangeKind::MergeInto, MergeResult::MergedInto) => true,
		(ChangeKind::Skip { reason: planned }, MergeResult::Skipped { reason }) => {
			planned == reason
				|| (*planned == SkipReason::DuplicateCandidate
					&& *reason == SkipReason::DuplicateConfirmed)
		}
		(ChangeKind::Conflict { kind: planned }, MergeResult::Conflict { kind }) => planned == kind,
		_ => false,
	}
}

/// A source of a mirror, and the folder it was when the job started.
struct MirrorSource {
	path: PathBuf,
	led: PathBuf,
	number: FileNumber,
}

/// A mirror's folders, and what each was when the job started. Before
/// anything is removed from the destination they must be the same still.
struct Mirror {
	sources: Vec<MirrorSource>,
	destination: PathBuf,
	destination_led: PathBuf,
	/// `None` where the filesystem does not number its folders. A folder put
	/// in the destination's place is then not noticed.
	destination_number: Option<FileNumber>,
	/// The source folders the merge went into.
	walked: Walked,
}

impl Mirror {
	/// Refuses a destination that contains a source, folders that cannot be
	/// read, and a source that could be replaced without it showing.
	async fn read(sources: &[PathBuf], destination: &Path) -> Result<Self, String> {
		let mut read = Vec::with_capacity(sources.len());
		for source in sources {
			refuse_mirror_over_source(source, destination).await?;
			let led = leads_to(source).await?;
			// Of the folder itself, where the source is a link to it.
			let number = numbered(source, identity(&led))?;
			read.push(MirrorSource {
				path: source.clone(),
				led,
				number,
			});
		}
		let destination_led = leads_to(destination).await?;
		Ok(Self {
			sources: read,
			destination: destination.to_path_buf(),
			destination_number: identity(&destination_led),
			destination_led,
			walked: Walked::new(),
		})
	}

	/// The mirror check again, for an item in `folder`, a path beneath the
	/// destination whose file number was `number` when it was listed.
	/// Every folder on the way must still be a folder, not a link, and the
	/// same folder in each source must be the one that was merged.
	async fn check(&self, folder: &Path, number: Option<FileNumber>) -> Result<(), String> {
		for (index, source) in self.sources.iter().enumerate() {
			refuse_mirror_over_source(&source.path, &self.destination).await?;
			if leads_to(&source.path).await? != source.led {
				return Err(format!(
					"{} now leads somewhere else",
					source.path.display()
				));
			}
			if identity(&source.led) != Some(source.number) {
				return Err(replaced(&source.path));
			}
			self.check_walked(index, &source.path, folder).await?;
		}
		let changed = |at: &Path| format!("{} is not the folder that was listed", at.display());
		if leads_to(&self.destination).await? != self.destination_led
			|| identity(&self.destination_led) != self.destination_number
		{
			return Err(changed(&self.destination));
		}
		let mut at = self.destination.clone();
		for part in folder.components() {
			at.push(part);
			let meta = tokio::fs::symlink_metadata(&at)
				.await
				.map_err(|error| format!("could not check {}: {error}", at.display()))?;
			if !meta.is_dir() {
				return Err(changed(&at));
			}
		}
		if at != self.destination && identity(&at) != number {
			return Err(changed(&at));
		}
		Ok(())
	}

	/// Whether each folder on the way to `folder` in a source is still the
	/// one the merge went into. A mount can disappear there and leave an empty
	/// folder, or none. A folder the source never had is no concern, but one
	/// that is gone and that the destination spells another way looks the same,
	/// and what was copied from it is then taken for extras.
	async fn check_walked(&self, index: usize, source: &Path, folder: &Path) -> Result<(), String> {
		use std::io::ErrorKind::{NotADirectory, NotFound};

		let mut key = (index, PathBuf::new());
		for part in folder.components() {
			key.1.push(part);
			let at = source.join(&key.1);
			let then = self.walked.get(&key);
			let is_dir = match tokio::fs::symlink_metadata(&at).await {
				Ok(meta) => meta.is_dir(),
				Err(error) if matches!(error.kind(), NotFound | NotADirectory) => false,
				Err(error) => return Err(format!("could not check {}: {error}", at.display())),
			};
			let same = match (is_dir, then) {
				(false, None) => return Ok(()),
				(false, Some(_)) => false,
				(true, then) => {
					let now = identity(&at);
					now.is_some()
						&& match then {
							Some(then) => *then == now,
							// The destination may spell the name another way.
							None => self
								.walked
								.iter()
								.any(|((source, _), then)| *source == index && *then == now),
						}
				}
			};
			if !same {
				return Err(replaced(&at));
			}
		}
		Ok(())
	}

	/// Whether a source holds something at `relative`. Only a missing name
	/// says it does not.
	async fn holds(&self, relative: &Path) -> Result<bool, String> {
		use std::io::ErrorKind::{NotADirectory, NotFound};

		for source in &self.sources {
			let at = source.path.join(relative);
			match tokio::fs::symlink_metadata(&at).await {
				Ok(_) => return Ok(true),
				Err(error) if matches!(error.kind(), NotFound | NotADirectory) => {}
				Err(error) => {
					return Err(format!("could not check {}: {error}", at.display()));
				}
			}
		}
		Ok(false)
	}
}

async fn leads_to(folder: &Path) -> Result<PathBuf, String> {
	tokio::fs::canonicalize(folder)
		.await
		.map_err(|error| format!("could not check {}: {error}", folder.display()))
}

/// The number of a mirror's source. Without one, an empty folder in its place
/// would look like a source that holds nothing, so the mirror is refused.
fn numbered(source: &Path, number: Option<FileNumber>) -> Result<FileNumber, String> {
	number.ok_or_else(|| {
		format!(
			"{} has no usable file number, so a merge that removes extras could not tell if it was replaced; this run changed nothing, and merging without removing extras does not need that number",
			source.display()
		)
	})
}

fn replaced(folder: &Path) -> String {
	format!("{} is not the folder that was merged", folder.display())
}

/// Why a mirror stopped removing. What the merge replaced before that went to
/// the trash, so only the extras are spoken for.
fn stopped(why: String, removed: u64) -> JobError {
	JobError::execution(match removed {
		0 => format!(
			"{why}, so no extras were removed from the destination; any files the merge replaced are in the trash"
		),
		_ => format!(
			"{why}, so no more extras were removed from the destination; {removed} {} already had been, and any files the merge replaced are in the trash",
			if removed == 1 { "file" } else { "files" }
		),
	})
}

/// How many files an earlier run removed as extras: what the journal says
/// was trashed from the destination at a path the merge settled nothing at.
fn trashed_extras(journaled: &[Recorded], destination: &Path, outcomes: &[MergeOutcome]) -> u64 {
	let settled: HashSet<&Path> = outcomes
		.iter()
		.map(|outcome| Path::new(&outcome.path))
		.collect();
	// By number, not by spelling: a resumed job can spell its paths another
	// way than the run that journaled them.
	let number = identity(destination);
	journaled
		.iter()
		.filter(|recorded| {
			let Effect::Trashed { from, .. } = &recorded.effect else {
				return false;
			};
			let at = from.ancestors().skip(1).find(|folder| {
				*folder == destination || (number.is_some() && identity(folder) == number)
			});
			at.and_then(|folder| from.strip_prefix(folder).ok())
				.is_some_and(|relative| !settled.contains(relative))
		})
		.count() as u64
}

/// Trash every file beneath the destination that no source holds at the
/// same relative path, then prune the directories no source has, bottom
/// up. Junk is left alone, as it is never copied. Answers with how many
/// files went. Each removal is checked again right before it, and the job
/// fails at the first that cannot be.
async fn remove_extras(ctx: &JobContext<'_>, mirror: &Mirror) -> JobResult<u64> {
	let destination = mirror.destination.as_path();
	let mut removed = 0;
	before_unlinking(destination).map_err(|error| stopped(error.to_string(), removed))?;
	mirror
		.check(Path::new(""), mirror.destination_number)
		.await
		.map_err(|why| stopped(why, removed))?;
	// Everything is listed before the first removal.
	let mut extras: Vec<PathBuf> = Vec::new();
	let mut directories: Vec<PathBuf> = Vec::new();
	let mut numbers = HashMap::from([(PathBuf::new(), mirror.destination_number)]);
	let mut stack = vec![PathBuf::new()];
	while let Some(folder) = stack.pop() {
		let directory = destination.join(&folder);
		numbers
			.entry(folder)
			.or_insert_with(|| identity(&directory));
		let mut entries = match tokio::fs::read_dir(&directory).await {
			Ok(entries) => entries,
			Err(error) => {
				ctx.log(format!("Could not read {}: {error}", directory.display()));
				continue;
			}
		};
		while let Ok(Some(entry)) = entries.next_entry().await {
			ctx.check_interrupt().await?;
			let path = entry.path();
			let Ok(relative) = path.strip_prefix(destination) else {
				continue;
			};
			let name = entry.file_name().to_string_lossy().into_owned();
			if relative.components().count() == 1 && name == ".spacedrive" {
				continue;
			}
			let relative = relative.to_path_buf();
			let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
				continue;
			};
			let held = mirror
				.holds(&relative)
				.await
				.map_err(|why| stopped(why, removed))?;
			if meta.is_dir() {
				stack.push(relative.clone());
				if !held {
					directories.push(relative);
				}
				continue;
			}
			if !held && !is_junk(&name) {
				extras.push(relative);
			}
		}
	}
	let number = |relative: &Path| {
		let folder = relative.parent().unwrap_or(Path::new(""));
		(folder.to_path_buf(), numbers.get(folder).copied().flatten())
	};
	for relative in extras {
		let path = destination.join(&relative);
		#[cfg(test)]
		hold::reached(ctx, &path).await?;
		ctx.check_interrupt().await?;
		before_unlinking(&path).map_err(|error| stopped(error.to_string(), removed))?;
		let (folder, number) = number(&relative);
		if mirror
			.holds(&relative)
			.await
			.map_err(|why| stopped(why, removed))?
		{
			continue;
		}
		mirror
			.check(&folder, number)
			.await
			.map_err(|why| stopped(why, removed))?;
		match trash::trash(&path, ctx.volume_manager().as_deref(), ctx.id()).await {
			Ok(location) => {
				let subject = match &location {
					Some(location) => tokio::fs::symlink_metadata(location).await.ok(),
					None => None,
				};
				ctx.record(vec![Effect::trashed(path, location, subject.as_ref())])
					.await;
				removed += 1;
			}
			Err(error) => ctx.log(format!("Could not remove {}: {error}", path.display())),
		}
	}
	// Deepest first, so a directory is empty by the time its turn comes.
	directories.sort_by(|a, b| b.components().count().cmp(&a.components().count()));
	for relative in directories {
		let directory = destination.join(&relative);
		if mirror
			.holds(&relative)
			.await
			.map_err(|why| stopped(why, removed))?
		{
			continue;
		}
		let (folder, number) = number(&relative);
		mirror
			.check(&folder, number)
			.await
			.map_err(|why| stopped(why, removed))?;
		if tokio::fs::remove_dir(&directory).await.is_ok() {
			ctx.record(vec![Effect::removed(directory)]).await;
		}
	}
	Ok(removed)
}

/// Tag assertions still standing on records under the sources.
async fn assertions_left(ctx: &JobContext<'_>, sources: &[SdPath]) -> i64 {
	let context = ctx.library().core_context();
	let mut count = 0;
	for source in sources {
		for reach in stores_beneath(context, source).await {
			let Some(db) = context.volume_index().read_store(reach.source.id).await else {
				continue;
			};
			count += sd_store::read::assertions_beneath(db.pool(), &reach.scope)
				.await
				.unwrap_or(0);
		}
	}
	count
}

/// Holds a merge before an entry, so that a test can pause it there through
/// the job manager.
#[cfg(test)]
pub(super) mod hold {
	use std::{
		path::{Path, PathBuf},
		sync::Mutex,
	};

	use tokio::sync::oneshot::{self, error::TryRecvError};

	use crate::infra::job::prelude::*;

	type Held = (PathBuf, oneshot::Sender<()>, oneshot::Receiver<()>);

	static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

	/// The first answers when a merge is at `path`, where it stays until it
	/// is interrupted or the second is sent.
	pub(in super::super) fn at(path: &Path) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
		let (reached, is_reached) = oneshot::channel();
		let (release, released) = oneshot::channel();
		HELD.lock()
			.unwrap()
			.push((path.to_path_buf(), reached, released));
		(is_reached, release)
	}

	pub(super) async fn reached(ctx: &JobContext<'_>, path: &Path) -> JobResult<()> {
		// A resumed job can spell a temporary folder through the data
		// volume's mount.
		// Compared as paths: Windows takes either separator.
		let plain = |path: &Path| {
			path.strip_prefix("/System/Volumes/Data")
				.map(|rest| Path::new("/").join(rest))
				.unwrap_or_else(|_| path.to_path_buf())
		};
		let held = {
			let mut held = HELD.lock().unwrap();
			let index = held.iter().position(|(at, ..)| plain(at) == plain(path));
			index.map(|index| held.remove(index))
		};
		let Some((_, reached, mut released)) = held else {
			return Ok(());
		};
		let _ = reached.send(());
		while released.try_recv() == Err(TryRecvError::Empty) {
			ctx.check_interrupt().await?;
			tokio::task::yield_now().await;
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_numbered_name_gives_back_the_name_it_was_made_from() {
		for (numbered, name) in [
			("a (1).txt", "a.txt"),
			("sub.d/a (12)", "sub.d/a"),
			("a (1) (2).txt", "a (1).txt"),
		] {
			assert_eq!(unnumbered(numbered).as_deref(), Some(name));
		}
		assert_eq!(unnumbered("a (one).txt"), None);
		assert_eq!(unnumbered("a.txt"), None);
	}

	/// The refusal where a replaced source could not be noticed.
	#[test]
	fn a_source_without_a_file_number_is_not_mirrored() {
		let source = Path::new("src");
		assert_eq!(numbered(source, Some((1, 7))), Ok((1, 7)));
		let error = numbered(source, None).unwrap_err();
		assert!(error.contains("no usable file number"), "{error}");
	}

	#[test]
	fn a_stopped_sweep_speaks_only_for_the_extras() {
		let said = |removed| stopped("why".to_string(), removed).to_string();
		assert!(said(0).contains("no extras were removed"), "{}", said(0));
		assert!(said(1).contains("1 file already had been"), "{}", said(1));
		assert!(said(2).contains("2 files already had been"), "{}", said(2));
	}

	/// The job agrees with a plan that said the same with less proof, and
	/// disagrees where the filesystem changed.
	#[test]
	fn an_outcome_agrees_with_the_plan_it_confirms() {
		let candidate = ChangeKind::Skip {
			reason: SkipReason::DuplicateCandidate,
		};
		assert!(agrees(
			&candidate,
			&MergeResult::Skipped {
				reason: SkipReason::DuplicateConfirmed
			}
		));
		assert!(agrees(
			&ChangeKind::Create { size: 1 },
			&MergeResult::Copied { bytes: 1 }
		));
		assert!(!agrees(&candidate, &MergeResult::Copied { bytes: 1 }));
		assert!(!agrees(
			&ChangeKind::Create { size: 1 },
			&MergeResult::Failed {
				error: "gone".into()
			}
		));
	}
}
