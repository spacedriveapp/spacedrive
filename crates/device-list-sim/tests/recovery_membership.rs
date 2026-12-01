//! # Recovery membership tests
//!
//! The O-1 closure shape and the re-list shapes the
//! simulator found. Device 0 is D, 1 is E or F, and higher ids are added.

use sd_device_list_sim::check::{check_state, Kind};
use sd_device_list_sim::fork::ForkState;
use sd_device_list_sim::model::Entry;
use sd_device_list_sim::rules::{ClosureRule, Judge, Rules, UnionRule, Verdict};
use sd_device_list_sim::Builder;

fn with(union: UnionRule, closure: ClosureRule, joins: bool) -> Rules {
	Rules {
		union,
		closure,
		excluded_joins_line: joins,
		writer_first_eligible: true,
		rule5_own_removals: false,
		union_skips_x_additions: false,
		rule5_counts_resolved_removals: false,
		mark_from_citations: false,
	}
}

fn is_fault(v: Verdict) -> bool {
	matches!(v, Verdict::Fault(_))
}

/// O-1: removed key E copies H's public entry onto its own sibling while D's
/// version adds H and removes E. The rev 13 closure excludes H from D's
/// recovery even though D, who is outside X, introduced H on the chosen branch.
#[test]
fn o1_copied_entry_excludes_honest_addition_under_rev13() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	let h = Entry::fresh(2);
	let d2 = b.edit(v1, 0, &[h], &[1], true);
	let e2 = b.edit(v1, 1, &[h], &[], false);

	for rules in [Rules::REV13_LITERAL, Rules::REV13_SEGMENT] {
		let mut b = b.clone();
		let r = b.recover(rules, d2, e2, d2, 0, None);
		assert_eq!(b.ids(r), vec![0], "{}", rules.label());
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		let keep = b.recover(rules, d2, e2, d2, 0, Some(&[Entry::fresh(0), h]));
		assert!(
			is_fault(b.verdict(rules, keep)),
			"keeping H must fail under rev 13"
		);
	}

	let chosen = with(UnionRule::ResolvedSet, ClosureRule::ChosenBranch, true);
	let mut b2 = b.clone();
	let r = b2.recover(chosen, d2, e2, d2, 0, None);
	assert_eq!(b2.ids(r), vec![0, 2]);
	assert_eq!(b2.verdict(chosen, r), Verdict::Valid);

	// With E's branch as parent, H was first listed by E there and stays out.
	let r = b2.recover(chosen, d2, e2, e2, 0, None);
	assert_eq!(b2.ids(r), vec![0]);
}

/// Every signer honest. K is added and revoked above C on one branch; a stale
/// branch still lists K; a third branch off C is recovered against the
/// revoking branch first. The second recovery reads only its two named paths,
/// misses the revocation, and lists K again.
#[test]
fn nested_recovery_relists_revoked_key_unless_union_covers_resolved_set() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	let k = Entry::fresh(2);
	let v2 = b.edit(v1, 0, &[k], &[], true);
	let v3a = b.edit(v2, 0, &[], &[2], true);
	let v3b = b.edit(v2, 1, &[Entry::fresh(3)], &[], true);
	let v2p = b.edit(v1, 1, &[Entry::fresh(4)], &[], true);

	for union in [
		UnionRule::TipAgainstC,
		UnionRule::EverySegmentRemoval,
		UnionRule::ResolvedSet,
	] {
		for closure in [ClosureRule::EitherBranch, ClosureRule::ChosenBranch] {
			let rules = with(union, closure, true);
			let mut b = b.clone();
			let r1 = b.recover(rules, v2p, v3a, v2p, 0, None);
			let r2 = b.recover(rules, r1, v3b, v3b, 1, None);
			assert_eq!(b.verdict(rules, r1), Verdict::Valid);
			assert_eq!(b.verdict(rules, r2), Verdict::Valid);
			let judge = Judge::new(&b.world, rules);
			let fs = ForkState::compute(&judge);
			assert_eq!(fs.current(), Some(r2), "{}", rules.label());
			let relisted = b.ids(r2).contains(&2);
			assert_eq!(
				relisted,
				union != UnionRule::ResolvedSet,
				"{}",
				rules.label()
			);
		}
	}
}

/// A listed E copies K's entry onto a sibling below K's addition. With the
/// union read as each tip against C, a recovery parented on E's sibling lists
/// K although D revoked it on the other named branch.
#[test]
fn copied_entry_relists_revoked_key_under_literal_union() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	let k = Entry::fresh(2);
	let v2 = b.edit(v1, 0, &[k], &[], true);
	let v3 = b.edit(v2, 0, &[], &[2], true);
	let e2 = b.edit(v1, 1, &[k], &[], false);

	let mut lit = b.clone();
	let r = lit.recover(Rules::REV13_LITERAL, v3, e2, e2, 0, None);
	assert_eq!(lit.verdict(Rules::REV13_LITERAL, r), Verdict::Valid);
	assert!(lit.ids(r).contains(&2));

	for union in [UnionRule::EverySegmentRemoval, UnionRule::ResolvedSet] {
		let rules = with(union, ClosureRule::EitherBranch, false);
		let mut b = b.clone();
		let r = b.recover(rules, v3, e2, e2, 0, None);
		assert!(!b.ids(r).contains(&2));
	}
}

/// After a recovery parented on a branch that never listed K, a listed E
/// re-adds K as an ordinary child. Rule 5 reads only the parent line, so the
/// child is valid unless the recovery's excluded set counts as removed there.
#[test]
fn child_of_recovery_relists_excluded_key_unless_excluded_joins_line() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	let k = Entry::fresh(2);
	let v2 = b.edit(v1, 0, &[k], &[], true);
	let v3 = b.edit(v2, 0, &[], &[2], true);
	let e2 = b.edit(v1, 1, &[], &[], false);

	for joins in [false, true] {
		let rules = with(UnionRule::ResolvedSet, ClosureRule::ChosenBranch, joins);
		let mut b = b.clone();
		b.hostile.insert(1);
		let r = b.recover(rules, v3, e2, e2, 1, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert!(!b.ids(r).contains(&2));
		let c = b.edit(r, 1, &[k], &[], false);
		assert_eq!(is_fault(b.verdict(rules, c)), joins, "joins={joins}");
	}
}

/// 06 test (14c), spec vector (aq): chain 4, 5, 6 with 6 removing E; E signs
/// 5' off 4 and 6' off 5. R1 over {6, 5'} then R2 over {R1, 6'} unfreeze the
/// drive with D alone, under every rule set.
#[test]
fn vector_aq_three_tips_take_two_recoveries() {
	let (mut b, v4) = Builder::new(&[0, 1]);
	let v5 = b.edit(v4, 0, &[], &[], true);
	let v6 = b.edit(v5, 0, &[], &[1], true);
	let e5 = b.edit(v4, 1, &[], &[], false);
	let e6 = b.edit(v5, 1, &[], &[], false);
	for rules in Rules::all() {
		let mut b = b.clone();
		let r1 = b.recover(rules, v6, e5, v6, 0, None);
		assert!(ForkState::compute(&Judge::new(&b.world, rules)).forked());
		let r2 = b.recover(rules, r1, e6, r1, 0, None);
		assert_eq!(b.verdict(rules, r2), Verdict::Valid);
		let fs = ForkState::compute(&Judge::new(&b.world, rules));
		assert_eq!(fs.current(), Some(r2), "{}", rules.label());
		assert_eq!(b.ids(r1), vec![0]);
		assert_eq!(b.ids(r2), vec![0]);
	}
}

/// 06 test (14d), spec vector (at): tips 6, 5' and 8'' where E's line adds H
/// at 7''. Either first pair at the tie and either parent end with D alone.
#[test]
fn vector_at_removed_key_addition_never_survives() {
	let (mut b, v4) = Builder::new(&[0, 1]);
	let v5 = b.edit(v4, 0, &[], &[], true);
	let v6 = b.edit(v5, 0, &[], &[1], true);
	let e5 = b.edit(v4, 1, &[], &[], false);
	let e6 = b.edit(v5, 1, &[], &[], false);
	let e7 = b.edit(e6, 1, &[Entry::fresh(2)], &[], false);
	let e8 = b.edit(e7, 1, &[], &[], false);
	for rules in Rules::all() {
		for (x, y) in [(v6, e5), (e8, e5)] {
			for first_parent in [x, y] {
				for second_pick in 0..2 {
					let mut b = b.clone();
					let r1 = b.recover(rules, x, y, first_parent, 0, None);
					assert_eq!(b.verdict(rules, r1), Verdict::Valid);
					let fs = ForkState::compute(&Judge::new(&b.world, rules));
					assert_eq!(fs.tips.len(), 2, "{}", rules.label());
					let (a, c) = (fs.tips[0], fs.tips[1]);
					let t = if second_pick == 0 { a } else { c };
					let r2 = b.recover(rules, a, c, t, 0, None);
					assert_eq!(b.verdict(rules, r2), Verdict::Valid, "{}", rules.label());
					let fs = ForkState::compute(&Judge::new(&b.world, rules));
					assert_eq!(fs.current(), Some(r2));
					assert_eq!(b.ids(r2), vec![0], "{}", rules.label());
				}
			}
		}
	}
}

/// Directed generator for the child-of-recovery shape, which random runs
/// rarely reach: K is added and later removed on D's branch, E's branch never
/// lists K, the recovery takes E's tip as parent, and a listed device re-adds
/// K some versions below the recovery. Varies the extra members, how long K
/// stays listed, both branch lengths, and the re-add depth and signer.
#[test]
fn child_of_recovery_generator() {
	let mut cases = 0;
	for extra in 0..3u32 {
		for listed_for in 1..4 {
			for e_len in 1..4 {
				for below in 0..3 {
					for readder in [0, 1] {
						let ids: Vec<u32> = (0..2).chain(10..10 + extra).collect();
						let (mut b, v1) = Builder::new(&ids);
						b.hostile.insert(1);
						let k = Entry::fresh(2);
						let mut d = b.edit(v1, 0, &[k], &[], true);
						for _ in 1..listed_for {
							d = b.edit(d, 0, &[], &[], true);
						}
						d = b.edit(d, 0, &[], &[2], true);
						let mut e = v1;
						for _ in 0..e_len {
							e = b.edit(e, 1, &[], &[], false);
						}
						for rules in [Rules::REV13_LITERAL, Rules::REV14] {
							let mut b = b.clone();
							let r = b.recover(rules, d, e, e, 1, None);
							assert_eq!(b.verdict(rules, r), Verdict::Valid);
							let mut tip = r;
							for _ in 0..below {
								tip = b.edit(tip, 0, &[], &[], true);
							}
							let c = b.edit(tip, readder, &[k], &[], readder == 0);
							let judge = Judge::new(&b.world, rules);
							let fs = ForkState::compute(&judge);
							let mut out = Vec::new();
							check_state(&judge, &fs, 0, &mut out);
							let relisted = out.iter().any(|v| v.kind == Kind::RevokedListed);
							if rules == Rules::REV14 {
								assert!(is_fault(b.verdict(rules, c)));
								assert!(!relisted);
							} else {
								assert_eq!(b.verdict(rules, c), Verdict::Valid);
								assert!(relisted);
							}
							cases += 1;
						}
					}
				}
			}
		}
	}
	assert_eq!(cases, 324);
}
