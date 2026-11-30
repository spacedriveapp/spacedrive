//! # Fork state
//!
//! Which valid versions count as cited, which segments recoveries resolve,
//! and whether a reader is frozen. A reader is unforked when the cited valid
//! versions outside every resolved set form one chain; the top of that chain
//! is the version it reads and writes under.

use std::collections::BTreeSet;

use crate::model::Hash;
use crate::rules::Judge;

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
		let mut citable = BTreeSet::new();
		let mut stack: Vec<Hash> = w
			.cited
			.iter()
			.copied()
			.filter(|h| judge.is_valid(*h))
			.collect();
		while let Some(h) = stack.pop() {
			if !citable.insert(h) {
				continue;
			}
			let v = w.get(h).expect("valid implies held");
			if let Some(p) = v.parent {
				stack.push(p);
			}
			if let Some([a, b]) = v.recovers {
				stack.push(a);
				stack.push(b);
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
