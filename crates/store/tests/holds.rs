//! Identity holds against a real store: when a sweep holds a record instead
//! of deleting it, what a held record looks like to readers, and how merge
//! and discard resolve it without deleting or rekeying a synced row.
//!
//! Deterministic throughout: fixed millisecond constants, `held_at` and
//! stamps passed in, no sleeps and no wall clock.

use std::collections::HashMap;

use sd_store::db::{OverlayEvidence, Stamp};
use sd_store::file::{FileKind, FileWrite, Ledger, Observation, Resolution};
use sd_store::hold::{
	testing as hold_testing, DiscardOutcome, HoldRefusal, MergeOutcome, OverlayChoice,
};
use sd_store::record::ContentIdentity;
use sd_store::tags::{TagAssertion, TagDefinition};
use sd_store::{filesystem_schema, Error, HoldPlan, SourceDb, SourceManager};
use serde_json::json;
use uuid::Uuid;

const HELD_AT: i64 = 1_800_000_000_000;
const RESOLVED_AT: i64 = 1_800_000_100_000;
const DAY_BEFORE_EPOCH: i64 = -86_400_000;
const DATED: i64 = 1_700_000_000_000;
const INODE: i64 = 10;
const SIZE: i64 = 100;

fn device() -> Uuid {
	Uuid::from_u128(0xD1)
}

fn stamp(hlc: &str) -> Stamp {
	Stamp {
		hlc: hlc.to_string(),
		device_uuid: device(),
	}
}

struct Fixture {
	_dir: tempfile::TempDir,
	db: SourceDb,
	ledger: Ledger,
}

impl Fixture {
	async fn new() -> Self {
		let dir = tempfile::tempdir().expect("tempdir");
		let manager = SourceManager::new(dir.path().join("sources"));
		manager
			.create("drive-1", &filesystem_schema())
			.await
			.expect("create");
		let db = manager.open("drive-1").await.expect("open");
		let ledger = Ledger::load(db.pool()).await.expect("ledger");
		Self {
			_dir: dir,
			db,
			ledger,
		}
	}

	/// Resolve and write one batch of observations, removing and holding
	/// whatever the caller passes.
	async fn write(&mut self, observations: Vec<Observation>) -> Vec<Uuid> {
		let mut writes = Vec::new();
		let mut uuids = Vec::new();
		for observation in observations {
			let resolution = self.ledger.resolve(&observation);
			uuids.push(resolution.uuid());
			let parent_uuid = observation
				.external_id
				.rsplit_once('/')
				.and_then(|(parent, _)| self.ledger.uuid_of(parent));
			writes.push(FileWrite {
				resolution,
				parent_uuid,
				observation,
			});
		}
		self.db
			.apply_files(&writes, &[], &[], None)
			.await
			.expect("apply");
		uuids
	}

	/// One whole sweep that sees `observations` and commits its verdict.
	async fn sweep(&mut self, observations: Vec<Observation>) -> (Vec<Uuid>, Vec<HoldPlan>) {
		self.ledger.begin_sweep();
		let mut writes = Vec::new();
		for observation in observations {
			let resolution = self.ledger.resolve(&observation);
			let parent_uuid = observation
				.external_id
				.rsplit_once('/')
				.and_then(|(parent, _)| self.ledger.uuid_of(parent));
			writes.push(FileWrite {
				resolution,
				parent_uuid,
				observation,
			});
		}
		let end = self.ledger.finish_sweep(&[]);
		let applied = self
			.db
			.apply_files_with_holds(&writes, &end.gone, &end.holds, HELD_AT, &[], None)
			.await
			.expect("sweep batch");
		self.ledger.retire(applied.held.iter().copied());
		(end.gone, end.holds)
	}

	async fn count(&self, sql: &str) -> i64 {
		sqlx::query_scalar(sql)
			.fetch_one(self.db.pool())
			.await
			.expect(sql)
	}

	async fn in_record(&self, uuid: Uuid) -> bool {
		sqlx::query_scalar::<_, i64>("SELECT count(*) FROM record WHERE uuid = ?")
			.bind(uuid)
			.fetch_one(self.db.pool())
			.await
			.unwrap() == 1
	}

	async fn tag(&self, path: &str, hlc: &str) -> Uuid {
		let uuid = Uuid::new_v5(&Uuid::NAMESPACE_OID, path.as_bytes());
		self.db
			.upsert_tag_definitions(&[TagDefinition {
				uuid,
				slug_id: uuid,
				path: path.to_string(),
				color: None,
				icon: None,
				updated_hlc: hlc.to_string(),
				origin_device: device(),
			}])
			.await
			.expect("definition");
		uuid
	}

	async fn assert(&self, tag: Uuid, record: Uuid, content: Option<Uuid>, on: bool, hlc: &str) {
		self.db
			.append_tag_assertions(&[assertion(tag, record, content, on, hlc)])
			.await
			.expect("assert");
	}

	async fn overlay(&self, record: Uuid, fields: serde_json::Value, hlc: &str) {
		self.db
			.set_overlay(
				record,
				&OverlayEvidence {
					type_: "file".into(),
					external_id: "a.bin".into(),
					content_uuid: None,
				},
				&stamp(hlc),
				&fields,
			)
			.await
			.expect("overlay");
	}

	async fn applied(&self, records: &[Uuid]) -> HashMap<Uuid, Vec<Uuid>> {
		self.db
			.tags_for_records(records)
			.await
			.expect("tags")
			.into_iter()
			.map(|(record, tags)| (record, tags.into_iter().map(|t| t.tag_uuid).collect()))
			.collect()
	}

	async fn counts(&self) -> (i64, i64, i64, i64) {
		(
			self.count("SELECT count(*) FROM tag_assertion").await,
			self.count("SELECT count(*) FROM record_overlay").await,
			self.count("SELECT count(*) FROM identity_hold").await,
			self.count("SELECT count(*) FROM identity_alias").await,
		)
	}
}

fn assertion(tag: Uuid, record: Uuid, content: Option<Uuid>, on: bool, hlc: &str) -> TagAssertion {
	TagAssertion {
		tag_uuid: tag,
		record_uuid: record,
		external_id: Some("a.bin".into()),
		content_uuid: content,
		asserted: on,
		stamp: stamp(hlc),
	}
}

fn file(path: &str, size: i64, mtime: i64, inode: Option<i64>) -> Observation {
	Observation {
		external_id: path.to_string(),
		kind: FileKind::File,
		name: path.rsplit('/').next().unwrap_or(path).to_string(),
		size,
		mtime,
		created: Some(DATED),
		accessed: None,
		inode,
		mode: Some(0o644),
		uid: None,
		gid: None,
		link_target: None,
		extension: Some("bin".into()),
		is_hidden: false,
		identity: None,
	}
}

fn dir(path: &str) -> Observation {
	Observation {
		kind: FileKind::Directory,
		size: 0,
		extension: None,
		..file(path, 0, DATED, None)
	}
}

/// A legacy store: `a.bin` stored with mtime 0 for a pre-1970 file, plus
/// enough unrelated files that a sweep missing one is not refused.
async fn legacy() -> (Fixture, Uuid) {
	let mut fixture = Fixture::new().await;
	let mut first = vec![dir("b"), file("a.bin", SIZE, 0, Some(INODE))];
	for i in 0..4 {
		first.push(file(&format!("keep{i}.bin"), 1, DATED, Some(100 + i)));
	}
	let uuids = fixture.write(first).await;
	(fixture, uuids[1])
}

fn others() -> Vec<Observation> {
	(0..4)
		.map(|i| file(&format!("keep{i}.bin"), 1, DATED, Some(100 + i)))
		.collect()
}

/// The first walk after the upgrade sees `a.bin` moved to `b/a.bin` with the
/// mtime it really has.
async fn walk_after_upgrade(
	fixture: &mut Fixture,
	n_mtime: i64,
	n_size: i64,
) -> (Vec<Uuid>, Vec<HoldPlan>) {
	let mut seen = vec![dir("b"), file("b/a.bin", n_size, n_mtime, Some(INODE))];
	seen.extend(others());
	fixture.sweep(seen).await
}

// ---------------------------------------------------------------- G3

/// The stored millisecond value #3541's writer produces for a real time
/// `offset_ms` from the epoch: `.max(1)` on either side, negated before it.
/// `None` is an absent mtime, stored as 0. Microseconds are rounded the way
/// `as_millis` truncates, so -400 µs stores as -1.
fn stored_millis(offset_us: Option<i64>) -> i64 {
	match offset_us {
		None => 0,
		Some(us) if us < 0 => -((-us / 1000).max(1)),
		Some(us) => (us / 1000).max(1),
	}
}

/// G3: the hold boundary, row by row. Only legacy 0 against an observed
/// negative, with inode and size equal, holds; the exact epoch (stored 1),
/// an absent mtime and the unsettled sentinel never do.
#[tokio::test]
async fn the_hold_triggers_only_on_legacy_zero_against_a_negative_twin() {
	struct Row {
		name: &'static str,
		held_mtime: i64,
		twin_mtime: i64,
		twin_size: i64,
		outcome: Outcome,
	}
	#[derive(Debug, PartialEq)]
	enum Outcome {
		/// C is held against its twin.
		Held,
		/// C is removed as it always was.
		Removed,
		/// Both sides corroborate, so the walk resolves a move of C.
		Moved,
	}
	use Outcome::*;
	let rows = [
		Row {
			name: "epoch - 1ms",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(-1_000)),
			twin_size: SIZE,
			outcome: Held,
		},
		Row {
			name: "epoch - 400us",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(-400)),
			twin_size: SIZE,
			outcome: Held,
		},
		Row {
			name: "epoch - 1 day",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(DAY_BEFORE_EPOCH * 1000)),
			twin_size: SIZE,
			outcome: Held,
		},
		Row {
			name: "exact epoch",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(0)),
			twin_size: SIZE,
			outcome: Removed,
		},
		Row {
			name: "epoch + 1ms",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(1_000)),
			twin_size: SIZE,
			outcome: Removed,
		},
		Row {
			name: "epoch + 1999ms",
			held_mtime: 0,
			twin_mtime: stored_millis(Some(1_999_000)),
			twin_size: SIZE,
			outcome: Removed,
		},
		Row {
			name: "absent mtime",
			held_mtime: 0,
			twin_mtime: stored_millis(None),
			twin_size: SIZE,
			outcome: Moved,
		},
		Row {
			name: "twin unsettled",
			held_mtime: 0,
			twin_mtime: -1,
			twin_size: -1,
			outcome: Removed,
		},
		Row {
			name: "held mtime 1",
			held_mtime: 1,
			twin_mtime: -1,
			twin_size: SIZE,
			outcome: Removed,
		},
		Row {
			name: "size differs",
			held_mtime: 0,
			twin_mtime: -1,
			twin_size: SIZE + 1,
			outcome: Removed,
		},
	];
	assert_eq!(stored_millis(Some(-1_000)), -1);
	assert_eq!(stored_millis(Some(-400)), -1);
	assert_eq!(stored_millis(Some(0)), 1);
	assert_eq!(stored_millis(Some(1_999_000)), 1_999);

	for row in rows {
		let mut fixture = Fixture::new().await;
		let mut first = vec![dir("b"), file("a.bin", SIZE, row.held_mtime, Some(INODE))];
		first.extend(others());
		let c = fixture.write(first).await[1];

		let (gone, holds) = walk_after_upgrade(&mut fixture, row.twin_mtime, row.twin_size).await;
		match row.outcome {
			Held => {
				assert_eq!(holds.len(), 1, "{}", row.name);
				assert_eq!(holds[0].record, c, "{}", row.name);
				assert!(!gone.contains(&c), "{}", row.name);
				assert_eq!(
					fixture.db.identity_hold_count().await.unwrap(),
					1,
					"{}",
					row.name
				);
				assert!(!fixture.in_record(c).await, "{}", row.name);
			}
			Removed => {
				assert!(holds.is_empty(), "{}", row.name);
				assert!(gone.contains(&c), "{}: removed as today", row.name);
				assert_eq!(
					fixture.db.identity_hold_count().await.unwrap(),
					0,
					"{}",
					row.name
				);
				assert!(!fixture.in_record(c).await, "{}", row.name);
			}
			Moved => {
				assert!(holds.is_empty() && gone.is_empty(), "{}", row.name);
				assert_eq!(
					fixture.db.identity_hold_count().await.unwrap(),
					0,
					"{}",
					row.name
				);
				assert!(fixture.in_record(c).await, "{}: C moved", row.name);
			}
		}
	}
}

/// An unsettled held binding carries mtime -1, never 0, so it is never a
/// candidate either: checked straight through the ledger.
#[tokio::test]
async fn an_unsettled_record_is_never_held() {
	let (mut fixture, c) = legacy().await;
	fixture.ledger.unsettle(c);
	let (gone, holds) = walk_after_upgrade(&mut fixture, -1, SIZE).await;
	assert!(holds.is_empty());
	assert!(gone.contains(&c));
}

// ---------------------------------------------------------------- T-POS

/// T-POS: the legacy record is held with its tag and overlay intact, its
/// rows are neither rebound nor shown, and the list names the candidate.
#[tokio::test]
async fn a_legacy_pre_epoch_record_is_held_not_deleted() {
	let (mut fixture, c) = legacy().await;
	let tag = fixture.tag("Keep", "0001").await;
	fixture.assert(tag, c, None, true, "0002").await;
	fixture.overlay(c, json!({ "rating": 5 }), "0003").await;

	let (gone, holds) = walk_after_upgrade(&mut fixture, DAY_BEFORE_EPOCH, SIZE).await;
	assert!(gone.is_empty(), "{gone:?}");
	let n = holds[0].candidates[0];
	assert_ne!(n, c);

	assert!(!fixture.in_record(c).await);
	assert!(fixture.in_record(n).await);
	assert_eq!(
		fixture.count("SELECT count(*) FROM tag_assertion WHERE record_uuid = x'00000000000000000000000000000000'").await,
		0
	);
	let held_rows: i64 =
		sqlx::query_scalar("SELECT count(*) FROM tag_assertion WHERE record_uuid = ?")
			.bind(c)
			.fetch_one(fixture.db.pool())
			.await
			.unwrap();
	assert_eq!(held_rows, 1);
	assert_eq!(fixture.db.rebind_tag_assertions().await.unwrap(), 0);
	assert_eq!(fixture.db.rebind_overlays().await.unwrap(), 0);
	assert!(
		!fixture.applied(&[n]).await.contains_key(&n),
		"nothing reaches N"
	);
	assert!(fixture.db.records_with_tag(tag).await.unwrap().is_empty());
	assert!(
		fixture.db.entry_by_uuid(c).await.unwrap().is_none(),
		"held records are hidden"
	);

	let list = fixture.db.identity_holds(false).await.unwrap();
	assert_eq!(list.len(), 1);
	assert_eq!(list[0].record, c);
	assert_eq!(list[0].old_path, "a.bin");
	assert_eq!(list[0].held_at, HELD_AT);
	assert_eq!(list[0].state, "held");
	assert_eq!(list[0].mtime_ms, Some(0));
	assert_eq!(list[0].inode, Some(INODE));
	assert_eq!(list[0].candidates.len(), 1);
	assert_eq!(list[0].candidates[0].uuid, n);
	assert_eq!(list[0].candidates[0].path.as_deref(), Some("b/a.bin"));
	assert_eq!(list[0].candidates[0].mtime_ms, Some(DAY_BEFORE_EPOCH));
	assert!(list[0].candidates[0].present && !list[0].candidates[0].retired);

	// T-NOEXPIRE: ten more sweeps, rebinds and the hold stands.
	for _ in 0..10 {
		walk_after_upgrade(&mut fixture, DAY_BEFORE_EPOCH, SIZE).await;
		fixture.db.rebind_tag_assertions().await.unwrap();
		fixture.db.rebind_overlays().await.unwrap();
	}
	assert_eq!(fixture.db.identity_hold_count().await.unwrap(), 1);
}

/// A held record survives a ledger reload, and the reloaded ledger refuses
/// to hand its uuid to a new file (T-REUSE, held half).
#[tokio::test]
async fn a_reloaded_ledger_never_reuses_a_held_uuid() {
	let (mut fixture, c) = legacy().await;
	walk_after_upgrade(&mut fixture, DAY_BEFORE_EPOCH, SIZE).await;
	let mut ledger = Ledger::load(fixture.db.pool()).await.unwrap();
	assert!(ledger.is_retired(c));
	let mut stale = file("a.bin", 5, DATED, Some(999));
	stale.identity = Some(c);
	let resolution = ledger.resolve(&stale);
	assert!(matches!(resolution, Resolution::Fresh(uuid) if uuid != c));
}

/// The watcher path: a lost file with a negative twin elsewhere is held.
#[tokio::test]
async fn a_lost_file_with_a_twin_is_held() {
	let (mut fixture, c) = legacy().await;
	let n = fixture
		.write(vec![file("b/a.bin", SIZE, -1, Some(INODE))])
		.await[0];
	match fixture.ledger.forget("a.bin").expect("bound") {
		sd_store::Forgotten::Held(plan) => {
			assert_eq!(plan.record, c);
			assert_eq!(plan.candidates, vec![n]);
		}
		other => panic!("expected a hold, got {other:?}"),
	}
	// Forgetting C left N's inode entry in place: a move of N still resolves.
	let moved = fixture
		.ledger
		.resolve(&file("c.bin", SIZE, -1, Some(INODE)));
	assert_eq!(moved, Resolution::Moved(n));
}

/// T-DIR: a directory plan is never held; it is removed as before.
#[tokio::test]
async fn a_directory_plan_is_removed_as_before() {
	let mut fixture = Fixture::new().await;
	let d = fixture.write(vec![dir("d")]).await[0];
	let applied = fixture
		.db
		.apply_files_with_holds(
			&[],
			&[],
			&[HoldPlan {
				record: d,
				old_path: "d".into(),
				candidates: vec![Uuid::from_u128(1)],
			}],
			HELD_AT,
			&[],
			None,
		)
		.await
		.unwrap();
	assert!(applied.held.is_empty());
	assert!(!fixture.in_record(d).await);
	assert_eq!(fixture.db.identity_hold_count().await.unwrap(), 0);
}

// ---------------------------------------------------------------- merge

async fn held() -> (Fixture, Uuid, Uuid) {
	let (mut fixture, c) = legacy().await;
	let (_, holds) = walk_after_upgrade(&mut fixture, DAY_BEFORE_EPOCH, SIZE).await;
	let n = holds[0].candidates[0];
	(fixture, c, n)
}

/// T-MERGE: C takes N's place and facet; N's rows stay keyed N and a copy of
/// each is keyed C; the alias, the terminal state and the arena key exist.
#[tokio::test]
async fn a_merge_restores_the_held_record_in_the_candidates_place() {
	let (mut fixture, c, n) = held().await;
	let tag = fixture.tag("Late", "0001").await;
	fixture.assert(tag, n, None, true, "0005").await;

	let outcome = fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.expect("merge");
	assert_eq!(
		outcome,
		MergeOutcome::Merged {
			from: n,
			path: "b/a.bin".into()
		}
	);
	fixture.ledger.replace_identity(n, c);
	fixture.ledger.unretire(c);
	fixture.ledger.retire([n]);

	assert!(fixture.in_record(c).await);
	assert!(!fixture.in_record(n).await);
	let (mtime, content): (i64, Option<i64>) = sqlx::query_as(
		"SELECT f.mtime, r.content_id FROM record r JOIN facet_file f ON f.record_uuid = r.uuid WHERE r.uuid = ?",
	)
	.bind(c)
	.fetch_one(fixture.db.pool())
	.await
	.unwrap();
	assert_eq!(mtime, DAY_BEFORE_EPOCH);
	assert_eq!(content, None);
	let rows_n: i64 =
		sqlx::query_scalar("SELECT count(*) FROM tag_assertion WHERE record_uuid = ?")
			.bind(n)
			.fetch_one(fixture.db.pool())
			.await
			.unwrap();
	assert_eq!(rows_n, 1, "N's row stays keyed N");
	assert_eq!(fixture.applied(&[c]).await[&c], vec![tag]);
	let alias: Uuid = sqlx::query_scalar("SELECT new_uuid FROM identity_alias WHERE old_uuid = ?")
		.bind(n)
		.fetch_one(fixture.db.pool())
		.await
		.unwrap();
	assert_eq!(alias, c);
	assert_eq!(fixture.db.hold_reassigns().await.unwrap(), vec![(c, n)]);
	let list = fixture.db.identity_holds(true).await.unwrap();
	assert_eq!(list[0].state, "merged");
	assert_eq!(list[0].merged_from, Some(n));
	assert_eq!(list[0].resolved_at, Some(RESOLVED_AT));
	assert!(list[0].reassign_pending);

	// The next walk is Unchanged on C.
	let again = fixture
		.ledger
		.resolve(&file("b/a.bin", SIZE, DAY_BEFORE_EPOCH, Some(INODE)));
	assert_eq!(again, Resolution::Unchanged(c));
	// A reload binds C, and N stays retired.
	let reloaded = Ledger::load(fixture.db.pool()).await.unwrap();
	assert_eq!(reloaded.uuid_of("b/a.bin"), Some(c));
	assert!(reloaded.is_retired(n) && !reloaded.is_retired(c));
}

/// T-MERGE-TAGS: copies keep their stamps, LWW sees both, a duplicate is a
/// no-op, and a forged same-key conflict aborts with nothing written.
#[tokio::test]
async fn a_merge_copies_assertions_with_their_stamps() {
	let (fixture, c, n) = held().await;
	let tag = fixture.tag("T", "0001").await;
	fixture.assert(tag, c, None, true, "0001").await;
	fixture.assert(tag, n, None, false, "0002").await;
	fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	let rows: Vec<(String, bool)> = sqlx::query_as(
		"SELECT hlc, asserted FROM tag_assertion WHERE record_uuid = ? ORDER BY hlc",
	)
	.bind(c)
	.fetch_all(fixture.db.pool())
	.await
	.unwrap();
	assert_eq!(rows, vec![("0001".into(), true), ("0002".into(), false)]);
	assert!(
		!fixture.applied(&[c]).await.contains_key(&c),
		"the hlc-2 retraction wins"
	);
}

#[tokio::test]
async fn a_conflicting_assertion_aborts_the_merge() {
	let (fixture, c, n) = held().await;
	let tag = fixture.tag("T", "0001").await;
	fixture.assert(tag, c, None, true, "0003").await;
	fixture.assert(tag, n, None, false, "0003").await;
	let revision = fixture.db.revision().await.unwrap();
	let counts = fixture.counts().await;
	let refused = fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await;
	assert!(matches!(
		refused,
		Err(Error::Hold(HoldRefusal::AssertionConflict(1)))
	));
	assert_eq!(fixture.db.revision().await.unwrap(), revision);
	assert_eq!(fixture.counts().await, counts);
	assert!(fixture.in_record(n).await && !fixture.in_record(c).await);
}

/// T-MERGE-OVERLAY, every case. N's overlay row remains in each.
#[tokio::test]
async fn a_merge_resolves_overlays_without_deleting_one() {
	// Only N: C gets a copy.
	let (fixture, c, n) = held().await;
	fixture.overlay(n, json!({ "rating": 3 }), "0004").await;
	fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	assert_eq!(
		fixture.db.get_overlay(c).await.unwrap(),
		json!({ "rating": 3 })
	);
	assert_eq!(
		fixture.db.get_overlay(n).await.unwrap(),
		json!({ "rating": 3 })
	);

	// Both, no choice: refused, nothing changes.
	let (fixture, c, n) = held().await;
	fixture.overlay(c, json!({ "rating": 5 }), "0003").await;
	fixture.overlay(n, json!({ "rating": 3 }), "0004").await;
	let counts = fixture.counts().await;
	let refused = fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await;
	assert!(matches!(
		refused,
		Err(Error::Hold(HoldRefusal::OverlayConflict { .. }))
	));
	assert_eq!(fixture.counts().await, counts);

	// KeepHeld: no overlay write.
	fixture
		.db
		.merge_hold(
			c,
			n,
			Some(OverlayChoice::KeepHeld),
			&stamp("0100"),
			RESOLVED_AT,
		)
		.await
		.unwrap();
	assert_eq!(
		fixture.db.get_overlay(c).await.unwrap(),
		json!({ "rating": 5 })
	);
	assert_eq!(
		fixture.db.get_overlay(n).await.unwrap(),
		json!({ "rating": 3 })
	);

	// KeepCandidate: C takes N's fields, its own are kept on the hold.
	let (fixture, c, n) = held().await;
	fixture.overlay(c, json!({ "rating": 5 }), "0003").await;
	fixture.overlay(n, json!({ "rating": 3 }), "0004").await;
	fixture
		.db
		.merge_hold(
			c,
			n,
			Some(OverlayChoice::KeepCandidate),
			&stamp("0100"),
			RESOLVED_AT,
		)
		.await
		.unwrap();
	assert_eq!(
		fixture.db.get_overlay(c).await.unwrap(),
		json!({ "rating": 3 })
	);
	assert_eq!(
		fixture.db.get_overlay(n).await.unwrap(),
		json!({ "rating": 3 })
	);
	let superseded: String =
		sqlx::query_scalar("SELECT superseded_overlay FROM identity_hold WHERE record_uuid = ?")
			.bind(c)
			.fetch_one(fixture.db.pool())
			.await
			.unwrap();
	assert_eq!(
		serde_json::from_str::<serde_json::Value>(&superseded).unwrap(),
		json!({ "rating": 5 })
	);
}

// ---------------------------------------------------------------- discard

/// T-DISCARD and T-BIND.
#[tokio::test]
async fn a_discard_appends_retractions_and_deletes_nothing() {
	let (fixture, c, _) = held().await;
	let applied_tag = fixture.tag("Applied", "0001").await;
	let removed_tag = fixture.tag("Removed", "0001").await;
	fixture.assert(applied_tag, c, None, true, "0002").await;
	fixture.assert(removed_tag, c, None, true, "0002").await;
	fixture.assert(removed_tag, c, None, false, "0003").await;
	fixture
		.assert(applied_tag, c, Some(Uuid::from_u128(0xC0DE)), true, "0004")
		.await;
	fixture.overlay(c, json!({ "rating": 5 }), "0005").await;

	let preview = fixture.db.discard_preview(c).await.unwrap();
	assert_eq!(preview.tag_assertions, 4);
	assert_eq!(preview.record_scoped_applied_tags, 1);
	assert_eq!(preview.content_keyed_rows, 1);
	assert_eq!(preview.overlays, 1);

	let wrong = fixture
		.db
		.discard_hold(c, "nope", &stamp("0100"), RESOLVED_AT)
		.await;
	assert!(matches!(
		wrong,
		Err(Error::Hold(HoldRefusal::StaleConfirmation))
	));
	// Tagging after the preview invalidates the token.
	fixture.assert(removed_tag, c, None, true, "0006").await;
	let stale = fixture
		.db
		.discard_hold(c, &preview.confirm, &stamp("0100"), RESOLVED_AT)
		.await;
	assert!(matches!(
		stale,
		Err(Error::Hold(HoldRefusal::StaleConfirmation))
	));

	let preview = fixture.db.discard_preview(c).await.unwrap();
	let before = fixture.counts().await;
	let done = fixture
		.db
		.discard_hold(c, &preview.confirm, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	assert_eq!(done, DiscardOutcome::Discarded { retractions: 2 });
	let after = fixture.counts().await;
	assert_eq!(after.0, before.0 + 2, "only appends");
	assert_eq!((after.1, after.2, after.3), (before.1, before.2, before.3));
	let retractions: Vec<(Option<Uuid>, bool, String)> = sqlx::query_as(
		"SELECT content_uuid, asserted, hlc FROM tag_assertion WHERE record_uuid = ? AND hlc = '0100'",
	)
	.bind(c)
	.fetch_all(fixture.db.pool())
	.await
	.unwrap();
	assert_eq!(retractions.len(), 2);
	assert!(retractions
		.iter()
		.all(|(content, on, _)| content.is_none() && !on));

	// Repeat: no writes.
	let again = fixture
		.db
		.discard_hold(c, &preview.confirm, &stamp("0200"), RESOLVED_AT)
		.await
		.unwrap();
	assert_eq!(again, DiscardOutcome::AlreadyDiscarded);
	assert_eq!(fixture.counts().await, after);

	assert_eq!(fixture.db.rebind_tag_assertions().await.unwrap(), 0);
	assert_eq!(fixture.db.rebind_overlays().await.unwrap(), 0);
	fixture.db.bind_assertion_content().await.unwrap();
	let unbound: i64 = sqlx::query_scalar(
		"SELECT count(*) FROM tag_assertion WHERE record_uuid = ? AND hlc = '0100' AND content_uuid IS NULL",
	)
	.bind(c)
	.fetch_one(fixture.db.pool())
	.await
	.unwrap();
	assert_eq!(unbound, 2, "T-BIND: retractions stay record-scoped");
}

// ---------------------------------------------------------------- copies

/// T-COPIES: three records share content K. A content-keyed T and a
/// record-scoped U sit on C. Discard (one run) or merge (the other) leaves
/// X's and Y's tag state identical.
#[tokio::test]
async fn resolution_never_changes_another_copys_tags() {
	for merge in [false, true] {
		let mut fixture = Fixture::new().await;
		let mut first = vec![
			dir("b"),
			file("a.bin", SIZE, 0, Some(INODE)),
			file("x.bin", SIZE, DATED, Some(20)),
			file("y.bin", SIZE, DATED, Some(21)),
		];
		first.extend(others());
		let uuids = fixture.write(first).await;
		let (c, x, y) = (uuids[1], uuids[2], uuids[3]);
		let identity = ContentIdentity {
			sampled_hash: Some("k".into()),
			integrity_hash: None,
			size: Some(SIZE),
			kind: None,
			kind_name: None,
		};
		for record in [c, x, y] {
			fixture
				.db
				.set_content_identity(record, &identity)
				.await
				.unwrap();
		}
		let k = sd_store::uuid_for("k");
		let t = fixture.tag("T", "0001").await;
		let u = fixture.tag("U", "0001").await;
		fixture.assert(t, c, Some(k), true, "0002").await;
		fixture.assert(u, c, None, true, "0003").await;

		let mut seen = vec![
			dir("b"),
			file("b/a.bin", SIZE, -1, Some(INODE)),
			file("x.bin", SIZE, DATED, Some(20)),
			file("y.bin", SIZE, DATED, Some(21)),
		];
		seen.extend(others());
		let (_, holds) = fixture.sweep(seen).await;
		let n = holds[0].candidates[0];

		let before = fixture.applied(&[x, y]).await;
		let tagged_before = fixture.db.records_with_tag(t).await.unwrap();
		assert_eq!(before[&x], vec![t]);
		assert_eq!(before[&y], vec![t]);

		if merge {
			fixture
				.db
				.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
				.await
				.unwrap();
		} else {
			let preview = fixture.db.discard_preview(c).await.unwrap();
			fixture
				.db
				.discard_hold(c, &preview.confirm, &stamp("0100"), RESOLVED_AT)
				.await
				.unwrap();
		}

		assert_eq!(fixture.applied(&[x, y]).await, before, "merge={merge}");
		let mut tagged_after = fixture.db.records_with_tag(t).await.unwrap();
		tagged_after.retain(|record| *record == x || *record == y);
		let mut tagged_before: Vec<Uuid> = tagged_before
			.into_iter()
			.filter(|r| *r == x || *r == y)
			.collect();
		tagged_before.sort();
		tagged_after.sort();
		assert_eq!(tagged_after, tagged_before, "merge={merge}");
		assert!(fixture
			.db
			.records_with_tag(u)
			.await
			.unwrap()
			.iter()
			.all(|r| *r != x && *r != y));
	}
}

// ---------------------------------------------------------------- redelivery

/// T-REDELIVER-DISCARD: a late record-scoped row keyed to a discarded C is
/// stored and stays inert; a late content-keyed row reaches the copies only.
#[tokio::test]
async fn a_late_row_cannot_resurrect_a_discarded_record() {
	let (fixture, c, n) = held().await;
	let preview = fixture.db.discard_preview(c).await.unwrap();
	fixture
		.db
		.discard_hold(c, &preview.confirm, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();

	let t = fixture.tag("Late", "0001").await;
	assert_eq!(
		fixture
			.db
			.append_tag_assertions(&[assertion(t, c, None, true, "0200")])
			.await
			.unwrap(),
		1
	);
	assert_eq!(fixture.db.rebind_tag_assertions().await.unwrap(), 0);
	assert!(fixture.db.records_with_tag(t).await.unwrap().is_empty());
	assert!(!fixture.applied(&[n]).await.contains_key(&n));
	// Path reuse: a new file at C's old path is fresh and gets nothing.
	let mut ledger = Ledger::load(fixture.db.pool()).await.unwrap();
	let mut reuse = file("a.bin", 7, DATED, Some(77));
	reuse.identity = Some(c);
	assert!(matches!(ledger.resolve(&reuse), Resolution::Fresh(uuid) if uuid != c));
}

/// T-REDELIVER-MERGE plus amendment 4: a late row keyed N lands on N and,
/// forwarded with its own stamp, on C. Replays dedupe on both keys. A stale
/// replay is never restamped, so a later retraction on C still wins.
#[tokio::test]
async fn a_late_row_for_a_merged_away_uuid_reaches_the_merged_record() {
	let (fixture, c, n) = held().await;
	fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	let t = fixture.tag("Late", "0001").await;
	let late = assertion(t, n, None, true, "0050");

	assert_eq!(
		fixture
			.db
			.append_tag_assertions(std::slice::from_ref(&late))
			.await
			.unwrap(),
		1,
		"counts only the original"
	);
	let forwarded: Vec<(String, Uuid, bool)> =
		sqlx::query_as("SELECT hlc, device_uuid, asserted FROM tag_assertion WHERE record_uuid = ? AND tag_uuid = ?")
			.bind(c)
			.bind(t)
			.fetch_all(fixture.db.pool())
			.await
			.unwrap();
	assert_eq!(forwarded, vec![("0050".into(), device(), true)]);
	assert_eq!(fixture.applied(&[c]).await[&c], vec![t]);

	let counts = fixture.counts().await;
	assert_eq!(
		fixture
			.db
			.append_tag_assertions(std::slice::from_ref(&late))
			.await
			.unwrap(),
		0
	);
	assert_eq!(
		fixture.counts().await,
		counts,
		"a replay dedupes on both keys"
	);

	// A newer retraction on C beats the stale replay: no newer stamp minted.
	fixture.assert(t, c, None, false, "0300").await;
	fixture
		.db
		.append_tag_assertions(&[assertion(t, n, None, true, "0060")])
		.await
		.unwrap();
	assert!(!fixture.applied(&[c]).await.contains_key(&c));
	assert_eq!(
		fixture.db.rebind_tag_assertions().await.unwrap(),
		0,
		"nothing rebound elsewhere"
	);
}

/// Amendment 4: chains forward to the end; a cycle, a too-deep chain and a
/// conflicting body at the target each leave a durable obligation and the
/// named diagnostic, and never stop unrelated rows in the same batch.
#[tokio::test]
async fn forwards_that_cannot_settle_become_obligations() {
	let (fixture, c, n) = held().await;
	fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	let t = fixture.tag("T", "0001").await;
	let alias = |old: Uuid, new: Uuid| {
		let pool = fixture.db.pool().clone();
		async move {
			sqlx::query(
				"INSERT INTO identity_alias (old_uuid, new_uuid, reason, hlc, device_uuid, at)
				 VALUES (?, ?, 'hold_merge', '0100', ?, 0)",
			)
			.bind(old)
			.bind(new)
			.bind(device())
			.execute(&pool)
			.await
			.unwrap();
		}
	};

	// A chain M -> N -> C reaches C.
	let m = Uuid::from_u128(0x3);
	alias(m, n).await;
	fixture
		.db
		.append_tag_assertions(&[assertion(t, m, None, true, "0010")])
		.await
		.unwrap();
	let at_c: i64 = sqlx::query_scalar(
		"SELECT count(*) FROM tag_assertion WHERE record_uuid = ? AND hlc = '0010'",
	)
	.bind(c)
	.fetch_one(fixture.db.pool())
	.await
	.unwrap();
	assert_eq!(at_c, 1);

	// A cycle P <-> Q.
	let (p, q) = (Uuid::from_u128(0x10), Uuid::from_u128(0x11));
	alias(p, q).await;
	alias(q, p).await;
	// A chain deeper than the bound: D0 -> D1 -> ... -> D10.
	let deep: Vec<Uuid> = (0..11).map(|i| Uuid::from_u128(0x100 + i)).collect();
	for pair in deep.windows(2) {
		alias(pair[0], pair[1]).await;
	}
	// A conflicting body already at C under the same key.
	fixture.assert(t, c, None, false, "0020").await;
	let unrelated = Uuid::from_u128(0x999);

	let inserted = fixture
		.db
		.append_tag_assertions(&[
			assertion(t, p, None, true, "0030"),
			assertion(t, deep[0], None, true, "0031"),
			assertion(t, n, None, true, "0020"),
			assertion(t, unrelated, None, true, "0032"),
		])
		.await
		.expect("the batch is delivered");
	assert_eq!(
		inserted, 4,
		"every original row lands, the unrelated one included"
	);
	let pending: Vec<(Uuid, String)> = fixture
		.db
		.unresolved_forwards()
		.await
		.unwrap()
		.into_iter()
		.map(|(_, record, _, _, reason)| (record, reason))
		.collect();
	assert!(pending.contains(&(p, "alias_cycle".into())), "{pending:?}");
	assert!(
		pending.contains(&(deep[0], "alias_depth".into())),
		"{pending:?}"
	);
	assert!(
		pending.contains(&(n, "alias_conflict".into())),
		"{pending:?}"
	);
	assert_eq!(pending.len(), 3);
	// The conflicting row at C was not overwritten.
	let at_c: bool = sqlx::query_scalar(
		"SELECT asserted FROM tag_assertion WHERE record_uuid = ? AND hlc = '0020' AND tag_uuid = ?",
	)
	.bind(c)
	.bind(t)
	.fetch_one(fixture.db.pool())
	.await
	.unwrap();
	assert!(!at_c);
}

/// The cost bound on the shared append path: one alias lookup for a batch
/// with no aliased uuid, however large.
#[tokio::test]
async fn forwarding_costs_one_lookup_for_an_unaliased_batch() {
	let (fixture, c, n) = held().await;
	fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.unwrap();
	let t = fixture.tag("T", "0001").await;
	let rows: Vec<TagAssertion> = (0..500)
		.map(|i| assertion(t, Uuid::from_u128(0x5000 + i), None, true, "0001"))
		.collect();
	let mut conn = fixture.db.pool().acquire().await.unwrap();
	let report = sd_store::hold::forward_aliased_for_test(&mut conn, &rows)
		.await
		.unwrap();
	assert_eq!(report.alias_lookups, 1);
	assert_eq!(report.forwarded, 0);
	let report =
		sd_store::hold::forward_aliased_for_test(&mut conn, &[assertion(t, n, None, true, "0002")])
			.await
			.unwrap();
	assert!(report.alias_lookups <= 2, "{report:?}");
	assert_eq!(report.forwarded, 1);
}

// ---------------------------------------------------------------- idempotency

/// T-IDEM: every row of the matrix, decided by the tombstone, never by
/// presence.
#[tokio::test]
async fn resolution_is_decided_by_the_tombstone() {
	let s = stamp("0100");
	let (fixture, c, n) = held().await;
	assert!(matches!(
		fixture
			.db
			.merge_hold(Uuid::from_u128(7), n, None, &s, RESOLVED_AT)
			.await,
		Err(Error::Hold(HoldRefusal::NoSuchHold))
	));
	assert!(matches!(
		fixture
			.db
			.merge_hold(c, Uuid::from_u128(7), None, &s, RESOLVED_AT)
			.await,
		Err(Error::Hold(HoldRefusal::NotACandidate))
	));
	fixture
		.db
		.merge_hold(c, n, None, &s, RESOLVED_AT)
		.await
		.unwrap();
	let counts = fixture.counts().await;
	assert_eq!(
		fixture
			.db
			.merge_hold(c, n, None, &s, RESOLVED_AT)
			.await
			.unwrap(),
		MergeOutcome::AlreadyMerged { from: n }
	);
	assert_eq!(fixture.counts().await, counts);
	assert!(matches!(
		fixture.db.merge_hold(c, Uuid::from_u128(8), None, &s, RESOLVED_AT).await,
		Err(Error::Hold(HoldRefusal::AlreadyMergedFrom(from))) if from == n
	));
	assert!(matches!(
		fixture.db.discard_hold(c, "x", &s, RESOLVED_AT).await,
		Err(Error::Hold(HoldRefusal::NotHeld))
	));

	// Candidate deleted since: the hold stays.
	let (fixture, c, n) = held().await;
	sqlx::query("DELETE FROM record WHERE uuid = ?")
		.bind(n)
		.execute(fixture.db.pool())
		.await
		.unwrap();
	assert!(matches!(
		fixture.db.merge_hold(c, n, None, &s, RESOLVED_AT).await,
		Err(Error::Hold(HoldRefusal::CandidateGone))
	));
	assert_eq!(fixture.db.identity_hold_count().await.unwrap(), 1);

	// Discarded.
	let (fixture, c, n) = held().await;
	let preview = fixture.db.discard_preview(c).await.unwrap();
	fixture
		.db
		.discard_hold(c, &preview.confirm, &s, RESOLVED_AT)
		.await
		.unwrap();
	assert!(matches!(
		fixture.db.merge_hold(c, n, None, &s, RESOLVED_AT).await,
		Err(Error::Hold(HoldRefusal::Discarded))
	));

	// C somehow in `record` while held: refused, nothing written.
	let (fixture, c, n) = held().await;
	sqlx::query("INSERT INTO record (uuid, type, title) VALUES (?, 'file', 'ghost.bin')")
		.bind(c)
		.execute(fixture.db.pool())
		.await
		.unwrap();
	let counts = fixture.counts().await;
	assert!(matches!(
		fixture.db.merge_hold(c, n, None, &s, RESOLVED_AT).await,
		Err(Error::Hold(HoldRefusal::Inconsistent))
	));
	assert_eq!(fixture.counts().await, counts);
}

/// T-HELD-AFTER-COMMIT (store half): a failure right before commit leaves
/// the store as it was.
#[tokio::test]
async fn a_failed_commit_writes_nothing() {
	let (fixture, c, n) = held().await;
	let revision = fixture.db.revision().await.unwrap();
	let counts = fixture.counts().await;
	hold_testing::fail_before_commit(c);
	assert!(fixture
		.db
		.merge_hold(c, n, None, &stamp("0100"), RESOLVED_AT)
		.await
		.is_err());
	assert_eq!(fixture.db.revision().await.unwrap(), revision);
	assert_eq!(fixture.counts().await, counts);
	assert!(fixture.in_record(n).await && !fixture.in_record(c).await);
	assert!(fixture.db.hold_reassigns().await.unwrap().is_empty());

	let preview = fixture.db.discard_preview(c).await.unwrap();
	hold_testing::fail_before_commit(c);
	assert!(fixture
		.db
		.discard_hold(c, &preview.confirm, &stamp("0100"), RESOLVED_AT)
		.await
		.is_err());
	assert_eq!(fixture.counts().await, counts);
	assert_eq!(
		fixture.db.identity_holds(false).await.unwrap()[0].state,
		"held"
	);
}

// ---------------------------------------------------------------- guard

/// T-GUARD: every absence-driven SQL statement outside tests is on an
/// allow-list that says why it is safe with holds, and no synced assertion,
/// hold, alias or obligation row is ever deleted outside tests.
#[test]
fn absence_driven_sql_is_retired_aware_and_nothing_synced_is_deleted() {
	let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
	let absence = regex_lite(&[
		"NOT EXISTS (SELECT 1 FROM record",
		"NOT EXISTS (SELECT 1 FROM src.record",
		"NOT IN (SELECT uuid FROM record",
		"NOT IN (SELECT uuid FROM src.record",
	]);
	let deletes = [
		"DELETE FROM tag_assertion",
		"DELETE FROM identity_hold",
		"DELETE FROM identity_alias",
		"DELETE FROM identity_forward_pending",
	];
	// (file, why). RetiredAware filters held/discarded/aliased uuids;
	// AcceptedDerived prunes derived rows only.
	let allowed: &[(&str, &str)] = &[
		("src/tags.rs", "RetiredAware: rebind_tag_assertions"),
		(
			"src/db.rs",
			"RetiredAware: rebind_overlays; content GC keeps hold content_uuid for display",
		),
		(
			"src/decisions.rs",
			"RetiredAware: prune keeps held decisions",
		),
	];

	let mut found = Vec::new();
	let mut destructive = Vec::new();
	for dir in ["src", "../../core/src/ops"] {
		for path in rust_files(&root.join(dir)) {
			let text = std::fs::read_to_string(&path).unwrap();
			let body = text.split("#[cfg(test)]").next().unwrap_or(&text);
			// SQL split with `\` line continuations reads as one line.
			let body = join_continued(body);
			let body = body.as_str();
			let rel = path
				.strip_prefix(root)
				.unwrap()
				.to_string_lossy()
				.replace('\\', "/");
			if absence.iter().any(|needle| body.contains(needle.as_str())) {
				found.push(rel.clone());
			}
			for needle in deletes {
				if body.contains(needle) {
					destructive.push(format!("{rel}: {needle}"));
				}
			}
		}
	}
	found.sort();
	found.dedup();
	let mut expected: Vec<String> = allowed.iter().map(|(file, _)| file.to_string()).collect();
	expected.sort();
	assert_eq!(found, expected, "absence-driven SQL outside the allow-list");
	assert!(destructive.is_empty(), "{destructive:?}");
}

fn join_continued(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut lines = text.lines().peekable();
	while let Some(line) = lines.next() {
		if let Some(head) = line.strip_suffix('\\') {
			out.push_str(head);
			if let Some(next) = lines.peek_mut() {
				*next = next.trim_start();
			}
		} else {
			out.push_str(line);
			out.push('\n');
		}
	}
	out
}

fn regex_lite(needles: &[&str]) -> Vec<String> {
	needles.iter().map(|s| s.to_string()).collect()
}

fn rust_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
	let mut out = Vec::new();
	let Ok(entries) = std::fs::read_dir(dir) else {
		return out;
	};
	for entry in entries.flatten() {
		let path = entry.path();
		if path.is_dir() {
			out.extend(rust_files(&path));
		} else if path.extension().is_some_and(|e| e == "rs")
			&& !path.to_string_lossy().contains("/tests")
			&& !path.file_name().is_some_and(|n| n == "tests.rs")
		{
			out.push(path);
		}
	}
	out
}
