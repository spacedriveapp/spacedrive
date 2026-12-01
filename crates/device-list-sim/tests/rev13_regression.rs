//! # Rev 13 regression set
//!
//! Rev 13 as written is kept as a named rule set so the shapes that made rev
//! 14 necessary stay reproducible. Each pinned scenario is a shrunk campaign
//! failure: it must still break its invariant under rev 13 and must be clean
//! under rev 14, the default. Replay one with
//! `cargo run -p sd-device-list-sim --bin dlsim -- replay rev13 <scenario>`.

use sd_device_list_sim::{Kind, Rules, Scenario, Settled, Sim};

fn run(rules: Rules, s: &str) -> sd_device_list_sim::Outcome {
	Sim::run(rules, &s.parse::<Scenario>().expect("scenario parses"))
}

/// Each repro, the rev 13 reading it breaks, and the kind it shows there.
const REPROS: &[(&str, Rules, Kind)] = &[
	// Nested recovery, every signer honest: the union reads only the two
	// named paths and misses a revocation an earlier recovery resolved.
	(
		"h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2",
		Rules::REV13_LITERAL,
		Kind::RevokedListed,
	),
	(
		"h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2",
		Rules::REV13_SEGMENT,
		Kind::RevokedListed,
	),
	// Copied entry under the tip-against-C union.
	(
		"h1m2;A0.0;A0.0;R0.0.3;X0.0.4.0.",
		Rules::REV13_LITERAL,
		Kind::RevokedListed,
	),
	(
		"h1m2;A0.0;A0.0;R0.0.3;X0.0.4.0.",
		Rules::REV13_LITERAL,
		Kind::RevocationUndone,
	),
	// The segment union still misses a removal outside the named paths.
	(
		"h3m1;A0.0;R0.0.3;A0.0;X1.0..0.;A3.1;X0.0.6.0.",
		Rules::REV13_SEGMENT,
		Kind::RevokedListed,
	),
	(
		"h3m2;A1.0;R1.0.2;R0.0.3;R0.1.2;X0.0..0.;X0.2..0.;X3.2..0.",
		Rules::REV13_SEGMENT,
		Kind::RevocationUndone,
	),
	// O-1: the closure on either branch drops a device an honest signer
	// introduced on the chosen branch.
	(
		"h1m2;R0.0.0;A0.0;X3.3.3.0.",
		Rules::REV13_SEGMENT,
		Kind::ClosureBound,
	),
	// The writer signs only the overall lowest pair and stays idle although
	// it could sign another.
	(
		"h2m0;R0.0.0;X0.0..0.0;R0.1.0",
		Rules::REV13_LITERAL,
		Kind::Wedged,
	),
];

#[test]
fn rev13_still_breaks_and_rev14_holds() {
	for (s, rev13, kind) in REPROS {
		assert!(
			run(*rev13, s).first(*kind).is_some(),
			"{s} no longer shows {kind:?} under {}",
			rev13.label()
		);
		let out = run(Rules::REV14, s);
		assert!(
			!out.violations
				.iter()
				.any(|v| v.kind.is_security() || v.kind == Kind::ClosureBound),
			"{s} under rev 14: {:?}",
			out.violations
		);
	}
}

#[test]
fn rev14_is_the_default() {
	assert_eq!(Rules::default(), Rules::REV14);
	let out = run(Rules::default(), "h2m0;R0.0.0;X0.0..0.0;R0.1.0");
	assert_ne!(out.settled, Settled::Stuck);
}
