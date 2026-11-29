//! # Reconcile and open item seeds
//!
//! Directed shapes from the wave 2 reconcile (section 4 seeds) and the
//! candidate open items O-10 to O-13, each run under rev 13 as written and
//! under the proposed rules. Device 0 is D (honest), 1 is E (hostile).

use sd_device_list_sim::check::{check_state, Kind};
use sd_device_list_sim::fork::ForkState;
use sd_device_list_sim::model::{Entry, Hash, RootBasis};
use sd_device_list_sim::rules::{Judge, Rules, Verdict};
use sd_device_list_sim::{campaign::scenario_for, Builder, Sim};

const BOTH: [Rules; 2] = [Rules::REV13_LITERAL, Rules::PROPOSED];

fn o10(r: Rules) -> Rules {
	Rules {
		mark_from_citations: true,
		..r
	}
}

fn o13(r: Rules) -> Rules {
	Rules {
		rule5_own_removals: true,
		..r
	}
}

fn kinds(b: &Builder, rules: Rules) -> Vec<Kind> {
	let judge = Judge::new(&b.world, rules);
	let fs = ForkState::compute(&judge);
	let mut out = Vec::new();
	check_state(&judge, &fs, 0, &mut out);
	out.into_iter().map(|v| v.kind).collect()
}

fn current(b: &Builder, rules: Rules) -> Option<Hash> {
	ForkState::compute(&Judge::new(&b.world, rules)).current()
}

/// E's uncited chain off version 1, numbered up to `top`, then D removes E,
/// then E serves a recovery that names its chain and fails (E is removed on
/// the other branch, vector (c)). Returns the builder and D's current head.
fn uncited_chain_through_failed_recovery(d_len: u32, top: u32) -> (Builder, Hash) {
	let (mut b, v1) = Builder::new(&[0, 1]);
	b.hostile.insert(1);
	b.unsighted = true;
	let mut e = v1;
	for i in 2..=top {
		e = b.edit(e, 1, &[Entry::fresh(10 + i)], &[], false);
	}
	b.unsighted = false;
	let mut d = v1;
	for i in 2..d_len {
		d = b.edit(d, 0, &[Entry::fresh(20 + i)], &[], true);
	}
	d = b.edit(d, 0, &[], &[1], true);
	b.unsighted = true;
	let (lo, hi) = if d < e { (d, e) } else { (e, d) };
	let n = top.max(d_len) + 1;
	let bad = b.raw(e, 1, |v| {
		v.recovers = Some([lo, hi]);
		v.number = n;
		v.aad = top + 1;
	});
	b.world.sighted.insert(bad);
	b.world.list_head = Some(bad);
	b.unsighted = false;
	(b, d)
}

/// Reconcile seed 1 (O-10): an uncited chain verified only while judging a
/// rejected recovery, followed by a removal. Read word for word, the rule 3
/// mark and the reference list move to E's chain: D's head looks like a
/// rollback and the reference list still names E. Counting only cited
/// versions, neither moves.
#[test]
fn seed1_uncited_chain_never_moves_mark() {
	for rules in BOTH {
		let (b, d) = uncited_chain_through_failed_recovery(2, 4);
		assert_eq!(current(&b, rules), Some(d), "{}", rules.label());
		let k = kinds(&b, rules);
		assert!(k.contains(&Kind::MarkAboveHead), "{}: {k:?}", rules.label());
		assert!(k.contains(&Kind::ReferenceRevoked));
		assert!(kinds(&b, o10(rules)).is_empty(), "{}", rules.label());
		assert!(!k.iter().any(|k| k.is_security()));
	}
}

/// Reconcile seed 5 (O-10): a tie at the highest number between D's head
/// and E's verified uncited version. The mark does not move past D, but the
/// reference list has two candidates and rev 13 does not say which wins; one
/// of them still lists E.
#[test]
fn seed5_tie_at_highest_number() {
	for rules in BOTH {
		let (b, d) = uncited_chain_through_failed_recovery(3, 3);
		assert_eq!(current(&b, rules), Some(d));
		let k = kinds(&b, rules);
		assert!(!k.contains(&Kind::MarkAboveHead), "{k:?}");
		assert!(k.contains(&Kind::ReferenceRevoked), "{k:?}");
		assert!(kinds(&b, o10(rules)).is_empty());
	}
}

/// Reconcile seed 4 (O-13): a listed device removes D2 and lists D2's key
/// under a new id in the same version. Rev 13 accepts it, then rejects every
/// child that keeps the new id, so the line is wedged until someone removes
/// it. Counting the version's own removals rejects the move itself.
#[test]
fn seed4_key_moved_inside_its_own_removal() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(1);
	let moved = Entry {
		id: 5,
		..Entry::fresh(2)
	};
	let v2 = b.raw(v1, 1, |v| {
		v.devices.retain(|e| e.id != 2);
		v.devices.push(moved);
		v.root_basis = Some(RootBasis::EMPTY);
	});
	for rules in BOTH {
		let mut b = b.clone();
		assert_eq!(b.verdict(rules, v2), Verdict::Valid, "{}", rules.label());
		let add = b.edit(v2, 0, &[Entry::fresh(6)], &[], true);
		assert!(matches!(b.verdict(rules, add), Verdict::Fault(_)));
		let drop = b.edit(v2, 0, &[], &[5], true);
		assert_eq!(b.verdict(rules, drop), Verdict::Valid);
		assert!(matches!(b.verdict(o13(rules), v2), Verdict::Fault(_)));
	}
}

/// Reconcile seed 2 (O-11): D removes E and crashes before the citing root,
/// so the only root still cites version 1. Past 24 hours a collector that
/// marks from retained roots only deletes D's removal; D then commits a
/// child of it. A reader that sighted the removal judges the child valid.
/// One that did not cannot open it (no verdict), and its case B repair from
/// version 1 is a valid head that lists E again. Keeping every device-list
/// version of the incarnation (F:658) leaves nothing to repair.
#[test]
fn seed2_gc_past_24h_after_crash() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.root(0, v1);
		b.unsighted = true;
		let v2 = b.edit(v1, 0, &[], &[1], true);
		let v3 = b.edit(v2, 0, &[Entry::fresh(2)], &[], true);
		b.unsighted = false;

		let mut kept = b.clone();
		kept.world.sighted.insert(v3);
		kept.world.list_head = Some(v3);
		assert_eq!(current(&kept, rules), Some(v3));
		assert!(!kept.ids(v3).contains(&1));

		let mut collected = kept.clone();
		collected.world.objects.remove(&v2);
		assert_eq!(collected.verdict(rules, v3), Verdict::NoVerdict);
		let rp = collected.repair(rules, v1, v3, 0);
		assert_eq!(
			collected.verdict(rules, rp),
			Verdict::Valid,
			"{}",
			rules.label()
		);
		assert_eq!(current(&collected, rules), Some(rp));
		assert!(collected.ids(rp).contains(&1), "E is listed again");
	}
}

/// Reconcile seed 3: hosted revocation lag. A revoked token keeps
/// committing garbage, siblings and case B repairs for a few steps. Every
/// hosted run with a lag keeps the four invariants under the proposed rules.
#[test]
fn seed3_hosted_revocation_lag() {
	let mut rev13 = 0;
	for seed in 0..1500 {
		let mut sc = scenario_for(seed);
		sc.hosted = true;
		sc.lag = 1 + (seed % 3) as u8;
		let out = Sim::run(Rules::PROPOSED, &sc);
		assert!(
			!out.violations.iter().any(|v| v.kind.is_security()),
			"{sc}: {:?}",
			out.violations
		);
		if Sim::run(Rules::REV13_LITERAL, &sc)
			.violations
			.iter()
			.any(|v| v.kind.is_security())
		{
			rev13 += 1;
		}
	}
	assert!(rev13 > 0);
}

/// O-12: a hosted recovery that names a tip with no committed number. The
/// simulator reads it as valid with the committed tip only: the uncommitted
/// tip is never cited, so it does not reopen a fork, and nothing in the run
/// breaks an invariant. Rev 13 leaves the outcome open.
#[test]
fn o12_hosted_recovery_naming_uncommitted_tip() {
	for rules in BOTH {
		let (mut b, v1) = Builder::hosted(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		b.unsighted = true;
		let u = b.edit(v1, 1, &[Entry::fresh(3)], &[], false);
		b.unsighted = false;
		let r = b.recover(rules, d2, u, d2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		let judge = Judge::new(&b.world, rules);
		let fs = ForkState::compute(&judge);
		assert!(!fs.citable.contains(&u));
		assert_eq!(fs.current(), Some(r));
		assert!(!kinds(&b, rules).iter().any(|k| k.is_security()));
	}
}
