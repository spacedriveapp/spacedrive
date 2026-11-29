//! # Hand-built histories
//!
//! A small builder for writing spec vectors and regression tests as explicit
//! version graphs, without going through the randomized operation language.
//! Every device uses [`Entry::fresh`] unless a test passes its own entry, so
//! a copied entry is simply the same `Entry` value placed on another branch.
//! Every version is recorded as a head sighting unless a test says otherwise.
//!
//! ```rust
//! use sd_device_list_sim::model::Entry;
//! use sd_device_list_sim::rules::Verdict;
//! use sd_device_list_sim::{Builder, Rules};
//!
//! let (mut b, v1) = Builder::new(&[0, 1]);
//! let v2 = b.edit(v1, 0, &[Entry::fresh(2)], &[1], true);
//! assert_eq!(b.verdict(Rules::PROPOSED, v2), Verdict::Valid);
//! ```

use std::collections::BTreeSet;

use crate::model::{normalize, DeviceId, Entry, Hash, Root, RootBasis, Version, World};
use crate::rules::{Judge, Rules, Verdict};

#[derive(Clone, Debug, Default)]
pub struct Builder {
	pub world: World,
	/// Signers whose recoveries and repairs are not marked honest.
	pub hostile: BTreeSet<DeviceId>,
	/// Whether new versions are recorded as head sightings.
	pub unsighted: bool,
	nonce: u32,
}

impl Builder {
	/// Version 1, signed by the first id, listing `ids`.
	pub fn new(ids: &[DeviceId]) -> (Self, Hash) {
		let mut b = Builder::default();
		let devices = normalize(ids.iter().map(|&i| Entry::fresh(i)).collect());
		let h = b.world.insert(
			Version {
				number: 1,
				parent: None,
				author: ids[0],
				signed_with: Entry::fresh(ids[0]).sign,
				devices,
				recovers: None,
				repairs: None,
				root_basis: None,
				aad: 1,
				nonce: 0,
			},
			true,
			true,
		);
		b.world.commit_list(h);
		(b, h)
	}

	/// Hosted from the start: version 1 is committed at head number 1.
	pub fn hosted(ids: &[DeviceId]) -> (Self, Hash) {
		let (mut b, h) = Builder::new(ids);
		b.world.hosted = true;
		b.world.committed.insert(h, 1);
		(b, h)
	}

	fn next(&mut self) -> u32 {
		self.nonce += 1;
		self.nonce
	}

	/// The root position an honest remover would sign against now.
	pub fn basis(&self) -> RootBasis {
		match self.world.root_head {
			Some(h) => RootBasis {
				version: self.world.root(h).unwrap().number,
				hash: h,
			},
			None => RootBasis::EMPTY,
		}
	}

	/// Stores `v` as a sighted, committed head unless `unsighted` is set.
	pub fn put(&mut self, v: Version, honest: bool) -> Hash {
		let h = self.world.insert(v, !self.unsighted, honest);
		if !self.unsighted {
			self.world.commit_list(h);
		}
		h
	}

	/// An ordinary child of `parent` signed by `author`, listing exactly `devices`.
	pub fn child(
		&mut self,
		parent: Hash,
		author: DeviceId,
		devices: &[Entry],
		honest: bool,
	) -> Hash {
		let nonce = self.next();
		let p = self.world.get(parent).expect("parent held");
		let devices = normalize(devices.to_vec());
		let removes = p.devices.iter().any(|e| !devices.contains(e));
		let v = Version {
			number: p.number + 1,
			parent: Some(parent),
			author,
			signed_with: Entry::fresh(author).sign,
			devices,
			recovers: None,
			repairs: None,
			root_basis: removes.then(|| self.basis()),
			aad: p.number + 1,
			nonce,
		};
		self.put(v, honest)
	}

	/// `parent`'s list plus `add` minus the ids in `remove`.
	pub fn edit(
		&mut self,
		parent: Hash,
		author: DeviceId,
		add: &[Entry],
		remove: &[DeviceId],
		honest: bool,
	) -> Hash {
		let mut devices: Vec<Entry> = self.world.get(parent).unwrap().devices.clone();
		devices.retain(|e| !remove.contains(&e.id));
		devices.extend_from_slice(add);
		self.child(parent, author, &devices, honest)
	}

	/// A version built by hand, for faults: `f` edits an honest-looking child.
	pub fn raw(&mut self, parent: Hash, author: DeviceId, f: impl FnOnce(&mut Version)) -> Hash {
		let nonce = self.next();
		let p = self.world.get(parent).expect("parent held");
		let mut v = Version {
			number: p.number + 1,
			parent: Some(parent),
			author,
			signed_with: Entry::fresh(author).sign,
			devices: p.devices.clone(),
			recovers: None,
			repairs: None,
			root_basis: None,
			aad: p.number + 1,
			nonce,
		};
		f(&mut v);
		v.devices = normalize(v.devices);
		self.put(v, false)
	}

	/// A recovery of `a` and `b` on parent `t` whose devices are exactly
	/// `devices`, or the membership the rules derive when `devices` is None.
	/// It counts as honest unless `signer` is in `hostile`.
	pub fn recover(
		&mut self,
		rules: Rules,
		a: Hash,
		b: Hash,
		t: Hash,
		signer: DeviceId,
		devices: Option<&[Entry]>,
	) -> Hash {
		let honest = !self.hostile.contains(&signer);
		let nonce = self.next();
		let derived = Judge::new(&self.world, rules)
			.shape(a, b, t)
			.expect("tips share an ancestor")
			.devices;
		let devices = devices.map(|d| normalize(d.to_vec())).unwrap_or(derived);
		let vt = self.world.get(t).unwrap();
		let removes = vt.devices.iter().any(|e| !devices.contains(e));
		let number = self
			.world
			.get(a)
			.unwrap()
			.number
			.max(self.world.get(b).unwrap().number)
			+ 1;
		let v = Version {
			number,
			parent: Some(t),
			author: signer,
			signed_with: Entry::fresh(signer).sign,
			devices,
			recovers: Some([a.min(b), a.max(b)]),
			repairs: None,
			root_basis: removes.then(|| self.basis()),
			aad: vt.number + 1,
			nonce,
		};
		self.put(v, honest)
	}

	/// A chain repair with parent `v` naming `target`, numbered and listed by
	/// the rules: case A removes the attributed device.
	pub fn repair(&mut self, rules: Rules, v: Hash, target: Hash, signer: DeviceId) -> Hash {
		let honest = !self.hostile.contains(&signer);
		let nonce = self.next();
		let judge = Judge::new(&self.world, rules);
		let cat = judge
			.repair_category(v, target)
			.ok()
			.flatten()
			.unwrap_or(false);
		let vv = self.world.get(v).unwrap().clone();
		let attributed = cat
			.then(|| {
				let key = self.world.get(target).unwrap().signed_with;
				vv.devices.iter().find(|e| e.sign == key).map(|e| e.id)
			})
			.flatten();
		let n_pos = if cat { vv.number + 1 } else { vv.number };
		let devices: Vec<Entry> = vv
			.devices
			.iter()
			.filter(|e| Some(e.id) != attributed)
			.copied()
			.collect();
		let r = Version {
			number: vv.number.max(n_pos) + 1,
			parent: Some(v),
			author: signer,
			signed_with: Entry::fresh(signer).sign,
			devices,
			recovers: None,
			repairs: Some(target),
			root_basis: attributed.map(|_| self.basis()),
			aad: vv.number + 1,
			nonce,
		};
		self.put(r, honest)
	}

	/// Garbage set as the head, with an optional declared parent name.
	pub fn garbage(&mut self, aid: Option<Hash>) -> Hash {
		let nonce = self.next();
		let h = self.world.insert_garbage(nonce, aid);
		self.world.list_head = Some(h);
		h
	}

	/// A root by `author` citing `cites`, committed as the root head.
	pub fn root(&mut self, author: DeviceId, cites: Hash) -> Hash {
		let nonce = self.next();
		let prior = self.world.root_head;
		let number = prior
			.map(|p| self.world.root(p).unwrap().number + 1)
			.unwrap_or(1);
		let r = Root {
			number,
			prior,
			author,
			signed_with: Entry::fresh(author).sign,
			cites,
			cites_number: self.world.get(cites).unwrap().number,
			supersedes: None,
			nonce,
		};
		let h = self.world.insert_root(r, !self.hostile.contains(&author));
		self.world.root_head = Some(h);
		h
	}

	pub fn verdict(&self, rules: Rules, h: Hash) -> Verdict {
		Judge::new(&self.world, rules).verdict(h)
	}

	pub fn ids(&self, h: Hash) -> Vec<DeviceId> {
		self.world
			.get(h)
			.unwrap()
			.devices
			.iter()
			.map(|e| e.id)
			.collect()
	}
}
