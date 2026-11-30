//! # Root acceptance
//!
//! Whether an unforked reader accepts a root record, judged on the device
//! list rules alone: the cited version, the author's key in it, the position
//! of the cited version on the chosen chain (the chosen-chain test inside a
//! recovery's scope), and the removal window that `root_basis` sets
//! (root reader rule 8). Tree contents, epochs and `supersedes` repair are
//! outside the simulator.
//!
//! ```rust
//! use sd_device_list_sim::fork::ForkState;
//! use sd_device_list_sim::roots::root_accepted;
//! use sd_device_list_sim::rules::Judge;
//! use sd_device_list_sim::{Builder, Rules};
//!
//! let (mut b, v1) = Builder::new(&[0, 1]);
//! let r = b.root(0, v1);
//! let judge = Judge::new(&b.world, Rules::PROPOSED);
//! let fs = ForkState::compute(&judge);
//! assert!(root_accepted(&judge, &fs, r).unwrap());
//! ```

use std::collections::BTreeSet;

use crate::fork::ForkState;
use crate::model::{DeviceId, Hash};
use crate::rules::Judge;

/// The recoveries on `line`, each with its F0 and resolved set.
fn recoveries_on(judge: &Judge, line: &[Hash]) -> Vec<(Hash, u32, BTreeSet<Hash>)> {
	let w = judge.world;
	let mut out = Vec::new();
	for &x in line {
		let Some(shape) = judge.shape_of(x) else {
			continue;
		};
		let f0 = w.get(shape.c).unwrap().number + 1;
		let mut set: BTreeSet<Hash> = BTreeSet::new();
		let mut queue = vec![x];
		while let Some(r) = queue.pop() {
			let Some(s) = judge.shape_of(r) else { continue };
			for y in w.segment(s.c, s.a).into_iter().chain(w.segment(s.c, s.b)) {
				if set.insert(y) && w.get(y).and_then(|v| v.recovers).is_some() {
					queue.push(y);
				}
			}
		}
		out.push((x, f0, set));
	}
	out
}

/// `None` while the reader is forked (root verdicts wait), otherwise whether
/// the root is accepted under the line the reader reads.
pub fn root_accepted(judge: &Judge, fs: &ForkState, root: Hash) -> Option<bool> {
	let w = judge.world;
	let r = w.root(root)?;
	let cur = fs.current()?;
	// Root reader, Cross-head ordering item 5: a root on an invalid head must
	// carry `supersedes` naming it.
	if let Some(p) = r.prior.filter(|_| r.supersedes.is_none()) {
		if root_accepted(judge, fs, p) == Some(false) {
			return Some(false);
		}
	}
	if r.supersedes.is_some_and(|s| Some(s) != r.prior) {
		return Some(false);
	}
	let Some(cited) = w.get(r.cites).filter(|_| judge.is_valid(r.cites)) else {
		return Some(false);
	};
	if cited.entry(r.author).map(|e| e.sign) != Some(r.signed_with) {
		return Some(false);
	}
	let line = w.line(cur);
	let on_line = |n: u32| {
		line.iter()
			.copied()
			.find(|h| w.get(*h).unwrap().number == n)
	};
	let recs = recoveries_on(judge, &line);
	let v = r.cites_number;
	if v != cited.number {
		return Some(false);
	}
	let in_scope: Vec<&(Hash, u32, BTreeSet<Hash>)> = recs
		.iter()
		.filter(|(rh, f0, _)| *f0 <= v && v < w.get(*rh).unwrap().number)
		.collect();
	if line.contains(&r.cites) {
	} else if in_scope.iter().any(|(_, _, set)| set.contains(&r.cites)) {
		let Some(cv) = on_line(v) else {
			return Some(false);
		};
		if w.get(cv).unwrap().entry(r.author) != cited.entry(r.author) {
			return Some(false);
		}
	} else {
		return Some(false);
	}
	match removal_basis(judge, &line, &recs, r.author, v) {
		Some(b) => Some(r.number <= b),
		None => Some(true),
	}
}

/// The lowest `root_basis.version` among the verified versions that removed
/// `author` above number `v`: the chosen line and the resolved set of every
/// recovery on it. Rule 8 counts any verified removal, so a removal made after
/// the fork on the discarded branch bounds a pre-fork root too.
fn removal_basis(
	judge: &Judge,
	line: &[Hash],
	in_scope: &[(Hash, u32, BTreeSet<Hash>)],
	author: DeviceId,
	v: u32,
) -> Option<u32> {
	let w = judge.world;
	let mut candidates: Vec<Hash> = line.to_vec();
	for (_, _, set) in in_scope {
		candidates.extend(set.iter().copied());
	}
	candidates
		.into_iter()
		.filter_map(|y| {
			let vy = w.get(y)?;
			let p = w.get(vy.parent?)?;
			let drops = p.lists(author) && !vy.lists(author);
			(drops && vy.number > v).then(|| vy.root_basis.map(|b| b.version).unwrap_or(0))
		})
		.min()
}
