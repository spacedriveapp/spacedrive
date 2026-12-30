//! # Identity holds
//!
//! A record a sweep or a lost event would have deleted, kept aside because
//! another record looks like the same file seen through a newer build. See
//! [`crate::file::HoldPlan`] for when one is made and
//! [`crate::record::IDENTITY_SCHEMA`] for the tables.
//!
//! Nothing here deletes or rekeys a row of `identity_hold`, `identity_alias`
//! or `tag_assertion`. A hold ends in a terminal state, `merged` or
//! `discarded`, and that state alone decides whether a repeated call is a
//! no-op; whether a record is present in `record` never does.
//!
//! Coverage is limited to files whose inode the platform reports: a record
//! with no inode can never be held, so this is not universal identity
//! protection.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteConnection;
use sqlx::Connection;
use uuid::Uuid;

use crate::db::{SourceDb, Stamp};
use crate::error::Result;
use crate::tags::TagAssertion;

/// The `_sync_state` key prefix for a merge whose arena step may not have
/// landed yet. The value is [`ReassignKey`] JSON.
pub const REASSIGN_KEY_PREFIX: &str = "hold_reassign:";

/// How many alias hops a late assertion is forwarded through.
pub const ALIAS_DEPTH: usize = 8;

/// The diagnostic a forward that could not settle is logged under.
pub const FORWARD_UNRESOLVED: &str = "identity_forward_unresolved";

/// A clause excluding retired uuids from an orphan scan over `column`:
/// records held or discarded, and uuids a merge retired. Empty for a store
/// below schema 9, which has no hold tables.
pub(crate) fn not_retired(schema_version: i64, column: &str) -> String {
	if schema_version < 9 {
		return String::new();
	}
	format!(
		" AND {column} NOT IN (SELECT record_uuid FROM identity_hold WHERE state IN ('held', 'discarded'))\
		 AND {column} NOT IN (SELECT old_uuid FROM identity_alias)"
	)
}

/// Why a resolution was refused. Nothing was written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HoldRefusal {
	#[error("no identity hold for this record")]
	NoSuchHold,
	#[error("the hold was already merged from {0}")]
	AlreadyMergedFrom(Uuid),
	#[error("the hold was discarded")]
	Discarded,
	#[error("the hold is not held (it was merged)")]
	NotHeld,
	#[error("that record is not a candidate of this hold")]
	NotACandidate,
	#[error("the candidate is no longer in the store")]
	CandidateGone,
	#[error("the candidate is itself held, discarded or merged away")]
	CandidateRetired,
	#[error("both records carry an overlay; choose which to keep")]
	OverlayConflict {
		held: String,
		held_hlc: String,
		candidate: String,
		candidate_hlc: String,
	},
	#[error("{0} assertion rows share a key with different bodies")]
	AssertionConflict(usize),
	#[error("the confirmation is stale; preview again")]
	StaleConfirmation,
	#[error("the held record is present in the store; nothing written")]
	Inconsistent,
	#[error("this store predates identity holds")]
	Unsupported,
}

/// Which overlay a merge keeps when both records carry one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayChoice {
	KeepHeld,
	KeepCandidate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
	/// The held record took the candidate's place at `path`.
	Merged {
		from: Uuid,
		path: String,
	},
	AlreadyMerged {
		from: Uuid,
	},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscardOutcome {
	Discarded { retractions: u64 },
	AlreadyDiscarded,
}

/// One candidate as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldCandidate {
	pub uuid: Uuid,
	pub present: bool,
	pub retired: bool,
	pub path: Option<String>,
	pub size: Option<i64>,
	pub mtime_ms: Option<i64>,
	pub inode: Option<i64>,
	pub created_ms: Option<i64>,
}

/// One hold as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoldRow {
	pub record: Uuid,
	pub kind: String,
	pub old_path: String,
	pub held_at: i64,
	pub reason: String,
	pub content_uuid: Option<Uuid>,
	pub state: String,
	pub resolved_at: Option<i64>,
	pub merged_from: Option<Uuid>,
	pub size: Option<i64>,
	pub mtime_ms: Option<i64>,
	pub inode: Option<i64>,
	pub created_ms: Option<i64>,
	pub candidates: Vec<HoldCandidate>,
	pub tag_assertions: u64,
	pub overlays: u64,
	/// Whether the arena step of a merge is still owed.
	pub reassign_pending: bool,
}

/// What discarding a hold would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscardPreview {
	pub tag_assertions: u64,
	/// Tags applied to this record alone, each of which gets a retraction.
	pub record_scoped_applied_tags: u64,
	/// Rows keyed by content. They stay: other copies of the bytes carry
	/// them.
	pub content_keyed_rows: u64,
	pub overlays: u64,
	pub confirm: String,
}

/// A pending arena step, as stored under [`REASSIGN_KEY_PREFIX`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReassignKey {
	pub from: Uuid,
	pub revision: i64,
}

/// What the store says about one pending arena step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassignFact {
	pub record: Uuid,
	pub from: Uuid,
	/// The record's current row, when it is in `record`.
	pub live: Option<LiveRecord>,
	/// Whether the hold is `merged` with `merged_from = from`.
	pub hold_matches: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRecord {
	pub kind: String,
	pub path: String,
	pub size: Option<i64>,
	pub mtime: Option<i64>,
}

/// What forwarding late assertions did, for logs and cost tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ForwardReport {
	/// Queries against `identity_alias`: one per batch, plus one per
	/// further chain hop, never more than `ALIAS_DEPTH + 1`.
	pub alias_lookups: u32,
	pub forwarded: u64,
	pub unresolved: u64,
}

const PATH_OF: &str = "COALESCE(own.path, parent.path || '/' || r.title, r.title)";
const PATH_JOINS: &str = "LEFT JOIN directory_path own ON own.record_uuid = r.uuid \
	 LEFT JOIN directory_path parent ON parent.record_uuid = r.parent_uuid";

struct HoldState {
	kind: String,
	state: String,
	merged_from: Option<Uuid>,
	candidates: Vec<Uuid>,
	edges: String,
	old_path: String,
	held_at: i64,
}

/// A hold row as `load_hold` reads it.
type HoldStateRow = (String, String, Option<Uuid>, String, String, String, i64);

/// A candidate's live row as the list reads it: path, size, mtime, inode,
/// created.
type CandidateRow = (String, Option<i64>, Option<i64>, Option<i64>, Option<i64>);

async fn load_hold(conn: &mut SqliteConnection, record: Uuid) -> Result<Option<HoldState>> {
	let row: Option<HoldStateRow> = sqlx::query_as(
		"SELECT type, state, merged_from, candidates, edges, old_path, held_at
		 FROM identity_hold WHERE record_uuid = ?",
	)
	.bind(record)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(match row {
		Some((kind, state, merged_from, candidates, edges, old_path, held_at)) => Some(HoldState {
			kind,
			state,
			merged_from,
			candidates: serde_json::from_str(&candidates)?,
			edges,
			old_path,
			held_at,
		}),
		None => None,
	})
}

async fn is_retired(conn: &mut SqliteConnection, uuid: Uuid) -> Result<bool> {
	let hit: Option<i64> = sqlx::query_scalar(
		"SELECT 1 FROM identity_hold WHERE record_uuid = ? AND state IN ('held', 'discarded')
		 UNION SELECT 1 FROM identity_alias WHERE old_uuid = ?",
	)
	.bind(uuid)
	.bind(uuid)
	.fetch_optional(&mut *conn)
	.await?;
	Ok(hit.is_some())
}

async fn in_record(conn: &mut SqliteConnection, uuid: Uuid) -> Result<Option<String>> {
	Ok(sqlx::query_scalar("SELECT type FROM record WHERE uuid = ?")
		.bind(uuid)
		.fetch_optional(&mut *conn)
		.await?)
}

/// The token a discard must present: everything that would change what a
/// discard does, so tagging the record after the preview invalidates it.
async fn confirm_token(
	conn: &mut SqliteConnection,
	record: Uuid,
	hold: &HoldState,
) -> Result<String> {
	let (count, max_hlc): (i64, Option<String>) =
		sqlx::query_as("SELECT count(*), max(hlc) FROM tag_assertion WHERE record_uuid = ?")
			.bind(record)
			.fetch_one(&mut *conn)
			.await?;
	let overlay: Option<String> =
		sqlx::query_scalar("SELECT hlc FROM record_overlay WHERE record_uuid = ?")
			.bind(record)
			.fetch_optional(&mut *conn)
			.await?;
	let mut hasher = blake3::Hasher::new();
	hasher.update(record.as_bytes());
	hasher.update(&hold.held_at.to_le_bytes());
	hasher.update(hold.state.as_bytes());
	hasher.update(&[0]);
	hasher.update(&count.to_le_bytes());
	hasher.update(max_hlc.unwrap_or_default().as_bytes());
	hasher.update(&[0]);
	hasher.update(overlay.unwrap_or_default().as_bytes());
	Ok(hasher.finalize().to_hex().to_string())
}

/// The tags a record's record-scoped rows currently apply, by the same
/// last-writer-wins rule every reader uses.
async fn record_scoped_applied(conn: &mut SqliteConnection, record: Uuid) -> Result<Vec<Uuid>> {
	let rows: Vec<(Uuid, bool, String, Uuid)> = sqlx::query_as(
		"SELECT tag_uuid, asserted, hlc, device_uuid FROM tag_assertion
		 WHERE record_uuid = ? AND content_uuid IS NULL",
	)
	.bind(record)
	.fetch_all(&mut *conn)
	.await?;
	let mut winners: HashMap<Uuid, (String, Uuid, bool)> = HashMap::new();
	for (tag, asserted, hlc, device) in rows {
		match winners.get(&tag) {
			Some((current, current_device, _))
				if (current.as_str(), *current_device) >= (hlc.as_str(), device) => {}
			_ => {
				winners.insert(tag, (hlc, device, asserted));
			}
		}
	}
	let mut applied: Vec<Uuid> = winners
		.into_iter()
		.filter(|(_, (_, _, asserted))| *asserted)
		.map(|(tag, _)| tag)
		.collect();
	applied.sort();
	Ok(applied)
}

impl SourceDb {
	fn require_holds(&self) -> Result<()> {
		if self.schema_version() < 9 {
			return Err(HoldRefusal::Unsupported.into());
		}
		Ok(())
	}

	/// Every hold, or only those still held. A store below schema 9 has
	/// none.
	pub async fn identity_holds(&self, include_resolved: bool) -> Result<Vec<HoldRow>> {
		if self.schema_version() < 9 {
			return Ok(Vec::new());
		}
		type Row = (
			Uuid,
			String,
			String,
			i64,
			String,
			Option<Uuid>,
			String,
			Option<i64>,
			Option<Uuid>,
			String,
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<i64>,
		);
		let rows: Vec<Row> =
			sqlx::query_as(&format!(
			"SELECT record_uuid, type, old_path, held_at, reason, content_uuid, state, resolved_at,
			        merged_from, candidates,
			        json_extract(facet, '$.size'), json_extract(facet, '$.mtime'),
			        json_extract(facet, '$.inode'), created_at
			 FROM identity_hold {} ORDER BY held_at, record_uuid",
			if include_resolved { "" } else { "WHERE state = 'held'" }
		))
			.fetch_all(self.pool())
			.await?;

		let pending: HashSet<Uuid> = self
			.hold_reassigns()
			.await?
			.into_iter()
			.map(|(record, _)| record)
			.collect();
		let mut conn = self.pool().acquire().await?;
		let mut holds = Vec::with_capacity(rows.len());
		for row in rows {
			let (record, kind, old_path, held_at, reason, content_uuid, state, resolved_at) =
				(row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7);
			let candidate_ids: Vec<Uuid> = serde_json::from_str(&row.9)?;
			let mut candidates = Vec::with_capacity(candidate_ids.len());
			for uuid in candidate_ids {
				let live: Option<CandidateRow> = sqlx::query_as(&format!(
					"SELECT {PATH_OF}, f.size, f.mtime, f.inode, r.created_at
						 FROM record r {PATH_JOINS}
						 LEFT JOIN facet_file f ON f.record_uuid = r.uuid
						 WHERE r.uuid = ?"
				))
				.bind(uuid)
				.fetch_optional(&mut *conn)
				.await?;
				let retired = is_retired(&mut conn, uuid).await?;
				candidates.push(match live {
					Some((path, size, mtime, inode, created)) => HoldCandidate {
						uuid,
						present: true,
						retired,
						path: Some(path),
						size,
						mtime_ms: mtime,
						inode,
						created_ms: created,
					},
					None => HoldCandidate {
						uuid,
						present: false,
						retired,
						path: None,
						size: None,
						mtime_ms: None,
						inode: None,
						created_ms: None,
					},
				});
			}
			let tag_assertions: i64 =
				sqlx::query_scalar("SELECT count(*) FROM tag_assertion WHERE record_uuid = ?")
					.bind(record)
					.fetch_one(&mut *conn)
					.await?;
			let overlays: i64 =
				sqlx::query_scalar("SELECT count(*) FROM record_overlay WHERE record_uuid = ?")
					.bind(record)
					.fetch_one(&mut *conn)
					.await?;
			holds.push(HoldRow {
				record,
				kind,
				old_path,
				held_at,
				reason,
				content_uuid,
				state,
				resolved_at,
				merged_from: row.8,
				size: row.10,
				mtime_ms: row.11,
				inode: row.12,
				created_ms: row.13,
				candidates,
				tag_assertions: tag_assertions as u64,
				overlays: overlays as u64,
				reassign_pending: pending.contains(&record),
			});
		}
		Ok(holds)
	}

	/// How many records are held right now.
	pub async fn identity_hold_count(&self) -> Result<u64> {
		if self.schema_version() < 9 {
			return Ok(0);
		}
		let count: i64 =
			sqlx::query_scalar("SELECT count(*) FROM identity_hold WHERE state = 'held'")
				.fetch_one(self.pool())
				.await?;
		Ok(count as u64)
	}

	/// What discarding the hold on `record` would do, and the token that
	/// confirms exactly that.
	pub async fn discard_preview(&self, record: Uuid) -> Result<DiscardPreview> {
		self.require_holds()?;
		let mut conn = self.pool().acquire().await?;
		let hold = load_hold(&mut conn, record)
			.await?
			.ok_or(HoldRefusal::NoSuchHold)?;
		let (total, content_keyed): (i64, i64) = sqlx::query_as(
			"SELECT count(*), count(content_uuid) FROM tag_assertion WHERE record_uuid = ?",
		)
		.bind(record)
		.fetch_one(&mut *conn)
		.await?;
		let overlays: i64 =
			sqlx::query_scalar("SELECT count(*) FROM record_overlay WHERE record_uuid = ?")
				.bind(record)
				.fetch_one(&mut *conn)
				.await?;
		let applied = record_scoped_applied(&mut conn, record).await?;
		Ok(DiscardPreview {
			tag_assertions: total as u64,
			record_scoped_applied_tags: applied.len() as u64,
			content_keyed_rows: content_keyed as u64,
			overlays: overlays as u64,
			confirm: confirm_token(&mut conn, record, &hold).await?,
		})
	}

	/// Merge the held `record` into `candidate`: the held record takes the
	/// candidate's place and facet, the candidate's assertions are copied
	/// onto it (never rekeyed), and the candidate's uuid is retired behind
	/// an alias. One transaction; on any refusal nothing is written.
	pub async fn merge_hold(
		&self,
		record: Uuid,
		candidate: Uuid,
		overlay: Option<OverlayChoice>,
		stamp: &Stamp,
		at: i64,
	) -> Result<MergeOutcome> {
		self.require_holds()?;
		let mut conn = self.pool().acquire().await?;
		let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;

		let hold = load_hold(&mut tx, record)
			.await?
			.ok_or(HoldRefusal::NoSuchHold)?;
		match hold.state.as_str() {
			"merged" => {
				return match hold.merged_from {
					Some(from) if from == candidate => Ok(MergeOutcome::AlreadyMerged { from }),
					Some(from) => Err(HoldRefusal::AlreadyMergedFrom(from).into()),
					None => Err(HoldRefusal::Inconsistent.into()),
				};
			}
			"discarded" => return Err(HoldRefusal::Discarded.into()),
			_ => {}
		}
		if in_record(&mut tx, record).await?.is_some() {
			return Err(HoldRefusal::Inconsistent.into());
		}
		if !hold.candidates.contains(&candidate) {
			return Err(HoldRefusal::NotACandidate.into());
		}
		if is_retired(&mut tx, candidate).await? {
			return Err(HoldRefusal::CandidateRetired.into());
		}
		match in_record(&mut tx, candidate).await? {
			Some(kind) if kind == hold.kind => {}
			_ => return Err(HoldRefusal::CandidateGone.into()),
		}

		// Overlay: copy, choose, or nothing. No overlay row is deleted.
		let overlays: Vec<(Uuid, String, String)> = sqlx::query_as(
			"SELECT record_uuid, fields, hlc FROM record_overlay WHERE record_uuid IN (?, ?)",
		)
		.bind(record)
		.bind(candidate)
		.fetch_all(&mut *tx)
		.await?;
		let held_overlay = overlays.iter().find(|(uuid, ..)| *uuid == record);
		let candidate_overlay = overlays.iter().find(|(uuid, ..)| *uuid == candidate);
		match (held_overlay, candidate_overlay, overlay) {
			(None, Some(_), _) => {
				sqlx::query(
					"INSERT INTO record_overlay
					 (record_uuid, type, external_id, content_uuid, fields, hlc, device_uuid, updated_at)
					 SELECT ?, type, external_id, content_uuid, fields, ?, ?, datetime('now')
					 FROM record_overlay WHERE record_uuid = ?",
				)
				.bind(record)
				.bind(&stamp.hlc)
				.bind(stamp.device_uuid)
				.bind(candidate)
				.execute(&mut *tx)
				.await?;
			}
			(Some((_, held, held_hlc)), Some((_, theirs, theirs_hlc)), None) => {
				return Err(HoldRefusal::OverlayConflict {
					held: held.clone(),
					held_hlc: held_hlc.clone(),
					candidate: theirs.clone(),
					candidate_hlc: theirs_hlc.clone(),
				}
				.into());
			}
			(Some((_, held, _)), Some((_, theirs, _)), Some(OverlayChoice::KeepCandidate)) => {
				sqlx::query(
					"UPDATE identity_hold SET superseded_overlay = ? WHERE record_uuid = ?",
				)
				.bind(held)
				.bind(record)
				.execute(&mut *tx)
				.await?;
				sqlx::query(
					"UPDATE record_overlay SET fields = ?, hlc = ?, device_uuid = ?,
					 updated_at = datetime('now') WHERE record_uuid = ?",
				)
				.bind(theirs)
				.bind(&stamp.hlc)
				.bind(stamp.device_uuid)
				.bind(record)
				.execute(&mut *tx)
				.await?;
			}
			_ => {}
		}

		// The candidate's row and facet, which the held record takes over.
		let (parent, title, created, modified): (
			Option<Uuid>,
			Option<String>,
			Option<i64>,
			Option<i64>,
		) = sqlx::query_as(
			"SELECT parent_uuid, title, created_at, modified_at FROM record WHERE uuid = ?",
		)
		.bind(candidate)
		.fetch_one(&mut *tx)
		.await?;
		type Facet = (
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<i64>,
			Option<String>,
			Option<String>,
			Option<bool>,
		);
		let facet: Option<Facet> = sqlx::query_as(
			"SELECT size, mtime, atime, inode, mode, uid, gid, link_target, extension, is_hidden
			 FROM facet_file WHERE record_uuid = ?",
		)
		.bind(candidate)
		.fetch_optional(&mut *tx)
		.await?;
		let path: Option<String> = sqlx::query_scalar(&format!(
			"SELECT {PATH_OF} FROM record r {PATH_JOINS} WHERE r.uuid = ?"
		))
		.bind(candidate)
		.fetch_optional(&mut *tx)
		.await?;

		// Copy the candidate's assertions forward. Never rekey.
		let conflicts: i64 = sqlx::query_scalar(
			"SELECT count(*) FROM tag_assertion n JOIN tag_assertion c
			   ON c.record_uuid = ? AND c.tag_uuid = n.tag_uuid AND c.hlc = n.hlc
			  AND c.device_uuid = n.device_uuid
			 WHERE n.record_uuid = ?
			   AND (c.asserted IS NOT n.asserted OR c.external_id IS NOT n.external_id
			        OR c.content_uuid IS NOT n.content_uuid)",
		)
		.bind(record)
		.bind(candidate)
		.fetch_one(&mut *tx)
		.await?;
		if conflicts > 0 {
			return Err(HoldRefusal::AssertionConflict(conflicts as usize).into());
		}
		sqlx::query(
			"INSERT INTO tag_assertion
			 (tag_uuid, record_uuid, external_id, content_uuid, asserted, hlc, device_uuid)
			 SELECT tag_uuid, ?, external_id, content_uuid, asserted, hlc, device_uuid
			 FROM tag_assertion WHERE record_uuid = ?
			 ON CONFLICT DO NOTHING",
		)
		.bind(record)
		.bind(candidate)
		.execute(&mut *tx)
		.await?;

		// The ingest row moves: the candidate's record goes (its facet and
		// edges cascade), the held record returns in its place.
		sqlx::query("DELETE FROM record WHERE uuid = ?")
			.bind(candidate)
			.execute(&mut *tx)
			.await?;
		let restored = crate::record::Record {
			uuid: record,
			external_id: None,
			type_: hold.kind.clone(),
			title,
			created_at: created,
			modified_at: modified,
			parent_uuid: parent,
			content_id: None,
		};
		crate::record::insert_record_query(&restored, self.scan_epoch())
			.execute(&mut *tx)
			.await?;
		if let Some(f) = facet {
			sqlx::query(crate::file::INSERT_FACET_FILE)
				.bind(record)
				.bind(f.0)
				.bind(f.1)
				.bind(f.2)
				.bind(f.3)
				.bind(f.4)
				.bind(f.5)
				.bind(f.6)
				.bind(f.7)
				.bind(f.8)
				.bind(f.9)
				.execute(&mut *tx)
				.await?;
		}
		sqlx::query(
			"INSERT OR IGNORE INTO edge (src_uuid, dst_uuid, type, ord, created_at)
			 SELECT unhex(json_extract(value, '$.src')), unhex(json_extract(value, '$.dst')),
			        json_extract(value, '$.type'), json_extract(value, '$.ord'),
			        coalesce(json_extract(value, '$.created_at'), datetime('now'))
			 FROM json_each(?)
			 WHERE EXISTS (SELECT 1 FROM record WHERE uuid = unhex(json_extract(value, '$.src')))
			   AND EXISTS (SELECT 1 FROM record WHERE uuid = unhex(json_extract(value, '$.dst')))",
		)
		.bind(&hold.edges)
		.execute(&mut *tx)
		.await?;

		sqlx::query(
			"INSERT INTO identity_alias (old_uuid, new_uuid, reason, hlc, device_uuid, at)
			 VALUES (?, ?, 'hold_merge', ?, ?, ?)",
		)
		.bind(candidate)
		.bind(record)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.bind(at)
		.execute(&mut *tx)
		.await?;
		let moved = sqlx::query(
			"UPDATE identity_hold SET state = 'merged', merged_from = ?, resolved_at = ?,
			 resolved_hlc = ?, resolved_device = ? WHERE record_uuid = ? AND state = 'held'",
		)
		.bind(candidate)
		.bind(at)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.bind(record)
		.execute(&mut *tx)
		.await?
		.rows_affected();
		if moved != 1 {
			return Err(HoldRefusal::Inconsistent.into());
		}

		let revision: Option<i64> = sqlx::query_scalar("SELECT value FROM _revision WHERE id = 1")
			.fetch_optional(&mut *tx)
			.await
			.unwrap_or(None);
		let key = ReassignKey {
			from: candidate,
			revision: revision.unwrap_or(0),
		};
		sqlx::query(
			"INSERT INTO _sync_state (key, value, updated_at) VALUES (?, ?, datetime('now'))
			 ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
		)
		.bind(format!("{REASSIGN_KEY_PREFIX}{record}"))
		.bind(serde_json::to_string(&key)?)
		.execute(&mut *tx)
		.await?;

		testing::before_commit(record)?;
		tx.commit().await?;
		Ok(MergeOutcome::Merged {
			from: candidate,
			path: path.unwrap_or(hold.old_path),
		})
	}

	/// Discard the hold on `record`, confirmed by the token from
	/// [`Self::discard_preview`]. Every tag applied to the record alone gets
	/// a record-scoped retraction; content-keyed rows and the overlay stay.
	pub async fn discard_hold(
		&self,
		record: Uuid,
		confirm: &str,
		stamp: &Stamp,
		at: i64,
	) -> Result<DiscardOutcome> {
		self.require_holds()?;
		let mut conn = self.pool().acquire().await?;
		let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
		let hold = load_hold(&mut tx, record)
			.await?
			.ok_or(HoldRefusal::NoSuchHold)?;
		match hold.state.as_str() {
			"discarded" => return Ok(DiscardOutcome::AlreadyDiscarded),
			"merged" => return Err(HoldRefusal::NotHeld.into()),
			_ => {}
		}
		if in_record(&mut tx, record).await?.is_some() {
			return Err(HoldRefusal::Inconsistent.into());
		}
		if confirm_token(&mut tx, record, &hold).await? != confirm {
			return Err(HoldRefusal::StaleConfirmation.into());
		}

		let applied = record_scoped_applied(&mut tx, record).await?;
		for tag in &applied {
			sqlx::query(
				"INSERT INTO tag_assertion
				 (tag_uuid, record_uuid, external_id, content_uuid, asserted, hlc, device_uuid)
				 VALUES (?, ?, ?, NULL, 0, ?, ?) ON CONFLICT DO NOTHING",
			)
			.bind(tag)
			.bind(record)
			.bind(&hold.old_path)
			.bind(&stamp.hlc)
			.bind(stamp.device_uuid)
			.execute(&mut *tx)
			.await?;
		}
		let moved = sqlx::query(
			"UPDATE identity_hold SET state = 'discarded', resolved_at = ?, resolved_hlc = ?,
			 resolved_device = ? WHERE record_uuid = ? AND state = 'held'",
		)
		.bind(at)
		.bind(&stamp.hlc)
		.bind(stamp.device_uuid)
		.bind(record)
		.execute(&mut *tx)
		.await?
		.rows_affected();
		if moved != 1 {
			return Err(HoldRefusal::Inconsistent.into());
		}
		testing::before_commit(record)?;
		tx.commit().await?;
		Ok(DiscardOutcome::Discarded {
			retractions: applied.len() as u64,
		})
	}

	/// Every pending arena step: `(record, from)`.
	pub async fn hold_reassigns(&self) -> Result<Vec<(Uuid, Uuid)>> {
		let rows: Vec<(String, String)> = sqlx::query_as(
			"SELECT key, value FROM _sync_state WHERE key LIKE 'hold_reassign:%' ORDER BY key",
		)
		.fetch_all(self.pool())
		.await?;
		let mut keys = Vec::with_capacity(rows.len());
		for (key, value) in rows {
			let Some(record) = key
				.strip_prefix(REASSIGN_KEY_PREFIX)
				.and_then(|id| Uuid::parse_str(id).ok())
			else {
				tracing::error!(key, "unreadable hold reassign key");
				continue;
			};
			match serde_json::from_str::<ReassignKey>(&value) {
				Ok(parsed) => keys.push((record, parsed.from)),
				Err(error) => tracing::error!(key, %error, "unreadable hold reassign value"),
			}
		}
		Ok(keys)
	}

	/// What the store says about each pending arena step, in one read
	/// transaction.
	pub async fn reassign_facts(&self, keys: &[(Uuid, Uuid)]) -> Result<Vec<ReassignFact>> {
		let mut conn = self.pool().acquire().await?;
		let mut tx = conn.begin().await?;
		let mut facts = Vec::with_capacity(keys.len());
		for &(record, from) in keys {
			let live: Option<(String, String, Option<i64>, Option<i64>)> =
				sqlx::query_as(&format!(
					"SELECT r.type, {PATH_OF}, f.size, f.mtime FROM record r {PATH_JOINS}
				 LEFT JOIN facet_file f ON f.record_uuid = r.uuid WHERE r.uuid = ?"
				))
				.bind(record)
				.fetch_optional(&mut *tx)
				.await?;
			let hold_matches: Option<i64> = sqlx::query_scalar(
				"SELECT 1 FROM identity_hold WHERE record_uuid = ? AND state = 'merged' AND merged_from = ?",
			)
			.bind(record)
			.bind(from)
			.fetch_optional(&mut *tx)
			.await?;
			facts.push(ReassignFact {
				record,
				from,
				live: live.map(|(kind, path, size, mtime)| LiveRecord {
					kind,
					path,
					size,
					mtime,
				}),
				hold_matches: hold_matches.is_some(),
			});
		}
		tx.commit().await?;
		Ok(facts)
	}

	/// Drop the pending arena steps for `records`, once settled or proven
	/// obsolete. `_sync_state` is bookkeeping, not synced state.
	pub async fn settle_hold_reassigns(&self, records: &[Uuid]) -> Result<u64> {
		let mut tx = self.pool().begin().await?;
		let mut settled = 0;
		for record in records {
			settled += sqlx::query("DELETE FROM _sync_state WHERE key = ?")
				.bind(format!("{REASSIGN_KEY_PREFIX}{record}"))
				.execute(&mut *tx)
				.await?
				.rows_affected();
		}
		tx.commit().await?;
		Ok(settled)
	}

	/// Late forwards still owed, by reason.
	pub async fn unresolved_forwards(&self) -> Result<Vec<(Uuid, Uuid, String, Uuid, String)>> {
		if self.schema_version() < 9 {
			return Ok(Vec::new());
		}
		Ok(sqlx::query_as(
			"SELECT tag_uuid, record_uuid, hlc, device_uuid, reason FROM identity_forward_pending
			 ORDER BY record_uuid, hlc",
		)
		.fetch_all(self.pool())
		.await?)
	}
}

/// Forward assertion rows keyed to a merged-away uuid onto the record it
/// merged into, inside the delivery's own transaction.
///
/// The copy keeps the row's tag, HLC, device, `asserted`, content key and
/// external id: a stale replay is never restamped, so it can never win
/// over anything written after it. Replays dedupe on the primary key. A
/// forward that cannot settle (an alias cycle, a chain deeper than
/// [`ALIAS_DEPTH`], or a differing row already at the target under the same
/// key) is recorded in `identity_forward_pending` and logged as
/// [`FORWARD_UNRESOLVED`]; the rest of the batch is delivered regardless.
pub(crate) async fn forward_aliased(
	tx: &mut SqliteConnection,
	rows: &[TagAssertion],
) -> Result<ForwardReport> {
	let mut report = ForwardReport::default();
	let mut aliases: HashMap<Uuid, Uuid> = HashMap::new();
	let mut frontier: Vec<Uuid> = rows
		.iter()
		.map(|row| row.record_uuid)
		.collect::<HashSet<_>>()
		.into_iter()
		.collect();
	// One lookup per hop; a chain is loaded one past the depth bound so a
	// too-deep chain is seen as such rather than cut short silently.
	while !frontier.is_empty() && (report.alias_lookups as usize) <= ALIAS_DEPTH {
		report.alias_lookups += 1;
		let sql = format!(
			"SELECT old_uuid, new_uuid FROM identity_alias WHERE old_uuid IN ({})",
			vec!["?"; frontier.len()].join(", ")
		);
		let mut query = sqlx::query_as::<_, (Uuid, Uuid)>(&sql);
		for uuid in &frontier {
			query = query.bind(*uuid);
		}
		let found = query.fetch_all(&mut *tx).await?;
		frontier = Vec::new();
		for (old, new) in found {
			aliases.insert(old, new);
			if !aliases.contains_key(&new) {
				frontier.push(new);
			}
		}
		frontier.retain(|uuid| !aliases.contains_key(uuid));
		if aliases.is_empty() {
			break;
		}
	}
	if aliases.is_empty() {
		return Ok(report);
	}

	for row in rows {
		if !aliases.contains_key(&row.record_uuid) {
			continue;
		}
		let mut target = row.record_uuid;
		let mut seen = HashSet::from([target]);
		let mut unresolved = None;
		let mut hops = 0;
		while let Some(next) = aliases.get(&target).copied() {
			hops += 1;
			if !seen.insert(next) {
				unresolved = Some("alias_cycle");
				break;
			}
			if hops > ALIAS_DEPTH {
				unresolved = Some("alias_depth");
				break;
			}
			target = next;
		}

		if unresolved.is_none() {
			let existing: Option<(bool, Option<String>, Option<Uuid>)> = sqlx::query_as(
				"SELECT asserted, external_id, content_uuid FROM tag_assertion
				 WHERE tag_uuid = ? AND record_uuid = ? AND hlc = ? AND device_uuid = ?",
			)
			.bind(row.tag_uuid)
			.bind(target)
			.bind(&row.stamp.hlc)
			.bind(row.stamp.device_uuid)
			.fetch_optional(&mut *tx)
			.await?;
			match existing {
				Some(body) if body == (row.asserted, row.external_id.clone(), row.content_uuid) => {
				}
				Some(_) => unresolved = Some("alias_conflict"),
				None => {
					sqlx::query(
						"INSERT INTO tag_assertion
						 (tag_uuid, record_uuid, external_id, content_uuid, asserted, hlc, device_uuid)
						 VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
					)
					.bind(row.tag_uuid)
					.bind(target)
					.bind(&row.external_id)
					.bind(row.content_uuid)
					.bind(row.asserted)
					.bind(&row.stamp.hlc)
					.bind(row.stamp.device_uuid)
					.execute(&mut *tx)
					.await?;
					report.forwarded += 1;
				}
			}
		}

		if let Some(reason) = unresolved {
			sqlx::query(
				"INSERT INTO identity_forward_pending (tag_uuid, record_uuid, hlc, device_uuid, reason)
				 VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
			)
			.bind(row.tag_uuid)
			.bind(row.record_uuid)
			.bind(&row.stamp.hlc)
			.bind(row.stamp.device_uuid)
			.bind(reason)
			.execute(&mut *tx)
			.await?;
			report.unresolved += 1;
			tracing::warn!(
				diagnostic = FORWARD_UNRESOLVED,
				record = %row.record_uuid,
				tag = %row.tag_uuid,
				reason,
				"a late assertion's forward could not settle; kept as an obligation"
			);
		}
	}
	Ok(report)
}

/// [`forward_aliased`] outside a delivery, so a test can bound its cost.
#[doc(hidden)]
pub async fn forward_aliased_for_test(
	conn: &mut SqliteConnection,
	rows: &[TagAssertion],
) -> Result<ForwardReport> {
	forward_aliased(conn, rows).await
}

/// A seam for the commit-failure tests: fail a resolution of one record
/// right before it commits. Unset outside tests.
#[doc(hidden)]
pub mod testing {
	use std::collections::HashSet;
	use std::sync::{Mutex, OnceLock};

	use uuid::Uuid;

	use crate::error::{Error, Result};

	fn armed() -> &'static Mutex<HashSet<Uuid>> {
		static ARMED: OnceLock<Mutex<HashSet<Uuid>>> = OnceLock::new();
		ARMED.get_or_init(Default::default)
	}

	/// Make the next merge or discard of `record` fail before it commits.
	pub fn fail_before_commit(record: Uuid) {
		armed()
			.lock()
			.unwrap_or_else(|p| p.into_inner())
			.insert(record);
	}

	pub(crate) fn before_commit(record: Uuid) -> Result<()> {
		if armed()
			.lock()
			.unwrap_or_else(|p| p.into_inner())
			.remove(&record)
		{
			return Err(Error::Other(format!(
				"injected commit failure for {record}"
			)));
		}
		Ok(())
	}
}
