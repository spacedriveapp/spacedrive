//! Which rows are selected, React's `SelectionContext`: the selected ids, the
//! anchor a Shift-extend grows from, and the focused row keys move. Bodies
//! here are the simple cases; W1-10 (SD-114) fills in range selection.

use std::collections::HashSet;

use crate::{RowId, RowSource};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
	pub ids: HashSet<RowId>,
	/// Where a Shift-extend starts.
	pub anchor: Option<RowId>,
	/// The row the keyboard moves from.
	pub focus: Option<RowId>,
}

impl Selection {
	pub fn is_empty(&self) -> bool {
		self.ids.is_empty()
	}

	pub fn len(&self) -> usize {
		self.ids.len()
	}

	pub fn contains(&self, id: RowId) -> bool {
		self.ids.contains(&id)
	}

	pub fn clear(&mut self) {
		*self = Selection::default();
	}

	/// Select `id` alone, as a plain click does.
	pub fn select_only(&mut self, id: RowId) {
		self.ids.clear();
		self.ids.insert(id);
		self.anchor = Some(id);
		self.focus = Some(id);
	}

	/// Add or remove `id`, as a Command-click does.
	pub fn toggle(&mut self, id: RowId) {
		if !self.ids.remove(&id) {
			self.ids.insert(id);
		}
		self.anchor = Some(id);
		self.focus = Some(id);
	}

	/// Select every row `source` holds. Anchor and focus stay.
	pub fn select_all(&mut self, source: &dyn RowSource) {
		self.ids = (0..source.len())
			.filter_map(|index| source.row(index).map(|row| row.id))
			.collect();
	}
}

#[cfg(test)]
mod tests {
	use uuid::Uuid;

	use super::*;
	use crate::VecRowSource;

	#[test]
	fn click_and_command_click() {
		let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
		let mut selection = Selection::default();
		selection.select_only(a);
		selection.toggle(b);
		assert_eq!(selection.len(), 2);
		assert_eq!(selection.anchor, Some(b));
		selection.toggle(a);
		assert!(!selection.contains(a));
		selection.clear();
		assert!(selection.is_empty());
		assert_eq!(selection.focus, None);
	}

	#[test]
	fn select_all_of_an_empty_source() {
		let mut selection = Selection::default();
		selection.select_only(Uuid::from_u128(1));
		selection.select_all(&VecRowSource::new(Vec::new()));
		assert!(selection.is_empty());
	}
}
