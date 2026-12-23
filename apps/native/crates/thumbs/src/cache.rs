//! The decoded tiles a view can draw, bounded by bytes. Each entry is a
//! `RenderImage` in CPU memory; the oldest entries go first once the budget
//! is passed, and the caller drops them from gpui's sprite atlas too.

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;

/// The CPU budget for decoded tiles: 128 MiB, about 220 full 384 px tiles.
pub const BUDGET: usize = 128 * 1024 * 1024;

pub struct Lru<K, V> {
	budget: usize,
	bytes: usize,
	tick: u64,
	entries: HashMap<K, (V, usize, u64)>,
	/// Tick of last use to key, oldest first.
	order: BTreeMap<u64, K>,
}

impl<K: Clone + Eq + Hash, V: Clone> Lru<K, V> {
	pub fn new(budget: usize) -> Self {
		Lru {
			budget,
			bytes: 0,
			tick: 0,
			entries: HashMap::new(),
			order: BTreeMap::new(),
		}
	}

	/// The value for `key`, marked as just used.
	pub fn get(&mut self, key: &K) -> Option<V> {
		self.tick += 1;
		let tick = self.tick;
		let (value, _, used) = self.entries.get_mut(key)?;
		self.order.remove(used);
		*used = tick;
		self.order.insert(tick, key.clone());
		Some(value.clone())
	}

	/// Keep `value` as `bytes` large. Returns what was evicted to make room,
	/// the replaced value included.
	pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<(K, V)> {
		let mut evicted = Vec::new();
		if let Some(old) = self.remove(&key) {
			evicted.push((key.clone(), old));
		}
		self.tick += 1;
		self.order.insert(self.tick, key.clone());
		self.entries.insert(key, (value, bytes, self.tick));
		self.bytes += bytes;
		while self.bytes > self.budget && self.entries.len() > 1 {
			let Some((_, oldest)) = self.order.pop_first() else {
				break;
			};
			if let Some((value, size, _)) = self.entries.remove(&oldest) {
				self.bytes -= size;
				evicted.push((oldest, value));
			}
		}
		evicted
	}

	pub fn remove(&mut self, key: &K) -> Option<V> {
		let (value, size, used) = self.entries.remove(key)?;
		self.order.remove(&used);
		self.bytes -= size;
		Some(value)
	}

	pub fn bytes(&self) -> usize {
		self.bytes
	}

	pub fn len(&self) -> usize {
		self.entries.len()
	}

	pub fn is_empty(&self) -> bool {
		self.entries.is_empty()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn the_least_recently_used_goes_first() {
		let mut lru = Lru::new(30);
		lru.insert(1, "a", 10);
		lru.insert(2, "b", 10);
		lru.insert(3, "c", 10);
		assert_eq!(lru.get(&1), Some("a"));
		let evicted = lru.insert(4, "d", 10);
		assert_eq!(evicted, [(2, "b")]);
		assert_eq!(lru.bytes(), 30);
		assert_eq!(lru.get(&2), None);
	}

	#[test]
	fn replacing_a_key_returns_the_old_value() {
		let mut lru = Lru::new(100);
		lru.insert(1, "a", 10);
		assert_eq!(lru.insert(1, "b", 20), [(1, "a")]);
		assert_eq!(lru.bytes(), 20);
		assert_eq!(lru.len(), 1);
	}

	/// Scrolling 10,000 photos through the budget at the largest tile size.
	#[test]
	fn ten_thousand_tiles_stay_within_the_budget() {
		let tile = 384 * 384 * 4;
		let mut lru = Lru::new(BUDGET);
		let mut peak = 0;
		for key in 0..10_000u32 {
			lru.insert(key, (), tile);
			peak = peak.max(lru.bytes());
		}
		assert!(peak <= BUDGET, "peak {peak}");
		assert_eq!(lru.len(), BUDGET / tile);
		tracing::info!(peak, held = lru.len(), "10k tiles");
	}
}
