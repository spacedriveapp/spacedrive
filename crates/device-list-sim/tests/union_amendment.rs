//! # Rev 14 union amendment
//!
//! Jamie's shape against the union of removals, and the re-list check the
//! amendment has to pass. Device 0 is D, 1 is E (removed), 2 is H or M.

use sd_device_list_sim::check::{check_state, Kind};
use sd_device_list_sim::fork::ForkState;
use sd_device_list_sim::model::Entry;
use sd_device_list_sim::rules::{Judge, Rules, Verdict};
use sd_device_list_sim::Builder;

fn kinds(b: &Builder, rules: Rules) -> Vec<Kind> {
	let judge = Judge::new(&b.world, rules);
	let fs = ForkState::compute(&judge);
	let mut out = Vec::new();
	check_state(&judge, &fs, 0, &mut out);
	out.into_iter().map(|v| v.kind).collect()
}

/// Jamie's shape. D adds H and removes E. E, removed, copies H's entry onto
/// its own sibling and removes H there. Rev 14 as first adopted counts E's
/// removal, so H joins the union and D's recovery drops H; ClosureBound flags
/// it. Counting only removals of entries in C or added by a signer outside X
/// keeps H.
#[test]
fn removed_key_cannot_evict_by_copy_and_remove() {
	let (mut b, v1) = Builder::new(&[0, 1]);
	b.hostile.insert(1);
	let h = Entry::fresh(2);
	let d2 = b.edit(v1, 0, &[h], &[1], true);
	let e2 = b.edit(v1, 1, &[h], &[], false);
	let e3 = b.edit(e2, 1, &[], &[2], false);
	for (rules, keeps) in [
		(Rules::REV14_UNAMENDED, false),
		(Rules::REV14_FILTER_ONLY, true),
		(Rules::REV14, true),
	] {
		let mut b = b.clone();
		let r = b.recover(rules, d2, e3, d2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid);
		assert_eq!(b.ids(r).contains(&2), keeps, "{}", rules.label());
		assert_eq!(
			kinds(&b, rules).contains(&Kind::ClosureBound),
			!keeps,
			"{}",
			rules.label()
		);
	}
}

/// The break in the filter alone. E adds K on one branch, then D removes K
/// and E there; the writer takes listed M's sibling as parent. The filter
/// drops D's revocation of K from the union because E added K, so without
/// the rule 5 clause nothing bars K on the recovery's line and M lists K
/// again. With the clause the re-list is a chain fault, as it was before the
/// amendment.
#[test]
fn rule5_clause_keeps_revocation_of_x_addition() {
	let (mut b, v1) = Builder::new(&[0, 1, 2]);
	b.hostile.insert(1);
	b.hostile.insert(2);
	let k = Entry::fresh(5);
	let a2 = b.edit(v1, 1, &[k], &[], false);
	let a3 = b.edit(a2, 0, &[], &[1, 5], true);
	let m2 = b.edit(v1, 2, &[], &[], false);
	for (rules, relists) in [
		(Rules::REV14_UNAMENDED, false),
		(Rules::REV14_FILTER_ONLY, true),
		(Rules::REV14, false),
	] {
		let mut b = b.clone();
		let r = b.recover(rules, a3, m2, m2, 0, None);
		assert_eq!(b.verdict(rules, r), Verdict::Valid, "{}", rules.label());
		assert!(!b.ids(r).contains(&5));
		let child = b.edit(r, 2, &[k], &[], false);
		assert_eq!(
			b.verdict(rules, child) == Verdict::Valid,
			relists,
			"{}",
			rules.label()
		);
		assert_eq!(
			kinds(&b, rules).contains(&Kind::RevokedListed),
			relists,
			"{}",
			rules.label()
		);
	}
}
