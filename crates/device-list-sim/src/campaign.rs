//! # Campaigns
//!
//! Run many seeded scenarios under one rule set, and shrink the first failure
//! of each kind to a replayable scenario string.

use std::collections::BTreeMap;

use crate::check::Kind;
use crate::rng::Rng;
use crate::rules::Rules;
use crate::scenario::{Scenario, Settled, Sim};
use crate::shrink::shrink;

#[derive(Clone, Debug)]
pub struct Found {
	pub seed: u64,
	pub count: usize,
	pub shrunk: Scenario,
	pub detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
	pub runs: usize,
	pub unforked: usize,
	pub no_honest_signer: usize,
	pub dead_end: usize,
	pub found: BTreeMap<Kind, Found>,
}

/// The scenario a seed generates. Seed and scenario string replay the same run.
pub fn scenario_for(seed: u64) -> Scenario {
	Scenario::generate(&mut Rng::new(seed))
}

pub fn run(rules: Rules, first_seed: u64, runs: usize) -> Report {
	let mut report = Report {
		runs,
		..Default::default()
	};
	for seed in first_seed..first_seed + runs as u64 {
		let sc = scenario_for(seed);
		let out = Sim::run(rules, &sc);
		match out.settled {
			Settled::Unforked => report.unforked += 1,
			Settled::NoHonestSigner => report.no_honest_signer += 1,
			Settled::DeadEnd => report.dead_end += 1,
			Settled::Stuck => {}
		}
		let mut kinds: Vec<Kind> = out.violations.iter().map(|v| v.kind).collect();
		kinds.sort();
		kinds.dedup();
		for kind in kinds {
			match report.found.get_mut(&kind) {
				Some(f) => f.count += 1,
				None => {
					let shrunk = shrink(rules, &sc, kind);
					let detail = Sim::run(rules, &shrunk)
						.first(kind)
						.map(|v| v.to_string())
						.unwrap_or_default();
					report.found.insert(
						kind,
						Found {
							seed,
							count: 1,
							shrunk,
							detail,
						},
					);
				}
			}
		}
	}
	report
}
