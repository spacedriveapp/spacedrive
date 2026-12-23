//! The paged row store behind the directory listing. It knows the exact
//! number of rows the daemon has (`total_count`) and holds only the ones it
//! was given, as sorted runs of consecutive rows, so a 100k-row folder costs
//! the pages a view looked at and no more. A row it does not hold reads as
//! `None`.
//!
//! Live edits shift every later run, so indices stay the daemon's indices as
//! long as the edits match what the daemon did.

use std::ops::Range;

use crate::{Row, RowId};

/// Rows per page asked of the daemon.
pub const PAGE_SIZE: usize = 256;

/// The most rows a store keeps. Rows farthest from what a view asked for
/// go first.
pub const MAX_LOADED_ROWS: usize = 64 * PAGE_SIZE;

#[derive(Clone, Debug, PartialEq)]
struct Run {
	start: usize,
	rows: Vec<Row>,
}

impl Run {
	fn end(&self) -> usize {
		self.start + self.rows.len()
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowStore {
	len: usize,
	/// Sorted by start, never empty, never overlapping or touching.
	runs: Vec<Run>,
}

impl RowStore {
	pub fn new() -> Self {
		Self::default()
	}

	/// How many rows the listing has, loaded or not.
	pub fn len(&self) -> usize {
		self.len
	}

	pub fn is_empty(&self) -> bool {
		self.len == 0
	}

	/// How many rows the store holds.
	pub fn loaded(&self) -> usize {
		self.runs.iter().map(|run| run.rows.len()).sum()
	}

	/// Whether every row is held.
	pub fn is_complete(&self) -> bool {
		self.loaded() == self.len
	}

	/// Set the row count, dropping any rows past it.
	pub fn set_len(&mut self, len: usize) {
		self.len = len;
		self.runs.retain(|run| run.start < len);
		if let Some(last) = self.runs.last_mut() {
			last.rows.truncate(len - last.start);
		}
	}

	/// Drop every row. The count stays.
	pub fn clear(&mut self) {
		self.runs.clear();
	}

	pub fn get(&self, index: usize) -> Option<&Row> {
		let at = self.runs.partition_point(|run| run.start <= index);
		let run = self.runs.get(at.checked_sub(1)?)?;
		run.rows.get(index - run.start)
	}

	pub fn locate(&self, id: RowId) -> Option<usize> {
		self.runs.iter().find_map(|run| {
			let at = run.rows.iter().position(|row| row.id == id)?;
			Some(run.start + at)
		})
	}

	/// The pages `range` touches that are not wholly held, clamped to the
	/// row count.
	pub fn missing_pages(&self, range: Range<usize>) -> Vec<usize> {
		let end = range.end.min(self.len);
		if range.start >= end {
			return Vec::new();
		}
		(range.start / PAGE_SIZE..end.div_ceil(PAGE_SIZE))
			.filter(|page| {
				let start = page * PAGE_SIZE;
				let stop = (start + PAGE_SIZE).min(self.len);
				(start..stop).any(|index| self.get(index).is_none())
			})
			.collect()
	}

	/// Hold `rows` from `start` on, replacing what was there. Rows past the
	/// count are dropped.
	pub fn fill(&mut self, start: usize, mut rows: Vec<Row>) {
		let end = (start + rows.len()).min(self.len);
		rows.truncate(end.saturating_sub(start));
		if rows.is_empty() {
			return;
		}
		let mut kept = Vec::with_capacity(self.runs.len() + 2);
		for run in self.runs.drain(..) {
			if run.end() <= start || run.start >= end {
				kept.push(run);
				continue;
			}
			let run_end = run.end();
			let Run {
				start: run_start,
				rows: mut head,
			} = run;
			let tail = if run_end > end {
				head.split_off(end - run_start)
			} else {
				Vec::new()
			};
			if run_start < start {
				head.truncate(start - run_start);
				kept.push(Run {
					start: run_start,
					rows: head,
				});
			}
			if !tail.is_empty() {
				kept.push(Run {
					start: end,
					rows: tail,
				});
			}
		}
		kept.push(Run { start, rows });
		self.runs = kept;
		self.normalize();
	}

	/// Insert `row` at `index`, moving every later row down one.
	pub fn insert(&mut self, index: usize, row: Row) {
		let index = index.min(self.len);
		self.len += 1;
		let mut row = Some(row);
		for run in &mut self.runs {
			if row.is_some() && run.start <= index && index <= run.end() {
				if let Some(row) = row.take() {
					run.rows.insert(index - run.start, row);
				}
			} else if run.start >= index {
				run.start += 1;
			}
		}
		if let Some(row) = row {
			self.runs.push(Run {
				start: index,
				rows: vec![row],
			});
		}
		self.normalize();
	}

	/// Remove the row at `index`, held or not, moving every later row up
	/// one. Returns the row when it was held.
	pub fn remove(&mut self, index: usize) -> Option<Row> {
		if index >= self.len {
			return None;
		}
		self.len -= 1;
		let mut removed = None;
		for run in &mut self.runs {
			if run.start <= index && index < run.end() {
				removed = Some(run.rows.remove(index - run.start));
			} else if run.start > index {
				run.start -= 1;
			}
		}
		self.normalize();
		removed
	}

	/// Replace the held row at `index`.
	pub fn replace(&mut self, index: usize, row: Row) -> bool {
		let at = self.runs.partition_point(|run| run.start <= index);
		let Some(run) = at.checked_sub(1).and_then(|at| self.runs.get_mut(at)) else {
			return false;
		};
		match run.rows.get_mut(index - run.start) {
			Some(slot) => {
				*slot = row;
				true
			}
			None => false,
		}
	}

	/// Where a row whose order key is `key` belongs, when the held rows can
	/// tell: the whole listing is held, or the key falls between two held
	/// neighbors, or past a held first or last row. `key_of` gives each held
	/// row's key; a row without one makes the answer unknown.
	pub fn position<K: Ord>(&self, key: &K, key_of: impl Fn(&Row) -> Option<K>) -> Option<usize> {
		if self.len == 0 {
			return Some(0);
		}
		for run in &self.runs {
			let mut keys = Vec::with_capacity(run.rows.len());
			for row in &run.rows {
				keys.push(key_of(row)?);
			}
			let at = keys.partition_point(|held| held < key);
			let after_head = at > 0 || run.start == 0;
			let before_tail = at < keys.len() || run.end() == self.len;
			if after_head && before_tail {
				return Some(run.start + at);
			}
		}
		None
	}

	/// Keep at most `max` rows, dropping those farthest from `keep` first.
	pub fn evict(&mut self, keep: Range<usize>, max: usize) {
		let mut excess = self.loaded().saturating_sub(max);
		while excess > 0 {
			// Per run: how far its far edge is from `keep`, how many rows
			// lie outside `keep` on that side, and which side it is.
			let far = self
				.runs
				.iter()
				.enumerate()
				.map(|(at, run)| {
					let before = keep.start.saturating_sub(run.start).min(run.rows.len());
					let after = run.end().saturating_sub(keep.end).min(run.rows.len());
					if before >= after {
						(keep.start.saturating_sub(run.start), before, true, at)
					} else {
						(run.end().saturating_sub(keep.end), after, false, at)
					}
				})
				.filter(|(_, outside, _, _)| *outside > 0)
				.max_by_key(|(distance, _, _, _)| *distance);
			let Some((_, outside, front, at)) = far else {
				break;
			};
			let drop = outside.min(excess);
			let run = &mut self.runs[at];
			if front {
				run.rows.drain(..drop);
				run.start += drop;
			} else {
				let len = run.rows.len();
				run.rows.truncate(len - drop);
			}
			excess -= drop;
			self.runs.retain(|run| !run.rows.is_empty());
		}
	}

	/// Sort the runs, drop empty ones and join touching ones.
	fn normalize(&mut self) {
		self.runs.retain(|run| !run.rows.is_empty());
		self.runs.sort_by_key(|run| run.start);
		let mut joined: Vec<Run> = Vec::with_capacity(self.runs.len());
		for run in self.runs.drain(..) {
			match joined.last_mut() {
				Some(last) if last.end() == run.start => last.rows.extend(run.rows),
				_ => joined.push(run),
			}
		}
		self.runs = joined;
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	fn row(name: &str) -> Row {
		Row::from(&file(&local("/d"), name, EntryKind::File))
	}

	fn rows(range: Range<usize>) -> Vec<Row> {
		range.map(|i| row(&format!("{i:06}"))).collect()
	}

	fn name(store: &RowStore, index: usize) -> Option<String> {
		store.get(index).map(|row| row.name.to_string())
	}

	#[test]
	fn holds_pages_sparsely() {
		let mut store = RowStore::new();
		store.set_len(1000);
		store.fill(256, rows(256..512));
		assert_eq!(store.loaded(), 256);
		assert_eq!(name(&store, 300).as_deref(), Some("000300"));
		assert_eq!(store.get(10), None);
		assert_eq!(store.missing_pages(0..600), vec![0, 2]);
		store.fill(0, rows(0..256));
		assert_eq!(store.missing_pages(0..600), vec![2]);
		assert_eq!(store.runs.len(), 1);
		// A fill past the count is cut at it.
		store.fill(900, rows(900..1200));
		assert_eq!(
			store.get(999).map(|r| r.name.clone()),
			Some("000999".into())
		);
		assert_eq!(store.loaded(), 612);
	}

	#[test]
	fn inserts_and_removes_shift_later_rows() {
		let mut store = RowStore::new();
		store.set_len(1000);
		store.fill(0, rows(0..10));
		store.fill(500, rows(500..510));
		store.insert(5, row("new"));
		assert_eq!(store.len(), 1001);
		assert_eq!(name(&store, 5).as_deref(), Some("new"));
		assert_eq!(name(&store, 6).as_deref(), Some("000005"));
		assert_eq!(name(&store, 501).as_deref(), Some("000500"));
		// Removing an unheld row still shifts the held ones after it.
		assert_eq!(store.remove(100), None);
		assert_eq!(name(&store, 500).as_deref(), Some("000500"));
		let removed = store.remove(5).map(|r| r.name.to_string());
		assert_eq!(removed.as_deref(), Some("new"));
		assert_eq!(store.len(), 999);
		assert_eq!(store.locate(row("000505").id), Some(504));
	}

	#[test]
	fn finds_a_position_only_where_the_held_rows_tell() {
		let key = |row: &Row| Some(row.name.to_string());
		let mut store = RowStore::new();
		store.set_len(1000);
		store.fill(0, rows(0..10));
		store.fill(500, rows(500..510));
		assert_eq!(store.position(&"000003a".to_string(), key), Some(4));
		assert_eq!(store.position(&"000505a".to_string(), key), Some(506));
		// Before the first held row of the listing.
		assert_eq!(store.position(&"0".to_string(), key), Some(0));
		// In an unheld gap.
		assert_eq!(store.position(&"000200".to_string(), key), None);
		let mut whole = RowStore::new();
		whole.set_len(3);
		whole.fill(0, rows(0..3));
		assert_eq!(whole.position(&"zzz".to_string(), key), Some(3));
	}

	#[test]
	fn evicts_the_rows_farthest_from_view() {
		let mut store = RowStore::new();
		store.set_len(10_000);
		store.fill(0, rows(0..512));
		store.fill(5000, rows(5000..5512));
		store.fill(9000, rows(9000..9512));
		store.evict(5000..5256, 600);
		assert_eq!(store.loaded(), 600);
		assert!(store.get(5100).is_some());
		assert!(store.get(9400).is_none());
	}
}
