//! # Scenario language
//!
//! A scenario is a starting device list, a backend kind and a list of
//! operations by honest devices and by an attacker. Every operation parameter
//! is an index taken modulo whatever is available when it runs, so any
//! sub-list of a scenario still replays. That is what lets the shrinker delete
//! operations freely. A scenario prints as a short string, for example
//! `h2m1H;A0.0;R0.0.2`, where `H` marks an honest hosted backend.
//!
//! ```rust
//! use sd_device_list_sim::Scenario;
//!
//! let sc: Scenario = "h2m1H;A0.0;R0.0.2;T0".parse().unwrap();
//! assert!(sc.hosted);
//! assert_eq!(sc.to_string(), "h2m1H;A0.0;R0.0.2;T0");
//! ```

use std::fmt;
use std::str::FromStr;

use crate::rng::Rng;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
	/// Honest writer adds a fresh device. `at` 0 builds on the current
	/// version; otherwise on a stale cited version the writer is listed in.
	Add { w: u8, at: u8 },
	/// Honest writer removes a device from the version it builds on.
	Remove { w: u8, at: u8, target: u8 },
	/// Attacker signs a child of a cited version with a key it holds.
	Hostile {
		k: u8,
		p: u8,
		copies: Vec<u8>,
		fresh: u8,
		drops: Vec<u8>,
	},
	/// Attacker signs a recovery over a tip pair, choosing the parent.
	HostileRecover { k: u8, pair: u8, pick: u8 },
	/// Honest writer runs one step of the resolution procedure.
	Resolve { w: u8, pref: u8 },
	/// Honest writer commits a root citing the version it reads under.
	HonestRoot { w: u8 },
	/// Attacker signs a root with a key it holds, citing a cited version that
	/// lists that key, and commits it as the root head where it can.
	HostileRoot { k: u8, c: u8 },
	/// A writer with bucket credentials sets garbage as the head; `aid` 0
	/// declares no parent, otherwise a held object.
	Garbage { aid: u8 },
	/// Attacker signs a chain-fault child of a cited version: `kind` 0 skips a
	/// number, 1 swaps another id's key, 2 encrypts under the wrong number,
	/// 3 claims another listed id.
	Fault { k: u8, p: u8, kind: u8 },
	/// Attacker signs a chain repair with parent `p` naming held object `t`.
	HostileRepair { k: u8, p: u8, t: u8 },
	/// Honest writer repairs a head it has no valid verdict on.
	Repair { w: u8 },
	/// The backend serves an uploaded copy as the head (a sighting). Ignored
	/// on an honest hosted backend.
	Serve { i: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
	pub honest: u8,
	pub hostile: u8,
	/// An honest hosted backend: linear heads, revoke-first, committed numbers.
	pub hosted: bool,
	/// Hosted revocation lag in steps: a revoked token keeps committing this
	/// long after its revocation. Written as digits after `H`.
	pub lag: u8,
	pub ops: Vec<Op>,
}

impl Scenario {
	pub fn generate(rng: &mut Rng) -> Self {
		let honest = 1 + rng.below(3) as u8;
		let hostile = 1 + rng.below(2) as u8;
		let hosted = rng.chance(25);
		let lag = if hosted { rng.below(4) as u8 } else { 0 };
		let n = 2 + rng.below(15);
		let small = |rng: &mut Rng, n: u64| rng.below(n) as u8;
		let ops = (0..n)
			.map(|_| match rng.below(100) {
				0..=24 => Op::Add {
					w: small(rng, 4),
					at: if rng.chance(60) { 0 } else { small(rng, 6) },
				},
				25..=44 => Op::Remove {
					w: small(rng, 4),
					at: if rng.chance(60) { 0 } else { small(rng, 6) },
					target: small(rng, 5),
				},
				45..=74 => {
					let nc = rng.below(3) as usize;
					let nd = rng.below(2) as usize;
					Op::Hostile {
						k: small(rng, 4),
						p: small(rng, 10),
						copies: (0..nc).map(|_| small(rng, 16)).collect(),
						fresh: if rng.chance(25) { 1 } else { 0 },
						drops: (0..nd).map(|_| small(rng, 6)).collect(),
					}
				}
				75..=84 => Op::HostileRecover {
					k: small(rng, 4),
					pair: small(rng, 4),
					pick: small(rng, 2),
				},
				85..=90 => Op::Resolve {
					w: small(rng, 4),
					pref: small(rng, 4),
				},
				_ => match rng.below(7) {
					0 => Op::HonestRoot { w: small(rng, 4) },
					1 => Op::HostileRoot {
						k: small(rng, 4),
						c: small(rng, 10),
					},
					2 => Op::Garbage { aid: small(rng, 8) },
					3 => Op::Fault {
						k: small(rng, 4),
						p: small(rng, 10),
						kind: small(rng, 4),
					},
					4 => Op::HostileRepair {
						k: small(rng, 4),
						p: small(rng, 10),
						t: small(rng, 16),
					},
					5 => Op::Repair { w: small(rng, 4) },
					_ => Op::Serve { i: small(rng, 16) },
				},
			})
			.collect();
		Scenario {
			honest,
			hostile,
			hosted,
			lag,
			ops,
		}
	}
}

fn list(v: &[u8]) -> String {
	v.iter()
		.map(|x| x.to_string())
		.collect::<Vec<_>>()
		.join(":")
}

impl fmt::Display for Op {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Op::Add { w, at } => write!(f, "A{w}.{at}"),
			Op::Remove { w, at, target } => write!(f, "R{w}.{at}.{target}"),
			Op::Hostile {
				k,
				p,
				copies,
				fresh,
				drops,
			} => write!(f, "X{k}.{p}.{}.{fresh}.{}", list(copies), list(drops)),
			Op::HostileRecover { k, pair, pick } => write!(f, "Y{k}.{pair}.{pick}"),
			Op::Resolve { w, pref } => write!(f, "S{w}.{pref}"),
			Op::HonestRoot { w } => write!(f, "T{w}"),
			Op::HostileRoot { k, c } => write!(f, "Q{k}.{c}"),
			Op::Garbage { aid } => write!(f, "G{aid}"),
			Op::Fault { k, p, kind } => write!(f, "F{k}.{p}.{kind}"),
			Op::HostileRepair { k, p, t } => write!(f, "P{k}.{p}.{t}"),
			Op::Repair { w } => write!(f, "M{w}"),
			Op::Serve { i } => write!(f, "U{i}"),
		}
	}
}

impl fmt::Display for Scenario {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "h{}m{}", self.honest, self.hostile)?;
		if self.hosted {
			write!(f, "H")?;
			if self.lag > 0 {
				write!(f, "{}", self.lag)?;
			}
		}
		for op in &self.ops {
			write!(f, ";{op}")?;
		}
		Ok(())
	}
}

impl FromStr for Scenario {
	type Err = String;

	fn from_str(s: &str) -> Result<Self, String> {
		let mut parts = s.trim().split(';');
		let head = parts.next().ok_or("empty")?;
		let (head, hosted, lag) = match head.split_once('H') {
			Some((rest, "")) => (rest, true, 0),
			Some((rest, lag)) => (
				rest,
				true,
				lag.parse::<u8>().map_err(|e| format!("{lag}: {e}"))?,
			),
			None => (head, false, 0),
		};
		let (h, m) = head
			.strip_prefix('h')
			.and_then(|r| r.split_once('m'))
			.ok_or("header must look like h2m1")?;
		let num = |x: &str| x.parse::<u8>().map_err(|e| format!("{x}: {e}"));
		let nums = |x: &str| -> Result<Vec<u8>, String> {
			if x.is_empty() {
				Ok(Vec::new())
			} else {
				x.split(':').map(num).collect()
			}
		};
		let mut ops = Vec::new();
		for p in parts {
			let (tag, rest) = p.split_at(1);
			let f: Vec<&str> = rest.split('.').collect();
			let need = |n: usize| {
				if f.len() == n {
					Ok(())
				} else {
					Err(format!("{p}: expected {n} fields"))
				}
			};
			ops.push(match tag {
				"A" => {
					need(2)?;
					Op::Add {
						w: num(f[0])?,
						at: num(f[1])?,
					}
				}
				"R" => {
					need(3)?;
					Op::Remove {
						w: num(f[0])?,
						at: num(f[1])?,
						target: num(f[2])?,
					}
				}
				"X" => {
					need(5)?;
					Op::Hostile {
						k: num(f[0])?,
						p: num(f[1])?,
						copies: nums(f[2])?,
						fresh: num(f[3])?,
						drops: nums(f[4])?,
					}
				}
				"Y" => {
					need(3)?;
					Op::HostileRecover {
						k: num(f[0])?,
						pair: num(f[1])?,
						pick: num(f[2])?,
					}
				}
				"S" => {
					need(2)?;
					Op::Resolve {
						w: num(f[0])?,
						pref: num(f[1])?,
					}
				}
				"T" => {
					need(1)?;
					Op::HonestRoot { w: num(f[0])? }
				}
				"Q" => {
					need(2)?;
					Op::HostileRoot {
						k: num(f[0])?,
						c: num(f[1])?,
					}
				}
				"G" => {
					need(1)?;
					Op::Garbage { aid: num(f[0])? }
				}
				"F" => {
					need(3)?;
					Op::Fault {
						k: num(f[0])?,
						p: num(f[1])?,
						kind: num(f[2])?,
					}
				}
				"P" => {
					need(3)?;
					Op::HostileRepair {
						k: num(f[0])?,
						p: num(f[1])?,
						t: num(f[2])?,
					}
				}
				"M" => {
					need(1)?;
					Op::Repair { w: num(f[0])? }
				}
				"U" => {
					need(1)?;
					Op::Serve { i: num(f[0])? }
				}
				_ => return Err(format!("unknown op {p}")),
			});
		}
		Ok(Scenario {
			honest: num(h)?,
			hostile: num(m)?,
			hosted,
			lag,
			ops,
		})
	}
}
