//! # Device list chain rules
//!
//! The reader rules for a drive's device list, judged over the objects a
//! reader holds. Nothing here does I/O: the caller fetches objects, opens
//! them with [`Held::open`], records head sightings and root citations, and
//! asks [`Chain`] for verdicts. Every verdict is a function of signed fields
//! and position, so two readers that hold the same objects reach the same
//! verdict whatever order they fetched them in.
//!
//! A version is valid, a chain fault, or has no verdict yet. It has no verdict
//! while its parent is not held, when it did not open under the number its
//! parent gives, or while a recovery's tip or a repair's target is missing.
//! A missing object can later turn into a verdict; a verdict never changes.
//!
//! Recovery membership follows the adopted rule set. The excluded set starts
//! from every removal in the recovery's resolved set (both named segments,
//! every segment a recovery inside them resolved, and those recoveries'
//! excluded sets). It grows by closure only along the chosen parent's branch,
//! and it counts as removed on every line that passes through the recovery.
//! A removed key can still copy an honest device's entry onto its own branch
//! and remove it there, which drops that device from the recovery. The rules
//! accept that denial, because the same signed shape is also an honest
//! revocation that must win.
//!
//! `crates/device-list-sim` models these rules symbolically. The conformance
//! tests in `tests/device_chain_sim.rs` replay its scenarios on real signed
//! and encrypted objects and require the same verdicts, fork state and
//! recovery membership.
//!
//! ## Example
//! ```rust
//! use sd_backup::devices::chain::{Chain, ForkState, Held};
//! use sd_backup::devices::policy::ListedDevicesOnly;
//!
//! let held = Held::default();
//! let chain = Chain::new(&held, &ListedDevicesOnly);
//! let state = ForkState::compute(&chain);
//! assert!(state.current().is_none());
//! ```

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use sd_backup_format::canonical::parse;
use sd_backup_format::ids::{DeviceId, DriveId, Incarnation, ObjectName, Version};
use sd_backup_format::keys::Keyring;
use sd_backup_format::model::{DeviceEntry, DeviceList, RootRecord};
use sd_backup_format::object::{open_index, IndexAad};
use sd_backup_format::sign::{verify_device_list, verify_root, verifying_key};

use super::policy::{DeviceListChange, SigningPolicy};

/// The decompression cap for one device list version. A list of a few
/// thousand devices is well under it.
pub const DEVICE_LIST_CAP: usize = 4 * 1024 * 1024;

/// A device list version as a reader holds it after it opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldList {
	pub list: DeviceList,
	/// The number in the AAD the object opened under. Every honest writer
	/// encrypts under its parent's number + 1, whatever number it signs.
	pub opened_under: Version,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldObject {
	List(Box<HeldList>),
	/// Fetched and hash-checked, but it does not open as a device list
	/// version of this drive and incarnation under any number tried.
	Opaque,
}

/// Everything a reader holds for one drive incarnation, and the two citation
/// inputs that are not signed fields: head sightings and, on a hosted
/// backend, which copies were ever committed to a head.
#[derive(Clone, Debug, Default)]
pub struct Held {
	pub objects: BTreeMap<ObjectName, HeldObject>,
	/// Opened root records by name. A root cites the version named by its
	/// `device_list_hash` when its signature checks against the author's key
	/// listed in that version.
	pub roots: BTreeMap<ObjectName, RootRecord>,
	/// Versions the reader read as the head once their walk finished.
	pub sighted: BTreeSet<ObjectName>,
	/// `Some` on a hosted backend: the committed head number of each copy
	/// that was ever committed to a head.
	pub committed: Option<BTreeMap<ObjectName, u32>>,
}

impl Held {
	pub fn hosted() -> Self {
		Held {
			committed: Some(BTreeMap::new()),
			..Held::default()
		}
	}

	pub fn insert_list(
		&mut self,
		name: ObjectName,
		list: DeviceList,
		opened_under: Version,
	) -> ObjectName {
		self.objects.insert(
			name,
			HeldObject::List(Box::new(HeldList { list, opened_under })),
		);
		name
	}

	pub fn insert_opaque(&mut self, name: ObjectName) {
		self.objects.entry(name).or_insert(HeldObject::Opaque);
	}

	pub fn insert_root(&mut self, name: ObjectName, root: RootRecord) {
		self.roots.insert(name, root);
	}

	/// Records a head sighting. Sightings only ever grow.
	pub fn sight(&mut self, name: ObjectName) {
		self.sighted.insert(name);
	}

	pub fn held(&self, name: &ObjectName) -> bool {
		self.objects.contains_key(name)
	}

	pub fn get(&self, name: &ObjectName) -> Option<&HeldList> {
		match self.objects.get(name) {
			Some(HeldObject::List(l)) => Some(l),
			_ => None,
		}
	}

	pub fn list(&self, name: &ObjectName) -> Option<&DeviceList> {
		self.get(name).map(|l| &l.list)
	}

	pub fn lists(&self) -> impl Iterator<Item = (&ObjectName, &HeldList)> {
		self.objects.iter().filter_map(|(n, o)| match o {
			HeldObject::List(l) => Some((n, l.as_ref())),
			HeldObject::Opaque => None,
		})
	}

	/// Opens fetched objects as device list versions of one drive
	/// incarnation and adds them.
	///
	/// AEAD binds each object to one number, so the opener tries 1 and, for
	/// every opened version, its number + 1 (a child) and - 1 (an ordinary
	/// parent) until nothing more opens. `hints` are extra numbers to try,
	/// such as a hosted backend's reported number. Which number an object
	/// opens under is fixed by its bytes, so trying more numbers only saves
	/// work: the verdict rules read the number it opened under, never how it
	/// was found. Anything left over is held as opaque.
	pub fn open<'a>(
		&mut self,
		keyring: &Keyring,
		drive: &DriveId,
		incarnation: Incarnation,
		objects: impl IntoIterator<Item = (ObjectName, &'a [u8])>,
		hints: &[Version],
	) {
		let mut pending: Vec<(ObjectName, &[u8])> = objects
			.into_iter()
			.filter(|(name, _)| !matches!(self.objects.get(name), Some(HeldObject::List(_))))
			.collect();
		let mut tried: BTreeMap<ObjectName, BTreeSet<u32>> = BTreeMap::new();
		loop {
			let mut numbers: BTreeSet<u32> = hints.iter().map(|v| v.0).collect();
			numbers.insert(1);
			for (_, l) in self.lists() {
				let n = l.list.version.0;
				numbers.extend(n.checked_add(1));
				numbers.extend(n.checked_sub(1).filter(|p| *p > 0));
			}
			let mut opened_any = false;
			pending.retain(|(name, bytes)| {
				let seen = tried.entry(*name).or_default();
				for &n in &numbers {
					if !seen.insert(n) {
						continue;
					}
					let Some(list) = try_open(keyring, drive, incarnation, name, bytes, n) else {
						continue;
					};
					self.objects.insert(
						*name,
						HeldObject::List(Box::new(HeldList {
							list,
							opened_under: Version(n),
						})),
					);
					opened_any = true;
					return false;
				}
				true
			});
			if !opened_any {
				break;
			}
		}
		for (name, _) in pending {
			self.insert_opaque(name);
		}
	}

	/// Tries to open one object under the numbers from `start` down to 1,
	/// then upward for `up` more numbers. This is the bootstrap search for a
	/// head or a parent whose number no held version gives.
	#[allow(clippy::too_many_arguments)]
	pub fn search(
		&mut self,
		keyring: &Keyring,
		drive: &DriveId,
		incarnation: Incarnation,
		name: ObjectName,
		bytes: &[u8],
		start: u32,
		up: u32,
	) -> bool {
		let start = start.max(1);
		let down = (1..=start).rev();
		let above = (start.saturating_add(1)..=start.saturating_add(up)).take(up as usize);
		for n in down.chain(above) {
			if let Some(list) = try_open(keyring, drive, incarnation, &name, bytes, n) {
				self.insert_list(name, list, Version(n));
				return true;
			}
		}
		false
	}

	/// `name` and its held ancestors by signed `parent_hash`, nearest first.
	pub fn line(&self, name: &ObjectName) -> Vec<ObjectName> {
		let mut out = Vec::new();
		let mut cur = Some(*name);
		while let Some(c) = cur {
			let Some(l) = self.list(&c) else { break };
			if out.contains(&c) {
				break;
			}
			out.push(c);
			cur = l.parent_hash;
		}
		out
	}

	pub fn is_ancestor(&self, anc: &ObjectName, of: &ObjectName) -> bool {
		anc != of && self.line(of).contains(anc)
	}

	pub fn nearest_common_ancestor(&self, a: &ObjectName, b: &ObjectName) -> Option<ObjectName> {
		let la: BTreeSet<ObjectName> = self.line(a).into_iter().collect();
		self.line(b).into_iter().find(|h| la.contains(h))
	}

	/// The versions above `c` up to and including `tip`, lowest first.
	pub fn segment(&self, c: &ObjectName, tip: &ObjectName) -> Vec<ObjectName> {
		let mut seg: Vec<ObjectName> = self.line(tip).into_iter().take_while(|h| h != c).collect();
		seg.reverse();
		seg
	}
}

/// Opens `bytes` as a device list version of this drive and incarnation
/// encrypted under number `n`.
fn try_open(
	keyring: &Keyring,
	drive: &DriveId,
	incarnation: Incarnation,
	name: &ObjectName,
	bytes: &[u8],
	n: u32,
) -> Option<DeviceList> {
	let aad = IndexAad::DeviceList {
		drive: *drive,
		incarnation,
		version: Version(n),
	};
	let json = open_index(keyring, name, bytes, aad, DEVICE_LIST_CAP).ok()?;
	let list = parse::<DeviceList>(&json).ok()?;
	(list.drive_id == *drive && list.incarnation == incarnation).then_some(list)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
	Valid,
	/// Fails reader rule 1, 2, 5 or 6. Never a fork participant, citation
	/// target or recovery tip, and never moves any reader state.
	Fault(&'static str),
	/// Neither valid nor a fault until more objects are held.
	NoVerdict,
}

/// What a chain repair's target is, judged against the repair's own parent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairTarget {
	/// Category (i): a child of the parent that is a chain fault.
	FaultyChild,
	/// Category (ii): anything that is not a child of the parent.
	NotAChild,
	/// A valid child: no repair may name it, so no repair undoes a removal.
	ValidChild,
	/// The target or a version it needs is not held yet.
	Pending,
}

/// Device ids and signing keys removed on one line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Removed {
	pub ids: BTreeMap<DeviceId, [u8; 32]>,
	pub keys: BTreeSet<[u8; 32]>,
}

impl Removed {
	fn add(&mut self, e: &DeviceEntry) {
		self.ids
			.entry(e.device_id.clone())
			.or_insert(e.signing_public_key);
		self.keys.insert(e.signing_public_key);
	}
}

/// The membership every reader derives for a recovery from its two tips and
/// its parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryShape {
	/// The nearest common ancestor of the two tips.
	pub c: ObjectName,
	pub a: ObjectName,
	pub b: ObjectName,
	/// The chosen parent, one of the two tips.
	pub t: ObjectName,
	/// The union of removals before closure.
	pub union: BTreeSet<DeviceId>,
	/// The excluded set, with every entry seen under each excluded id on
	/// either segment. Every one of those ids and signing keys counts as
	/// removed on the recovery's line.
	pub excluded: BTreeMap<DeviceId, Vec<DeviceEntry>>,
	/// `T.devices` minus the excluded set: exactly what the recovery lists.
	pub devices: Vec<DeviceEntry>,
}

type ShapeKey = (ObjectName, ObjectName, ObjectName);

/// Verdicts over one snapshot of held objects, memoized.
pub struct Chain<'h> {
	held: &'h Held,
	policy: &'h dyn SigningPolicy,
	memo: RefCell<HashMap<ObjectName, Verdict>>,
	shapes: RefCell<HashMap<ShapeKey, Option<Arc<RecoveryShape>>>>,
	signatures: RefCell<HashMap<(ObjectName, [u8; 32]), bool>>,
}

impl<'h> Chain<'h> {
	pub fn new(held: &'h Held, policy: &'h dyn SigningPolicy) -> Self {
		Chain {
			held,
			policy,
			memo: RefCell::new(HashMap::new()),
			shapes: RefCell::new(HashMap::new()),
			signatures: RefCell::new(HashMap::new()),
		}
	}

	pub fn held(&self) -> &'h Held {
		self.held
	}

	pub fn is_valid(&self, name: &ObjectName) -> bool {
		self.verdict(name) == Verdict::Valid
	}

	pub fn verdict(&self, name: &ObjectName) -> Verdict {
		if let Some(v) = self.memo.borrow().get(name) {
			return v.clone();
		}
		// A cycle of parent names can only come from a fabricated object.
		self.memo.borrow_mut().insert(*name, Verdict::NoVerdict);
		let v = self.compute(name);
		self.memo.borrow_mut().insert(*name, v.clone());
		v
	}

	/// Whether `list` is signed by `key`. Memoized per object and key.
	fn signed_by(&self, name: &ObjectName, list: &DeviceList, key: &[u8; 32]) -> bool {
		if let Some(ok) = self.signatures.borrow().get(&(*name, *key)) {
			return *ok;
		}
		let ok = verifying_key(key)
			.and_then(|vk| verify_device_list(list, &vk))
			.is_ok();
		self.signatures.borrow_mut().insert((*name, *key), ok);
		ok
	}

	fn compute(&self, name: &ObjectName) -> Verdict {
		let Some(held) = self.held.get(name) else {
			return Verdict::NoVerdict;
		};
		let v = &held.list;
		let Some(ph) = v.parent_hash else {
			let ok = v.version == Version(1)
				&& held.opened_under == Version(1)
				&& v.recovers.is_none()
				&& v.repairs.is_none()
				&& v.validate().is_ok()
				&& v.device(&v.author_device_id)
					.is_some_and(|e| self.signed_by(name, v, &e.signing_public_key));
			return if ok {
				Verdict::Valid
			} else {
				Verdict::Fault("bad version 1")
			};
		};
		let Some(parent) = self.held.get(&ph) else {
			return Verdict::NoVerdict;
		};
		match self.verdict(&ph) {
			Verdict::Valid => {}
			Verdict::NoVerdict => return Verdict::NoVerdict,
			Verdict::Fault(_) => return Verdict::Fault("parent is a chain fault"),
		}
		let parent = &parent.list;
		if Some(held.opened_under.0) != parent.version.0.checked_add(1) {
			// It opens only under a number some other held valid version gives.
			let opens_elsewhere = self.held.lists().any(|(x, xl)| {
				x != name
					&& xl.list.version.0.checked_add(1) == Some(held.opened_under.0)
					&& self.is_valid(x)
			});
			return if opens_elsewhere {
				Verdict::Fault("rule 6(b): opened under a number its parent does not give")
			} else {
				Verdict::NoVerdict
			};
		}
		if let Err(why) = well_formed(v) {
			return Verdict::Fault(why);
		}
		if v.recovers.is_some() && v.repairs.is_some() {
			return Verdict::Fault("carries both recovers and repairs");
		}
		if v.recovers.is_some() {
			return self.check_recovery(name, v);
		}
		let signer = parent.device(&v.author_device_id);
		let change = if v.repairs.is_some() {
			DeviceListChange::Repair
		} else {
			DeviceListChange::Ordinary
		};
		if !signer.is_some_and(|e| self.signed_by(name, v, &e.signing_public_key))
			|| !self
				.policy
				.may_sign_device_list(parent, &v.author_device_id, change)
		{
			return Verdict::Fault("rule 1: signer not listed in parent");
		}
		if let Some(target) = v.repairs {
			return self.check_repair(v, &ph, parent, &target);
		}
		if Some(v.version.0) != parent.version.0.checked_add(1) {
			return Verdict::Fault("rule 6: number");
		}
		self.rule5(v, parent, &self.line_removed(&ph))
	}

	/// The repair target's category, judged against the repair's parent `vh`
	/// only. No declared parent name of the target is read.
	pub fn repair_category(&self, vh: &ObjectName, target: &ObjectName) -> RepairTarget {
		if !self.held.held(target) {
			return RepairTarget::Pending;
		}
		let Some(v) = self.held.list(vh) else {
			return RepairTarget::Pending;
		};
		let Some(t) = self.held.get(target) else {
			return RepairTarget::NotAChild;
		};
		if Some(t.opened_under.0) != v.version.0.checked_add(1) || t.list.parent_hash != Some(*vh) {
			return RepairTarget::NotAChild;
		}
		match self.verdict(target) {
			Verdict::Valid => RepairTarget::ValidChild,
			Verdict::Fault(_) => RepairTarget::FaultyChild,
			Verdict::NoVerdict => RepairTarget::Pending,
		}
	}

	/// The id listed in `v` whose signing key verifies the faulty child
	/// `target`, whatever id the target claims. Rule 5 allows at most one.
	pub fn attributed(&self, v: &DeviceList, target: &ObjectName) -> Option<DeviceId> {
		let t = self.held.list(target)?;
		v.devices
			.iter()
			.find(|e| self.signed_by(target, t, &e.signing_public_key))
			.map(|e| e.device_id.clone())
	}

	fn check_repair(
		&self,
		r: &DeviceList,
		vh: &ObjectName,
		v: &DeviceList,
		target: &ObjectName,
	) -> Verdict {
		let child = match self.repair_category(vh, target) {
			RepairTarget::Pending => return Verdict::NoVerdict,
			RepairTarget::ValidChild => {
				return Verdict::Fault("repair: target is a valid child of its parent")
			}
			RepairTarget::FaultyChild => true,
			RepairTarget::NotAChild => false,
		};
		let Some(n_pos) = (if child {
			v.version.0.checked_add(1)
		} else {
			Some(v.version.0)
		}) else {
			return Verdict::Fault("repair: number");
		};
		if Some(r.version.0) != v.version.0.max(n_pos).checked_add(1) {
			return Verdict::Fault("repair: number");
		}
		let attributed = if child {
			self.attributed(v, target)
		} else {
			None
		};
		let expected: Vec<&DeviceEntry> = v
			.devices
			.iter()
			.filter(|e| Some(&e.device_id) != attributed.as_ref())
			.collect();
		if r.devices.iter().collect::<Vec<_>>() != expected {
			return Verdict::Fault("repair: removes other than the attributed device");
		}
		if attributed.as_ref() == Some(&r.author_device_id) {
			return Verdict::Fault("repair: signed by the attributed device");
		}
		if attributed.is_some() && r.root_basis.is_none() {
			return Verdict::Fault("repair: case A without root_basis");
		}
		self.rule5(r, v, &self.line_removed(vh))
	}

	/// Reader rule 5 against the removals of the version's own parent line.
	fn rule5(&self, v: &DeviceList, parent: &DeviceList, removed: &Removed) -> Verdict {
		for e in &v.devices {
			if let Some(pe) = parent.device(&e.device_id) {
				if pe != e {
					return Verdict::Fault("rule 5: key changed for a listed id");
				}
			}
			if removed.ids.contains_key(&e.device_id) {
				return Verdict::Fault("rule 5: re-lists a removed id");
			}
			if removed.keys.contains(&e.signing_public_key) {
				return Verdict::Fault("rule 5: lists a removed signing key");
			}
		}
		if !unique_keys(&v.devices) {
			return Verdict::Fault("rule 5: one signing key under two ids");
		}
		if !dropped_from(v, parent).is_empty() && v.root_basis.is_none() {
			return Verdict::Fault("rule 5: removal without root_basis");
		}
		Verdict::Valid
	}

	/// Every removal from version 1 through `name` on its own line, with the
	/// excluded set of every recovery on that line counted as removed.
	pub fn line_removed(&self, name: &ObjectName) -> Removed {
		let mut out = Removed::default();
		for x in self.held.line(name) {
			let Some(v) = self.held.list(&x) else {
				continue;
			};
			if let Some(p) = v.parent_hash.and_then(|p| self.held.list(&p)) {
				for e in dropped_from(v, p) {
					out.add(e);
				}
			}
			if v.recovers.is_some() {
				if let Some(shape) = self.shape_of(&x) {
					for entries in shape.excluded.values() {
						for e in entries {
							out.add(e);
						}
					}
				}
			}
		}
		out
	}

	fn check_recovery(&self, name: &ObjectName, r: &DeviceList) -> Verdict {
		let Some(&[a, b]) = r.recovers.as_deref() else {
			return Verdict::Fault("recovery: recovers does not name exactly two tips");
		};
		if a >= b {
			return Verdict::Fault("recovery: tips not distinct or not in order");
		}
		for tip in [a, b] {
			match self.verdict(&tip) {
				Verdict::Valid => {}
				Verdict::NoVerdict => return Verdict::NoVerdict,
				Verdict::Fault(_) => return Verdict::Fault("recovery: tip is a chain fault"),
			}
		}
		if self.held.is_ancestor(&a, &b) || self.held.is_ancestor(&b, &a) {
			return Verdict::Fault("recovery: one tip is an ancestor of the other");
		}
		let t = r.parent_hash.expect("caller checked");
		if t != a && t != b {
			return Verdict::Fault("recovery: parent is not a named tip");
		}
		let Some(shape) = self.shape(&a, &b, &t) else {
			return Verdict::Fault("recovery: tips share no ancestor");
		};
		let (va, vb, vc, vt) = (
			self.held.list(&a).expect("valid tip"),
			self.held.list(&b).expect("valid tip"),
			self.held.list(&shape.c).expect("ancestor of a valid tip"),
			self.held.list(&t).expect("valid tip"),
		);
		if Some(r.version.0) != va.version.0.max(vb.version.0).checked_add(1) {
			return Verdict::Fault("recovery: number");
		}
		let signer = vc.device(&r.author_device_id);
		if signer.is_none()
			|| signer != va.device(&r.author_device_id)
			|| signer != vb.device(&r.author_device_id)
			|| signer != r.device(&r.author_device_id)
			|| !signer.is_some_and(|e| self.signed_by(name, r, &e.signing_public_key))
			|| !self.policy.may_sign_device_list(
				vc,
				&r.author_device_id,
				DeviceListChange::Recovery,
			) {
			return Verdict::Fault("recovery: signer entry not identical in C, A, B and R");
		}
		if r.devices != shape.devices {
			return Verdict::Fault("recovery: devices are not T minus X");
		}
		self.rule5(r, vt, &self.line_removed(&t))
	}

	/// The shape of the recovery `name`, if it names two tips.
	pub fn shape_of(&self, name: &ObjectName) -> Option<Arc<RecoveryShape>> {
		let v = self.held.list(name)?;
		let &[a, b] = v.recovers.as_deref()? else {
			return None;
		};
		self.shape(&a, &b, &v.parent_hash?)
	}

	/// Common ancestor, excluded set and expected membership for a recovery
	/// of `a` and `b` with parent `t`.
	pub fn shape(
		&self,
		a: &ObjectName,
		b: &ObjectName,
		t: &ObjectName,
	) -> Option<Arc<RecoveryShape>> {
		let key = (*a, *b, *t);
		if let Some(s) = self.shapes.borrow().get(&key) {
			return s.clone();
		}
		// Recovery names are hashes of earlier objects, so a shape never
		// needs itself; the placeholder only guards fabricated input.
		self.shapes.borrow_mut().insert(key, None);
		let s = self.compute_shape(a, b, t).map(Arc::new);
		self.shapes.borrow_mut().insert(key, s.clone());
		s
	}

	fn compute_shape(
		&self,
		a: &ObjectName,
		b: &ObjectName,
		t: &ObjectName,
	) -> Option<RecoveryShape> {
		let h = self.held;
		let c = h.nearest_common_ancestor(a, b)?;
		let vc = h.list(&c)?;
		let mut counted: BTreeMap<DeviceId, Vec<DeviceEntry>> = BTreeMap::new();
		for tip in [a, b] {
			let vt = h.list(tip)?;
			for e in &vc.devices {
				if vt.device(&e.device_id) != Some(e) {
					push_entry(&mut counted, e);
				}
			}
		}
		let segments = [h.segment(&c, a), h.segment(&c, b)];
		// The resolved set: both segments plus every segment a recovery
		// inside them resolved, to any depth.
		let mut scope: BTreeSet<ObjectName> = segments.iter().flatten().copied().collect();
		let mut queue: Vec<ObjectName> = scope.iter().copied().collect();
		while let Some(y) = queue.pop() {
			let Some(&[ia, ib]) = h.list(&y).and_then(|v| v.recovers.as_deref()) else {
				continue;
			};
			let Some(ic) = h.nearest_common_ancestor(&ia, &ib) else {
				continue;
			};
			for x in h.segment(&ic, &ia).into_iter().chain(h.segment(&ic, &ib)) {
				if scope.insert(x) {
					queue.push(x);
				}
			}
		}
		for y in &scope {
			if let Some(inner) = self.shape_of(y) {
				for entries in inner.excluded.values() {
					for e in entries {
						push_entry(&mut counted, e);
					}
				}
			}
		}
		for y in &scope {
			let vy = h.list(y)?;
			let Some(vp) = vy.parent_hash.and_then(|p| h.list(&p)) else {
				continue;
			};
			for e in dropped_from(vy, vp) {
				push_entry(&mut counted, e);
			}
		}
		let union: BTreeSet<DeviceId> = counted.keys().cloned().collect();
		// Closure along the chosen parent's branch only.
		let deciding = h.segment(&c, t);
		let intro = introductions(h, vc, &deciding);
		let mut excluded = counted;
		loop {
			let mut grew = false;
			for (id, entry, author) in &intro {
				if excluded.contains_key(author) && !excluded.contains_key(id) {
					excluded.insert(id.clone(), vec![entry.clone()]);
					grew = true;
				}
			}
			if !grew {
				break;
			}
		}
		for seg in &segments {
			for y in seg {
				for e in &h.list(y)?.devices {
					if let Some(set) = excluded.get_mut(&e.device_id) {
						if !set.contains(e) {
							set.push(e.clone());
						}
					}
				}
			}
		}
		let devices = h
			.list(t)?
			.devices
			.iter()
			.filter(|e| !excluded.contains_key(&e.device_id))
			.cloned()
			.collect();
		Some(RecoveryShape {
			c,
			a: *a,
			b: *b,
			t: *t,
			union,
			excluded,
			devices,
		})
	}

	/// Whether `root`'s signature checks against the author's key as listed
	/// in the version it cites, which must be valid.
	pub fn root_cites(&self, root: &RootRecord) -> bool {
		self.is_valid(&root.device_list_hash)
			&& self
				.held
				.list(&root.device_list_hash)
				.and_then(|v| v.device(&root.author_device_id))
				.is_some_and(|e| root_signed_by(root, &e.signing_public_key))
	}
}

fn push_entry(set: &mut BTreeMap<DeviceId, Vec<DeviceEntry>>, e: &DeviceEntry) {
	let entries = set.entry(e.device_id.clone()).or_default();
	if !entries.contains(e) {
		entries.push(e.clone());
	}
}

/// Checks a version's own shape beyond what the chain rules test: format,
/// sorted unique ids and paired lessee fields. Duplicate signing keys are a
/// rule 5 fault and are left to it.
fn well_formed(v: &DeviceList) -> Result<(), &'static str> {
	if v.format != sd_backup_format::SPEC_VERSION {
		return Err("unsupported format");
	}
	if !v
		.devices
		.windows(2)
		.all(|w| w[0].device_id < w[1].device_id)
	{
		return Err("devices are not sorted and unique");
	}
	if v.devices
		.iter()
		.any(|d| d.role.is_some() != d.expires_at.is_some())
	{
		return Err("role and expires_at must appear together");
	}
	Ok(())
}

pub(crate) fn root_signed_by(root: &RootRecord, key: &[u8; 32]) -> bool {
	verifying_key(key)
		.and_then(|vk| verify_root(root, &vk))
		.is_ok()
}

/// Entries of `parent` that `v` drops or changes.
pub fn dropped_from<'a>(v: &DeviceList, parent: &'a DeviceList) -> Vec<&'a DeviceEntry> {
	parent
		.devices
		.iter()
		.filter(|e| v.device(&e.device_id) != Some(e))
		.collect()
}

/// For each id not listed in `c`, the lowest version on `seg` that lists it
/// while its parent does not, with that version's author.
fn introductions(
	h: &Held,
	c: &DeviceList,
	seg: &[ObjectName],
) -> Vec<(DeviceId, DeviceEntry, DeviceId)> {
	let mut seen = BTreeSet::new();
	let mut out = Vec::new();
	for y in seg {
		let Some(vy) = h.list(y) else { continue };
		let Some(vp) = vy.parent_hash.and_then(|p| h.list(&p)) else {
			continue;
		};
		for e in &vy.devices {
			if c.device(&e.device_id).is_some()
				|| vp.device(&e.device_id).is_some()
				|| !seen.insert(e.device_id.clone())
			{
				continue;
			}
			out.push((e.device_id.clone(), e.clone(), vy.author_device_id.clone()));
		}
	}
	out
}

fn unique_keys(devices: &[DeviceEntry]) -> bool {
	let keys: BTreeSet<[u8; 32]> = devices.iter().map(|e| e.signing_public_key).collect();
	keys.len() == devices.len()
}

/// Which valid versions count as cited, which segments recoveries resolve,
/// and whether the reader is frozen.
///
/// A reader is unforked when the cited valid versions outside every resolved
/// set form one chain. The top of that chain is the version it reads and
/// writes under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkState {
	/// Valid versions that count as cited, ancestors included.
	pub citable: BTreeSet<ObjectName>,
	/// Citable versions outside every recovery's resolved set.
	pub open: BTreeSet<ObjectName>,
	/// Maximal versions of `open`, in name order.
	pub tips: Vec<ObjectName>,
}

impl ForkState {
	pub fn compute(chain: &Chain) -> Self {
		let h = chain.held;
		let sighted: Vec<ObjectName> = h
			.sighted
			.iter()
			.copied()
			.filter(|n| chain.is_valid(n))
			.collect();
		// On a hosted backend a copy counts as cited by a root, a recovery or
		// a child only if it was committed or is on a sighted head's walk.
		let walk: BTreeSet<ObjectName> = sighted.iter().flat_map(|n| h.line(n)).collect();
		let gate = |n: &ObjectName| match &h.committed {
			None => true,
			Some(committed) => committed.contains_key(n) || walk.contains(n),
		};
		let mut stack = sighted.clone();
		for root in h.roots.values() {
			if chain.root_cites(root) && gate(&root.device_list_hash) {
				stack.push(root.device_list_hash);
			}
		}
		let mut citable = BTreeSet::new();
		while let Some(n) = stack.pop() {
			if !chain.is_valid(&n) || !citable.insert(n) {
				continue;
			}
			let v = h.list(&n).expect("valid implies held");
			if let Some(p) = v.parent_hash {
				if gate(&n) {
					stack.push(p);
				}
			}
			if let Some(tips) = &v.recovers {
				for t in tips {
					if gate(t) {
						stack.push(*t);
					}
				}
			}
		}
		let mut resolved = BTreeSet::new();
		for n in &citable {
			if let Some(shape) = chain.shape_of(n) {
				resolved.extend(h.segment(&shape.c, &shape.a));
				resolved.extend(h.segment(&shape.c, &shape.b));
			}
		}
		let open: BTreeSet<ObjectName> = citable.difference(&resolved).copied().collect();
		let tips = open
			.iter()
			.copied()
			.filter(|n| !open.iter().any(|o| h.is_ancestor(n, o)))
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
	pub fn current(&self) -> Option<ObjectName> {
		match self.tips.as_slice() {
			[one] => Some(*one),
			_ => None,
		}
	}

	/// Tip pairs in the writer's order: the common ancestor's number, its
	/// name, the lower tip's name, the higher tip's name, all bytewise.
	pub fn pairs(&self, chain: &Chain) -> Vec<(ObjectName, ObjectName)> {
		let h = chain.held;
		let mut keyed = Vec::new();
		for (i, x) in self.tips.iter().enumerate() {
			for y in &self.tips[i + 1..] {
				let (a, b) = if x < y { (*x, *y) } else { (*y, *x) };
				let Some(c) = h.nearest_common_ancestor(&a, &b) else {
					continue;
				};
				let n = h.list(&c).expect("held").version;
				keyed.push(((n, c, a, b), (a, b)));
			}
		}
		keyed.sort();
		keyed.into_iter().map(|(_, p)| p).collect()
	}
}

/// The recoveries on `line`, each with its lowest fork number and resolved
/// set.
fn recoveries_on(
	chain: &Chain,
	line: &[ObjectName],
) -> Vec<(ObjectName, u32, BTreeSet<ObjectName>)> {
	let h = chain.held;
	let mut out = Vec::new();
	for x in line {
		let Some(shape) = chain.shape_of(x) else {
			continue;
		};
		let f0 = h.list(&shape.c).expect("held").version.0 + 1;
		let mut set = BTreeSet::new();
		let mut queue = vec![*x];
		while let Some(r) = queue.pop() {
			let Some(s) = chain.shape_of(&r) else {
				continue;
			};
			for y in h
				.segment(&s.c, &s.a)
				.into_iter()
				.chain(h.segment(&s.c, &s.b))
			{
				if set.insert(y) && h.list(&y).and_then(|v| v.recovers.as_ref()).is_some() {
					queue.push(y);
				}
			}
		}
		out.push((*x, f0, set));
	}
	out
}

/// The device list half of the root reader: `None` while the reader is
/// forked (root verdicts wait), otherwise whether the root is accepted under
/// the line the reader reads.
///
/// It checks the cited version and the author's key in it, the chosen-chain
/// test for a root citing a version a recovery put in doubt, the removal
/// window set by `root_basis`, and the `supersedes` link to an invalid prior
/// root. Tree contents and epochs are the root reader's.
pub fn root_accepted(chain: &Chain, fs: &ForkState, root: &ObjectName) -> Option<bool> {
	let h = chain.held;
	let r = h.roots.get(root)?;
	let cur = fs.current()?;
	if let Some(p) = r.prior_root_hash.filter(|_| r.supersedes.is_none()) {
		// A swapped basis root is refused by hash, not by author, so a root a
		// listed device built on it is refused with it.
		let swapped = h
			.roots
			.get(&p)
			.is_some_and(|prior| replaces_removal_basis(chain, &p, prior));
		if swapped || root_accepted(chain, fs, &p) == Some(false) {
			return Some(false);
		}
	}
	if r.supersedes.is_some() {
		if r.supersedes != r.prior_root_hash {
			return Some(false);
		}
		if r.parent_version
			.is_some_and(|v| pinned_root(chain, v) == Pin::Conflict)
		{
			return Some(false);
		}
		// Where the parent sits is the history reader's to judge; this half
		// only refuses a repair that builds on a root it refuses itself.
		if let Some(p) = superseded_parent(chain, r) {
			if root_accepted(chain, fs, &p) == Some(false) {
				return Some(false);
			}
		}
	}
	let Some(cited) = h
		.list(&r.device_list_hash)
		.filter(|_| chain.is_valid(&r.device_list_hash))
	else {
		return Some(false);
	};
	if !cited
		.device(&r.author_device_id)
		.is_some_and(|e| root_signed_by(r, &e.signing_public_key))
	{
		return Some(false);
	}
	let line = h.line(&cur);
	let recs = recoveries_on(chain, &line);
	let v = r.device_list_version;
	if v != cited.version {
		return Some(false);
	}
	let in_scope: Vec<&(ObjectName, u32, BTreeSet<ObjectName>)> = recs
		.iter()
		.filter(|(rh, f0, _)| *f0 <= v.0 && v < h.list(rh).expect("held").version)
		.collect();
	if !line.contains(&r.device_list_hash) {
		if !in_scope
			.iter()
			.any(|(_, _, set)| set.contains(&r.device_list_hash))
		{
			return Some(false);
		}
		let Some(cv) = line.iter().find(|n| h.list(n).expect("held").version == v) else {
			return Some(false);
		};
		if h.list(cv).expect("held").device(&r.author_device_id)
			!= cited.device(&r.author_device_id)
		{
			return Some(false);
		}
	}
	let all: Vec<&(ObjectName, u32, BTreeSet<ObjectName>)> = recs.iter().collect();
	match removal_basis(chain, &line, &all, &r.author_device_id, v) {
		Some(b) => Some(r.version.0 <= b),
		None => Some(true),
	}
}

/// The last valid root a repair root `r` builds on, found among the held
/// roots by walking down from the head it supersedes. When a removal pins
/// `parent_version` and the root there has another hash, the removed device
/// swapped it, and the parent is the pinned root instead. `None` when the
/// walk leaves what is held, or when the stored positions cannot lead to
/// `parent_version`; the history reader refuses the latter.
fn superseded_parent(chain: &Chain, r: &RootRecord) -> Option<ObjectName> {
	let h = chain.held;
	let target = r.parent_version?;
	let pinned = pinned_root(chain, target);
	let mut at = r;
	let mut first = true;
	loop {
		let (name, version) = crate::commit::prior_position(at)?;
		if version >= at.version || version < target {
			return None;
		}
		if version == target {
			match pinned {
				Pin::Root(p) if p != name => return h.roots.contains_key(&p).then_some(p),
				Pin::Conflict => return None,
				_ => {}
			}
		}
		if first && version == target {
			return None;
		}
		let next = h.roots.get(&name).filter(|n| n.version == version)?;
		if version == target {
			return Some(name);
		}
		first = false;
		at = next;
	}
}

/// What the valid removals pin as their `root_basis` at one version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pin {
	/// No valid removal pins the version.
	Absent,
	/// Every removal pinning the version names this root.
	Root(ObjectName),
	/// Removals pin different roots at the version, so no root there is
	/// safe to build on or to read as history.
	Conflict,
}

/// The root that every valid removal pinning `version` as its `root_basis`
/// names. A repair whose parent sits at that version builds on this root.
/// Removals that disagree leave no root to build on, so a repair or a
/// reader that meets [`Pin::Conflict`] stops rather than pick one.
pub fn pinned_root(chain: &Chain, version: Version) -> Pin {
	let mut pins = chain
		.held
		.lists()
		.filter(|(n, _)| chain.is_valid(n))
		.filter_map(|(_, l)| {
			l.list
				.root_basis
				.as_ref()
				.filter(|b| b.version == version)
				.map(|b| b.hash)
		});
	let Some(first) = pins.next() else {
		return Pin::Absent;
	};
	if pins.all(|p| p == first) {
		Pin::Root(first)
	} else {
		Pin::Conflict
	}
}

/// The highest `root_basis.version` of a valid removal, when it is above
/// `version`.
///
/// The device that signed the removal had verified that root as the head, and
/// honest roots only climb from there, so a root head below it was rolled
/// back. A writer that builds on such a head drops the pinned root from the
/// history.
pub fn pinned_above(chain: &Chain, version: Version) -> Option<Version> {
	chain
		.held
		.lists()
		.filter(|(n, _)| chain.is_valid(n))
		.filter_map(|(_, l)| l.list.root_basis.as_ref().map(|b| b.version))
		.max()
		.filter(|b| *b > version)
}

/// Whether `root` sits at the root position a verified removal of its author
/// was based on, under another hash.
///
/// A removal pins that root by hash, so the removed device cannot swap in
/// another root at the same version. Every valid version held counts, not
/// only the current line, so a removal on a branch a recovery discarded
/// still binds.
pub fn replaces_removal_basis(chain: &Chain, name: &ObjectName, root: &RootRecord) -> bool {
	let h = chain.held;
	h.lists().any(|(y, held)| {
		let removal = &held.list;
		chain.is_valid(y)
			&& removal
				.parent_hash
				.and_then(|p| h.list(&p))
				.is_some_and(|parent| {
					parent.device(&root.author_device_id).is_some()
						&& removal.device(&root.author_device_id).is_none()
				}) && removal
			.root_basis
			.as_ref()
			.is_some_and(|b| b.version == root.version && b.hash != *name)
	})
}

/// The lowest `root_basis.version` among the verified versions that removed
/// `author` above number `v`: the reader's line and the resolved set of every
/// recovery on it. Any verified removal counts, so a
/// removal made after a fork on the discarded branch bounds a pre-fork root.
pub fn removal_basis(
	chain: &Chain,
	line: &[ObjectName],
	recoveries: &[&(ObjectName, u32, BTreeSet<ObjectName>)],
	author: &DeviceId,
	v: Version,
) -> Option<u32> {
	let h = chain.held;
	let mut candidates: Vec<ObjectName> = line.to_vec();
	for (_, _, set) in recoveries {
		candidates.extend(set.iter().copied());
	}
	candidates
		.into_iter()
		.filter_map(|y| {
			let vy = h.list(&y)?;
			let p = h.list(&vy.parent_hash?)?;
			let drops = p.device(author).is_some() && vy.device(author).is_none();
			(drops && vy.version > v)
				.then(|| vy.root_basis.as_ref().map(|b| b.version.0).unwrap_or(0))
		})
		.min()
}

/// What a root citing one device list version may rely on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CitedMembership {
	pub signers: BTreeMap<DeviceId, [u8; 32]>,
	/// Each removed signer's lowest `root_basis` version: a root by it above
	/// that number is refused.
	pub removals: BTreeMap<DeviceId, u32>,
	pub forked: bool,
}

/// The per-version half of [`root_accepted`] for a reader that checks
/// signatures and the root history itself: who a root citing `cited` may be
/// signed by, and up to which root each of them stays trusted.
///
/// `None` when `cited` is not held, is not valid, signs a number other than
/// `v`, or sits off the reader's line outside every recovery that put
/// number `v` in doubt. A cited version on a recovery's resolved set keeps
/// only the signers whose entry matches the line's version `v`. While the
/// list is forked there is no current line, so the cited version's own line
/// stands in; the reader accepts no newer root in that state.
pub fn cited_membership(
	chain: &Chain,
	fs: &ForkState,
	cited: &ObjectName,
	v: Version,
) -> Option<CitedMembership> {
	let h = chain.held;
	let list = h.list(cited).filter(|_| chain.is_valid(cited))?;
	if list.version != v {
		return None;
	}
	let line = h.line(&fs.current().unwrap_or(*cited));
	let recs = recoveries_on(chain, &line);
	let mut signers: BTreeMap<DeviceId, [u8; 32]> = list
		.devices
		.iter()
		.map(|e| (e.device_id.clone(), e.signing_public_key))
		.collect();
	if !line.contains(cited) {
		let in_scope = recs.iter().any(|(rh, f0, set)| {
			*f0 <= v.0 && h.list(rh).is_some_and(|r| v < r.version) && set.contains(cited)
		});
		if !in_scope {
			return None;
		}
		let on_line = line
			.iter()
			.filter_map(|n| h.list(n))
			.find(|l| l.version == v)?;
		signers.retain(|id, _| on_line.device(id) == list.device(id));
	}
	let all: Vec<&(ObjectName, u32, BTreeSet<ObjectName>)> = recs.iter().collect();
	let removals = signers
		.keys()
		.filter_map(|id| removal_basis(chain, &line, &all, id, v).map(|b| (id.clone(), b)))
		.collect();
	Some(CitedMembership {
		signers,
		removals,
		forked: fs.forked(),
	})
}
