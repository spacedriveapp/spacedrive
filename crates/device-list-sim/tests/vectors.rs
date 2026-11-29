//! # Spec vectors
//!
//! Directed tests for the backup-format vectors (a) to (au) and the 06 chain
//! repair acceptance tests that the device list model can express, each run
//! under rev 13 as written and under the proposed rules. Walk vectors live in
//! `tests/walks.rs`, recovery membership vectors (aq) and (at) in
//! `tests/recovery_membership.rs`. Device 0 is D, 1 is M or E, 2 is F.

use sd_device_list_sim::fork::ForkState;
use sd_device_list_sim::model::{Entry, Hash, RootBasis};
use sd_device_list_sim::roots::root_accepted;
use sd_device_list_sim::rules::{Judge, Rules, Verdict};
use sd_device_list_sim::Builder;

const BOTH: [Rules; 2] = [Rules::REV13_LITERAL, Rules::PROPOSED];

fn fs(b: &Builder, rules: Rules) -> ForkState {
	ForkState::compute(&Judge::new(&b.world, rules))
}

fn accepted(b: &Builder, rules: Rules, root: Hash) -> Option<bool> {
	let judge = Judge::new(&b.world, rules);
	let fs = ForkState::compute(&judge);
	root_accepted(&judge, &fs, root)
}

fn fault(v: Verdict) -> bool {
	matches!(v, Verdict::Fault(_))
}

/// A recovery of `a` and `c` on parent `t` with the derived membership but
/// an explicit number.
fn recovery_numbered(b: &mut Builder, rules: Rules, a: Hash, c: Hash, t: Hash, n: u32) -> Hash {
	let mut probe = b.clone();
	let good = probe.recover(rules, a, c, t, 0, None);
	let g = probe.world.get(good).unwrap().clone();
	b.raw(t, 0, |v| {
		v.devices = g.devices.clone();
		v.recovers = g.recovers;
		v.root_basis = g.root_basis;
		v.number = n;
	})
}

/// (a) A named copy nothing cites is a lost race, not a fork.
#[test]
fn vector_a_lost_race() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let d2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		b.unsighted = true;
		b.edit(v1, 1, &[Entry::fresh(3)], &[], true);
		assert_eq!(fs(&b, rules).current(), Some(d2));
	}
}

/// (b), (u), 06 chain repair test (6): two cited same-number versions fork,
/// and so do an honest V + 1 and a repair numbered V + 2 off the same parent.
#[test]
fn vector_b_u_same_parent_siblings_fork() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		b.edit(v1, 1, &[Entry::fresh(3)], &[], false);
		assert!(fs(&b, rules).forked());

		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(1);
		let n = b.raw(v1, 1, |v| v.devices[0].sign = 9_999);
		assert!(fault(b.verdict(rules, n)));
		let rp = b.repair(rules, v1, n, 0);
		assert_eq!(b.verdict(rules, rp), Verdict::Valid);
		assert_eq!(b.world.get(rp).unwrap().number, 3);
		b.edit(v1, 2, &[Entry::fresh(4)], &[], true);
		assert!(fs(&b, rules).forked(), "{}", rules.label());
	}
}

/// (c) A recovery signed by a device removed on one branch is rejected.
#[test]
fn vector_c_recovery_by_removed_signer() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[], &[1], true);
		let e2 = b.edit(v1, 1, &[Entry::fresh(3)], &[], false);
		let mut probe = b.clone();
		let good = probe.recover(rules, d2, e2, e2, 0, None);
		let g = probe.world.get(good).unwrap().clone();
		let r = b.raw(e2, 1, |v| {
			v.devices = g.devices.clone();
			v.recovers = g.recovers;
			v.root_basis = g.root_basis;
			v.number = g.number;
		});
		assert!(fault(b.verdict(rules, r)), "{}", rules.label());
	}
}

/// (d) The recovery takes the union of removals, and a device added only on
/// the discarded branch is absent.
#[test]
fn vector_d_union_and_discarded_addition() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		let d2 = b.edit(v1, 0, &[], &[2], true);
		let e2 = b.edit(v1, 1, &[Entry::fresh(5)], &[], true);
		let r = b.recover(rules, d2, e2, d2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert_eq!(b.ids(r), vec![0, 1]);
	}
}

/// (e), (ag), 06 chain repair test (12): a recovery numbered exactly
/// max(tips) + 1 is accepted; the chosen parent + 1 or any other number is a
/// chain fault.
#[test]
fn vector_e_ag_recovery_number() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		let e2 = b.edit(v1, 1, &[], &[], false);
		let e3 = b.edit(e2, 1, &[], &[], false);
		for (n, ok) in [(4, true), (3, false), (5, false), (2, false)] {
			let mut b = b.clone();
			let r = recovery_numbered(&mut b, rules, d2, e3, d2, n);
			assert_eq!(b.verdict(rules, r) == Verdict::Valid, ok, "number {n}");
		}
	}
}

/// (f) Root verdicts wait while forked; a root citing the recovery is
/// accepted afterwards.
#[test]
fn vector_f_roots_wait_during_fork() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		let e2 = b.edit(v1, 1, &[], &[], false);
		let during = b.root(0, d2);
		assert_eq!(accepted(&b, rules, during), None);
		let r = b.recover(rules, d2, e2, d2, 0, None);
		let after = b.root(0, r);
		assert_eq!(accepted(&b, rules, after), Some(true));
	}
}

/// (g), (m): a root citing a discarded version is accepted when its author is
/// listed with the same key in the chosen chain's version of that number, and
/// rejected when it is not. A root citing a version that is neither on the
/// chosen chain nor a valid discarded version is rejected.
#[test]
fn vector_g_m_chosen_chain_roots() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(3)], &[], true);
		let e2 = b.edit(v1, 1, &[Entry::fresh(4)], &[], false);
		let side = b.raw(v1, 2, |v| v.devices[0].sign = 6_161);
		assert!(fault(b.verdict(rules, side)));
		let listed = b.root(2, e2);
		let not_listed = b.root(4, e2);
		let stray = b.root(2, side);
		b.recover(rules, d2, e2, d2, 0, None);
		assert_eq!(accepted(&b, rules, listed), Some(true), "{}", rules.label());
		assert_eq!(accepted(&b, rules, not_listed), Some(false));
		assert_eq!(accepted(&b, rules, stray), Some(false));
	}
}

/// (o) A device first listed after the recovery signs roots citing it.
#[test]
fn vector_o_device_added_after_recovery() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[], &[], true);
		let e2 = b.edit(v1, 1, &[], &[], false);
		let r = b.recover(rules, d2, e2, d2, 0, None);
		let x = b.edit(r, 0, &[Entry::fresh(5)], &[], true);
		let root = b.root(5, x);
		assert_eq!(accepted(&b, rules, root), Some(true));
	}
}

/// (p), (r): a pre-fork root by an author removed after the fork is judged
/// by the removal's `root_basis` alone, at or below accepted, above rejected,
/// with the lowest basis among removals on either branch.
#[test]
fn vector_p_r_root_basis_of_later_removal() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(2);
		b.root(0, v1);
		let below = b.root(1, v1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(3)], &[], true);
		let e2 = b.edit(v1, 2, &[Entry::fresh(4)], &[], false);
		let d3 = b.edit(d2, 0, &[], &[1], true);
		assert_eq!(b.world.get(d3).unwrap().root_basis.unwrap().version, 2);
		let above = b.root(1, v1);
		b.recover(rules, d3, e2, d3, 0, None);
		assert_eq!(accepted(&b, rules, below), Some(true), "{}", rules.label());
		assert_eq!(accepted(&b, rules, above), Some(false));

		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(2);
		let d2 = b.edit(v1, 0, &[], &[1], true);
		b.root(0, d2);
		b.root(0, d2);
		let e2 = b.edit(v1, 2, &[], &[], false);
		let lowest = b.root(1, v1);
		let rec = b.recover(rules, d2, e2, e2, 0, None);
		assert!(!b.ids(rec).contains(&1));
		assert_eq!(b.world.get(d2).unwrap().root_basis, Some(RootBasis::EMPTY));
		assert_eq!(accepted(&b, rules, lowest), Some(false));
	}
}

/// (h), (w), 06 chain repair test (13): a key change on a listed id, a
/// re-add of a removed id, and a removed key under a new id are rejected.
#[test]
fn vector_h_w_key_changes() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let swap = b.raw(v1, 0, |v| v.devices[1].sign = 7_777);
		assert!(fault(b.verdict(rules, swap)));
		let d2 = b.edit(v1, 0, &[], &[1], true);
		let readd = b.raw(d2, 0, |v| {
			v.devices.push(Entry {
				sign: 8_888,
				wrap: 8_889,
				..Entry::fresh(1)
			})
		});
		assert!(fault(b.verdict(rules, readd)));
		let rekey = b.raw(d2, 0, |v| {
			v.devices.push(Entry {
				id: 9,
				..Entry::fresh(1)
			})
		});
		assert!(fault(b.verdict(rules, rekey)));
	}
}

/// (i) M swaps D's key on its own branch and signs a recovery as D: the
/// branch version is already a chain fault.
#[test]
fn vector_i_substitution() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let swapped = b.raw(v1, 1, |v| v.devices[0].sign = 4_242);
		assert!(fault(b.verdict(rules, swapped)));
		let d2 = b.edit(v1, 0, &[], &[], true);
		assert_eq!(fs(&b, rules).current(), Some(d2));
	}
}

/// (k) `recovers` naming one version twice, or a version and its ancestor,
/// or out of bytewise order: rejected.
#[test]
fn vector_k_malformed_recovers() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let d2 = b.edit(v1, 0, &[], &[], true);
		let d3 = b.edit(d2, 0, &[], &[], true);
		let e2 = b.edit(v1, 1, &[], &[], true);
		let (lo, hi) = if d3 < e2 { (d3, e2) } else { (e2, d3) };
		for pair in [[d3, d3], [d2.min(d3), d2.max(d3)], [hi, lo]] {
			let mut b = b.clone();
			let r = b.raw(d3, 0, |v| {
				v.recovers = Some(pair);
				v.number = 4;
			});
			assert!(fault(b.verdict(rules, r)), "{pair:?}");
		}
		let _ = lo;
	}
}

/// (l), 06 chain repair test (14): a recovery is judged against its named
/// tips only; a valid cited descendant of a named tip, outside the resolved
/// set, forks with the recovery's line.
#[test]
fn vector_l_aj_descendant_of_named_tip() {
	for rules in BOTH {
		let (mut b, v5) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let v6 = b.edit(v5, 0, &[], &[], true);
		let v7 = b.edit(v6, 0, &[], &[1], true);
		b.root(0, v7);
		let e6 = b.edit(v5, 1, &[], &[], false);
		let mut probe = b.clone();
		let g = probe.recover(rules, v6, e6, e6, 0, None);
		let g = probe.world.get(g).unwrap().clone();
		let r = b.raw(e6, 1, |v| {
			v.devices = g.devices.clone();
			v.recovers = g.recovers;
			v.number = g.number;
		});
		assert_eq!(b.verdict(rules, r), Verdict::Valid, "{}", rules.label());
		let f = fs(&b, rules);
		assert!(f.forked(), "7 forks with R's line");
		assert!(f.tips.contains(&v7) && f.tips.contains(&r));
		let d8 = b.recover(rules, v7, r, v7, 0, None);
		assert_eq!(b.ids(d8), vec![0]);
		assert_eq!(fs(&b, rules).current(), Some(d8));
	}
}

/// (q), 06 chain repair tests (1) and (8): a rule 5 fault committed as head is
/// not a fork participant; the reader keeps V and D's repair removes the
/// attributed signer, also on a two-device drive.
#[test]
fn vector_q_rule5_fault_head() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let n = b.raw(v1, 1, |v| v.devices[0].sign = 1_234);
		assert!(fault(b.verdict(rules, n)));
		assert_eq!(fs(&b, rules).current(), Some(v1));
		let rp = b.repair(rules, v1, n, 0);
		assert_eq!(b.verdict(rules, rp), Verdict::Valid);
		assert_eq!(b.ids(rp), vec![0]);
		assert_eq!(fs(&b, rules).current(), Some(rp));
	}
}

/// (s), 06 chain repair test (3): an unattributable head (garbage) takes a
/// repair that removes nobody; a repair that removes anyone is rejected.
#[test]
fn vector_s_unattributable_fault() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let g = b.garbage(None);
		let rp = b.repair(rules, v1, g, 0);
		assert_eq!(b.verdict(rules, rp), Verdict::Valid);
		assert_eq!(b.ids(rp), vec![0, 1]);
		let bad = b.raw(v1, 0, |v| {
			v.repairs = Some(g);
			v.devices.retain(|e| e.id != 1);
			v.root_basis = Some(RootBasis::EMPTY);
		});
		assert!(fault(b.verdict(rules, bad)));
	}
}

/// (t), 06 chain repair test (4): M signs a fault with its own key while
/// claiming D's id; a repair removing M is accepted, one removing D rejected.
#[test]
fn vector_t_attribution_by_key() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		let n = b.raw(v1, 1, |v| {
			v.author = 0;
			v.number += 1;
		});
		assert!(fault(b.verdict(rules, n)));
		let rp = b.repair(rules, v1, n, 2);
		assert_eq!(b.verdict(rules, rp), Verdict::Valid);
		assert_eq!(b.ids(rp), vec![0, 2]);
		let wrong = b.raw(v1, 2, |v| {
			v.repairs = Some(n);
			v.number = 3;
			v.devices.retain(|e| e.id != 0);
			v.root_basis = Some(RootBasis::EMPTY);
		});
		assert!(fault(b.verdict(rules, wrong)));
	}
}

/// (v), 06 chain repair test (5): a repair is numbered exactly
/// max(V, N) + 1; any other number is a chain fault.
#[test]
fn vector_v_repair_number() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let n = b.raw(v1, 1, |v| v.devices[0].sign = 5_555);
		let good = b.repair(rules, v1, n, 0);
		assert_eq!(b.world.get(good).unwrap().number, 3);
		assert_eq!(b.verdict(rules, good), Verdict::Valid);
		for k in [2, 4] {
			let r = b.raw(v1, 0, |v| {
				v.repairs = Some(n);
				v.number = k;
				v.devices.retain(|e| e.id != 1);
				v.root_basis = Some(RootBasis::EMPTY);
			});
			assert!(fault(b.verdict(rules, r)), "number {k}");
		}
		let g = b.garbage(None);
		let case_b = b.repair(rules, v1, g, 0);
		assert_eq!(b.world.get(case_b).unwrap().number, 2);
	}
}

/// (x), 06 chain repair test (7): a number skip with neither `repairs` nor
/// `recovers`, a failed repair and a failed recovery are chain faults, never
/// fork participants. A version off an older verified version is a valid
/// sibling.
#[test]
fn vector_x_chain_fault_classes() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		let d2 = b.edit(v1, 0, &[], &[], true);
		let skip = b.raw(d2, 1, |v| v.number += 1);
		let g = b.garbage(None);
		let bad_repair = b.raw(d2, 1, |v| {
			v.repairs = Some(g);
			v.number = 5;
		});
		let e2 = b.edit(v1, 1, &[], &[], true);
		let bad_rec = recovery_numbered(&mut b, rules, d2, e2, d2, 7);
		for f in [skip, bad_repair, bad_rec] {
			assert!(fault(b.verdict(rules, f)));
			assert!(!fs(&b, rules).citable.contains(&f));
		}
		assert_eq!(b.verdict(rules, e2), Verdict::Valid);
		assert!(fs(&b, rules).forked());
	}
}

/// (z), 06 chain repair tests (2) and (10): M's case B repair of D's valid
/// removal is rejected because the target is a valid child of its parent.
#[test]
fn vector_z_no_repair_over_valid_child() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let x = b.edit(v1, 0, &[], &[1], true);
		let rp = b.raw(v1, 1, |v| v.repairs = Some(x));
		assert!(fault(b.verdict(rules, rp)));
		assert_eq!(fs(&b, rules).current(), Some(x));
	}
}

/// (aa), 06 chain repair test (11): with M's token still live after the
/// removal X, M commits garbage on X and a case B repair off X - 1. The repair
/// is a valid same-parent sibling of X, the reader sees a fork, and the
/// recovery removes M (revocation wins), numbered n + 1.
#[test]
fn vector_aa_live_token_after_removal() {
	for rules in BOTH {
		let (mut b, v1) = Builder::hosted(&[0, 1]);
		b.hostile.insert(1);
		let x = b.edit(v1, 0, &[], &[1], true);
		b.root(0, x);
		let g = b.garbage(None);
		let rp = b.repair(rules, v1, g, 1);
		assert_eq!(b.verdict(rules, rp), Verdict::Valid);
		assert_eq!(b.world.get(rp).unwrap().number, 2);
		assert!(fs(&b, rules).forked());
		let r = b.recover(rules, x, rp, x, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert_eq!(b.world.get(r).unwrap().number, 3);
		assert_eq!(b.ids(r), vec![0]);
	}
}

/// (ad), 06 chain repair test (12): D removes M at X; M's Y1 removes D off the
/// same parent and a root cites Y3. Both are cited, the reader sees a fork,
/// and F's recovery removes both (revocation wins).
#[test]
fn vector_ad_both_arrival_orders() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1, 2]);
		b.hostile.insert(1);
		let x = b.edit(v1, 0, &[], &[1], true);
		b.unsighted = true;
		let y1 = b.edit(v1, 1, &[], &[0], false);
		let y2 = b.edit(y1, 1, &[], &[], false);
		let y3 = b.edit(y2, 1, &[], &[], false);
		b.unsighted = false;
		b.root(1, y3);
		let f = fs(&b, rules);
		assert!(f.forked() && f.citable.contains(&x) && f.citable.contains(&y1));
		let r = b.recover(rules, x, y3, x, 2, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert_eq!(b.ids(r), vec![2]);
	}
}

/// (ae), 06 chain repair test (12): on a hosted backend a named copy with no
/// committed number, cited by a root or by an uncommitted child, is a lost
/// race: no fork.
#[test]
fn vector_ae_uncommitted_copy_is_lost_race() {
	for rules in BOTH {
		let (mut b, v1) = Builder::hosted(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		b.unsighted = true;
		let u = b.edit(d2, 1, &[], &[0], false);
		let y1 = b.edit(v1, 1, &[], &[], false);
		let y2 = b.edit(y1, 1, &[], &[], false);
		b.unsighted = false;
		b.root(1, u);
		b.root(1, y2);
		assert_eq!(fs(&b, rules).current(), Some(d2), "{}", rules.label());
	}
}

/// (am), 06 chain repair test (14a): a fork below `C` is not hidden by a
/// recovery above it; the reader stays frozen until a recovery covers it.
#[test]
fn vector_am_fork_below_c() {
	for rules in BOTH {
		let (mut b, v4) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let v5 = b.edit(v4, 0, &[], &[1], true);
		b.root(0, v5);
		let e5 = b.edit(v4, 1, &[], &[], false);
		let e6a = b.edit(e5, 1, &[Entry::fresh(6)], &[], false);
		let e6b = b.edit(e5, 1, &[Entry::fresh(7)], &[], false);
		let mut probe = b.clone();
		let g = probe.recover(rules, e6a, e6b, e6a, 0, None);
		let g = probe.world.get(g).unwrap().clone();
		let r = b.raw(e6a, 1, |v| {
			v.devices = g.devices.clone();
			v.recovers = g.recovers;
			v.number = g.number;
			v.root_basis = g.root_basis;
		});
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert!(fs(&b, rules).forked(), "5 forks with R's line");
		let r2 = b.recover(rules, v5, r, v5, 0, None);
		assert_eq!(b.ids(r2), vec![0]);
		assert_eq!(fs(&b, rules).current(), Some(r2));
	}
}

/// (ab), 06 chain repair test (13): a writer writes no repair while forked,
/// and the recovery commits over a faulty head on one tip, numbered from the
/// tips alone. The model judges a repair made during a fork as an ordinary
/// version on its branch instead of refusing it, which accepts more than a
/// reader would, so campaign results over-approximate here.
#[test]
fn vector_ab_recovery_over_faulty_head() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(1);
		let d2 = b.edit(v1, 0, &[], &[], true);
		let e2 = b.edit(v1, 1, &[], &[], false);
		let n = b.raw(d2, 1, |v| v.devices[0].sign = 3_131);
		assert!(fs(&b, rules).forked());
		assert!(!fs(&b, rules).citable.contains(&n));
		let r = b.recover(rules, d2, e2, d2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert_eq!(b.world.get(r).unwrap().number, 3);
		assert_eq!(fs(&b, rules).current(), Some(r));
	}
}

/// 06 attach tests (5) and (6): C is revoked at version 3. C's root citing 3
/// is rejected (C is absent from it), and so is C's root citing the stale
/// version 2 above the removal's `root_basis`. Device 1's root citing 2 is accepted,
/// since it is listed in 2 and still in 3. Roots on C's rejected roots without
/// \`supersedes\` are rejected too, so the legitimate root comes first.
#[test]
fn attach_tests_revoked_and_stale_roots() {
	for rules in BOTH {
		let (mut b, v1) = Builder::new(&[0, 1]);
		b.hostile.insert(2);
		let v2 = b.edit(v1, 0, &[Entry::fresh(2)], &[], true);
		b.root(0, v2);
		let v3 = b.edit(v2, 0, &[], &[2], true);
		let legit = b.root(1, v2);
		let absent = b.root(2, v3);
		let stale = b.root(2, v2);
		assert_eq!(accepted(&b, rules, absent), Some(false));
		assert_eq!(accepted(&b, rules, stale), Some(false));
		assert_eq!(accepted(&b, rules, legit), Some(true));
	}
}
