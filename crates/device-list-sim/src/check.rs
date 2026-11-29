//! # Invariants and claims
//!
//! The four invariants every run must keep, and the rev 13 claims the
//! simulator tests. A broken invariant under the spec's own rules is a
//! security finding. A broken claim is an open item.

use std::collections::BTreeSet;
use std::fmt;

use crate::fork::ForkState;
use crate::model::{DeviceId, Hash, KeyId, World};
use crate::rules::{introductions, Judge};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
	/// Invariant 1: a key an honest device removed is listed by a valid
	/// version whose line holds or resolves that removal.
	RevokedListed,
	/// Invariant 2: the version an unforked reader reads under lists a key
	/// that an earlier current version had revoked.
	RevocationUndone,
	/// Invariant 3: a verdict changed after more objects arrived.
	VerdictSplit,
	/// Invariant 4: the drive stayed frozen although an honest device could
	/// have signed a recovery for some pair.
	Wedged,
	/// A recovery built by an honest writer was not valid.
	HonestRecoveryInvalid,
	/// Rev 13 claim (Recovery item 5): a device that a signer outside X
	/// introduced on the chosen branch is never excluded.
	ClosureBound,
	/// Rev 13 claim: the closure never reaches a device listed in C.
	ReachBack,
}

impl Kind {
	pub fn is_security(self) -> bool {
		matches!(
			self,
			Kind::RevokedListed | Kind::RevocationUndone | Kind::VerdictSplit | Kind::Wedged
		)
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
	pub kind: Kind,
	pub step: usize,
	pub detail: String,
}

impl fmt::Display for Violation {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:?} at step {}: {}", self.kind, self.step, self.detail)
	}
}

/// Ids and signing keys revoked by honest removals that `y` must honor: those
/// on `y`'s own line and those inside a segment resolved by a recovery on it.
pub fn revoked_for(judge: &Judge, y: Hash) -> (BTreeSet<DeviceId>, BTreeSet<KeyId>) {
	let w = judge.world;
	let mut scope: BTreeSet<Hash> = w.line(y).into_iter().collect();
	let mut queue: Vec<Hash> = scope.iter().copied().collect();
	while let Some(h) = queue.pop() {
		if let Some(shape) = judge.shape_of(h) {
			for x in w
				.segment(shape.c, shape.a)
				.into_iter()
				.chain(w.segment(shape.c, shape.b))
			{
				if scope.insert(x) {
					queue.push(x);
				}
			}
		}
	}
	let mut ids = BTreeSet::new();
	let mut keys = BTreeSet::new();
	for z in scope {
		if !w.honest.contains(&z) {
			continue;
		}
		let v = w.get(z).unwrap();
		if let Some(p) = v.parent.and_then(|p| w.get(p)) {
			for e in v.dropped_from(p) {
				ids.insert(e.id);
				keys.insert(e.sign);
			}
		}
	}
	(ids, keys)
}

pub fn lists_any(
	w: &World,
	y: Hash,
	ids: &BTreeSet<DeviceId>,
	keys: &BTreeSet<KeyId>,
) -> Vec<DeviceId> {
	w.get(y)
		.map(|v| {
			v.devices
				.iter()
				.filter(|e| ids.contains(&e.id) || keys.contains(&e.sign))
				.map(|e| e.id)
				.collect()
		})
		.unwrap_or_default()
}

/// Invariant 1 over every citable version, plus the rev 13 claims on every
/// citable recovery.
pub fn check_state(judge: &Judge, fs: &ForkState, step: usize, out: &mut Vec<Violation>) {
	let w = judge.world;
	for &y in &fs.citable {
		let (ids, keys) = revoked_for(judge, y);
		let hit = lists_any(w, y, &ids, &keys);
		if !hit.is_empty() {
			out.push(Violation {
				kind: Kind::RevokedListed,
				step,
				detail: format!(
					"version {} ({:016x}) lists revoked {:?}",
					w.get(y).unwrap().number,
					y,
					hit
				),
			});
		}
		check_claims(judge, y, step, out);
	}
}

fn check_claims(judge: &Judge, r: Hash, step: usize, out: &mut Vec<Violation>) {
	let w = judge.world;
	let Some(shape) = judge.shape_of(r) else {
		return;
	};
	let vc = w.get(shape.c).unwrap();
	let vt = w.get(shape.t).unwrap();
	let vr = w.get(r).unwrap();
	let t_intro = introductions(w, vc, &w.segment(shape.c, shape.t));
	for e in &vt.devices {
		if vr.lists(e.id) || shape.union.contains(&e.id) {
			continue;
		}
		if vc.entry(e.id) == Some(e) {
			out.push(Violation {
				kind: Kind::ReachBack,
				step,
				detail: format!("recovery {:016x} drops device {} listed in C", r, e.id),
			});
			continue;
		}
		if let Some((_, _, author)) = t_intro.iter().find(|(id, _, _)| *id == e.id) {
			if !shape.excluded.contains_key(author) {
				out.push(Violation {
					kind: Kind::ClosureBound,
					step,
					detail: format!(
						"recovery {:016x} (v{}) drops device {}, introduced on the chosen branch by {} who is outside X",
						r, vr.number, e.id, author
					),
				});
			}
		}
	}
}
