//! # Shrinking
//!
//! Greedy delta debugging over a failing scenario: drop operations, then
//! lower every parameter, then shrink the starting device counts, keeping each
//! change only while the same kind of failure still occurs. The result prints
//! as a scenario string that `Scenario::from_str` replays exactly.

use crate::check::Kind;
use crate::rules::Rules;
use crate::scenario::{Op, Scenario, Sim};

pub fn fails(rules: Rules, sc: &Scenario, kind: Kind) -> bool {
	Sim::run(rules, sc).first(kind).is_some()
}

pub fn shrink(rules: Rules, sc: &Scenario, kind: Kind) -> Scenario {
	let mut best = sc.clone();
	loop {
		let before = best.clone();
		let mut i = best.ops.len();
		while i > 0 {
			i -= 1;
			let mut cand = best.clone();
			cand.ops.remove(i);
			if fails(rules, &cand, kind) {
				best = cand;
			}
		}
		for i in 0..best.ops.len() {
			for cand_op in smaller(&best.ops[i]) {
				let mut cand = best.clone();
				cand.ops[i] = cand_op;
				if fails(rules, &cand, kind) {
					best = cand;
					break;
				}
			}
		}
		if best.hosted {
			for cand in [
				Scenario {
					hosted: false,
					lag: 0,
					..best.clone()
				},
				Scenario {
					lag: 0,
					..best.clone()
				},
			] {
				if cand != best && fails(rules, &cand, kind) {
					best = cand;
					break;
				}
			}
		}
		for (h, m) in [
			(best.honest.saturating_sub(1), best.hostile),
			(best.honest, best.hostile.saturating_sub(1)),
		] {
			if h == 0 || (h, m) == (best.honest, best.hostile) {
				continue;
			}
			let cand = Scenario {
				honest: h,
				hostile: m,
				hosted: best.hosted,
				lag: best.lag,
				ops: best.ops.clone(),
			};
			if fails(rules, &cand, kind) {
				best = cand;
			}
		}
		if best == before {
			return best;
		}
	}
}

fn lower(x: u8) -> Vec<u8> {
	let mut out = Vec::new();
	if x > 0 {
		out.push(0);
	}
	if x > 1 {
		out.push(x / 2);
		out.push(x - 1);
	}
	out
}

fn shorter(v: &[u8]) -> Vec<Vec<u8>> {
	let mut out = Vec::new();
	for i in 0..v.len() {
		let mut c = v.to_vec();
		c.remove(i);
		out.push(c);
	}
	for i in 0..v.len() {
		for l in lower(v[i]) {
			let mut c = v.to_vec();
			c[i] = l;
			out.push(c);
		}
	}
	out
}

/// Candidate replacements for one operation, each strictly simpler.
fn smaller(op: &Op) -> Vec<Op> {
	let mut out = Vec::new();
	match op {
		Op::Add { w, at } => {
			out.extend(lower(*w).into_iter().map(|w| Op::Add { w, at: *at }));
			out.extend(lower(*at).into_iter().map(|at| Op::Add { w: *w, at }));
		}
		Op::Remove { w, at, target } => {
			for w2 in lower(*w) {
				out.push(Op::Remove {
					w: w2,
					at: *at,
					target: *target,
				});
			}
			for at2 in lower(*at) {
				out.push(Op::Remove {
					w: *w,
					at: at2,
					target: *target,
				});
			}
			for t2 in lower(*target) {
				out.push(Op::Remove {
					w: *w,
					at: *at,
					target: t2,
				});
			}
		}
		Op::Hostile {
			k,
			p,
			copies,
			fresh,
			drops,
		} => {
			let mk = |k, p, copies: Vec<u8>, fresh, drops: Vec<u8>| Op::Hostile {
				k,
				p,
				copies,
				fresh,
				drops,
			};
			for c in shorter(copies) {
				out.push(mk(*k, *p, c, *fresh, drops.clone()));
			}
			for d in shorter(drops) {
				out.push(mk(*k, *p, copies.clone(), *fresh, d));
			}
			for f in lower(*fresh) {
				out.push(mk(*k, *p, copies.clone(), f, drops.clone()));
			}
			for k2 in lower(*k) {
				out.push(mk(k2, *p, copies.clone(), *fresh, drops.clone()));
			}
			for p2 in lower(*p) {
				out.push(mk(*k, p2, copies.clone(), *fresh, drops.clone()));
			}
		}
		Op::HostileRecover { k, pair, pick } => {
			for k2 in lower(*k) {
				out.push(Op::HostileRecover {
					k: k2,
					pair: *pair,
					pick: *pick,
				});
			}
			for p2 in lower(*pair) {
				out.push(Op::HostileRecover {
					k: *k,
					pair: p2,
					pick: *pick,
				});
			}
			for p2 in lower(*pick) {
				out.push(Op::HostileRecover {
					k: *k,
					pair: *pair,
					pick: p2,
				});
			}
		}
		Op::Resolve { w, pref } => {
			out.extend(
				lower(*w)
					.into_iter()
					.map(|w| Op::Resolve { w, pref: *pref }),
			);
			out.extend(
				lower(*pref)
					.into_iter()
					.map(|pref| Op::Resolve { w: *w, pref }),
			);
		}
		Op::HonestRoot { w } => out.extend(lower(*w).into_iter().map(|w| Op::HonestRoot { w })),
		Op::HostileRoot { k, c } => {
			out.extend(lower(*k).into_iter().map(|k| Op::HostileRoot { k, c: *c }));
			out.extend(lower(*c).into_iter().map(|c| Op::HostileRoot { k: *k, c }));
		}
		Op::Garbage { aid } => out.extend(lower(*aid).into_iter().map(|aid| Op::Garbage { aid })),
		Op::Fault { k, p, kind } => {
			for (k2, p2, kind2) in lower3(*k, *p, *kind) {
				out.push(Op::Fault {
					k: k2,
					p: p2,
					kind: kind2,
				});
			}
		}
		Op::HostileRepair { k, p, t } => {
			for (k2, p2, t2) in lower3(*k, *p, *t) {
				out.push(Op::HostileRepair {
					k: k2,
					p: p2,
					t: t2,
				});
			}
		}
		Op::Repair { w } => out.extend(lower(*w).into_iter().map(|w| Op::Repair { w })),
		Op::Serve { i } => out.extend(lower(*i).into_iter().map(|i| Op::Serve { i })),
	}
	out
}

fn lower3(a: u8, b: u8, c: u8) -> Vec<(u8, u8, u8)> {
	let mut out: Vec<(u8, u8, u8)> = lower(a).into_iter().map(|x| (x, b, c)).collect();
	out.extend(lower(b).into_iter().map(|x| (a, x, c)));
	out.extend(lower(c).into_iter().map(|x| (a, b, x)));
	out
}
