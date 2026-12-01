//! What changed since the last run.
//!
//! An incremental run reads the space's change log from its cursor. The log
//! is pruned at the space's retention and can be lost or reset, and it
//! starts silently at the oldest row it still has, so the engine checks the
//! log's bounds against its cursor before trusting it. A cursor below the
//! oldest kept row means rows were pruned unread; a newest row below the
//! cursor means the log was replaced. Either is a gap, and a gap turns the
//! run into a reconcile, which walks the space and compares every file's
//! size and modification time with what the last commit recorded.
//!
//! A reconcile also runs on the first backup, when the source has no log,
//! and once a week as a safety net.

use std::collections::{BTreeMap, BTreeSet};

use super::{
	source::{ChangeOp, FileStat, LogBounds, SpaceSource, StatKind},
	state::{Cursor, State},
};
use crate::error::Result;

/// How long a drive goes between safety-net reconciles.
pub const RECONCILE_EVERY_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// One page of the change log.
const PAGE: u32 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
	Asked,
	FirstRun,
	NoLog,
	Gap,
	Weekly,
}

/// The paths a run must look at.
#[derive(Debug, Default)]
pub struct Detected {
	/// Paths whose current state on disk the run reads and records. A path
	/// that no longer exists becomes a delete.
	pub touched: BTreeSet<String>,
	/// Paths known to be gone.
	pub deleted: BTreeSet<String>,
	/// Set when this was a reconcile, with the reason.
	pub reconcile: Option<Why>,
	/// The change-log cursor after this run.
	pub next_seq: i64,
	/// Changes made under an authority epoch older than the last one this
	/// drive saw.
	pub stale_epoch_changes: u64,
	/// The walk a reconcile did, by path.
	pub walked: BTreeMap<String, FileStat>,
}

/// Whether the log no longer covers everything after `cursor`.
pub fn log_gap(bounds: LogBounds, cursor: i64) -> bool {
	match (bounds.oldest, bounds.newest) {
		(_, Some(newest)) if newest < cursor => true,
		(Some(oldest), _) => cursor > 0 && oldest > cursor + 1,
		(None, None) => cursor > 0,
		(None, Some(_)) => false,
	}
}

pub async fn detect(
	source: &dyn SpaceSource,
	state: &State,
	cursor: &Cursor,
	force_reconcile: bool,
	now_ms: i64,
) -> Result<Detected> {
	let bounds = source.log_bounds().await?;
	let has_log = bounds.oldest.is_some() || bounds.newest.is_some() || cursor.last_event_seq > 0;
	let why = if force_reconcile {
		Some(Why::Asked)
	} else if cursor.last_root_version == 0 {
		Some(Why::FirstRun)
	} else if !has_log {
		Some(Why::NoLog)
	} else if log_gap(bounds, cursor.last_event_seq) {
		Some(Why::Gap)
	} else if now_ms - cursor.last_reconcile_ms >= RECONCILE_EVERY_MS {
		Some(Why::Weekly)
	} else {
		None
	};

	let mut out = Detected {
		next_seq: cursor.last_event_seq,
		..Default::default()
	};

	// The log is read even before a reconcile, so the cursor lands at its
	// end and the next incremental run starts from there.
	if has_log {
		let mut since = if why == Some(Why::Gap) {
			bounds.oldest.map_or(0, |oldest| oldest - 1).max(0)
		} else {
			cursor.last_event_seq
		};
		loop {
			let page = source.changes(since, PAGE).await?;
			let Some(last) = page.last() else { break };
			since = last.seq;
			for change in &page {
				if change.authority_epoch < cursor.authority_epoch_seen {
					out.stale_epoch_changes += 1;
				}
				out.touched.insert(change.path.clone());
				if let Some(to) = &change.to_path {
					out.touched.insert(to.clone());
				}
				if change.op == ChangeOp::Delete || change.op == ChangeOp::Move {
					out.deleted.insert(change.path.clone());
				}
			}
			if page.len() < PAGE as usize {
				break;
			}
		}
		out.next_seq = since;
	}

	if let Some(why) = why {
		out.reconcile = Some(why);
		let walked = source.walk().await?;
		let mut seen: BTreeMap<String, FileStat> = BTreeMap::new();
		for stat in walked {
			seen.insert(stat.path.clone(), stat);
		}
		for (path, size, mtime_ns, mode) in state.files().await? {
			match seen.get(&path) {
				Some(stat)
					if stat.kind == StatKind::File
						&& stat.size == size
						&& stat.mtime_ns == mtime_ns
						&& stat.mode == mode => {}
				Some(_) => {
					out.touched.insert(path);
				}
				None => {
					out.deleted.insert(path.clone());
					out.touched.insert(path);
				}
			}
		}
		let known: BTreeSet<String> = state.files().await?.into_iter().map(|(p, ..)| p).collect();
		for (path, stat) in &seen {
			if stat.kind != StatKind::File || !known.contains(path) {
				out.touched.insert(path.clone());
			}
		}
		out.walked = seen;
	}
	Ok(out)
}
