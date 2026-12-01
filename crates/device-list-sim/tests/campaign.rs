//! # Campaign tests
//!
//! Randomized runs and pinned shrunk scenarios. Each pinned string is the
//! shrinker's output for a failure the campaign found; replay one with
//! `cargo run -p sd-device-list-sim --bin dlsim -- replay <rules> <scenario>`.

use sd_device_list_sim::campaign::{self, scenario_for};
use sd_device_list_sim::rules::{ClosureRule, UnionRule};
use sd_device_list_sim::{Kind, Rules, Scenario, Settled, Sim};

fn run(rules: Rules, s: &str) -> sd_device_list_sim::Outcome {
	Sim::run(rules, &s.parse::<Scenario>().expect("scenario parses"))
}

#[test]
fn scenario_strings_round_trip() {
	for seed in 0..300 {
		let sc = scenario_for(seed);
		let back: Scenario = sc.to_string().parse().unwrap();
		assert_eq!(back, sc);
	}
}

#[test]
fn replay_is_deterministic() {
	let sc = scenario_for(42);
	let a = Sim::run(Rules::REV13_SEGMENT, &sc);
	let b = Sim::run(Rules::REV13_SEGMENT, &sc);
	assert_eq!(a.log, b.log);
	assert_eq!(a.violations, b.violations);
}

/// Rev 14 with the O-10 and O-13 readings finds nothing but the documented
/// copy-and-remove eviction cost.
#[test]
fn rev14_with_open_items_is_clean() {
	let report = campaign::run(Rules::REV14_OPEN_ITEMS, 1, 400);
	assert!(
		report.found.keys().all(|k| *k == Kind::CopyRemoveEviction),
		"{:?}",
		report.found.keys()
	);
}

#[test]
fn rev14_keeps_every_invariant() {
	let report = campaign::run(Rules::REV14, 1, 400);
	assert!(
		report
			.found
			.keys()
			.all(|k| !k.is_security() && *k != Kind::ClosureBound),
		"{:?}",
		report
			.found
			.iter()
			.map(|(k, f)| format!("{k:?}: {}", f.shrunk))
			.collect::<Vec<_>>()
	);
	assert_eq!(
		report.unforked + report.no_honest_signer + report.dead_end,
		report.runs
	);
}

/// O-1, shrunk from seed 115: the closure drops a device a signer outside X
/// introduced on the chosen branch.
#[test]
fn o1_closure_bound_counterexample() {
	let s = "h1m2;R0.0.0;A0.0;X3.3.3.0.";
	assert!(run(Rules::REV13_SEGMENT, s)
		.first(Kind::ClosureBound)
		.is_some());
	assert!(run(Rules::REV14, s).first(Kind::ClosureBound).is_none());
}

/// Revocation undone with every signer honest (see recovery_membership.rs).
#[test]
fn nested_recovery_relist_counterexample() {
	let s = "h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2";
	for rules in [Rules::REV13_LITERAL, Rules::REV13_SEGMENT] {
		let out = run(rules, s);
		assert!(
			out.first(Kind::RevokedListed).is_some(),
			"{}",
			rules.label()
		);
		assert!(
			out.first(Kind::RevocationUndone).is_some(),
			"{}",
			rules.label()
		);
	}
	assert!(run(Rules::REV14, s).violations.is_empty());
}

/// Writer convention: the lowest-key pair has no honest signer, another pair
/// does, and signing only the lowest pair leaves the drive frozen for good.
/// Signing the lowest eligible pair proceeds; here it then meets open item 14
/// (E removed D on a sibling), and only another parent choice keeps an
/// honest signer, so the run ends as a dead end rather than a wedge.
#[test]
fn strict_lowest_pair_wedges_writer() {
	let s = "h1m1;A0.0;X0.0..0.;A0.1;X3.0.11.0.;X2.2..0.0";
	let strict = Rules {
		union: UnionRule::ResolvedSet,
		closure: ClosureRule::ChosenBranch,
		excluded_joins_line: true,
		writer_first_eligible: false,
		rule5_own_removals: false,
		union_skips_x_additions: false,
		rule5_counts_resolved_removals: false,
		mark_from_citations: false,
	};
	let out = run(strict, s);
	assert_eq!(out.settled, Settled::Stuck);
	assert!(out.first(Kind::Wedged).is_some());
	let out = run(Rules::REV14, s);
	assert!(out.first(Kind::Wedged).is_none());
	assert_eq!(out.settled, Settled::DeadEnd);
}
