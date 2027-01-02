//! Name-based lookup registry for fast queries
//!
//! The NameRegistry provides O(log k) lookups by filename across the entire index.
//! This enables efficient queries like "find all files named 'package.json'".
//!
//! Features:
//! - Fast exact name lookup: O(log k) where k = unique filenames
//! - Prefix search for autocomplete
//! - Multiple entries per name (common for files like 'index.js', 'README.md')

use super::types::EntryId;
use std::collections::BTreeMap;

/// Maps filenames to node IDs for fast name-based queries
///
/// Uses BTreeMap for ordered iteration and efficient prefix searches.
/// Each name can map to multiple EntryIds (e.g., many 'index.js' files).
pub struct NameRegistry {
	/// Maps interned name pointers to entry IDs
	/// Using *const str as key since we use interned strings from NameCache
	map: BTreeMap<NameKey, Vec<EntryId>>,
}

/// Key type for the registry that wraps an interned string pointer.
///
/// Ordered and compared by what the pointer spells, never by the pointer.
/// Deriving equality on the pointer while ordering by content leaves a
/// `BTreeMap` with two disagreeing notions of the same key, which is undefined
/// behaviour by the container's own contract and in practice meant every
/// lookup by name fell back to a scan.
#[derive(Clone, Copy)]
struct NameKey(*const str);

impl PartialEq for NameKey {
	fn eq(&self, other: &Self) -> bool {
		self.as_str() == other.as_str()
	}
}

impl Eq for NameKey {}

impl NameKey {
	fn as_str(&self) -> &str {
		// SAFETY: The pointer comes from NameCache and remains valid
		unsafe { &*self.0 }
	}
}

impl PartialOrd for NameKey {
	fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for NameKey {
	fn cmp(&self, other: &Self) -> std::cmp::Ordering {
		self.as_str().cmp(other.as_str())
	}
}

// SAFETY: NameKey contains a pointer to an interned string that lives
// as long as the NameCache. Since NameCache is thread-safe and never
// deallocates, NameKey is safe to use across threads.
unsafe impl Send for NameKey {}
unsafe impl Sync for NameKey {}

impl NameRegistry {
	/// Create a new empty registry
	pub fn new() -> Self {
		Self {
			map: BTreeMap::new(),
		}
	}

	/// Register a name-to-entry mapping
	///
	/// # Arguments
	/// * `name` - An interned string reference from NameCache
	/// * `id` - The EntryId to associate with this name
	pub fn insert(&mut self, name: &str, id: EntryId) {
		let key = NameKey(name as *const str);
		self.map.entry(key).or_default().push(id);
	}

	/// Drop a name-to-entry mapping, and the name itself once nothing holds it.
	///
	/// Matching is by string content rather than by interned pointer: a removal
	/// can arrive with a name reconstructed from a path, which is equal to the
	/// interned copy without being the same allocation. Without this the trie
	/// keeps ids for deleted entries, and since the registry is serialized into
	/// the source snapshot, those ids outlive the session that removed them.
	pub fn remove(&mut self, name: &str, id: EntryId) {
		let key = NameKey(name as *const str);
		let Some(ids) = self.map.get_mut(&key) else {
			return;
		};
		ids.retain(|existing| *existing != id);
		if ids.is_empty() {
			self.map.remove(&key);
		}
	}

	/// Get all entries with the exact name
	pub fn get(&self, name: &str) -> Option<&[EntryId]> {
		self.get_interned(name)
	}

	/// Get all entries with the exact name (using interned pointer)
	///
	/// More efficient when you have an interned string
	pub fn get_interned(&self, name: &str) -> Option<&[EntryId]> {
		let key = NameKey(name as *const str);
		self.map.get(&key).map(|v| v.as_slice())
	}

	/// Find all entries with names starting with the given prefix
	///
	/// Useful for autocomplete and directory listings
	pub fn find_prefix(&self, prefix: &str) -> Vec<EntryId> {
		// Keys are ordered by content, so every name with this prefix is
		// contiguous from the first one at or after it. Scanning the whole map
		// to answer an autocomplete keystroke costs a pass over every unique
		// name on the drive.
		self.map
			.range(NameKey(prefix as *const str)..)
			.take_while(|(k, _)| k.as_str().starts_with(prefix))
			.flat_map(|(_, ids)| ids.iter().copied())
			.collect()
	}

	/// Find all entries with names containing the given substring
	pub fn find_containing(&self, substring: &str) -> Vec<EntryId> {
		self.map
			.iter()
			.filter(|(k, _)| k.as_str().contains(substring))
			.flat_map(|(_, ids)| ids.iter().copied())
			.collect()
	}

	/// Every entry whose name `wanted` accepts.
	pub fn find_where(&self, wanted: impl Fn(&str) -> bool) -> Vec<EntryId> {
		self.map
			.iter()
			.filter(|(name, _)| wanted(name.as_str()))
			.flat_map(|(_, ids)| ids.iter().copied())
			.collect()
	}

	/// Get the number of unique names
	pub fn unique_names(&self) -> usize {
		self.map.len()
	}

	/// Get the total number of entries
	pub fn total_entries(&self) -> usize {
		self.map.values().map(|v| v.len()).sum()
	}

	/// Check if a name exists in the registry
	pub fn contains(&self, name: &str) -> bool {
		self.get(name).is_some()
	}

	/// Get approximate memory usage in bytes
	pub fn memory_usage(&self) -> usize {
		std::mem::size_of::<Self>()
			+ self.map.len() * std::mem::size_of::<(NameKey, Vec<EntryId>)>()
			+ self
				.map
				.values()
				.map(|v| v.capacity() * std::mem::size_of::<EntryId>())
				.sum::<usize>()
	}

	/// Export the internal map for snapshot serialization
	pub(crate) fn export_map(&self) -> Vec<(String, Vec<EntryId>)> {
		self.iter()
			.map(|(name, ids)| (name.to_string(), ids.to_vec()))
			.collect()
	}

	/// Renumber every id through `map`, dropping the ones it answers `None`
	/// for and any name left with no ids. Used when the arena compacts.
	pub(crate) fn remap(&mut self, map: impl Fn(EntryId) -> Option<EntryId>) {
		self.map.retain(|_, ids| {
			*ids = ids.iter().filter_map(|&id| map(id)).collect();
			!ids.is_empty()
		});
	}

	/// Iterate over all (name, entry_ids) pairs
	pub fn iter(&self) -> impl Iterator<Item = (&str, &[EntryId])> {
		self.map.iter().map(|(k, v)| (k.as_str(), v.as_slice()))
	}
}

impl Default for NameRegistry {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_insert_and_get() {
		let mut registry = NameRegistry::new();

		let name = "test.txt";
		let id = EntryId::from_usize(42);

		registry.insert(name, id);

		let result = registry.get("test.txt");
		assert!(result.is_some());
		assert_eq!(result.unwrap(), &[id]);
	}

	#[test]
	fn test_multiple_entries_same_name() {
		let mut registry = NameRegistry::new();

		// Many projects have multiple index.js files
		let name = "index.js";
		let ids: Vec<EntryId> = (0..5).map(|i| EntryId::from_usize(i)).collect();

		for &id in &ids {
			registry.insert(name, id);
		}

		let result = registry.get("index.js").unwrap();
		assert_eq!(result.len(), 5);
	}

	#[test]
	fn test_find_prefix() {
		let mut registry = NameRegistry::new();

		registry.insert("README.md", EntryId::from_usize(1));
		registry.insert("README.txt", EntryId::from_usize(2));
		registry.insert("README", EntryId::from_usize(3));
		registry.insert("Rakefile", EntryId::from_usize(4));

		let results = registry.find_prefix("README");
		assert_eq!(results.len(), 3);
	}

	#[test]
	fn test_find_containing() {
		let mut registry = NameRegistry::new();

		registry.insert("my_test.rs", EntryId::from_usize(1));
		registry.insert("test_utils.rs", EntryId::from_usize(2));
		registry.insert("integration_test.rs", EntryId::from_usize(3));
		registry.insert("main.rs", EntryId::from_usize(4));

		let results = registry.find_containing("test");
		assert_eq!(results.len(), 3);
	}

	#[test]
	fn test_unique_names_vs_total() {
		let mut registry = NameRegistry::new();

		// 3 unique names, 6 total entries
		registry.insert("a.txt", EntryId::from_usize(1));
		registry.insert("a.txt", EntryId::from_usize(2));
		registry.insert("b.txt", EntryId::from_usize(3));
		registry.insert("b.txt", EntryId::from_usize(4));
		registry.insert("c.txt", EntryId::from_usize(5));
		registry.insert("c.txt", EntryId::from_usize(6));

		assert_eq!(registry.unique_names(), 3);
		assert_eq!(registry.total_entries(), 6);
	}
}

#[cfg(test)]
mod scale {
	use super::*;
	use std::time::Instant;

	/// Removing entries has to stay logarithmic in the number of unique names.
	///
	/// `remove` scanned every key looking for one whose content matched, which
	/// is what a re-index of a mapped drive does once per entry. At 2.1 million
	/// entries over 712,000 names that is not slow, it is unfinishable: a
	/// reindex of Macintosh HD sat in `clear_for_reindex` until it was killed,
	/// and the operation looked to the UI like a button that did nothing.
	#[test]
	fn removing_every_name_does_not_scan_the_registry_each_time() {
		let names: Vec<String> = (0..20_000).map(|i| format!("file-{i}.txt")).collect();

		let mut registry = NameRegistry::new();
		for (i, name) in names.iter().enumerate() {
			registry.insert(name, EntryId::from_usize(i));
		}

		let started = Instant::now();
		for (i, name) in names.iter().enumerate() {
			registry.remove(name, EntryId::from_usize(i));
		}
		let elapsed = started.elapsed();

		assert_eq!(registry.unique_names(), 0, "every name was removed");
		// Quadratic here is 400 million comparisons and takes tens of seconds;
		// logarithmic is milliseconds. The threshold is loose on purpose, since
		// what it has to catch is a change of complexity rather than a
		// regression in constant factors.
		assert!(
			elapsed.as_secs() < 2,
			"removing {} names took {elapsed:?}, which is the scan coming back",
			names.len()
		);
	}

	/// A prefix query answers from the range that shares it rather than from
	/// every name on the drive.
	#[test]
	fn a_prefix_query_reads_only_its_own_range() {
		let mut registry = NameRegistry::new();
		let names: Vec<String> = (0..5_000).map(|i| format!("name-{i:05}")).collect();
		for (i, name) in names.iter().enumerate() {
			registry.insert(name, EntryId::from_usize(i));
		}

		let hits = registry.find_prefix("name-0001");
		assert_eq!(hits.len(), 10, "name-00010 through name-00019");
		assert!(registry.find_prefix("absent").is_empty());
		assert_eq!(registry.find_prefix("name-").len(), names.len());
	}

	/// A name looked up through a fresh allocation finds the interned one.
	#[test]
	fn a_reconstructed_name_matches_the_interned_copy() {
		let mut registry = NameRegistry::new();
		let interned = String::from("notes.txt");
		registry.insert(&interned, EntryId::from_usize(7));

		let reconstructed = format!("notes{}", ".txt");
		assert_eq!(
			registry.get(&reconstructed),
			Some([EntryId::from_usize(7)].as_slice())
		);

		registry.remove(&reconstructed, EntryId::from_usize(7));
		assert_eq!(registry.unique_names(), 0);
	}
}
