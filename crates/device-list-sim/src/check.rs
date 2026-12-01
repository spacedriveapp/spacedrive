//! # Invariants and claims
//!
//! The four invariants every run must keep, and the rev 13 claims the
//! simulator tests. A broken invariant under the spec's own rules is a
//! security finding. A broken claim is an open item.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::fork::ForkState;
use crate::model::{DeviceId, Hash, KeyId, World};
use crate::roots::root_accepted;
use crate::rules::{introductions, Judge};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
	/// Invariant 1: a key an honest device removed is listed by a valid
	/// version whose line holds or resolves that removal.
	RevokedListed,
	/// Invariant 2: the version an unforked reader reads under lists a key
	/// that an earlier current version had revoked.
	RevocationUndone,
	/// Invariants 1 and 2 for roots: an unforked reader accepts a root signed
	/// with a revoked key above the revoking version's `root_basis`.
	RevokedRootAccepted,
	/// Invariant 3: a verdict changed after more objects arrived.
	VerdictSplit,
	/// Invariant 4: the drive stayed frozen although an honest device could
	/// have signed a recovery for some pair.
	Wedged,
	/// Rule 3: the high-water mark sits above the version an unforked reader
	/// reads under, so the reader refuses that head as a rollback.
	MarkAboveHead,
	/// The new-incarnation reference list could be a version that lists a key
	/// the current version revoked.
	ReferenceRevoked,
	/// A recovery built by an honest writer was not valid.
	HonestRecoveryInvalid,
	/// Rev 13 claim (Recovery item 5): a device that a signer outside X
	/// introduced on the chosen branch is never excluded.
	ClosureBound,
	/// Known rev 14 cost, not a violation: a removed key copied an honest
	/// device's entry onto its own branch and removed it there, so the union
	/// drops that device from the recovery and a signer outside X must add it
	/// again.
	CopyRemoveEviction,
	/// Rev 13 claim: the closure never reaches a device listed in C.
	ReachBack,
}

impl Kind {
	pub fn is_security(self) -> bool {
		matches!(
			self,
			Kind::RevokedListed
				| Kind::RevocationUndone
				| Kind::RevokedRootAccepted
				| Kind::VerdictSplit
				| Kind::Wedged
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
	let bases = revoked_bases(judge, y);
	(
		bases.keys().map(|(id, _)| *id).collect(),
		bases.keys().map(|(_, k)| *k).collect(),
	)
}

/// As [`revoked_for`], keyed by (id, signing key), with the lowest
/// `root_basis.version` among the honest removals of that entry.
pub fn revoked_bases(judge: &Judge, y: Hash) -> BTreeMap<(DeviceId, KeyId), u32> {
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
	let mut out: BTreeMap<(DeviceId, KeyId), u32> = BTreeMap::new();
	for z in scope {
		if !w.honest.contains(&z) {
			continue;
		}
		let v = w.get(z).unwrap();
		let basis = v.root_basis.map(|b| b.version).unwrap_or(0);
		if let Some(p) = v.parent.and_then(|p| w.get(p)) {
			for e in v.dropped_from(p) {
				let b = out.entry((e.id, e.sign)).or_insert(basis);
				*b = (*b).min(basis);
			}
		}
	}
	out
}

/// Invariant 2 for roots: an unforked reader never accepts a root signed
/// with a key an honest device revoked, above that removal's root basis.
pub fn check_roots(judge: &Judge, fs: &ForkState, step: usize, out: &mut Vec<Violation>) {
	let Some(cur) = fs.current() else {
		return;
	};
	let bases = revoked_bases(judge, cur);
	for (h, r) in judge.world.roots() {
		let Some(b) = bases
			.iter()
			.filter(|((_, k), _)| *k == r.signed_with)
			.map(|(_, b)| *b)
			.min()
		else {
			continue;
		};
		if r.number > b && root_accepted(judge, fs, h) == Some(true) {
			out.push(Violation {
				kind: Kind::RevokedRootAccepted,
				step,
				detail: format!(
					"root {} ({:016x}) by {} accepted above root_basis {b}",
					r.number, h, r.author
				),
			});
		}
	}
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
	check_roots(judge, fs, step, out);
	if let Some(cur) = fs.current() {
		let m = mark(judge, fs);
		let n = w.get(cur).unwrap().number;
		if m > n {
			out.push(Violation {
				kind: Kind::MarkAboveHead,
				step,
				detail: format!("mark {m} above the current version {n} ({cur:016x})"),
			});
		}
		let (ids, keys) = revoked_for(judge, cur);
		for r in reference(judge, fs) {
			let hit = lists_any(w, r, &ids, &keys);
			if !hit.is_empty() {
				out.push(Violation {
					kind: Kind::ReferenceRevoked,
					step,
					detail: format!("reference candidate {r:016x} lists revoked {hit:?}"),
				});
			}
		}
	}
}

/// The valid versions the reader has verified: cited ones under O-10,
/// otherwise every version reached from a head, a root or a rejected
/// recovery's or repair's references.
pub fn verified(judge: &Judge, fs: &ForkState) -> BTreeSet<Hash> {
	let w = judge.world;
	if judge.rules.mark_from_citations {
		return fs.citable.clone();
	}
	let mut stack: Vec<Hash> = w.sighted.iter().copied().chain(w.list_head).collect();
	stack.extend(w.roots().map(|(_, r)| r.cites));
	let mut seen = BTreeSet::new();
	let mut out = BTreeSet::new();
	while let Some(h) = stack.pop() {
		if !seen.insert(h) {
			continue;
		}
		let Some(v) = w.get(h) else { continue };
		if judge.is_valid(h) {
			out.insert(h);
		}
		stack.extend(v.parent);
		stack.extend(v.recovers.into_iter().flatten());
		stack.extend(v.repairs);
	}
	out
}

/// The new-incarnation reference list candidates: every verified version at
/// the highest number. Rev 13 does not say which wins a tie.
pub fn reference(judge: &Judge, fs: &ForkState) -> Vec<Hash> {
	let w = judge.world;
	let set = verified(judge, fs);
	let top = mark(judge, fs);
	set.into_iter()
		.filter(|h| w.get(*h).map(|v| v.number) == Some(top))
		.collect()
}

/// The rule 3 high-water mark: the highest number the reader has verified.
/// Read word for word, rev 13 counts the tips of a recovery or the target of
/// a repair it rejected; under O-10 only cited versions count.
pub fn mark(judge: &Judge, fs: &ForkState) -> u32 {
	let w = judge.world;
	verified(judge, fs)
		.iter()
		.filter_map(|h| w.get(*h).map(|v| v.number))
		.max()
		.unwrap_or(0)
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
		if vr.lists(e.id) {
			continue;
		}
		// A device in the union whose every removal was of an entry a member
		// of X added is the copy-and-remove eviction: rev 14 accepts it as a
		// denial-only cost and records it. A listed device outside X can remove
		// anyone, so any other union device is not checked.
		if shape.union.contains(&e.id) {
			if shape.union_via_x.contains(&e.id) {
				out.push(Violation {
					kind: Kind::CopyRemoveEviction,
					step,
					detail: format!(
						"recovery {:016x} (v{}) drops device {}, whose only removals were of entries a member of X added",
						r, vr.number, e.id
					),
				});
			}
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
