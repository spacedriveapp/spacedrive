//! Command line runner.
//!
//! `dlsim campaign [runs] [first_seed] [i,j,..]` runs every rule set (or the listed ones) and prints the
//! shrunk failures. `dlsim replay <rules> <scenario>` replays one scenario
//! and prints its trace; `<rules>` is an index into `Rules::all()`.

use sd_device_list_sim::campaign;
use sd_device_list_sim::{Rules, Scenario, Sim};

fn main() {
	let args: Vec<String> = std::env::args().skip(1).collect();
	match args.first().map(String::as_str) {
		Some("replay") if args.len() == 3 => {
			let rules = Rules::all()[args[1].parse::<usize>().expect("rules index")];
			let sc: Scenario = args[2].parse().expect("scenario");
			let out = Sim::run(rules, &sc);
			println!("rules: {}", rules.label());
			for line in &out.log {
				println!("  {line}");
			}
			for v in &out.violations {
				println!("  ! {v}");
			}
			println!("settled: {:?}", out.settled);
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
				println!(
					"[{i}] {}: {} runs, {} unforked, {} no honest signer, {} dead end",
					rules.label(),
					r.runs,
					r.unforked,
					r.no_honest_signer,
					r.dead_end
				);
				for (kind, f) in &r.found {
					println!("    {kind:?} x{} (seed {}): {}", f.count, f.seed, f.shrunk);
					println!("        {}", f.detail);
				}
			}
		}
		_ => {
			eprintln!("usage: dlsim campaign [runs] [first_seed] | dlsim replay <rules> <scenario>")
		}
	}
}
