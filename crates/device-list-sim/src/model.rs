//! # Device list objects
//!
//! A symbolic model of the objects a drive's backend holds: signed device list
//! versions, signed root records, and garbage that opens as nothing. Keys are
//! small integers and a signature is the id of the key that made it, so the
//! simulator can let a hostile party sign with any key it holds without real
//! cryptography. Hashes are stable digests of a canonical encoding, which
//! keeps every seed replayable across runs and machines.
//!
//! A device list version records the number it was encrypted under (`aad`).
//! A reader opens an object only under a number its held versions give, so a
//! version encrypted under the wrong number does not open from that position.
//! The declared parent name a bucket stores beside an object (or a hosted
//! backend keeps as a declared reference) is outside the hashed bytes and can
//! be rewritten, so it lives in `World::aids`, not in the object.
//!
//! ```rust
//! use sd_device_list_sim::model::{Entry, World};
//! use sd_device_list_sim::Builder;
//!
//! let (b, v1) = Builder::new(&[0, 1]);
//! assert_eq!(b.world.get(v1).unwrap().entry(1), Some(&Entry::fresh(1)));
//! ```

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

/// The root position a removing version was signed against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RootBasis {
	pub version: u32,
	pub hash: Hash,
}

impl RootBasis {
	/// The basis of a drive that has no root yet.
	pub const EMPTY: RootBasis = RootBasis {
		version: 0,
		hash: 0,
	};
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
	pub repairs: Option<Hash>,
	pub root_basis: Option<RootBasis>,
	/// The number the object is encrypted under: its parent's number + 1 for
	/// every honest writer, whatever the signed number.
	pub aad: u32,
	/// Stands in for `created_at`, so two writers never mint the same bytes.
	pub nonce: u32,
}

impl Version {
	pub fn hash(&self) -> Hash {
		let mut h = Fnv::new();
		h.u32(1);
		h.u32(self.number);
		h.opt(self.parent);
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
		h.opt(self.repairs);
		match self.root_basis {
			Some(b) => {
				h.u32(1);
				h.u32(b.version);
				h.u64(b.hash);
			}
			None => h.u32(0),
		}
		h.u32(self.aad);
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

/// A signed root record, reduced to the fields the device list rules read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
	pub number: u32,
	pub prior: Option<Hash>,
	pub author: DeviceId,
	pub signed_with: KeyId,
	/// `device_list_hash` and `device_list_version`.
	pub cites: Hash,
	pub cites_number: u32,
	pub supersedes: Option<Hash>,
	pub nonce: u32,
}

impl Root {
	pub fn hash(&self) -> Hash {
		let mut h = Fnv::new();
		h.u32(2);
		h.u32(self.number);
		h.opt(self.prior);
		h.u32(self.author);
		h.u32(self.signed_with);
		h.u64(self.cites);
		h.u32(self.cites_number);
		h.opt(self.supersedes);
		h.u32(self.nonce);
		mix(h.finish())
	}
}

/// Anything stored under a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Obj {
	List(Version),
	Root(Root),
	/// Bytes that open as nothing under any key or number.
	Garbage(u32),
}

impl Obj {
	pub fn hash(&self) -> Hash {
		match self {
			Obj::List(v) => v.hash(),
			Obj::Root(r) => r.hash(),
			Obj::Garbage(n) => {
				let mut h = Fnv::new();
				h.u32(3);
				h.u32(*n);
				mix(h.finish())
			}
		}
	}
}

/// Sorts and dedups entries by id, keeping the first of each id.
pub fn normalize(mut devices: Vec<Entry>) -> Vec<Entry> {
	devices.sort();
	devices.dedup_by_key(|e| e.id);
	devices
}

/// Everything the backend holds and every citation input a reader records.
///
/// The simulator treats every stored object as held by every honest reader
/// unless a walk engine says otherwise. `sighted` holds head sightings
/// (citation input 1). Roots in `objects` supply root citations, and on a
/// hosted backend `committed` holds the head number of every copy that was
/// ever committed to a head.
#[derive(Clone, Debug, Default)]
pub struct World {
	pub objects: BTreeMap<Hash, Obj>,
	/// The declared parent name kept beside an object (bucket `parent` aid,
	/// hosted declared reference). Never evidence.
	pub aids: BTreeMap<Hash, Hash>,
	pub sighted: BTreeSet<Hash>,
	pub hosted: bool,
	pub committed: BTreeMap<Hash, u32>,
	/// Objects an honest device signed, for the invariant checks only.
	pub honest: BTreeSet<Hash>,
	pub list_head: Option<Hash>,
	pub root_head: Option<Hash>,
	/// Backend creation time of each object, in hours, for garbage collection.
	pub created: BTreeMap<Hash, u64>,
	pub clock: u64,
}

impl World {
	/// Stores a device list version. `sighted` records it as a head sighting.
	pub fn insert(&mut self, v: Version, sighted: bool, honest: bool) -> Hash {
		let h = v.hash();
		if let Some(p) = v.parent {
			self.aids.entry(h).or_insert(p);
		}
		self.put(h, Obj::List(v), honest);
		if sighted {
			self.sighted.insert(h);
		}
		h
	}

	pub fn insert_root(&mut self, r: Root, honest: bool) -> Hash {
		let h = r.hash();
		if let Some(p) = r.prior {
			self.aids.entry(h).or_insert(p);
		}
		self.put(h, Obj::Root(r), honest);
		h
	}

	pub fn insert_garbage(&mut self, nonce: u32, aid: Option<Hash>) -> Hash {
		let o = Obj::Garbage(nonce);
		let h = o.hash();
		if let Some(a) = aid {
			self.aids.insert(h, a);
		}
		self.put(h, o, false);
		h
	}

	fn put(&mut self, h: Hash, o: Obj, honest: bool) {
		self.objects.insert(h, o);
		self.created.entry(h).or_insert(self.clock);
		if honest {
			self.honest.insert(h);
		}
	}

	/// Commits `h` as the device list head. On a hosted backend the copy gets
	/// the next head number.
	pub fn commit_list(&mut self, h: Hash) {
		self.list_head = Some(h);
		if self.hosted {
			let n = self.committed.len() as u32 + 1;
			self.committed.entry(h).or_insert(n);
		}
	}

	pub fn held(&self, h: Hash) -> bool {
		self.objects.contains_key(&h)
	}

	pub fn get(&self, h: Hash) -> Option<&Version> {
		match self.objects.get(&h) {
			Some(Obj::List(v)) => Some(v),
			_ => None,
		}
	}

	pub fn root(&self, h: Hash) -> Option<&Root> {
		match self.objects.get(&h) {
			Some(Obj::Root(r)) => Some(r),
			_ => None,
		}
	}

	pub fn versions(&self) -> impl Iterator<Item = (Hash, &Version)> {
		self.objects.iter().filter_map(|(h, o)| match o {
			Obj::List(v) => Some((*h, v)),
			_ => None,
		})
	}

	pub fn roots(&self) -> impl Iterator<Item = (Hash, &Root)> {
		self.objects.iter().filter_map(|(h, o)| match o {
			Obj::Root(r) => Some((*h, r)),
			_ => None,
		})
	}

	/// `h` and its ancestors by signed `parent_hash`, nearest first, as far as
	/// they are held.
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

	fn opt(&mut self, v: Option<u64>) {
		match v {
			Some(x) => {
				self.u32(1);
				self.u64(x);
			}
			None => self.u32(0),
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
