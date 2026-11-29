//! # Head walks under a work cap
//!
//! A reader that cannot open a head walks down its declared parents until it
//! reaches a version it holds, then opens upward. The walk runs in attempts
//! under a local cap. Pending heads, sightings and held versions are durable;
//! walk progress and the shared-budget cursor are a cache that a restart
//! wipes. A walk that reaches a name another walk saved joins it. The device
//! list simulator treats every walk as instant; this module checks that the
//! cap, restarts and joins change only the number of attempts, never the
//! verdict or the sighting, which is what makes that shortcut sound.
//!
//! ```rust
//! use sd_device_list_sim::walk::{Object, Outcome, Reader, Store};
//!
//! let mut store = Store::default();
//! store.put(1, Object::Version { parent: None });
//! store.put(2, Object::Version { parent: Some(1) });
//! store.put(3, Object::Version { parent: Some(2) });
//! let mut reader = Reader::holding(&[1], false);
//! reader.serve(3);
//! reader.drain(&mut store, 1, 100);
//! assert_eq!(reader.outcome(3), Some(Outcome::Valid));
//! assert!(reader.sighted.contains(&3));
//! ```

use std::collections::{BTreeMap, BTreeSet};

pub type Name = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
	/// A version that passes reader rules 1, 2, 5 and 6 and declares its real
	/// parent.
	Version { parent: Option<Name> },
	/// Garbage or a version that fails the rules, declaring `aid` as parent.
	Bad { aid: Option<Name> },
}

impl Object {
	fn declared(self) -> Option<Name> {
		match self {
			Object::Version { parent } => parent,
			Object::Bad { aid } => aid,
		}
	}
}

/// The backend's objects by name. A bucket writer can keep a walk alive by
/// uploading each declared name just before the reader fetches it, until its
/// credentials are rotated.
#[derive(Clone, Debug, Default)]
pub struct Store {
	pub objects: BTreeMap<Name, Object>,
	/// Names the live extender answers on demand, each with a fresh garbage
	/// object that declares the next one.
	pub lure: BTreeSet<Name>,
	pub rotated: bool,
	next_lure: Name,
}

impl Store {
	pub fn put(&mut self, n: Name, o: Object) {
		self.objects.insert(n, o);
	}

	/// Start a live extension at `n`; new names are drawn from `from` up.
	pub fn extend_live(&mut self, n: Name, from: Name) {
		self.lure.insert(n);
		self.next_lure = from;
	}

	fn fetch(&mut self, n: Name) -> Option<Object> {
		if let Some(o) = self.objects.get(&n) {
			return Some(*o);
		}
		if self.rotated || !self.lure.remove(&n) {
			return None;
		}
		let next = self.next_lure;
		self.next_lure += 1;
		self.lure.insert(next);
		let o = Object::Bad { aid: Some(next) };
		self.objects.insert(n, o);
		Some(o)
	}
}

/// How a joining head takes the outcome of the walk it joined.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JoinRule {
	/// The joining head takes the joined walk's outcome, and a failed upward
	/// opening of the joined head ends that walk (rev 13 read word for word).
	Rev13Literal,
	/// The joining head opens from the saved versions below the join point
	/// whenever they verified, so its outcome is its own full path's.
	#[default]
	OwnPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
	/// The head opened as a valid version and is sighted.
	Valid,
	/// The walk ended: a missing name, a loop, garbage or a failed opening.
	/// The head has no verdict.
	Ended,
}

#[derive(Clone, Debug, Default)]
struct Walk {
	own: Vec<Name>,
	joined: Option<(Name, usize)>,
	done: Option<Outcome>,
}

#[derive(Clone, Debug, Default)]
struct Cache {
	walks: BTreeMap<Name, Walk>,
	facts: BTreeMap<Name, Object>,
}

#[derive(Clone, Debug, Default)]
pub struct Reader {
	pub held: BTreeSet<Name>,
	pub pending: BTreeSet<Name>,
	pub sighted: BTreeSet<Name>,
	outcomes: BTreeMap<Name, Outcome>,
	/// Keep the shared-budget cursor in the durable record instead of the
	/// cache. Rev 13 keeps it with the cache.
	pub durable_cursor: bool,
	pub join: JoinRule,
	cursor: Option<Name>,
	cache: Cache,
	pub attempts: usize,
	pub fetches: usize,
}

impl Reader {
	pub fn holding(held: &[Name], durable_cursor: bool) -> Self {
		Reader {
			held: held.iter().copied().collect(),
			durable_cursor,
			..Reader::default()
		}
	}

	pub fn outcome(&self, head: Name) -> Option<Outcome> {
		self.outcomes.get(&head).copied()
	}

	/// A head read: a held head is sighted at once, any other becomes pending.
	/// A head change adds a pending head and drops none. An ended walk is no
	/// verdict, so reading that head again starts a fresh walk.
	pub fn serve(&mut self, head: Name) {
		if self.held.contains(&head) {
			self.sighted.insert(head);
			self.outcomes.insert(head, Outcome::Valid);
			return;
		}
		match self.outcomes.get(&head) {
			Some(Outcome::Valid) => {}
			Some(Outcome::Ended) => {
				// An ended walk records no fact, so the retry must not join
				// any ended walk whose missing name may have arrived since.
				self.outcomes.remove(&head);
				self.cache
					.walks
					.retain(|_, w| w.done != Some(Outcome::Ended));
				self.pending.insert(head);
			}
			None => {
				self.pending.insert(head);
			}
		}
	}

	/// A restart or an eviction: walk progress goes, durable state stays.
	pub fn restart(&mut self) {
		self.cache = Cache::default();
		if !self.durable_cursor {
			self.cursor = None;
		}
	}

	fn walk(&mut self, head: Name) -> &mut Walk {
		self.cache.walks.entry(head).or_default()
	}

	fn active(&mut self) -> Vec<Name> {
		let heads: Vec<Name> = self.pending.iter().copied().collect();
		heads
			.into_iter()
			.filter(|h| {
				let w = self.walk(*h);
				w.done.is_none() && w.joined.is_none()
			})
			.collect()
	}

	/// One attempt: each active walk gets one name in turn, in head order
	/// from the cursor, until `cap` names are spent (at least one).
	pub fn attempt(&mut self, store: &mut Store, cap: usize) {
		self.attempts += 1;
		let budget = cap.max(1);
		let mut spent = 0;
		while spent < budget {
			let order = self.active();
			if order.is_empty() {
				break;
			}
			let start = self
				.cursor
				.and_then(|c| order.iter().position(|h| *h > c))
				.unwrap_or(0);
			for i in 0..order.len() {
				if spent == budget {
					break;
				}
				let head = order[(start + i) % order.len()];
				let w = self.walk(head);
				if w.done.is_some() || w.joined.is_some() {
					continue;
				}
				self.step(store, head);
				self.cursor = Some(head);
				spent += 1;
			}
		}
	}

	/// Run attempts until nothing is pending or `limit` attempts pass.
	pub fn drain(&mut self, store: &mut Store, cap: usize, limit: usize) -> bool {
		for _ in 0..limit {
			if self.pending.is_empty() {
				return true;
			}
			self.attempt(store, cap);
		}
		self.pending.is_empty()
	}

	fn step(&mut self, store: &mut Store, head: Name) {
		self.advance(store, head);
		self.settle();
	}

	fn advance(&mut self, store: &mut Store, head: Name) {
		let next = match self.walk(head).own.last().copied() {
			None => Some(head),
			Some(last) => self.cache.facts.get(&last).and_then(|o| o.declared()),
		};
		let Some(n) = next.filter(|n| !self.cache.walks[&head].own.contains(n)) else {
			return self.finish(head, Outcome::Ended);
		};
		self.fetches += 1;
		let Some(obj) = store.fetch(n) else {
			return self.finish(head, Outcome::Ended);
		};
		self.cache.facts.insert(n, obj);
		self.walk(head).own.push(n);
		match obj.declared() {
			None => self.finish(head, Outcome::Ended),
			Some(p) if self.held.contains(&p) => {
				let out = self.open(head);
				self.finish(head, out);
			}
			Some(p) if self.cache.walks[&head].own.contains(&p) => {
				self.finish(head, Outcome::Ended);
			}
			Some(p) => {
				let saved = self
					.cache
					.walks
					.iter()
					.filter(|(h, _)| **h != head)
					.find_map(|(h, w)| w.own.iter().position(|x| *x == p).map(|i| (*h, i)));
				if let Some(j) = saved {
					self.walk(head).joined = Some(j);
				}
			}
		}
	}

	/// The names on `head`'s full path, following joins; `None` on a repeat.
	fn full_path(&self, head: Name) -> Option<Vec<Name>> {
		let mut out = Vec::new();
		let mut seen_walks = BTreeSet::new();
		let mut cur = (head, 0usize);
		loop {
			if !seen_walks.insert(cur.0) {
				return None;
			}
			let w = self.cache.walks.get(&cur.0)?;
			for n in &w.own[cur.1.min(w.own.len())..] {
				if out.contains(n) {
					return None;
				}
				out.push(*n);
			}
			match w.joined {
				Some(j) => cur = j,
				None => return Some(out),
			}
		}
	}

	/// Opening upward from the held name below the head's own path: each
	/// valid version becomes held until the first that is not, and the head is
	/// valid only if every one is.
	fn open(&mut self, head: Name) -> Outcome {
		let own = self.cache.walks[&head].own.clone();
		for n in own.iter().rev() {
			if !matches!(self.cache.facts.get(n), Some(Object::Version { .. })) {
				return Outcome::Ended;
			}
			self.held.insert(*n);
		}
		Outcome::Valid
	}

	fn finish(&mut self, head: Name, out: Outcome) {
		self.walk(head).done = Some(out);
		if out == Outcome::Valid {
			self.sighted.insert(head);
		}
		self.pending.remove(&head);
		self.outcomes.insert(head, out);
	}

	/// Resolve joined walks: a repeat on the full path ends the walk, and a
	/// finished terminal walk decides the joining head.
	fn settle(&mut self) {
		loop {
			let mut changed = false;
			let joined: Vec<Name> = self
				.cache
				.walks
				.iter()
				.filter(|(_, w)| w.done.is_none() && w.joined.is_some())
				.map(|(h, _)| *h)
				.collect();
			for head in joined {
				if self.full_path(head).is_none() {
					self.finish(head, Outcome::Ended);
					changed = true;
					continue;
				}
				let (b, idx) = self.cache.walks[&head].joined.unwrap();
				let jn = self.cache.walks[&b].own[idx];
				let b_done = self.cache.walks[&b].done;
				let out = match (self.held.contains(&jn), self.join, b_done) {
					(true, JoinRule::Rev13Literal, Some(Outcome::Ended)) => Some(Outcome::Ended),
					(true, JoinRule::Rev13Literal, None) => None,
					(true, _, _) => Some(self.open(head)),
					(false, _, Some(_)) => Some(Outcome::Ended),
					(false, _, None) => None,
				};
				if let Some(out) = out {
					self.finish(head, out);
					changed = true;
				}
			}
			if !changed {
				return;
			}
		}
	}
}

/// The verdict `head`'s own full path gives alone, with no cap: walk down
/// until a held name, a missing name or a repeat, then open upward.
pub fn oracle(store: &Store, held: &BTreeSet<Name>, head: Name) -> Outcome {
	if held.contains(&head) {
		return Outcome::Valid;
	}
	let mut path = Vec::new();
	let mut n = head;
	loop {
		let Some(o) = store.objects.get(&n) else {
			return Outcome::Ended;
		};
		if path.contains(&n) {
			return Outcome::Ended;
		}
		path.push(n);
		match o.declared() {
			None => return Outcome::Ended,
			Some(p) if held.contains(&p) => break,
			Some(p) => n = p,
		}
	}
	if path
		.iter()
		.all(|n| matches!(store.objects[n], Object::Version { .. }))
	{
		Outcome::Valid
	} else {
		Outcome::Ended
	}
}
