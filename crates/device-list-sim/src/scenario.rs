//! # Scenario runner
//!
//! Runs a [`Scenario`] against one rule set and checks the invariants after
//! every operation. Honest devices write only from an unforked view on a valid
//! head, revoke first and then commit the removal and a root citing it, and
//! repair a head they have no valid verdict on. The attacker holds the keys of
//! the hostile devices it starts with, of every device it adds, and of every
//! honest device that gets removed (a removal is modeled as a stolen device).
//!
//! On a plain bucket the attacker can also overwrite either head, set garbage
//! as the head and serve any uploaded copy as the head. On an honest hosted
//! backend heads are linear, a stale honest write is refused, a revoked
//! device's token is refused, copies carry committed numbers, and a root can
//! only cite a committed version.
//!
//! When the operations run out the attacker loses write access (revocation or
//! credential rotation) and honest writers repair and resolve until the drive
//! is usable or nobody honest can sign.
//!
//! ```rust
//! use sd_device_list_sim::{Rules, Scenario, Settled, Sim};
//!
//! let sc: Scenario = "h2m1;A0.0;R0.0.2;T0".parse().unwrap();
//! let out = Sim::run(Rules::PROPOSED, &sc);
//! assert_eq!(out.settled, Settled::Unforked);
//! ```

use std::collections::{BTreeMap, BTreeSet};

pub use crate::ops::{Op, Scenario};

use crate::check::{check_state, lists_any, revoked_for, Kind, Violation};
use crate::fork::ForkState;
use crate::model::{normalize, DeviceId, Entry, Hash, KeyId, Root, RootBasis, Version, World};
use crate::roots::root_accepted;
use crate::rules::{Judge, RepairTarget, Rules, Verdict};

/// How the drive ended once the attacker lost write access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
	Unforked,
	/// Frozen, and no honest device is eligible for any pair (open item 14).
	NoHonestSigner,
	/// As `NoHonestSigner`, but another order of honest recoveries from the
	/// start of settling would have unfrozen the drive. The writer's choice of
	/// pair and parent decided whether an honest signer survived.
	DeadEnd,
	/// Frozen although an honest device is eligible for a current pair, or
	/// unforked on a head no honest writer can build on or repair.
	Stuck,
}

#[derive(Clone, Debug)]
pub struct Outcome {
	pub violations: Vec<Violation>,
	pub settled: Settled,
	pub world: World,
	pub log: Vec<String>,
}

impl Outcome {
	pub fn first(&self, kind: Kind) -> Option<&Violation> {
		self.violations.iter().find(|v| v.kind == kind)
	}
}

#[derive(Clone)]
pub struct Sim {
	pub rules: Rules,
	pub world: World,
	honest: BTreeSet<DeviceId>,
	attacker: BTreeSet<KeyId>,
	/// Devices whose hosted registration and tokens were revoked.
	revoked_tokens: BTreeMap<DeviceId, u64>,
	/// Steps a revoked hosted token keeps working.
	pub lag: u64,
	/// The highest root an honest reader accepted while unforked. Honest
	/// removers sign it as `root_basis`, never an unverified root head.
	good_root: RootBasis,
	next_id: DeviceId,
	nonce: u32,
	verdicts: BTreeMap<Hash, Verdict>,
	ever_revoked: (BTreeSet<DeviceId>, BTreeSet<KeyId>),
	pub violations: Vec<Violation>,
	pub log: Vec<String>,
}

impl Sim {
	pub fn new(rules: Rules, honest: u8, hostile: u8, hosted: bool) -> Self {
		let honest = honest.max(1) as DeviceId;
		let total = honest + hostile as DeviceId;
		let devices: Vec<Entry> = (0..total).map(Entry::fresh).collect();
		let v1 = Version {
			number: 1,
			parent: None,
			author: 0,
			signed_with: devices[0].sign,
			devices: devices.clone(),
			recovers: None,
			repairs: None,
			root_basis: None,
			aad: 1,
			nonce: 0,
		};
		let mut world = World {
			hosted,
			..World::default()
		};
		let h = world.insert(v1, true, true);
		world.commit_list(h);
		Sim {
			rules,
			world,
			honest: (0..honest).collect(),
			attacker: devices[honest as usize..].iter().map(|e| e.sign).collect(),
			revoked_tokens: BTreeMap::new(),
			lag: 0,
			good_root: RootBasis::EMPTY,
			next_id: total,
			nonce: 1,
			verdicts: BTreeMap::new(),
			ever_revoked: Default::default(),
			violations: Vec::new(),
			log: Vec::new(),
		}
	}

	pub fn run(rules: Rules, sc: &Scenario) -> Outcome {
		let mut sim = Sim::new(rules, sc.honest, sc.hostile, sc.hosted);
		sim.lag = sc.lag as u64;
		for (i, op) in sc.ops.iter().enumerate() {
			sim.world.clock += 1;
			sim.apply(op);
			sim.check(i + 1);
		}
		let settled = sim.settle(sc.ops.len() + 1);
		Outcome {
			violations: sim.violations,
			settled,
			world: sim.world,
			log: sim.log,
		}
	}

	fn fresh_id(&mut self) -> DeviceId {
		let id = self.next_id;
		self.next_id += 1;
		id
	}

	fn next_nonce(&mut self) -> u32 {
		self.nonce += 1;
		self.nonce
	}

	fn judge(&self) -> Judge<'_> {
		Judge::new(&self.world, self.rules)
	}

	fn state(&self) -> ForkState {
		ForkState::compute(&self.judge())
	}

	pub fn short(h: Hash) -> String {
		format!("{:04x}", h >> 48)
	}

	fn describe(&self, h: Hash) -> String {
		let Some(v) = self.world.get(h) else {
			return format!("object#{}", Self::short(h));
		};
		let ids: Vec<String> = v.devices.iter().map(|e| e.id.to_string()).collect();
		let mut extra = String::new();
		if let Some([a, b]) = v.recovers {
			extra += &format!(" recovers {},{}", Self::short(a), Self::short(b));
		}
		if let Some(t) = v.repairs {
			extra += &format!(" repairs {}", Self::short(t));
		}
		format!(
			"v{}#{} by {} [{}]{}",
			v.number,
			Self::short(h),
			v.author,
			ids.join(","),
			extra
		)
	}

	fn basis(&self) -> RootBasis {
		self.good_root
	}

	/// Whether the attacker can commit a head while signing as `id`.
	fn attacker_commits_as(&self, id: DeviceId) -> bool {
		!self.world.hosted || self.token_live(id)
	}

	/// A revoked hosted token stops working `lag` steps after revocation.
	fn token_live(&self, id: DeviceId) -> bool {
		self.revoked_tokens
			.get(&id)
			.is_none_or(|at| self.world.clock < at + self.lag)
	}

	fn revoke_tokens(&mut self, gone: Vec<DeviceId>) {
		let now = self.world.clock;
		for id in gone {
			self.revoked_tokens.entry(id).or_insert(now);
		}
	}

	/// Uploads `v` and, when `commit` holds, commits it as the list head.
	fn publish(&mut self, v: Version, honest: bool, commit: bool) -> Hash {
		let h = self.world.insert(v, commit, honest);
		if commit {
			self.world.commit_list(h);
		}
		h
	}

	fn head_valid(&self, judge: &Judge) -> bool {
		self.world
			.list_head
			.map(|h| judge.is_valid(h))
			.unwrap_or(false)
	}

	/// The version an honest writer builds on, if it may write at all.
	fn honest_base(&self, w: DeviceId, at: u8) -> Option<Hash> {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		let listed = |h: &Hash| self.world.get(*h).unwrap().entry(w) == Some(&Entry::fresh(w));
		if at == 0 {
			if !self.head_valid(&judge) {
				return None;
			}
			fs.current().filter(listed)
		} else {
			let mut c: Vec<Hash> = fs.citable.iter().copied().filter(listed).collect();
			c.sort_by_key(|h| (self.world.get(*h).unwrap().number, *h));
			(!c.is_empty()).then(|| c[(at as usize - 1) % c.len()])
		}
	}

	fn honest_writer(&self, w: u8) -> Option<DeviceId> {
		let ids: Vec<DeviceId> = self.honest.iter().copied().collect();
		(!ids.is_empty()).then(|| ids[w as usize % ids.len()])
	}

	fn child(
		&mut self,
		parent: Hash,
		author: DeviceId,
		key: KeyId,
		devices: Vec<Entry>,
	) -> Version {
		let basis = self.basis();
		let nonce = self.next_nonce();
		let p = self.world.get(parent).unwrap();
		let devices = normalize(devices);
		let removes = p.devices.iter().any(|e| !devices.contains(e));
		Version {
			number: p.number + 1,
			parent: Some(parent),
			author,
			signed_with: key,
			devices,
			recovers: None,
			repairs: None,
			root_basis: removes.then_some(basis),
			aad: p.number + 1,
			nonce,
		}
	}

	/// A root by `author` signed with `key` citing `cites`, on the root head.
	fn make_root(&mut self, author: DeviceId, key: KeyId, cites: Hash) -> Root {
		let nonce = self.next_nonce();
		let prior = self.world.root_head;
		Root {
			number: prior
				.map(|p| self.world.root(p).unwrap().number + 1)
				.unwrap_or(1),
			prior,
			author,
			signed_with: key,
			cites,
			cites_number: self.world.get(cites).unwrap().number,
			supersedes: None,
			nonce,
		}
	}

	/// Cross-head ordering: an honest writer cites its list commit at once.
	fn honest_root(&mut self, w: DeviceId, cites: Hash) {
		if self.world.hosted && !self.world.committed.contains_key(&cites) {
			return;
		}
		let mut r = self.make_root(w, Entry::fresh(w).sign, cites);
		// The writer verifies the head first and repairs over one it rejects.
		if let Some(head) = r.prior {
			let judge = self.judge();
			let fs = ForkState::compute(&judge);
			match root_accepted(&judge, &fs, head) {
				None => return,
				Some(false) => r.supersedes = Some(head),
				Some(true) => {}
			}
		}
		let h = self.world.insert_root(r, true);
		self.world.root_head = Some(h);
	}

	/// Revoke-first: a hosted registration is revoked before the removal commits.
	fn revoke(&mut self, gone: &Entry) {
		self.revoke_tokens(vec![gone.id]);
		self.honest.remove(&gone.id);
		self.attacker.insert(gone.sign);
	}

	pub fn apply(&mut self, op: &Op) {
		match op {
			Op::Add { w, at } => {
				let Some(w) = self.honest_writer(*w) else {
					return;
				};
				let Some(base) = self.honest_base(w, *at) else {
					return;
				};
				let id = self.fresh_id();
				self.honest.insert(id);
				let mut devices = self.world.get(base).unwrap().devices.clone();
				devices.push(Entry::fresh(id));
				let v = self.child(base, w, Entry::fresh(w).sign, devices);
				// A stale write loses the hosted race and stays an uncommitted copy.
				let commit = *at == 0 || !self.world.hosted;
				let h = self.publish(v, true, commit);
				self.log
					.push(format!("{op}: honest {w} adds {id}: {}", self.describe(h)));
			}
			Op::Remove { w, at, target } => {
				let Some(w) = self.honest_writer(*w) else {
					return;
				};
				let Some(base) = self.honest_base(w, *at) else {
					return;
				};
				let p = self.world.get(base).unwrap();
				let others: Vec<Entry> = p.devices.iter().copied().filter(|e| e.id != w).collect();
				if others.is_empty() {
					return;
				}
				let gone = others[*target as usize % others.len()];
				let devices = p
					.devices
					.iter()
					.copied()
					.filter(|e| e.id != gone.id)
					.collect();
				self.revoke(&gone);
				let v = self.child(base, w, Entry::fresh(w).sign, devices);
				let commit = *at == 0 || !self.world.hosted;
				let h = self.publish(v, true, commit);
				if commit && *at == 0 {
					self.honest_root(w, h);
				}
				self.log.push(format!(
					"{op}: honest {w} removes {}: {}",
					gone.id,
					self.describe(h)
				));
			}
			Op::Hostile {
				k,
				p,
				copies,
				fresh,
				drops,
			} => self.hostile(op, *k, *p, copies, *fresh, drops),
			Op::HostileRecover { k, pair, pick } => self.hostile_recover(op, *k, *pair, *pick),
			Op::Resolve { w, pref } => {
				let Some(w) = self.honest_writer(*w) else {
					return;
				};
				self.resolve_step(w, *pref, Some(op));
			}
			Op::HonestRoot { w } => {
				let Some(w) = self.honest_writer(*w) else {
					return;
				};
				let Some(base) = self.honest_base(w, 0) else {
					return;
				};
				self.honest_root(w, base);
				self.log
					.push(format!("{op}: honest {w} roots {}", Self::short(base)));
			}
			Op::HostileRoot { k, c } => self.hostile_root(op, *k, *c),
			Op::Garbage { aid } => {
				if self.world.hosted && !self.attacker_has_live_token() {
					return;
				}
				let held: Vec<Hash> = self.world.objects.keys().copied().collect();
				let target = (*aid > 0).then(|| held[(*aid as usize - 1) % held.len()]);
				let n = self.next_nonce();
				let h = self.world.insert_garbage(n, target);
				self.world.list_head = Some(h);
				self.log
					.push(format!("{op}: garbage head {}", Self::short(h)));
			}
			Op::Fault { k, p, kind } => self.fault(op, *k, *p, *kind),
			Op::HostileRepair { k, p, t } => self.hostile_repair(op, *k, *p, *t),
			Op::Repair { w } => {
				let Some(w) = self.honest_writer(*w) else {
					return;
				};
				self.honest_repair(w, Some(op));
			}
			Op::Serve { i } => {
				if self.world.hosted {
					return;
				}
				let held: Vec<Hash> = self.world.versions().map(|(h, _)| h).collect();
				if held.is_empty() {
					return;
				}
				let h = held[*i as usize % held.len()];
				self.world.sighted.insert(h);
				self.world.list_head = Some(h);
				self.log
					.push(format!("{op}: backend serves {}", self.describe(h)));
			}
		}
	}

	fn attacker_has_live_token(&self) -> bool {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		fs.citable.iter().any(|h| {
			self.world
				.get(*h)
				.unwrap()
				.devices
				.iter()
				.any(|e| self.attacker.contains(&e.sign) && self.token_live(e.id))
		})
	}

	/// Cited versions listing an attacker-held key, with that entry, in a
	/// stable order. `pick` chooses one.
	fn attacker_base(&self, k: u8, p: u8) -> Option<(Hash, Entry)> {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		let mut bases: Vec<(Hash, Entry)> = Vec::new();
		for &h in &fs.citable {
			for e in &self.world.get(h).unwrap().devices {
				if self.attacker.contains(&e.sign) {
					bases.push((h, *e));
				}
			}
		}
		if bases.is_empty() {
			return None;
		}
		bases.sort_by_key(|(h, e)| (self.world.get(*h).unwrap().number, *h, *e));
		Some(bases[(p as usize + k as usize * 7) % bases.len()])
	}

	fn hostile(&mut self, op: &Op, k: u8, p: u8, copies: &[u8], fresh: u8, drops: &[u8]) {
		let Some((base, signer)) = self.attacker_base(k, p) else {
			return;
		};
		let parent = self.world.get(base).unwrap().clone();
		let removed = self.judge().line_removed(base);
		let known: Vec<Entry> = self
			.world
			.versions()
			.flat_map(|(_, v)| v.devices.iter().copied())
			.collect::<BTreeSet<_>>()
			.into_iter()
			.collect();
		let mut devices = parent.devices.clone();
		for &d in drops {
			let others: Vec<Entry> = devices.iter().copied().filter(|e| *e != signer).collect();
			if !others.is_empty() {
				let gone = others[d as usize % others.len()];
				devices.retain(|e| *e != gone);
			}
		}
		for &c in copies {
			if known.is_empty() {
				break;
			}
			let e = known[c as usize % known.len()];
			let clash = devices.iter().any(|d| d.id == e.id || d.sign == e.sign)
				|| parent.lists(e.id)
				|| removed.ids.contains_key(&e.id)
				|| removed.keys.contains(&e.sign);
			if !clash {
				devices.push(e);
			}
		}
		for _ in 0..fresh.min(1) {
			let id = self.fresh_id();
			self.attacker.insert(Entry::fresh(id).sign);
			devices.push(Entry::fresh(id));
		}
		let v = self.child(base, signer.id, signer.sign, devices);
		let commit = self.attacker_commits_as(signer.id);
		let h = self.publish(v, false, commit);
		self.log.push(format!(
			"{op}: attacker signs as {}: {}",
			signer.id,
			self.describe(h)
		));
	}

	fn fault(&mut self, op: &Op, k: u8, p: u8, kind: u8) {
		let Some((base, signer)) = self.attacker_base(k, p) else {
			return;
		};
		let parent = self.world.get(base).unwrap().clone();
		let mut v = self.child(base, signer.id, signer.sign, parent.devices.clone());
		let other = parent.devices.iter().find(|e| e.id != signer.id).copied();
		match kind % 4 {
			0 => v.number += 1,
			1 => match other {
				Some(o) => {
					for e in v.devices.iter_mut().filter(|e| e.id == o.id) {
						e.sign = signer.sign + 500;
					}
				}
				None => v.number += 1,
			},
			2 => v.aad += 1,
			_ => match other {
				Some(o) => v.author = o.id,
				None => v.number += 1,
			},
		}
		let commit = self.attacker_commits_as(signer.id);
		let h = self.publish(v, false, commit);
		self.log.push(format!(
			"{op}: attacker faults as {}: {}",
			signer.id,
			self.describe(h)
		));
	}

	/// A repair built to the rules over `target`. A target that is a valid
	/// child is attributed to its author anyway, which is the eviction a
	/// hostile repair would try.
	fn build_repair(&mut self, v: Hash, target: Hash, signer: Entry) -> Option<Version> {
		let judge = self.judge();
		let cat = judge.repair_category(v, target);
		drop(judge);
		if cat == RepairTarget::Pending {
			return None;
		}
		let vv = self.world.get(v)?.clone();
		let first = cat != RepairTarget::NotAChild;
		let attributed = if first {
			let key = self.world.get(target)?.signed_with;
			vv.devices.iter().find(|e| e.sign == key).map(|e| e.id)
		} else {
			None
		};
		if attributed == Some(signer.id) {
			return None;
		}
		let n_pos = if first { vv.number + 1 } else { vv.number };
		let basis = self.basis();
		Some(Version {
			number: vv.number.max(n_pos) + 1,
			parent: Some(v),
			author: signer.id,
			signed_with: signer.sign,
			devices: vv
				.devices
				.iter()
				.filter(|e| Some(e.id) != attributed)
				.copied()
				.collect(),
			recovers: None,
			repairs: Some(target),
			root_basis: attributed.map(|_| basis),
			aad: vv.number + 1,
			nonce: self.next_nonce(),
		})
	}

	fn hostile_repair(&mut self, op: &Op, k: u8, p: u8, t: u8) {
		let Some((base, signer)) = self.attacker_base(k, p) else {
			return;
		};
		let held: Vec<Hash> = self.world.objects.keys().copied().collect();
		let target = held[t as usize % held.len()];
		if target == base || self.world.root(target).is_some() {
			return;
		}
		let Some(r) = self.build_repair(base, target, signer) else {
			return;
		};
		let commit = self.attacker_commits_as(signer.id);
		let h = self.publish(r, false, commit);
		self.log.push(format!(
			"{op}: attacker repairs as {}: {}",
			signer.id,
			self.describe(h)
		));
	}

	/// The writer path for a head with no valid verdict: a repair on the
	/// version the writer reads under, case A when the fault is attributable.
	fn honest_repair(&mut self, w: DeviceId, op: Option<&Op>) -> bool {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		let (Some(cur), Some(head)) = (fs.current(), self.world.list_head) else {
			return false;
		};
		if judge.is_valid(head) || head == cur {
			return false;
		}
		if self.world.get(cur).unwrap().entry(w) != Some(&Entry::fresh(w)) {
			return false;
		}
		drop(judge);
		let Some(r) = self.build_repair(cur, head, Entry::fresh(w)) else {
			return false;
		};
		let gone: Vec<DeviceId> = self
			.world
			.get(cur)
			.unwrap()
			.devices
			.iter()
			.filter(|e| !r.devices.contains(e))
			.map(|e| e.id)
			.collect();
		self.revoke_tokens(gone);
		let h = self.publish(r, true, true);
		self.honest_root(w, h);
		let tag = op.map(|o| o.to_string()).unwrap_or_else(|| "settle".into());
		self.log
			.push(format!("{tag}: honest {w} repairs: {}", self.describe(h)));
		if let Verdict::Fault(why) = self.judge().verdict(h) {
			self.violations.push(Violation {
				kind: Kind::HonestRecoveryInvalid,
				step: self.log.len(),
				detail: format!("repair {} is a chain fault: {why}", Self::short(h)),
			});
		}
		true
	}

	fn hostile_root(&mut self, op: &Op, k: u8, c: u8) {
		let Some((cites, signer)) = self.attacker_base(k, c) else {
			return;
		};
		if self.world.hosted
			&& (!self.attacker_commits_as(signer.id) || !self.world.committed.contains_key(&cites))
		{
			return;
		}
		let r = self.make_root(signer.id, signer.sign, cites);
		let number = r.number;
		let h = self.world.insert_root(r, false);
		self.world.root_head = Some(h);
		self.log.push(format!(
			"{op}: attacker root {number} as {} citing {}",
			signer.id,
			Self::short(cites)
		));
	}

	fn build_recovery(&mut self, a: Hash, b: Hash, t: Hash, signer: Entry) -> Option<Version> {
		let judge = self.judge();
		let shape = judge.shape(a, b, t)?;
		drop(judge);
		let vt = self.world.get(t)?;
		let number = self.world.get(a)?.number.max(self.world.get(b)?.number) + 1;
		let removes = shape.devices.len() < vt.devices.len();
		let aad = vt.number + 1;
		let (lo, hi) = if a < b { (a, b) } else { (b, a) };
		let basis = self.basis();
		Some(Version {
			number,
			parent: Some(t),
			author: signer.id,
			signed_with: signer.sign,
			devices: shape.devices,
			recovers: Some([lo, hi]),
			repairs: None,
			root_basis: removes.then_some(basis),
			aad,
			nonce: self.next_nonce(),
		})
	}

	/// Whether `e` is identical in C and both tips of the pair.
	fn eligible(&self, a: Hash, b: Hash, e: &Entry) -> bool {
		let Some(c) = self.world.nearest_common_ancestor(a, b) else {
			return false;
		};
		[c, a, b]
			.iter()
			.all(|h| self.world.get(*h).unwrap().entry(e.id) == Some(e))
	}

	fn hostile_recover(&mut self, op: &Op, k: u8, pair: u8, pick: u8) {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		let pairs = fs.pairs(&judge);
		drop(judge);
		if pairs.is_empty() {
			return;
		}
		let (a, b) = pairs[pair as usize % pairs.len()];
		let c = self.world.nearest_common_ancestor(a, b).unwrap();
		let signers: Vec<Entry> = self
			.world
			.get(c)
			.unwrap()
			.devices
			.iter()
			.copied()
			.filter(|e| self.attacker.contains(&e.sign) && self.eligible(a, b, e))
			.collect();
		if signers.is_empty() {
			return;
		}
		let signer = signers[k as usize % signers.len()];
		let t = if pick.is_multiple_of(2) { a } else { b };
		let Some(r) = self.build_recovery(a, b, t, signer) else {
			return;
		};
		let commit = self.attacker_commits_as(signer.id);
		let h = self.publish(r, false, commit);
		self.log.push(format!(
			"{op}: attacker recovers as {}: {}",
			signer.id,
			self.describe(h)
		));
	}

	/// One step of the resolution procedure: the lowest-key pair, the
	/// preferred tip as parent when it is in the pair, else the lower hash.
	/// Returns whether a recovery was committed.
	fn resolve_step(&mut self, w: DeviceId, pref: u8, op: Option<&Op>) -> bool {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		let pairs = fs.pairs(&judge);
		drop(judge);
		let me = Entry::fresh(w);
		let pick = if self.rules.writer_first_eligible {
			pairs
				.iter()
				.copied()
				.find(|&(a, b)| self.eligible(a, b, &me))
		} else {
			pairs
				.first()
				.copied()
				.filter(|&(a, b)| self.eligible(a, b, &me))
		};
		let Some((a, b)) = pick else {
			return false;
		};
		let preferred = (pref > 0).then(|| fs.tips[(pref as usize - 1) % fs.tips.len()]);
		let t = match preferred {
			Some(p) if p == a || p == b => p,
			_ => a.min(b),
		};
		let Some(r) = self.build_recovery(a, b, t, me) else {
			return false;
		};
		let gone: Vec<DeviceId> = self
			.world
			.get(t)
			.unwrap()
			.devices
			.iter()
			.filter(|e| !r.devices.contains(e))
			.map(|e| e.id)
			.collect();
		self.revoke_tokens(gone);
		let h = self.publish(r, true, true);
		let tag = op.map(|o| o.to_string()).unwrap_or_else(|| "settle".into());
		self.log
			.push(format!("{tag}: honest {w} recovers: {}", self.describe(h)));
		if let Verdict::Fault(why) = self.judge().verdict(h) {
			self.violations.push(Violation {
				kind: Kind::HonestRecoveryInvalid,
				step: self.log.len(),
				detail: format!("{} is a chain fault: {why}", Self::short(h)),
			});
		}
		true
	}

	pub fn check(&mut self, step: usize) {
		let judge = Judge::new(&self.world, self.rules);
		let fs = ForkState::compute(&judge);
		check_state(&judge, &fs, step, &mut self.violations);
		for (&h, before) in &self.verdicts {
			let now = judge.verdict(h);
			if *before != Verdict::NoVerdict && now != *before {
				self.violations.push(Violation {
					kind: Kind::VerdictSplit,
					step,
					detail: format!("{} went from {before:?} to {now:?}", Self::short(h)),
				});
			}
		}
		let hashes: Vec<Hash> = self.world.versions().map(|(h, _)| h).collect();
		for h in hashes {
			self.verdicts.insert(h, judge.verdict(h));
		}
		if let Some(cur) = fs.current() {
			for (h, r) in self.world.roots() {
				if r.number > self.good_root.version && root_accepted(&judge, &fs, h) == Some(true)
				{
					self.good_root = RootBasis {
						version: r.number,
						hash: h,
					};
				}
			}
			let hit = lists_any(&self.world, cur, &self.ever_revoked.0, &self.ever_revoked.1);
			if !hit.is_empty() {
				self.violations.push(Violation {
					kind: Kind::RevocationUndone,
					step,
					detail: format!(
						"current {} lists earlier revoked {:?}",
						self.describe(cur),
						hit
					),
				});
			}
			let (ids, keys) = revoked_for(&judge, cur);
			self.ever_revoked.0.extend(ids);
			self.ever_revoked.1.extend(keys);
		}
	}

	/// The attacker loses write access; honest writers repair and resolve
	/// until the drive is usable or nobody honest can act.
	pub fn settle(&mut self, step: usize) -> Settled {
		let start = self.clone();
		loop {
			let fs = self.state();
			let tips = fs.tips.len();
			let writers: Vec<DeviceId> = self.honest.iter().copied().collect();
			if tips <= 1 {
				let head_ok = self.head_valid(&self.judge());
				if head_ok || !writers.iter().any(|&w| self.honest_repair(w, None)) {
					break;
				}
				self.check(step);
				continue;
			}
			if !writers.iter().any(|&w| self.resolve_step(w, 0, None)) {
				break;
			}
			self.check(step);
			if self.state().tips.len() >= tips {
				break;
			}
		}
		let fs = self.state();
		if !fs.forked() {
			let listed = fs.current().is_some_and(|c| {
				let v = self.world.get(c).unwrap();
				self.honest
					.iter()
					.any(|&w| v.entry(w) == Some(&Entry::fresh(w)))
			});
			if listed && !self.head_valid(&self.judge()) {
				self.violations.push(Violation {
					kind: Kind::Wedged,
					step,
					detail: format!(
						"unforked, but no honest writer can build on or repair head {}",
						self.world.list_head.map(Self::short).unwrap_or_default()
					),
				});
				return Settled::Stuck;
			}
			if !self.head_valid(&self.judge()) {
				return Settled::NoHonestSigner;
			}
			return Settled::Unforked;
		}
		let judge = self.judge();
		let pairs = fs.pairs(&judge);
		drop(judge);
		let ready = pairs.iter().find_map(|&(a, b)| {
			self.honest
				.iter()
				.find(|&&w| self.eligible(a, b, &Entry::fresh(w)))
				.map(|w| (w, a, b))
		});
		if let Some((w, a, b)) = ready {
			self.violations.push(Violation {
				kind: Kind::Wedged,
				step,
				detail: format!(
					"frozen with {} tips; honest {w} may sign {}+{} but the writer's pair rule never picks it",
					fs.tips.len(),
					Self::short(a),
					Self::short(b)
				),
			});
			return Settled::Stuck;
		}
		match start.escape(3) {
			Some(path) => {
				self.log.push(format!(
					"dead end; this order would unfreeze: {}",
					path.join(" then ")
				));
				Settled::DeadEnd
			}
			None => Settled::NoHonestSigner,
		}
	}

	/// Searches every honest recovery (any pair, any eligible honest signer,
	/// either parent) up to `depth` deep for a way out of the freeze.
	fn escape(&self, depth: usize) -> Option<Vec<String>> {
		let judge = self.judge();
		let fs = ForkState::compute(&judge);
		if !fs.forked() {
			return Some(Vec::new());
		}
		if depth == 0 {
			return None;
		}
		let pairs = fs.pairs(&judge);
		drop(judge);
		for (a, b) in pairs {
			for &w in &self.honest {
				let me = Entry::fresh(w);
				if !self.eligible(a, b, &me) {
					continue;
				}
				for t in [a, b] {
					let mut next = self.clone();
					let Some(r) = next.build_recovery(a, b, t, me) else {
						continue;
					};
					next.publish(r, true, true);
					if let Some(mut rest) = next.escape(depth - 1) {
						rest.insert(
							0,
							format!(
								"{w} over {}+{} on {}",
								Self::short(a),
								Self::short(b),
								Self::short(t)
							),
						);
						return Some(rest);
					}
				}
			}
		}
		None
	}
}
