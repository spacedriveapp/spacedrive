//! # dlsim
//!
//! Command line runner for the simulator. `dlsim campaign [runs] [first_seed]
//! [rules] [--deny-security]` runs randomized scenarios under each listed rule
//! set and logs each failure kind with its shrunk scenario. `dlsim replay
//! <rules> <scenario>` replays one scenario and logs its trace.
//!
//! A rule set is `rev14` (the default), `rev13` (rev 13 as written, kept
//! as the regression set), `rev13-segment`, `open-items` (rev 14 plus the
//! O-10 and O-13 readings), `rev14-filter-only` and `rev14-filtered` (the
//! rejected union filter, without and with the rule 5 clause), `all`, or an
//! index into `Rules::all()`; a comma separates several. With `--deny-security` the campaign exits with
//! status 1 when any listed set breaks one of the four invariants, which is
//! how the nightly job gates rev 14. Output goes through `tracing` at info
//! level, without timestamps, so a shrunk scenario can be copied straight from
//! the log.
//!
//! ```text
//! dlsim replay rev13 "h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2"
//! dlsim campaign 50000 1 rev14 --deny-security
//! ```

use std::process::ExitCode;

use sd_device_list_sim::campaign;
use sd_device_list_sim::{Rules, Scenario, Sim};
use tracing::{error, info};

/// The rule sets one comma-separated argument names, each with its label.
fn rule_sets(arg: &str) -> Option<Vec<(String, Rules)>> {
	let mut out = Vec::new();
	for token in arg.split(',') {
		match token {
			"rev14" => out.push((token.to_string(), Rules::REV14)),
			"rev13" => out.push((token.to_string(), Rules::REV13_LITERAL)),
			"rev13-segment" => out.push((token.to_string(), Rules::REV13_SEGMENT)),
			"open-items" => out.push((token.to_string(), Rules::REV14_OPEN_ITEMS)),
			"rev14-filtered" => out.push((token.to_string(), Rules::REV14_FILTERED)),
			"rev14-filter-only" => out.push((token.to_string(), Rules::REV14_FILTER_ONLY)),
			"all" => out.extend(
				Rules::all()
					.into_iter()
					.enumerate()
					.map(|(i, r)| (i.to_string(), r)),
			),
			n => {
				let i: usize = n.parse().ok()?;
				out.push((n.to_string(), *Rules::all().get(i)?));
			}
		}
	}
	Some(out)
}

fn main() -> ExitCode {
	tracing_subscriber::fmt()
		.without_time()
		.with_target(false)
		.with_level(false)
		.init();
	let mut args: Vec<String> = std::env::args().skip(1).collect();
	let deny = args.iter().any(|a| a == "--deny-security");
	args.retain(|a| a != "--deny-security");
	match args.first().map(String::as_str) {
		Some("replay") if args.len() == 3 => {
			let rules = match rule_sets(&args[1]).as_deref() {
				Some([(_, rules)]) => *rules,
				_ => {
					error!("replay takes exactly one rule set");
					return ExitCode::FAILURE;
				}
			};
			let sc: Scenario = match args[2].parse() {
				Ok(sc) => sc,
				Err(e) => {
					error!("scenario: {e}");
					return ExitCode::FAILURE;
				}
			};
			let out = Sim::run(rules, &sc);
			info!("rules: {}", rules.label());
			for line in &out.log {
				info!("  {line}");
			}
			for v in &out.violations {
				info!("  ! {v}");
			}
			info!("settled: {:?}", out.settled);
			ExitCode::SUCCESS
		}
		Some("campaign") => {
			let runs = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(2000);
			let first = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(1);
			let Some(sets) = rule_sets(args.get(3).map(String::as_str).unwrap_or("rev14")) else {
				error!("unknown rule set {:?}", args[3]);
				return ExitCode::FAILURE;
			};
			let mut broken = false;
			for (name, rules) in sets {
				let r = campaign::run(rules, first, runs);
				info!(
					"[{name}] {}: {} runs, {} unforked, {} no honest signer, {} dead end",
					rules.label(),
					r.runs,
					r.unforked,
					r.no_honest_signer,
					r.dead_end
				);
				for (kind, f) in &r.found {
					info!("    {kind:?} x{} (seed {}): {}", f.count, f.seed, f.shrunk);
					info!("        {}", f.detail);
					broken |= kind.is_security();
				}
			}
			if deny && broken {
				error!("a listed rule set broke an invariant");
				return ExitCode::FAILURE;
			}
			ExitCode::SUCCESS
		}
		_ => {
			error!(
				"usage: dlsim campaign [runs] [first_seed] [rules] [--deny-security] | dlsim replay <rules> <scenario>"
			);
			ExitCode::FAILURE
		}
	}
}
