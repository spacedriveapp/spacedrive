//! # Fork state
//!
//! Which valid versions count as cited, which segments recoveries resolve,
//! and whether a reader is frozen. A reader is unforked when the cited valid
//! versions outside every resolved set form one chain; the top of that chain
//! is the version it reads and writes under.

use std::collections::BTreeSet;

use crate::model::{Hash, Root};
use crate::rules::Judge;

/// Citation input 2: a root cites a version when its signature checks
/// against the author's key as listed in that version itself.
pub fn root_signature_checks(judge: &Judge, r: &Root) -> bool {
	judge.is_valid(r.cites)
		&& judge
			.world
			.get(r.cites)
			.and_then(|v| v.entry(r.author))
			.map(|e| e.sign)
			== Some(r.signed_with)
}

#[derive(Clone, Debug)]
pub struct ForkState {
	/// Valid versions that count as cited, ancestors included.
	pub citable: BTreeSet<Hash>,
	/// Citable versions outside every recovery's resolved set.
	pub open: BTreeSet<Hash>,
	/// Maximal versions of `open`.
	pub tips: Vec<Hash>,
}

impl ForkState {
	pub fn compute(judge: &Judge) -> Self {
		let w = judge.world;
		let sighted: Vec<Hash> = w
			.sighted
			.iter()
			.copied()
			.filter(|h| judge.is_valid(*h))
			.collect();
		// On a hosted backend a copy counts as cited by a root, a recovery or
		// a child only if it was committed or is on a sighted head's walk.
		let walk: BTreeSet<Hash> = sighted.iter().flat_map(|h| w.line(*h)).collect();
		let gate = |h: Hash| !w.hosted || w.committed.contains_key(&h) || walk.contains(&h);
		let mut stack = sighted.clone();
		for (_, r) in w.roots() {
			if root_signature_checks(judge, r) && gate(r.cites) {
				stack.push(r.cites);
			}
		}
		let mut citable = BTreeSet::new();
		while let Some(h) = stack.pop() {
			if !judge.is_valid(h) || !citable.insert(h) {
				continue;
			}
			let v = w.get(h).expect("valid implies held");
			if let Some(p) = v.parent {
				if gate(h) {
					stack.push(p);
				}
			}
			if let Some([a, b]) = v.recovers {
				for t in [a, b] {
					if gate(t) {
						stack.push(t);
					}
				}
			}
		}
		let mut resolved = BTreeSet::new();
		for &h in &citable {
			if let Some(shape) = judge.shape_of(h) {
				resolved.extend(w.segment(shape.c, shape.a));
				resolved.extend(w.segment(shape.c, shape.b));
			}
		}
		let open: BTreeSet<Hash> = citable.difference(&resolved).copied().collect();
		let tips = open
			.iter()
			.copied()
			.filter(|&h| !open.iter().any(|&o| w.is_ancestor(h, o)))
			.collect();
		ForkState {
			citable,
			open,
			tips,
		}
	}

	pub fn forked(&self) -> bool {
		self.tips.len() > 1
	}

	/// The version an unforked reader reads and writes under.
	pub fn current(&self) -> Option<Hash> {
		match self.tips.as_slice() {
			[one] => Some(*one),
			_ => None,
		}
	}

	/// Tip pairs in the writer's order: common ancestor number, its hash,
	/// lower tip hash, higher tip hash.
	pub fn pairs(&self, judge: &Judge) -> Vec<(Hash, Hash)> {
		let w = judge.world;
		let mut keyed = Vec::new();
		for (i, &x) in self.tips.iter().enumerate() {
			for &y in &self.tips[i + 1..] {
				let (a, b) = if x < y { (x, y) } else { (y, x) };
				let Some(c) = w.nearest_common_ancestor(a, b) else {
					continue;
				};
				keyed.push(((w.get(c).unwrap().number, c, a, b), (a, b)));
			}
		}
		keyed.sort();
		keyed.into_iter().map(|(_, p)| p).collect()
	}
}
