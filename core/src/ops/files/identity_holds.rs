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
	ops::{indexing::store::HoldOp, tags::stamp},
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
) -> Result<Arc<crate::ops::indexing::store::SourceStore>, ActionError> {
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
	/// `settled`, `reassigned`, `stale`, `conflict`, `not_indexed` or
	/// `in_use`. Anything but the first two stays pending for reconcile.
	pub arena: String,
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
		let resolution = store
			.resolve_hold(HoldOp::Merge {
				record: self.input.record,
				candidate: self.input.into,
				overlay: self.input.keep_overlay.map(Into::into),
				stamp: device_stamp(&context)?,
				at: now_ms(),
			})
			.await
			.map_err(refusal)?;
		let crate::ops::indexing::store::HoldResolution::Merged(outcome) = resolution else {
			return Err(ActionError::Internal("unexpected resolution".into()));
		};
		let (already_merged, path) = match outcome {
			sd_store::hold::MergeOutcome::Merged { path, .. } => (false, Some(path)),
			sd_store::hold::MergeOutcome::AlreadyMerged { .. } => (true, None),
		};
		// The merge is durable; the arena step settles here or on the next
		// reconcile. The reconcile checks the store, so it is the one path.
		let cache = context.volume_index();
		let report = cache
			.reconcile_hold_reassigns(&store)
			.await
			.map_err(|e| ActionError::Internal(format!("{e:#}")))?;
		let arena = match cache.arena_reassign_state(self.input.record) {
			Some(state) => state.as_str(),
			None if report.reassigned > 0 => "reassigned",
			None => "settled",
		};
		Ok(MergeHoldOutput {
			already_merged,
			path,
			arena: arena.to_string(),
		})
	}

	fn action_kind(&self) -> &'static str {
		"files.identity_holds.merge"
	}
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
