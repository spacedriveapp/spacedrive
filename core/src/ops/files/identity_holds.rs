//! Identity holds: records a walk would have swept as gone because their
//! legacy stored modified time (0) no longer matched the pre-1970 time the
//! filesystem now reports, held aside with their tags, overlays and
//! decisions until someone merges them into the new record or discards them.
//!
//! Holds only protect files a walk can pair by inode and size. Where the
//! filesystem reports no inode (some network and FAT volumes, and the
//! watcher's own stat on some platforms), a legacy pre-1970 file that moves
//! is still removed as before; identity protection is not universal.
//!
//! None of these outputs carries a `File`.

use crate::{
	context::CoreContext,
	infra::{
		action::{error::ActionError, LibraryAction},
		query::{LibraryQuery, QueryError, QueryResult},
	},
	library::Library,
	ops::{
		indexing::{
			store::{HoldOp, SourceStore},
			volume_index::{ReconcileReport, VolumeIndex},
		},
		tags::stamp,
	},
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::sync::Arc;
use uuid::Uuid;

/// One candidate a held record may be merged into.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct HoldCandidateInfo {
	pub uuid: Uuid,
	pub present: bool,
	pub retired: bool,
	pub path: Option<String>,
	pub size: Option<i64>,
	pub mtime_ms: Option<i64>,
}

/// Evidence a person can weigh. Birth time is a hint only: identity is
/// never inferred from it.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct HoldHints {
	pub inode_equal: bool,
	pub size_equal: bool,
	pub birth_ms_equal: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct HoldImpact {
	pub tag_assertions: u64,
	pub overlays: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct IdentityHoldInfo {
	pub source: Uuid,
	pub record: Uuid,
	#[serde(rename = "type")]
	pub kind: String,
	pub old_path: String,
	pub held_at: i64,
	pub reason: String,
	pub content_uuid: Option<Uuid>,
	/// `held`, `merged` or `discarded`.
	pub state: String,
	pub resolved_at: Option<i64>,
	pub merged_from: Option<Uuid>,
	/// `pending`, `stale` or `conflict` while a merge's arena step is
	/// still owed.
	pub arena_state: Option<String>,
	pub candidates: Vec<HoldCandidateInfo>,
	pub hints: HoldHints,
	pub impact: HoldImpact,
}

fn hold_info(
	source: Uuid,
	row: sd_store::hold::HoldRow,
	arena_state: Option<String>,
) -> IdentityHoldInfo {
	let first = row.candidates.first();
	let hints = HoldHints {
		inode_equal: first.is_some_and(|c| c.inode.is_some() && c.inode == row.inode),
		size_equal: first.is_some_and(|c| c.size.is_some() && c.size == row.size),
		birth_ms_equal: first.and_then(|c| match (c.created_ms, row.created_ms) {
			(Some(a), Some(b)) => Some(a == b),
			_ => None,
		}),
	};
	IdentityHoldInfo {
		source,
		record: row.record,
		kind: row.kind,
		old_path: row.old_path,
		held_at: row.held_at,
		reason: row.reason,
		content_uuid: row.content_uuid,
		state: row.state,
		resolved_at: row.resolved_at,
		merged_from: row.merged_from,
		arena_state,
		candidates: row
			.candidates
			.into_iter()
			.map(|c| HoldCandidateInfo {
				uuid: c.uuid,
				present: c.present,
				retired: c.retired,
				path: c.path,
				size: c.size,
				mtime_ms: c.mtime_ms,
			})
			.collect(),
		hints,
		impact: HoldImpact {
			tag_assertions: row.tag_assertions,
			overlays: row.overlays,
		},
	}
}

/// List identity holds, read-only, so an offline source lists from its
/// offline copy.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct IdentityHoldsListQuery {
	pub source: Option<Uuid>,
	#[serde(default)]
	pub include_resolved: bool,
}

impl LibraryQuery for IdentityHoldsListQuery {
	type Input = IdentityHoldsListQuery;
	type Output = Vec<IdentityHoldInfo>;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(input)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let _ = &session;
		let cache = context.volume_index();
		let sources: Vec<Uuid> = match self.source {
			Some(source) => vec![source],
			None => cache.sources().into_iter().map(|s| s.id).collect(),
		};
		let mut holds = Vec::new();
		for source in sources {
			let Some(db) = cache.read_store(source).await else {
				continue;
			};
			let rows = db
				.identity_holds(self.include_resolved)
				.await
				.map_err(|e| QueryError::Database(e.to_string()))?;
			for row in rows {
				let arena_state = row.reassign_pending.then(|| {
					cache
						.arena_reassign_state(row.record)
						.map_or("pending", |state| state.as_str())
						.to_string()
				});
				holds.push(hold_info(source, row, arena_state));
			}
		}
		Ok(holds)
	}
}

crate::register_library_query!(IdentityHoldsListQuery, "files.identity_holds.list");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DiscardPreviewQuery {
	pub source: Uuid,
	pub record: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DiscardPreviewOutput {
	pub tag_assertions: u64,
	pub record_scoped_applied_tags: u64,
	pub content_keyed_rows: u64,
	pub overlays: u64,
	/// Pass back to `files.identity_holds.discard`. Tagging the record
	/// since this preview invalidates it.
	pub confirm: String,
	pub note: String,
}

impl LibraryQuery for DiscardPreviewQuery {
	type Input = DiscardPreviewQuery;
	type Output = DiscardPreviewOutput;

	fn from_input(input: Self::Input) -> QueryResult<Self> {
		Ok(input)
	}

	async fn execute(
		self,
		context: Arc<CoreContext>,
		session: crate::infra::api::SessionContext,
	) -> QueryResult<Self::Output> {
		let _ = &session;
		let Some(db) = context.volume_index().read_store(self.source).await else {
			return Err(QueryError::InvalidInput(format!(
				"source {} has no readable store",
				self.source
			)));
		};
		let preview = db
			.discard_preview(self.record)
			.await
			.map_err(|e| QueryError::InvalidInput(e.to_string()))?;
		Ok(DiscardPreviewOutput {
			tag_assertions: preview.tag_assertions,
			record_scoped_applied_tags: preview.record_scoped_applied_tags,
			content_keyed_rows: preview.content_keyed_rows,
			overlays: preview.overlays,
			confirm: preview.confirm,
			note: "Content-keyed tags stay on other copies of these bytes.".to_string(),
		})
	}
}

crate::register_library_query!(DiscardPreviewQuery, "files.identity_holds.discard_preview");

/// The writer for a source, when the source is registered and its store is
/// open here. A resolution needs the writer so it serializes with walks.
async fn source_store(
	context: &CoreContext,
	source: Uuid,
) -> Result<Arc<SourceStore>, ActionError> {
	let cache = context.volume_index();
	let root = cache
		.source_root(source)
		.ok_or_else(|| ActionError::InvalidInput(format!("unknown source {source}")))?;
	cache.store_for(&root).await.ok_or_else(|| {
		ActionError::InvalidInput(format!(
			"source {source} is offline; holds can be listed but not resolved"
		))
	})
}

fn device_stamp(context: &CoreContext) -> Result<sd_store::Stamp, ActionError> {
	let device = context
		.device_manager
		.device_id()
		.map_err(|e| ActionError::Internal(format!("no device identity: {e}")))?;
	Ok(stamp::assertion_stamp(device))
}

fn now_ms() -> i64 {
	std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
		.unwrap_or(0)
}

fn refusal(error: anyhow::Error) -> ActionError {
	match error.downcast_ref::<sd_store::Error>() {
		Some(sd_store::Error::Hold(refusal)) => ActionError::InvalidInput(refusal.to_string()),
		_ => ActionError::Internal(format!("{error:#}")),
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct MergeHoldInput {
	pub source: Uuid,
	pub record: Uuid,
	pub into: Uuid,
	pub keep_overlay: Option<KeepOverlay>,
}

/// Which overlay a merge keeps when both records carry one.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum KeepOverlay {
	Held,
	Candidate,
}

impl From<KeepOverlay> for sd_store::hold::OverlayChoice {
	fn from(keep: KeepOverlay) -> Self {
		match keep {
			KeepOverlay::Held => Self::KeepHeld,
			KeepOverlay::Candidate => Self::KeepCandidate,
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct MergeHoldOutput {
	pub already_merged: bool,
	pub path: Option<String>,
	/// `settled`, `reassigned`, `pending`, `stale` or `conflict`. The merge
	/// is durable in every case; anything but the first two leaves the
	/// arena step owed to a later reconcile.
	pub arena: String,
}

/// Settle the arena step of a merge that has already committed.
async fn settle_arena(
	cache: &VolumeIndex,
	store: &SourceStore,
	_record: Uuid,
) -> anyhow::Result<ReconcileReport> {
	#[cfg(test)]
	tests::before_reconcile(_record)?;
	cache.reconcile_hold_reassigns(store).await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeHoldAction {
	input: MergeHoldInput,
}

impl LibraryAction for MergeHoldAction {
	type Input = MergeHoldInput;
	type Output = MergeHoldOutput;

	fn from_input(input: MergeHoldInput) -> Result<Self, String> {
		Ok(Self { input })
	}

	async fn execute(
		self,
		_library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let store = source_store(&context, self.input.source).await?;
		let op = HoldOp::Merge {
			record: self.input.record,
			candidate: self.input.into,
			overlay: self.input.keep_overlay.map(Into::into),
			stamp: device_stamp(&context)?,
			at: now_ms(),
		};
		// The store's writer finishes a queued merge even when this request
		// is dropped, so the merge, the forgetting of the source's settled
		// cells and the reconcile run on one task the request cannot cancel.
		// The cells go whether the merge reports success or not: an error can
		// hide a commit, and any settle that read the keys earlier is void.
		let input = self.input.clone();
		let task = tokio::spawn(async move {
			let resolved = store.resolve_hold(op).await;
			let cache = context.volume_index();
			cache.forget_hold_settlement(input.source);
			let resolution = resolved.map_err(refusal)?;
			merged(cache, &store, &input, resolution).await
		});
		task.await
			.map_err(|e| ActionError::Internal(format!("merge task: {e}")))?
	}

	fn action_kind(&self) -> &'static str {
		"files.identity_holds.merge"
	}
}

/// The answer to a merge that `resolve_hold` returned, settling its arena
/// step on the way.
async fn merged(
	cache: &VolumeIndex,
	store: &SourceStore,
	input: &MergeHoldInput,
	resolution: crate::ops::indexing::store::HoldResolution,
) -> Result<MergeHoldOutput, ActionError> {
	let crate::ops::indexing::store::HoldResolution::Merged(outcome) = resolution else {
		return Err(ActionError::Internal("unexpected resolution".into()));
	};
	let (already_merged, path) = match outcome {
		sd_store::hold::MergeOutcome::Merged { path, .. } => (false, Some(path)),
		sd_store::hold::MergeOutcome::AlreadyMerged { .. } => (true, None),
	};
	// The merge is durable; the arena step settles here or on the next
	// reconcile. The reconcile checks the store, so it is the one path.
	let arena = match settle_arena(cache, store, input.record).await {
		Ok(report) => match cache.arena_reassign_state(input.record) {
			Some(state) => state.as_str(),
			None if report.reassigned > 0 => "reassigned",
			None => "settled",
		},
		// Reporting a failure here would claim a committed merge did not
		// happen. The durable key is still there, so a later reconcile
		// settles it. Any state recorded earlier may be out of date.
		Err(error) => {
			tracing::error!(
				source = %input.source,
				record = %input.record,
				error = %format!("{error:#}"),
				"identity hold merged, but its arena step failed; the key stays pending"
			);
			"pending"
		}
	};
	Ok(MergeHoldOutput {
		already_merged,
		path,
		arena: arena.to_string(),
	})
}

crate::register_library_action!(MergeHoldAction, "files.identity_holds.merge");

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DiscardHoldInput {
	pub source: Uuid,
	pub record: Uuid,
	pub confirm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
pub struct DiscardHoldOutput {
	pub already_discarded: bool,
	pub retractions: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscardHoldAction {
	input: DiscardHoldInput,
}

impl LibraryAction for DiscardHoldAction {
	type Input = DiscardHoldInput;
	type Output = DiscardHoldOutput;

	fn from_input(input: DiscardHoldInput) -> Result<Self, String> {
		if input.confirm.is_empty() {
			return Err("a confirmation from discard_preview is required".into());
		}
		Ok(Self { input })
	}

	async fn execute(
		self,
		_library: Arc<Library>,
		context: Arc<CoreContext>,
	) -> Result<Self::Output, ActionError> {
		let store = source_store(&context, self.input.source).await?;
		let resolution = store
			.resolve_hold(HoldOp::Discard {
				record: self.input.record,
				confirm: self.input.confirm,
				stamp: device_stamp(&context)?,
				at: now_ms(),
			})
			.await
			.map_err(refusal)?;
		let crate::ops::indexing::store::HoldResolution::Discarded(outcome) = resolution else {
			return Err(ActionError::Internal("unexpected resolution".into()));
		};
		Ok(match outcome {
			sd_store::hold::DiscardOutcome::Discarded { retractions } => DiscardHoldOutput {
				already_discarded: false,
				retractions,
			},
			sd_store::hold::DiscardOutcome::AlreadyDiscarded => DiscardHoldOutput {
				already_discarded: true,
				retractions: 0,
			},
		})
	}

	fn action_kind(&self) -> &'static str {
		"files.identity_holds.discard"
	}
}

crate::register_library_action!(DiscardHoldAction, "files.identity_holds.discard");

#[cfg(test)]
mod tests {
	//! What a merge reports when its arena step fails after the commit, and
	//! when the commit itself fails. Failures are injected per record.
	use super::*;
	use crate::ops::{
		files::fixture::Fixture,
		indexing::{metadata::EntryMetadata, state::EntryKind},
	};
	use sd_store::{
		file::{FileKind, FileWrite, Ledger, Observation},
		hold::testing::fail_before_commit,
		tags::TagAssertion,
	};
	use std::{
		collections::HashMap,
		sync::{Mutex, OnceLock},
	};

	const DATED: i64 = 1_700_000_000_000;
	const HELD_AT: i64 = 1_800_000_000_000;
	const DAY_BEFORE_EPOCH: i64 = -86_400_000;

	fn failures() -> &'static Mutex<HashMap<Uuid, u32>> {
		static FAILURES: OnceLock<Mutex<HashMap<Uuid, u32>>> = OnceLock::new();
		FAILURES.get_or_init(Default::default)
	}

	/// Fail the next `times` arena steps of merges of `record`.
	fn fail_reconcile(record: Uuid, times: u32) {
		failures().lock().unwrap().insert(record, times);
	}

	pub(super) fn before_reconcile(record: Uuid) -> anyhow::Result<()> {
		match failures().lock().unwrap().get_mut(&record) {
			Some(left) if *left > 0 => {
				*left -= 1;
				anyhow::bail!("injected reconcile failure for {record}")
			}
			_ => Ok(()),
		}
	}

	fn seen(path: &str, kind: FileKind, size: i64, mtime: i64, inode: i64) -> Observation {
		Observation {
			external_id: path.to_string(),
			kind,
			name: path.rsplit('/').next().unwrap_or(path).to_string(),
			size,
			mtime,
			created: Some(DATED),
			accessed: None,
			inode: Some(inode),
			mode: Some(0o644),
			uid: None,
			gid: None,
			link_target: None,
			extension: None,
			is_hidden: false,
			identity: None,
		}
	}

	fn writes(ledger: &mut Ledger, observations: Vec<Observation>) -> Vec<FileWrite> {
		observations
			.into_iter()
			.map(|observation| {
				let resolution = ledger.resolve(&observation);
				let parent_uuid = observation
					.external_id
					.rsplit_once('/')
					.and_then(|(parent, _)| ledger.uuid_of(parent));
				FileWrite {
					resolution,
					parent_uuid,
					observation,
				}
			})
			.collect()
	}

	/// A source holding C, with the file now recorded as N at `b/a.bin` in
	/// the store and in the arena, and one tag on N.
	struct Held {
		fixture: Fixture,
		store: Arc<SourceStore>,
		source: Uuid,
		c: Uuid,
		n: Uuid,
	}

	/// The rows a merge writes.
	#[derive(Debug, PartialEq, Eq)]
	struct Rows {
		merged: i64,
		aliases: i64,
		assertions: i64,
		keys: Vec<(Uuid, Uuid)>,
		revision: sd_store::Revision,
	}

	impl Held {
		async fn new() -> Self {
			let fixture = Fixture::new().await;
			let cache = fixture.core.context.volume_index();
			let source = cache.source_id_for(&fixture.source).expect("registered");
			let store = cache.store_for(&fixture.source).await.expect("store");
			let db = store.db();
			let mut ledger = Ledger::load(db.pool()).await.expect("ledger");

			let keep = |i: i64| seen(&format!("keep{i}.bin"), FileKind::File, 1, DATED, 100 + i);
			let mut before = vec![
				seen("b", FileKind::Directory, 0, DATED, 9),
				seen("a.bin", FileKind::File, 100, 0, 10),
			];
			before.extend((0..4).map(keep));
			let batch = writes(&mut ledger, before);
			let c = batch[1].resolution.uuid();
			db.apply_files(&batch, &[], &[], None).await.expect("apply");

			ledger.begin_sweep();
			let mut after = vec![
				seen("b", FileKind::Directory, 0, DATED, 9),
				seen("b/a.bin", FileKind::File, 100, DAY_BEFORE_EPOCH, 10),
			];
			after.extend((0..4).map(keep));
			let batch = writes(&mut ledger, after);
			let n = batch[1].resolution.uuid();
			let end = ledger.finish_sweep(&[]);
			assert_eq!(end.holds.len(), 1, "C is held");
			db.apply_files_with_holds(&batch, &end.gone, &end.holds, HELD_AT, &[], None)
				.await
				.expect("sweep");
			db.append_tag_assertions(&[TagAssertion {
				tag_uuid: Uuid::from_u128(0x7A6),
				record_uuid: n,
				external_id: Some("b/a.bin".into()),
				content_uuid: None,
				asserted: true,
				stamp: sd_store::Stamp {
					hlc: "0005".into(),
					device_uuid: Uuid::from_u128(0xD1),
				},
			}])
			.await
			.expect("tag");

			let path = fixture.source.join("b/a.bin");
			cache
				.create_for_indexing(fixture.source.clone())
				.write()
				.await
				.add_entry(
					path.clone(),
					n,
					EntryMetadata {
						kind: EntryKind::File,
						path,
						size: 100,
						modified: None,
						accessed: None,
						created: None,
						inode: None,
						permissions: None,
						uid: None,
						gid: None,
						link_target: None,
						is_hidden: false,
					},
				)
				.expect("arena entry");
			Self {
				fixture,
				store,
				source,
				c,
				n,
			}
		}

		async fn merge(&self) -> Result<MergeHoldOutput, ActionError> {
			self.merge_in(self.source).await
		}

		async fn merge_in(&self, source: Uuid) -> Result<MergeHoldOutput, ActionError> {
			MergeHoldAction::from_input(MergeHoldInput {
				source,
				record: self.c,
				into: self.n,
				keep_overlay: None,
			})
			.expect("input")
			.execute(
				self.fixture.library.clone(),
				self.fixture.core.context.clone(),
			)
			.await
		}

		async fn rows(&self) -> Rows {
			let db = self.store.db();
			let count = |sql: &'static str| async move {
				sqlx::query_scalar::<_, i64>(sql)
					.fetch_one(db.pool())
					.await
					.expect(sql)
			};
			Rows {
				merged: count("SELECT count(*) FROM identity_hold WHERE state = 'merged'").await,
				aliases: count("SELECT count(*) FROM identity_alias").await,
				assertions: count("SELECT count(*) FROM tag_assertion").await,
				keys: db.hold_reassigns().await.expect("keys"),
				revision: db.revision().await.expect("revision"),
			}
		}

		async fn arena_uuid(&self) -> Option<Uuid> {
			let index = self
				.fixture
				.core
				.context
				.volume_index()
				.resolve_index(&self.fixture.source);
			let index = index.read().await;
			index.get_entry_uuid(&self.fixture.source.join("b/a.bin"))
		}
	}

	#[tokio::test]
	async fn a_committed_merge_succeeds_when_its_arena_step_fails() {
		let held = Held::new().await;
		fail_reconcile(held.c, 1);

		let output = held.merge().await.expect("the merge committed");
		assert!(!output.already_merged);
		assert_eq!(output.path.as_deref(), Some("b/a.bin"));
		assert_eq!(output.arena, "pending");

		let rows = held.rows().await;
		assert_eq!((rows.merged, rows.aliases), (1, 1));
		assert_eq!(rows.assertions, 2, "N's own row and its copy on C");
		assert_eq!(rows.keys, vec![(held.c, held.n)], "the arena step is owed");
		assert_eq!(held.arena_uuid().await, Some(held.n));
	}

	#[tokio::test]
	async fn retrying_a_merge_settles_the_arena_and_writes_nothing_else() {
		let held = Held::new().await;
		fail_reconcile(held.c, 1);
		held.merge().await.expect("the merge committed");
		let before = held.rows().await;

		let output = held.merge().await.expect("retry");
		assert!(output.already_merged);
		assert_eq!(output.arena, "reassigned");
		assert_eq!(held.arena_uuid().await, Some(held.c));
		assert_eq!(
			held.rows().await,
			Rows {
				keys: Vec::new(),
				..before
			}
		);
	}

	#[tokio::test]
	async fn a_retry_whose_arena_step_fails_again_still_succeeds() {
		let held = Held::new().await;
		fail_reconcile(held.c, 2);
		held.merge().await.expect("the merge committed");
		let before = held.rows().await;

		let output = held.merge().await.expect("retry");
		assert!(output.already_merged);
		assert_eq!(output.arena, "pending");
		assert_eq!(held.rows().await, before);
	}

	#[tokio::test]
	async fn a_merge_that_does_not_commit_is_an_error_and_stays_held() {
		let held = Held::new().await;
		let before = held.rows().await;

		assert!(held.merge_in(Uuid::from_u128(0xBAD)).await.is_err());
		fail_before_commit(held.c);
		assert!(held.merge().await.is_err());

		assert_eq!(held.rows().await, before);
		assert!(before.keys.is_empty());
		let holds = held.store.db().identity_holds(false).await.expect("holds");
		assert_eq!(holds.len(), 1);
		assert_eq!(holds[0].state, "held");
		assert_eq!(held.arena_uuid().await, Some(held.n));
	}

	/// A filled settle cell does not hide a later merge: the merge removes
	/// the cell, its own arena step fails, and the next restore settles it.
	#[tokio::test]
	async fn a_merge_after_the_settle_is_settled_by_the_next_restore() {
		let held = Held::new().await;
		let cache = held.fixture.core.context.volume_index();
		cache.ensure_restored(&held.fixture.source).await;
		fail_reconcile(held.c, 1);
		let output = held.merge().await.expect("merged");
		assert_eq!(output.arena, "pending");
		assert_eq!(held.arena_uuid().await, Some(held.n));
		cache.ensure_restored(&held.fixture.source).await;
		assert_eq!(held.arena_uuid().await, Some(held.c));
		assert!(held.rows().await.keys.is_empty());
	}

	/// A merge request dropped once its task is spawned still commits and
	/// settles; a retry finds it merged, and nothing is written twice.
	#[tokio::test]
	async fn a_canceled_merge_request_still_commits() {
		let held = Held::new().await;
		{
			let request = held.merge();
			tokio::pin!(request);
			assert!(
				futures::poll!(request.as_mut()).is_pending(),
				"the merge task runs"
			);
		}
		// The dropped request's task was spawned first and its writer op
		// queues first on this single-threaded runtime.
		let retry = held.merge().await.expect("retried");
		assert!(retry.already_merged, "the dropped request committed");
		let rows = held.rows().await;
		assert_eq!((rows.merged, rows.aliases), (1, 1));
		let cache = held.fixture.core.context.volume_index();
		cache.ensure_restored(&held.fixture.source).await;
		assert_eq!(held.arena_uuid().await, Some(held.c));
	}
}
