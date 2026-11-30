//! # Scenarios
//!
//! A scenario is a starting device list and a list of operations by honest
//! devices and by an attacker. Every operation parameter is an index taken
//! modulo whatever is available when it runs, so any sub-list of a scenario
//! still replays. That is what lets the shrinker delete operations freely.
//!
//! The attacker holds the keys of the hostile devices it starts with, of every
//! device it adds, and of every honest device that gets removed (a removal is
//! modeled as the device having been stolen). The backend is hostile in the
//! simplest way: every object the attacker uploads is served as cited.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use crate::check::{check_state, lists_any, revoked_for, Kind, Violation};
use crate::fork::ForkState;
use crate::model::{normalize, DeviceId, Entry, Hash, KeyId, Version, World};
use crate::rng::Rng;
use crate::rules::{Judge, Rules, Verdict};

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scenario {
	pub honest: u8,
	pub hostile: u8,
	pub ops: Vec<Op>,
}

impl Scenario {
	pub fn generate(rng: &mut Rng) -> Self {
		let honest = 1 + rng.below(3) as u8;
		let hostile = 1 + rng.below(2) as u8;
		let n = 2 + rng.below(13);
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
				_ => Op::Resolve {
					w: small(rng, 4),
					pref: small(rng, 4),
				},
			})
			.collect();
		Scenario {
			honest,
			hostile,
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
		}
	}
}

impl fmt::Display for Scenario {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "h{}m{}", self.honest, self.hostile)?;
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
				_ => return Err(format!("unknown op {p}")),
			});
		}
		Ok(Scenario {
			honest: num(h)?,
			hostile: num(m)?,
			ops,
		})
	}
}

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
	/// Frozen although an honest device is eligible for a current pair.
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
	next_id: DeviceId,
	nonce: u32,
	verdicts: BTreeMap<Hash, Verdict>,
	ever_revoked: (BTreeSet<DeviceId>, BTreeSet<KeyId>),
	pub violations: Vec<Violation>,
	pub log: Vec<String>,
}

impl Sim {
	pub fn new(rules: Rules, honest: u8, hostile: u8) -> Self {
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
			root_basis: None,
			nonce: 0,
		};
		let mut world = World::default();
		world.insert(v1, true, true);
		Sim {
			rules,
			world,
			honest: (0..honest).collect(),
			attacker: devices[honest as usize..].iter().map(|e| e.sign).collect(),
			next_id: total,
			nonce: 1,
			verdicts: BTreeMap::new(),
			ever_revoked: Default::default(),
			violations: Vec::new(),
			log: Vec::new(),
		}
	}

	pub fn run(rules: Rules, sc: &Scenario) -> Outcome {
		let mut sim = Sim::new(rules, sc.honest, sc.hostile);
		for (i, op) in sc.ops.iter().enumerate() {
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

	fn state(&self) -> ForkState {
		ForkState::compute(&Judge::new(&self.world, self.rules))
	}

	fn short(h: Hash) -> String {
		format!("{:04x}", h >> 48)
	}

	fn describe(&self, h: Hash) -> String {
		let v = self.world.get(h).unwrap();
		let ids: Vec<String> = v.devices.iter().map(|e| e.id.to_string()).collect();
		format!(
			"v{}#{} by {} [{}]{}",
			v.number,
			Self::short(h),
			v.author,
			ids.join(","),
			match v.recovers {
				Some([a, b]) => format!(" recovers {},{}", Self::short(a), Self::short(b)),
				None => String::new(),
			}
		)
	}

	/// The version an honest writer builds on, if it may write at all.
	fn honest_base(&self, w: DeviceId, at: u8) -> Option<Hash> {
		let judge = Judge::new(&self.world, self.rules);
		let fs = ForkState::compute(&judge);
		let listed = |h: &Hash| {
			let e = self.world.get(*h).unwrap().entry(w);
			e.is_some() && *e.unwrap() == Entry::fresh(w)
		};
		if at == 0 {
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
			root_basis: removes.then_some(0),
			nonce: self.next_nonce(),
		}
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
				let h = self.world.insert(v, true, true);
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
				let v = self.child(base, w, Entry::fresh(w).sign, devices);
				let h = self.world.insert(v, true, true);
				// A removed device is treated as stolen: its key now signs for the attacker.
				self.honest.remove(&gone.id);
				self.attacker.insert(gone.sign);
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
		}
	}

	fn hostile(&mut self, op: &Op, k: u8, p: u8, copies: &[u8], fresh: u8, drops: &[u8]) {
		let judge = Judge::new(&self.world, self.rules);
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
			return;
		}
		bases.sort_by_key(|(h, e)| (self.world.get(*h).unwrap().number, *h, *e));
		let (base, signer) = bases[(p as usize + k as usize * 7) % bases.len()];
		let parent = self.world.get(base).unwrap().clone();
		let removed = judge.line_removed(base);
		drop(judge);
		let mut known: Vec<Entry> = self
			.world
			.objects
			.values()
			.flat_map(|v| v.devices.iter().copied())
			.collect::<BTreeSet<_>>()
			.into_iter()
			.collect();
		known.sort();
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
		let h = self.world.insert(v, true, false);
		self.log.push(format!(
			"{op}: attacker signs as {}: {}",
			signer.id,
			self.describe(h)
		));
	}

	fn build_recovery(&mut self, a: Hash, b: Hash, t: Hash, signer: Entry) -> Option<Version> {
		let judge = Judge::new(&self.world, self.rules);
		let shape = judge.shape(a, b, t)?;
		let vt = self.world.get(t)?;
		let number = self.world.get(a)?.number.max(self.world.get(b)?.number) + 1;
		let removes = shape.devices.len() < vt.devices.len();
		let (lo, hi) = if a < b { (a, b) } else { (b, a) };
		Some(Version {
			number,
			parent: Some(t),
			author: signer.id,
			signed_with: signer.sign,
			devices: shape.devices,
			recovers: Some([lo, hi]),
			root_basis: removes.then_some(0),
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
		let judge = Judge::new(&self.world, self.rules);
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
		let h = self.world.insert(r, true, false);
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
		let judge = Judge::new(&self.world, self.rules);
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
		let h = self.world.insert(r, true, true);
		let tag = op.map(|o| o.to_string()).unwrap_or_else(|| "settle".into());
		self.log
			.push(format!("{tag}: honest {w} recovers: {}", self.describe(h)));
		let judge = Judge::new(&self.world, self.rules);
		if let Verdict::Fault(why) = judge.verdict(h) {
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
		let hashes: Vec<Hash> = self.world.objects.keys().copied().collect();
		for h in hashes {
			self.verdicts.insert(h, judge.verdict(h));
		}
		if let Some(cur) = fs.current() {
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

	/// The attacker loses write access; honest writers resolve until the drive
	/// is unforked or nobody honest can sign.
	pub fn settle(&mut self, step: usize) -> Settled {
		let start = self.clone();
		// With the attacker silenced, each valid recovery replaces two tips by
		// one; stop when a round makes no progress.
		loop {
			let tips = self.state().tips.len();
			if tips <= 1 {
				return Settled::Unforked;
			}
			let writers: Vec<DeviceId> = self.honest.iter().copied().collect();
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
			return Settled::Unforked;
		}
		let judge = Judge::new(&self.world, self.rules);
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
		match start.escape(4) {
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
		let judge = Judge::new(&self.world, self.rules);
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
					next.world.insert(r, true, true);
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
