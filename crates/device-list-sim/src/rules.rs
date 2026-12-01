//! # Reader rules
//!
//! Verdicts on device list versions under the frozen format rules: signature
//! (rule 1), parent (rule 2), key and removed-id checks on the version's own
//! parent line (rule 5), exact numbering and position (rule 6), and the
//! recovery items. Chain repair is not modeled yet.
//!
//! Two places in the recovery membership rule admit more than one reading, so
//! they are switches on [`Rules`]. The simulator runs every combination and
//! reports which ones keep the invariants.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::model::{DeviceId, Entry, Hash, KeyId, Version, World};

/// How the recovery's union of removals is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnionRule {
	/// A device listed in `C` whose entry is missing or changed at either tip.
	TipAgainstC,
	/// The above, plus every id any version on either named segment dropped
	/// from its own parent, including ids added and removed above `C`.
	EverySegmentRemoval,
	/// The above over the whole resolved set: the two segments plus every
	/// segment a recovery inside them resolved, and the excluded set of each
	/// such recovery.
	ResolvedSet,
}

/// Which named branches decide the closure step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClosureRule {
	/// Rev 13 as written: the lowest listing on either branch.
	EitherBranch,
	/// Fix option: the lowest listing on the chosen parent's branch only.
	ChosenBranch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rules {
	pub union: UnionRule,
	pub closure: ClosureRule,
	/// Treat every recovery's excluded set as removed on the recovery's line,
	/// so rule 5 also bars a descendant from listing an id the recovery
	/// excluded but its parent never listed. Rev 13 does not do this.
	pub excluded_joins_line: bool,
	/// Writer side: sign the lowest-key pair this writer is eligible for,
	/// instead of the lowest-key pair only.
	pub writer_first_eligible: bool,
	/// O-13: rule 5 also counts the version's own removals, so one version
	/// cannot remove an id and list its key under a new id. Not enumerated by
	/// `all`; directed tests set it.
	pub rule5_own_removals: bool,
	/// Rev 14 amendment: the union counts a removal only when the removed
	/// entry was listed in C or was added by a signer outside X, so a removed
	/// key cannot copy an honest device onto its own branch and remove it
	/// there to evict it.
	pub union_skips_x_additions: bool,
	/// Rule 5 on a recovery's line also counts every removal anywhere in its
	/// resolved set of a device the recovery does not list, whoever added it.
	/// Keeps the amended union from opening a re-list of a key an honest
	/// device revoked after a member of X added it.
	pub rule5_counts_resolved_removals: bool,
	/// O-10: the rule 3 high-water mark counts only cited versions, never a
	/// version reached only while judging a rejected recovery or repair. Not
	/// enumerated by `all`.
	pub mark_from_citations: bool,
}

impl Default for Rules {
	fn default() -> Self {
		Rules::REV14
	}
}

impl Rules {
	/// Rev 13 read word for word: union compares each tip with `C`.
	pub const REV13_LITERAL: Rules = Rules {
		union: UnionRule::TipAgainstC,
		closure: ClosureRule::EitherBranch,
		excluded_joins_line: false,
		writer_first_eligible: false,
		rule5_own_removals: false,
		union_skips_x_additions: false,
		rule5_counts_resolved_removals: false,
		mark_from_citations: false,
	};
	/// Rev 13 with the union read as every removal on either segment.
	pub const REV13_SEGMENT: Rules = Rules {
		union: UnionRule::EverySegmentRemoval,
		closure: ClosureRule::EitherBranch,
		excluded_joins_line: false,
		writer_first_eligible: false,
		rule5_own_removals: false,
		union_skips_x_additions: false,
		rule5_counts_resolved_removals: false,
		mark_from_citations: false,
	};

	/// Rev 14, the default: union over the whole resolved set that counts a
	/// removal only when the entry was in C or a signer outside X added it,
	/// closure on the chosen branch, the excluded set and every resolved
	/// removal of a device the recovery does not list join the recovery's
	/// line for rule 5, and writers sign the lowest-key pair they are
	/// eligible for.
	pub const REV14: Rules = Rules {
		union: UnionRule::ResolvedSet,
		closure: ClosureRule::ChosenBranch,
		excluded_joins_line: true,
		writer_first_eligible: true,
		rule5_own_removals: false,
		union_skips_x_additions: true,
		rule5_counts_resolved_removals: true,
		mark_from_citations: false,
	};

	/// Rev 14 as first adopted, before Jamie's union amendment.
	pub const REV14_UNAMENDED: Rules = Rules {
		union_skips_x_additions: false,
		rule5_counts_resolved_removals: false,
		..Rules::REV14
	};

	/// Jamie's union filter without the rule 5 clause, which re-lists a key
	/// an honest device revoked after a member of X added it.
	pub const REV14_FILTER_ONLY: Rules = Rules {
		rule5_counts_resolved_removals: false,
		..Rules::REV14
	};

	/// Rev 14 plus the O-10 mark and the O-13 rule 5 reading.
	pub const REV14_OPEN_ITEMS: Rules = Rules {
		rule5_own_removals: true,
		mark_from_citations: true,
		..Rules::REV14
	};

	/// Every combination of the four enumerated switches, indexed
	/// `union * 8 + closure * 4 + excluded_joins_line * 2 +
	/// writer_first_eligible`, then `REV14_OPEN_ITEMS` at index 24.
	pub fn all() -> Vec<Rules> {
		let mut out = Vec::new();
		for union in [
			UnionRule::TipAgainstC,
			UnionRule::EverySegmentRemoval,
			UnionRule::ResolvedSet,
		] {
			for closure in [ClosureRule::EitherBranch, ClosureRule::ChosenBranch] {
				for excluded_joins_line in [false, true] {
					for writer_first_eligible in [false, true] {
						out.push(Rules {
							union,
							closure,
							excluded_joins_line,
							writer_first_eligible,
							rule5_own_removals: false,
							union_skips_x_additions: false,
							rule5_counts_resolved_removals: false,
							mark_from_citations: false,
						});
					}
				}
			}
		}
		out.push(Rules::REV14_OPEN_ITEMS);
		out
	}

	pub fn label(&self) -> String {
		let mut s = format!(
			"union={:?} closure={:?} excluded_joins_line={} writer_first_eligible={}",
			self.union, self.closure, self.excluded_joins_line, self.writer_first_eligible
		);
		if self.rule5_own_removals {
			s.push_str(" rule5_own_removals");
		}
		if self.union_skips_x_additions {
			s.push_str(" union_skips_x_additions");
		}
		if self.rule5_counts_resolved_removals {
			s.push_str(" rule5_counts_resolved_removals");
		}
		if self.mark_from_citations {
			s.push_str(" mark_from_citations");
		}
		s
	}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
	Valid,
	Fault(&'static str),
	/// The parent or a named tip is not held yet.
	NoVerdict,
}

/// What a chain repair's target is, judged against the repair's parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairTarget {
	/// Category (i): a child of the parent that is a chain fault.
	FaultyChild,
	/// Category (ii): anything that is not a child of the parent.
	NotAChild,
	/// A valid child: no repair may name it.
	ValidChild,
	/// The target or the parent has no verdict yet.
	Pending,
}

/// Ids and signing keys removed on one line.
#[derive(Clone, Debug, Default)]
pub struct Removed {
	pub ids: BTreeMap<DeviceId, KeyId>,
	pub keys: BTreeSet<KeyId>,
}

impl Removed {
	fn add(&mut self, e: &Entry) {
		self.ids.entry(e.id).or_insert(e.sign);
		self.keys.insert(e.sign);
	}
}

/// The parts of a recovery that every reader derives from its two tips.
#[derive(Clone, Debug)]
pub struct RecoveryShape {
	pub c: Hash,
	pub a: Hash,
	pub b: Hash,
	pub t: Hash,
	pub union: BTreeSet<DeviceId>,
	/// The excluded set X, with every entry seen for each id.
	pub excluded: BTreeMap<DeviceId, BTreeSet<Entry>>,
	/// What rule 5 counts as removed on the recovery's line.
	pub line_bars: BTreeMap<DeviceId, BTreeSet<Entry>>,
	/// Devices whose only removals in the resolved set were of an entry a
	/// member of the base excluded set added: the copy-and-remove eviction.
	pub union_via_x: BTreeSet<DeviceId>,
	pub devices: Vec<Entry>,
}

/// Verdicts over one snapshot of the world, memoized.
pub struct Judge<'w> {
	pub world: &'w World,
	pub rules: Rules,
	memo: RefCell<HashMap<Hash, Verdict>>,
}

impl<'w> Judge<'w> {
	pub fn new(world: &'w World, rules: Rules) -> Self {
		Judge {
			world,
			rules,
			memo: RefCell::new(HashMap::new()),
		}
	}

	pub fn is_valid(&self, h: Hash) -> bool {
		self.verdict(h) == Verdict::Valid
	}

	pub fn verdict(&self, h: Hash) -> Verdict {
		if let Some(v) = self.memo.borrow().get(&h) {
			return v.clone();
		}
		// A cycle of parent names can only come from a fabricated object.
		self.memo.borrow_mut().insert(h, Verdict::NoVerdict);
		let v = self.compute(h);
		self.memo.borrow_mut().insert(h, v.clone());
		v
	}

	fn compute(&self, h: Hash) -> Verdict {
		let Some(v) = self.world.get(h) else {
			return Verdict::NoVerdict;
		};
		let Some(ph) = v.parent else {
			let ok = v.number == 1
				&& v.aad == 1
				&& v.recovers.is_none()
				&& v.repairs.is_none()
				&& v.entry(v.author).map(|e| e.sign) == Some(v.signed_with)
				&& unique_keys(&v.devices);
			return if ok {
				Verdict::Valid
			} else {
				Verdict::Fault("bad version 1")
			};
		};
		let Some(parent) = self.world.get(ph) else {
			return Verdict::NoVerdict;
		};
		match self.verdict(ph) {
			Verdict::Valid => {}
			Verdict::NoVerdict => return Verdict::NoVerdict,
			Verdict::Fault(_) => return Verdict::Fault("parent is a chain fault"),
		}
		if v.aad != parent.number + 1 {
			// It opens only under a number some other held valid version gives.
			let opens_elsewhere = self
				.world
				.versions()
				.any(|(x, xv)| x != h && xv.number + 1 == v.aad && self.is_valid(x));
			return if opens_elsewhere {
				Verdict::Fault("rule 6(b): opened under a number its parent does not give")
			} else {
				Verdict::NoVerdict
			};
		}
		if v.recovers.is_some() && v.repairs.is_some() {
			return Verdict::Fault("carries both recovers and repairs");
		}
		if v.recovers.is_some() {
			return self.check_recovery(h, v);
		}
		if parent.entry(v.author).map(|e| e.sign) != Some(v.signed_with) {
			return Verdict::Fault("rule 1: signer not listed in parent");
		}
		if let Some(target) = v.repairs {
			return self.check_repair(v, ph, parent, target);
		}
		if v.number != parent.number + 1 {
			return Verdict::Fault("rule 6: number");
		}
		self.rule5(v, parent, &self.line_removed(ph))
	}

	/// The repair target's category against the repair's own parent `vh`.
	pub fn repair_category(&self, vh: Hash, target: Hash) -> RepairTarget {
		if !self.world.held(target) {
			return RepairTarget::Pending;
		}
		let Some(v) = self.world.get(vh) else {
			return RepairTarget::Pending;
		};
		let Some(t) = self.world.get(target) else {
			return RepairTarget::NotAChild;
		};
		if t.aad != v.number + 1 || t.parent != Some(vh) {
			return RepairTarget::NotAChild;
		}
		match self.verdict(target) {
			Verdict::Valid => RepairTarget::ValidChild,
			Verdict::Fault(_) => RepairTarget::FaultyChild,
			Verdict::NoVerdict => RepairTarget::Pending,
		}
	}

	fn check_repair(&self, r: &Version, vh: Hash, v: &Version, target: Hash) -> Verdict {
		let cat = match self.repair_category(vh, target) {
			RepairTarget::Pending => return Verdict::NoVerdict,
			RepairTarget::ValidChild => {
				return Verdict::Fault("repair: target is a valid child of its parent")
			}
			RepairTarget::FaultyChild => true,
			RepairTarget::NotAChild => false,
		};
		let n_pos = if cat { v.number + 1 } else { v.number };
		if r.number != v.number.max(n_pos) + 1 {
			return Verdict::Fault("repair: number");
		}
		let attributed = if cat {
			let key = self.world.get(target).unwrap().signed_with;
			v.devices.iter().find(|e| e.sign == key).map(|e| e.id)
		} else {
			None
		};
		let expected: Vec<Entry> = v
			.devices
			.iter()
			.filter(|e| Some(e.id) != attributed)
			.copied()
			.collect();
		if r.devices != expected {
			return Verdict::Fault("repair: removes other than the attributed device");
		}
		if attributed == Some(r.author) {
			return Verdict::Fault("repair: signed by the attributed device");
		}
		if attributed.is_some() && r.root_basis.is_none() {
			return Verdict::Fault("repair: case A without root_basis");
		}
		self.rule5(r, v, &self.line_removed(vh))
	}

	fn rule5(&self, v: &Version, parent: &Version, removed: &Removed) -> Verdict {
		for e in &v.devices {
			if let Some(pe) = parent.entry(e.id) {
				if pe != e {
					return Verdict::Fault("rule 5: key changed for a listed id");
				}
			}
			if removed.ids.contains_key(&e.id) {
				return Verdict::Fault("rule 5: re-lists a removed id");
			}
			if removed.keys.contains(&e.sign) {
				return Verdict::Fault("rule 5: lists a removed signing key");
			}
		}
		if self.rules.rule5_own_removals {
			let dropped = v.dropped_from(parent);
			if v.devices
				.iter()
				.any(|e| dropped.iter().any(|d| d.sign == e.sign))
			{
				return Verdict::Fault("rule 5: lists a key this version removes");
			}
		}
		if !unique_keys(&v.devices) {
			return Verdict::Fault("rule 5: one signing key under two ids");
		}
		if !v.dropped_from(parent).is_empty() && v.root_basis.is_none() {
			return Verdict::Fault("rule 5: removal without root_basis");
		}
		Verdict::Valid
	}

	/// Every removal from version 1 through `h`, on `h`'s own line.
	pub fn line_removed(&self, h: Hash) -> Removed {
		let mut out = Removed::default();
		for x in self.world.line(h) {
			let Some(v) = self.world.get(x) else { continue };
			if let Some(p) = v.parent.and_then(|p| self.world.get(p)) {
				for e in v.dropped_from(p) {
					out.add(e);
				}
			}
			if self.rules.excluded_joins_line && v.recovers.is_some() {
				if let Some(shape) = self.shape_of(x) {
					for entries in shape.line_bars.values() {
						for e in entries {
							out.add(e);
						}
					}
				}
			}
		}
		out
	}

	fn check_recovery(&self, h: Hash, r: &Version) -> Verdict {
		let [a, b] = r.recovers.expect("caller checked");
		if a >= b {
			return Verdict::Fault("recovery: tips not distinct or not in order");
		}
		for tip in [a, b] {
			match self.verdict(tip) {
				Verdict::Valid => {}
				Verdict::NoVerdict => return Verdict::NoVerdict,
				Verdict::Fault(_) => return Verdict::Fault("recovery: tip is a chain fault"),
			}
		}
		if self.world.is_ancestor(a, b) || self.world.is_ancestor(b, a) {
			return Verdict::Fault("recovery: one tip is an ancestor of the other");
		}
		let t = r.parent.expect("caller checked");
		if t != a && t != b {
			return Verdict::Fault("recovery: parent is not a named tip");
		}
		let Some(shape) = self.shape(a, b, t) else {
			return Verdict::Fault("recovery: tips share no ancestor");
		};
		let (va, vb, vc, vt) = (
			self.world.get(a).unwrap(),
			self.world.get(b).unwrap(),
			self.world.get(shape.c).unwrap(),
			self.world.get(t).unwrap(),
		);
		if r.number != va.number.max(vb.number) + 1 {
			return Verdict::Fault("recovery: number");
		}
		let signer = vc.entry(r.author);
		if signer.is_none()
			|| signer != va.entry(r.author)
			|| signer != vb.entry(r.author)
			|| signer != r.entry(r.author)
			|| signer.map(|e| e.sign) != Some(r.signed_with)
		{
			return Verdict::Fault("recovery: signer entry not identical in C, A, B and R");
		}
		if r.devices != shape.devices {
			return Verdict::Fault("recovery: devices are not T minus X");
		}
		let _ = h;
		self.rule5(r, vt, &self.line_removed(t))
	}

	/// The shape of the valid recovery `h`, if `h` names two tips.
	pub fn shape_of(&self, h: Hash) -> Option<RecoveryShape> {
		let v = self.world.get(h)?;
		let [a, b] = v.recovers?;
		self.shape(a, b, v.parent?)
	}

	/// Common ancestor, union, excluded set and expected membership for a
	/// recovery of `a` and `b` with parent `t`.
	pub fn shape(&self, a: Hash, b: Hash, t: Hash) -> Option<RecoveryShape> {
		let w = self.world;
		let c = w.nearest_common_ancestor(a, b)?;
		let vc = w.get(c)?;
		let mut base: BTreeMap<DeviceId, BTreeSet<Entry>> = BTreeMap::new();
		let segments = [w.segment(c, a), w.segment(c, b)];
		for tip in [a, b] {
			let vt = w.get(tip)?;
			for e in &vc.devices {
				if vt.entry(e.id) != Some(e) {
					base.entry(e.id).or_default().insert(*e);
				}
			}
		}
		// Removals inside the resolved set, each with the version that made it.
		let mut removals: Vec<(Entry, Hash)> = Vec::new();
		if self.rules.union != UnionRule::TipAgainstC {
			let mut scope: BTreeSet<Hash> = segments.iter().flatten().copied().collect();
			if self.rules.union == UnionRule::ResolvedSet {
				let mut queue: Vec<Hash> = scope.iter().copied().collect();
				while let Some(h) = queue.pop() {
					let Some([ia, ib]) = w.get(h).and_then(|v| v.recovers) else {
						continue;
					};
					let Some(ic) = w.nearest_common_ancestor(ia, ib) else {
						continue;
					};
					for x in w.segment(ic, ia).into_iter().chain(w.segment(ic, ib)) {
						if scope.insert(x) {
							queue.push(x);
						}
					}
				}
				for &y in &scope {
					if let Some(inner) = self.shape_of(y) {
						for (id, entries) in inner.excluded {
							base.entry(id).or_default().extend(entries);
						}
					}
				}
			}
			for &y in &scope {
				let vy = w.get(y)?;
				let Some(vp) = vy.parent.and_then(|p| w.get(p)) else {
					continue;
				};
				for e in vy.dropped_from(vp) {
					removals.push((*e, y));
				}
			}
		}
		let deciding: Vec<&Vec<Hash>> = match self.rules.closure {
			ClosureRule::EitherBranch => segments.iter().collect(),
			ClosureRule::ChosenBranch => {
				let i = if t == a { 0 } else { 1 };
				vec![&segments[i]]
			}
		};
		let close = |mut set: BTreeMap<DeviceId, BTreeSet<Entry>>| loop {
			let mut grew = false;
			for seg in &deciding {
				for (id, entry, author) in introductions(w, vc, seg) {
					if set.contains_key(&author) && !set.contains_key(&id) {
						set.entry(id).or_default().insert(entry);
						grew = true;
					}
				}
			}
			if !grew {
				return set;
			}
		};
		// Rev 14: a removal of a device not listed in C counts only when a
		// signer outside the base excluded set added it. The base set (C's
		// devices a tip dropped or changed, inner excluded sets, and their
		// closure) never depends on the filter, so the result is one pass.
		let x0 = close(base.clone());
		let mut counted = base.clone();
		let mut via_x: BTreeSet<DeviceId> = BTreeSet::new();
		for (e, y) in &removals {
			let in_c = vc.entry(e.id) == Some(e);
			let by_x = !in_c && adder_on_line(w, c, *y, e.id).is_some_and(|a| x0.contains_key(&a));
			if by_x {
				via_x.insert(e.id);
			}
			if !by_x || !self.rules.union_skips_x_additions {
				counted.entry(e.id).or_default().insert(*e);
			}
		}
		for (e, y) in &removals {
			let in_c = vc.entry(e.id) == Some(e);
			let by_x = !in_c && adder_on_line(w, c, *y, e.id).is_some_and(|a| x0.contains_key(&a));
			if !by_x || base.contains_key(&e.id) {
				via_x.remove(&e.id);
			}
		}
		let union: BTreeSet<DeviceId> = counted.keys().copied().collect();
		let mut excluded = close(counted);
		// Record every entry seen under an excluded id, for the line-join switch.
		for seg in &segments {
			for &y in seg {
				for e in &w.get(y)?.devices {
					if let Some(set) = excluded.get_mut(&e.id) {
						set.insert(*e);
					}
				}
			}
		}
		let devices = w
			.get(t)?
			.devices
			.iter()
			.filter(|e| !excluded.contains_key(&e.id))
			.copied()
			.collect::<Vec<Entry>>();
		let mut line_bars = excluded.clone();
		if self.rules.rule5_counts_resolved_removals {
			for (e, _) in &removals {
				if !devices.iter().any(|d| d.id == e.id) {
					line_bars.entry(e.id).or_default().insert(*e);
				}
			}
		}
		Some(RecoveryShape {
			c,
			a,
			b,
			t,
			union,
			excluded,
			line_bars,
			union_via_x: via_x,
			devices,
		})
	}
}

/// For each id not listed in `c`, the lowest version on `seg` that lists it
/// while its parent does not, and that version's author.
/// The author of the lowest version above `c` on `y`'s line that lists `id`
/// while its parent does not.
fn adder_on_line(w: &World, c: Hash, y: Hash, id: DeviceId) -> Option<DeviceId> {
	let mut line = w.line(y);
	let at = line.iter().position(|h| *h == c)?;
	line.truncate(at);
	line.into_iter().rev().find_map(|h| {
		let v = w.get(h)?;
		let p = w.get(v.parent?)?;
		(v.lists(id) && !p.lists(id)).then_some(v.author)
	})
}

pub fn introductions(w: &World, c: &Version, seg: &[Hash]) -> Vec<(DeviceId, Entry, DeviceId)> {
	let mut seen = BTreeSet::new();
	let mut out = Vec::new();
	for &y in seg {
		let Some(vy) = w.get(y) else { continue };
		let Some(vp) = vy.parent.and_then(|p| w.get(p)) else {
			continue;
		};
		for e in &vy.devices {
			if c.lists(e.id) || vp.lists(e.id) || !seen.insert(e.id) {
				continue;
			}
			out.push((e.id, *e, vy.author));
		}
	}
	out
}

fn unique_keys(devices: &[Entry]) -> bool {
	let keys: BTreeSet<KeyId> = devices.iter().map(|e| e.sign).collect();
	keys.len() == devices.len()
}
