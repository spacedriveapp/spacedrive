//! # dlsim
//!
//! Command line runner for the simulator. `dlsim campaign [runs] [first_seed]
//! [i,j,..]` runs every rule set, or the listed indices into `Rules::all()`,
//! and logs each failure kind with its shrunk scenario. `dlsim replay <rules>
//! <scenario>` replays one scenario under `Rules::all()[rules]` and logs its
//! trace. Output goes through `tracing` at info level, without timestamps,
//! so a shrunk scenario can be copied straight from the log.
//!
//! ```text
//! dlsim replay 0 "h2m1;A0.0;R0.0.2;A1.2;A1.1;S0.2;S0.2"
//! ```

use sd_device_list_sim::campaign;
use sd_device_list_sim::{Rules, Scenario, Sim};
use tracing::{error, info};

fn main() {
	tracing_subscriber::fmt()
		.without_time()
		.with_target(false)
		.with_level(false)
		.init();
	let args: Vec<String> = std::env::args().skip(1).collect();
	match args.first().map(String::as_str) {
		Some("replay") if args.len() == 3 => {
			let rules = Rules::all()[args[1].parse::<usize>().expect("rules index")];
			let sc: Scenario = args[2].parse().expect("scenario");
			let out = Sim::run(rules, &sc);
			info!("rules: {}", rules.label());
			for line in &out.log {
				info!("  {line}");
			}
			for v in &out.violations {
				info!("  ! {v}");
			}
			info!("settled: {:?}", out.settled);
		}
		Some("campaign") => {
			let runs = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(2000);
			let first = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(1);
			let only: Vec<usize> = args
				.get(3)
				.map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect())
				.unwrap_or_default();
			for (i, rules) in Rules::all().into_iter().enumerate() {
				if !only.is_empty() && !only.contains(&i) {
					continue;
				}
				let r = campaign::run(rules, first, runs);
				info!(
					"[{i}] {}: {} runs, {} unforked, {} no honest signer, {} dead end",
					rules.label(),
					r.runs,
					r.unforked,
					r.no_honest_signer,
					r.dead_end
				);
				for (kind, f) in &r.found {
					info!("    {kind:?} x{} (seed {}): {}", f.count, f.seed, f.shrunk);
					info!("        {}", f.detail);
				}
			}
		}
		_ => {
			error!("usage: dlsim campaign [runs] [first_seed] | dlsim replay <rules> <scenario>")
		}
	}
}
