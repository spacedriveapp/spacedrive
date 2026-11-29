//! # Device list objects
//!
//! A symbolic model of signed device list versions. Keys are small integers and
//! a signature is the id of the key that made it, so the simulator can let a
//! hostile party sign with any key it holds without real cryptography. Hashes
//! are stable FNV-1a digests of a canonical encoding, which keeps every seed
//! replayable across runs and machines.

use std::collections::{BTreeMap, BTreeSet};

pub type DeviceId = u32;
pub type KeyId = u32;
pub type Hash = u64;

/// One device entry: an id bound to its signing and wrapping keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Entry {
	pub id: DeviceId,
	pub sign: KeyId,
	pub wrap: KeyId,
}

impl Entry {
	/// The entry every honest attach mints for a fresh id.
	pub fn fresh(id: DeviceId) -> Self {
		Entry {
			id,
			sign: 1000 + id * 2,
			wrap: 1001 + id * 2,
		}
	}
}

/// One device list version as a reader sees it after it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
	pub number: u32,
	pub parent: Option<Hash>,
	pub author: DeviceId,
	/// The key that made the signature. Rule 1 compares it with the author's key.
	pub signed_with: KeyId,
	/// Sorted by id, one entry per id.
	pub devices: Vec<Entry>,
	pub recovers: Option<[Hash; 2]>,
	pub root_basis: Option<u32>,
	/// Stands in for `created_at`, so two writers never mint the same bytes.
	pub nonce: u32,
}

impl Version {
	pub fn hash(&self) -> Hash {
		let mut h = Fnv::new();
		h.u32(self.number);
		h.u64(self.parent.unwrap_or(0));
		h.u32(self.parent.is_some() as u32);
		h.u32(self.author);
		h.u32(self.signed_with);
		h.u32(self.devices.len() as u32);
		for e in &self.devices {
			h.u32(e.id);
			h.u32(e.sign);
			h.u32(e.wrap);
		}
		match self.recovers {
			Some([a, b]) => {
				h.u32(1);
				h.u64(a);
				h.u64(b);
			}
			None => h.u32(0),
		}
		h.u32(self.root_basis.map(|b| b + 1).unwrap_or(0));
		h.u32(self.nonce);
		mix(h.finish())
	}

	pub fn entry(&self, id: DeviceId) -> Option<&Entry> {
		self.devices
			.binary_search_by_key(&id, |e| e.id)
			.ok()
			.map(|i| &self.devices[i])
	}

	pub fn lists(&self, id: DeviceId) -> bool {
		self.entry(id).is_some()
	}

	/// Entries of `parent` that this version drops or changes.
	pub fn dropped_from<'a>(&self, parent: &'a Version) -> Vec<&'a Entry> {
		parent
			.devices
			.iter()
			.filter(|e| self.entry(e.id) != Some(e))
			.collect()
	}
}

/// Sorts and dedups entries by id, keeping the first of each id.
pub fn normalize(mut devices: Vec<Entry>) -> Vec<Entry> {
	devices.sort();
	devices.dedup_by_key(|e| e.id);
	devices
}

/// Everything the backend holds, and which objects have been cited.
///
/// The simulator treats every stored object as held by every honest reader.
/// `cited` marks objects that were a head or were named by a root, which is
/// what makes a valid object a fork participant.
#[derive(Clone, Debug, Default)]
pub struct World {
	pub objects: BTreeMap<Hash, Version>,
	pub cited: BTreeSet<Hash>,
	/// Objects an honest device signed, for the invariant checks only.
	pub honest: BTreeSet<Hash>,
}

impl World {
	pub fn insert(&mut self, v: Version, cited: bool, honest: bool) -> Hash {
		let h = v.hash();
		self.objects.insert(h, v);
		if cited {
			self.cited.insert(h);
		}
		if honest {
			self.honest.insert(h);
		}
		h
	}

	pub fn get(&self, h: Hash) -> Option<&Version> {
		self.objects.get(&h)
	}

	/// `h` and its ancestors, nearest first, as far as they are held.
	pub fn line(&self, h: Hash) -> Vec<Hash> {
		let mut out = Vec::new();
		let mut cur = Some(h);
		while let Some(c) = cur {
			let Some(v) = self.get(c) else { break };
			if out.contains(&c) {
				break;
			}
			out.push(c);
			cur = v.parent;
		}
		out
	}

	pub fn is_ancestor(&self, anc: Hash, of: Hash) -> bool {
		anc != of && self.line(of).contains(&anc)
	}

	pub fn nearest_common_ancestor(&self, a: Hash, b: Hash) -> Option<Hash> {
		let la: BTreeSet<Hash> = self.line(a).into_iter().collect();
		self.line(b).into_iter().find(|h| la.contains(h))
	}

	/// The versions above `c` up to and including `tip`, lowest first.
	pub fn segment(&self, c: Hash, tip: Hash) -> Vec<Hash> {
		let mut seg: Vec<Hash> = self.line(tip).into_iter().take_while(|h| *h != c).collect();
		seg.reverse();
		seg
	}
}

/// SplitMix64's finalizer, so every bit of the digest depends on every field.
fn mix(mut z: u64) -> u64 {
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	z ^ (z >> 31)
}

/// FNV-1a, 64 bit. Stable across Rust releases, unlike `DefaultHasher`.
pub struct Fnv(u64);

impl Fnv {
	pub fn new() -> Self {
		Fnv(0xcbf2_9ce4_8422_2325)
	}

	pub fn byte(&mut self, b: u8) {
		self.0 ^= b as u64;
		self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
	}

	pub fn u32(&mut self, v: u32) {
		for b in v.to_be_bytes() {
			self.byte(b);
		}
	}

	pub fn u64(&mut self, v: u64) {
		for b in v.to_be_bytes() {
			self.byte(b);
		}
	}

	pub fn finish(&self) -> u64 {
		self.0
	}
}

impl Default for Fnv {
	fn default() -> Self {
		Self::new()
	}
}
