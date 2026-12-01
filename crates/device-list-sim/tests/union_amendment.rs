//! # Rev 14 union and the rejected filter
//!
//! Rev 14 counts every removal in a recovery's resolved set. A filter that
//! skipped removals of entries a member of X added was tried and dropped,
//! because a reader cannot tell the eviction it prevents from an honest
//! revocation. These tests pin both sides: the eviction stays a recorded,
//! denial-only cost, and the shapes that broke the filter stay excluded.
//! Device 0 is D (honest), 1 is E, 2 is M or H, 5 is K.

use sd_device_list_sim::check::{check_state, Kind};
use sd_device_list_sim::fork::ForkState;
use sd_device_list_sim::model::{Entry, Hash};
use sd_device_list_sim::rules::{Judge, Rules, Verdict};
use sd_device_list_sim::{Builder, Scenario, Sim};

const FILTERS: [Rules; 2] = [Rules::REV14_FILTER_ONLY, Rules::REV14_FILTERED];

fn kinds(b: &Builder, rules: Rules) -> Vec<Kind> {
	let judge = Judge::new(&b.world, rules);
	let fs = ForkState::compute(&judge);
	let mut out = Vec::new();
	check_state(&judge, &fs, 0, &mut out);
	out.into_iter().map(|v| v.kind).collect()
}

/// Recovers `x` and `y` on parent `y` and reports whether the recovery lists
/// K, after asserting it is valid.
fn recovery_lists_k(b: &Builder, rules: Rules, x: Hash, y: Hash) -> (bool, Vec<Kind>) {
	let mut b = b.clone();
	let r = b.recover(rules, x, y, y, 0, None);
	assert_eq!(b.verdict(rules, r), Verdict::Valid, "{}", rules.label());
	(b.ids(r).contains(&5), kinds(&b, rules))
}

/// Jamie's shape, the documented cost. D adds H and removes E. E, removed,
/// copies H's entry onto its own sibling and removes H there. The union
/// counts E's removal, so D's recovery drops H and a signer outside X must
/// add H again. It is recorded as `CopyRemoveEviction`, never as a closure
/// violation. The rejected filter would keep H.
#[test]
fn copy_and_remove_eviction_is_a_recorded_cost() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	b.hostile.insert(1);
	let h = Entry::fresh(2);
	let d2 = b.edit(v1, 0, &[h], &[1], true);
	let e2 = b.edit(v1, 1, &[h], &[], false);
	let e3 = b.edit(e2, 1, &[], &[2], false);
	let mut r14 = b.clone();
	let r = r14.recover(Rules::REV14, d2, e3, d2, 0, None);
	assert_eq!(r14.verdict(Rules::REV14, r), Verdict::Valid);
	assert!(!r14.ids(r).contains(&2));
	let k = kinds(&r14, Rules::REV14);
	assert!(k.contains(&Kind::CopyRemoveEviction), "{k:?}");
	assert!(!k
		.iter()
		.any(|k| k.is_security() || *k == Kind::ClosureBound));
	for rules in FILTERS {
		let mut b = b.clone();
		let r = b.recover(rules, d2, e3, d2, 0, None);
		assert!(b.ids(r).contains(&2), "{}", rules.label());
	}
}

/// The review's shape. E adds K, then honest D removes E and K; listed M
/// copies K's entry onto a sibling off C, and D's recovery takes M's tip as
/// parent. Rev 14 excludes K. The filter drops D's revocation because E
/// added K, so the recovery lists K, and the rule 5 clause cannot help
/// because the recovery itself lists it.
#[test]
fn filter_relists_honestly_revoked_key() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(1);
	b.hostile.insert(2);
	let k = Entry::fresh(5);
	let a2 = b.edit(v1, 1, &[k], &[], false);
	let a3 = b.edit(a2, 0, &[], &[1, 5], true);
	let m2 = b.edit(v1, 2, &[k], &[], false);
	let (lists, found) = recovery_lists_k(&b, Rules::REV14, a3, m2);
	assert!(!lists);
	assert!(!found.iter().any(|k| k.is_security()), "{found:?}");
	for rules in FILTERS {
		let (lists, found) = recovery_lists_k(&b, rules, a3, m2);
		assert!(lists, "{}", rules.label());
		assert!(found.contains(&Kind::RevokedListed));
	}
}

/// The same signed structure as Jamie's shape, with an honest revoker. Honest
/// E adds K and revokes it, then D removes E; listed M copies K onto a
/// sibling. A member of X added and removed the entry and a signer outside X
/// lists it on the parent's branch, exactly as in the eviction, so any rule
/// that keeps H there re-lists K here. Rev 14 excludes K.
#[test]
fn honest_revoker_later_removed_keeps_revocation() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(2);
	let k = Entry::fresh(5);
	let e2 = b.edit(v1, 1, &[k], &[], true);
	let e3 = b.edit(e2, 1, &[], &[5], true);
	let e4 = b.edit(e3, 0, &[], &[1], true);
	let m2 = b.edit(v1, 2, &[k], &[], false);
	let (lists, found) = recovery_lists_k(&b, Rules::REV14, e4, m2);
	assert!(!lists);
	assert!(!found.iter().any(|k| k.is_security()), "{found:?}");
	for rules in FILTERS {
		let (lists, found) = recovery_lists_k(&b, rules, e4, m2);
		assert!(lists, "{}", rules.label());
		assert!(found.contains(&Kind::RevokedListed));
	}
}

/// The filter alone also opens a child-of-recovery re-list: D revokes K that
/// E added, the recovery takes M's sibling as parent, and M re-adds K as an
/// ordinary child. Rev 14 and the rule 5 clause both make the child a chain
/// fault.
#[test]
fn filter_alone_opens_child_of_recovery_relist() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(1);
	b.hostile.insert(2);
	let k = Entry::fresh(5);
	let a2 = b.edit(v1, 1, &[k], &[], false);
	let a3 = b.edit(a2, 0, &[], &[1, 5], true);
	let m2 = b.edit(v1, 2, &[], &[], false);
	for (rules, relists) in [
		(Rules::REV14, false),
		(Rules::REV14_FILTER_ONLY, true),
		(Rules::REV14_FILTERED, false),
	] {
		let mut b = b.clone();
		let r = b.recover(rules, a3, m2, m2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid, "{}", rules.label());
		let child = b.edit(r, 2, &[k], &[], false);
		assert_eq!(
			b.verdict(rules, child) == Verdict::Valid,
			relists,
			"{}",
			rules.label()
		);
	}
}

/// Shrunk campaign repros under the filter. Each must break an invariant
/// under both filtered rule sets and stay clean under rev 14.
#[test]
fn filter_campaign_repros_stay_excluded() {
	let repros: &[(&str, Kind)] = &[
		(
			"h1m1;X0.0..0.;A0.0;R0.0.1;X0.0.2.0.0;Y0.0.0",
			Kind::RevocationUndone,
		),
		(
			"h1m1;A0.0;R1.0.0;X1.7..1.;F0.0.0;Q0.0;X0.8.14.0.;X2.5.2.0.0;Y0.2.0;A0.4;R1.1.1;Y0.1.0",
			Kind::RevokedListed,
		),
		(
			"h3m1;A2.0;R2.2.0;X2.0..0.;R2.0.4;X1.4.14.0.2;R1.4.2;F0.0.0;X0.4..0.2;X3.9..0.0",
			Kind::Wedged,
		),
	];
	for (s, kind) in repros {
		let sc: Scenario = s.parse().expect("scenario parses");
		for rules in FILTERS {
			assert!(
				Sim::run(rules, &sc).first(*kind).is_some(),
				"{s} no longer shows {kind:?} under {}",
				rules.label()
			);
		}
		let out = Sim::run(Rules::REV14, &sc);
		assert!(
			!out.violations.iter().any(|v| v.kind.is_security()),
			"{s} under rev 14: {:?}",
			out.violations
		);
	}
}
