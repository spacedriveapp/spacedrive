//! # Hand-built histories
//!
//! A small builder for writing spec vectors and regression tests as explicit
//! version graphs, without going through the randomized operation language.
//! Every device uses [`Entry::fresh`] unless a test passes its own entry, so
//! a copied entry is simply the same `Entry` value placed on another branch.

use std::collections::BTreeSet;

use crate::model::{normalize, DeviceId, Entry, Hash, Version, World};
use crate::rules::{Judge, Rules, Verdict};

#[derive(Clone, Debug, Default)]
pub struct Builder {
	pub world: World,
	/// Signers whose recoveries are not marked honest.
	pub hostile: BTreeSet<DeviceId>,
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
				root_basis: None,
				nonce: 0,
			},
			true,
			true,
		);
		(b, h)
	}

	/// An ordinary child of `parent` signed by `author`, listing exactly `devices`.
	pub fn child(
		&mut self,
		parent: Hash,
		author: DeviceId,
		devices: &[Entry],
		honest: bool,
	) -> Hash {
		self.nonce += 1;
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
			root_basis: removes.then_some(0),
			nonce: self.nonce,
		};
		self.world.insert(v, true, honest)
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
		self.nonce += 1;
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
			root_basis: removes.then_some(0),
			nonce: self.nonce,
		};
		self.world.insert(v, true, honest)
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
