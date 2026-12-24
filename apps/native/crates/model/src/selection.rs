//! Which rows are selected, React's `SelectionContext`
//! (`routes/explorer/SelectionContext.tsx:54-388@723724b`): the selected ids,
//! the anchor a Shift-extend grows from, and the focused row keys move.
//!
//! Ranges are taken in the displayed order, which is the order of the
//! [`RowSource`] the view draws (G-SEL-2, G-SEL-3: React reads a differently
//! ordered listing; GPUI does not). Select all is O(1): it marks the whole
//! source selected instead of copying every id, so read the selection
//! through [`Selection::contains`], [`Selection::len`] and
//! [`Selection::selected`] rather than the `ids` field.

use std::collections::HashSet;

use gpui::Modifiers;

use crate::{RowId, RowSource};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
	/// The selected ids. Empty after [`Selection::select_all`], which holds
	/// its selection apart; read through the methods.
	pub ids: HashSet<RowId>,
	/// Where a Shift-extend starts.
	pub anchor: Option<RowId>,
	/// The row the keyboard moves from.
	pub focus: Option<RowId>,
	/// Set by select all: every row of the source, less `except`.
	all: Option<AllRows>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AllRows {
	/// The source's length when it was selected.
	len: usize,
	except: HashSet<RowId>,
}

impl Selection {
	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	pub fn len(&self) -> usize {
		match &self.all {
			Some(all) => all.len.saturating_sub(all.except.len()),
			None => self.ids.len(),
		}
	}

	pub fn contains(&self, id: RowId) -> bool {
		match &self.all {
			Some(all) => !all.except.contains(&id),
			None => self.ids.contains(&id),
		}
	}

	/// Whether every row is selected by select all.
	pub fn is_all(&self) -> bool {
		self.all.is_some()
	}

	pub fn clear(&mut self) {
		*self = Selection::default();
	}

	/// Select `id` alone, as a plain click does.
	pub fn select_only(&mut self, id: RowId) {
		self.all = None;
		self.ids.clear();
		self.ids.insert(id);
		self.anchor = Some(id);
		self.focus = Some(id);
	}

	/// Add or remove `id`, as a Command-click does.
	pub fn toggle(&mut self, id: RowId) {
		match &mut self.all {
			Some(all) => {
				if !all.except.remove(&id) {
					all.except.insert(id);
				}
			}
			None => {
				if !self.ids.remove(&id) {
					self.ids.insert(id);
				}
			}
		}
		self.anchor = Some(id);
		self.focus = Some(id);
	}

	/// Select every row `source` holds, in O(1). The anchor moves to the last
	/// row; focus stays (`SelectionContext.tsx:142-148`).
	pub fn select_all(&mut self, source: &dyn RowSource) {
		self.ids.clear();
		self.all = Some(AllRows {
			len: source.len(),
			except: HashSet::new(),
		});
		self.anchor = source
			.len()
			.checked_sub(1)
			.and_then(|last| source.row(last))
			.map(|row| row.id);
	}

	/// Shift-click on `id` (`SelectionContext.tsx:154-186`): the rows from
	/// the anchor to `id`, added to the selection when it holds more than one
	/// row (R-SEL-3), replacing it otherwise. The anchor then moves to `id`
	/// (R-SEL-4). With no anchor only the anchor and focus move.
	pub fn select_range(&mut self, id: RowId, source: &dyn RowSource) {
		let to = source.locate(id);
		let from = self.anchor.and_then(|anchor| source.locate(anchor));
		if let (Some(from), Some(to)) = (from, to) {
			let range = (from.min(to)..=from.max(to))
				.filter_map(|index| source.row(index).map(|row| row.id));
			if self.len() > 1 {
				self.add_ids(range);
			} else {
				let range: HashSet<RowId> = range.collect();
				self.all = None;
				self.ids = range;
			}
		}
		self.anchor = Some(id);
		self.focus = Some(id);
	}

	/// A primary click on `id` (R-SEL-2): Shift ranges (checked first, so
	/// Shift-Command ranges), Command or Control toggles on every platform,
	/// otherwise `id` alone.
	pub fn click(&mut self, id: RowId, modifiers: &Modifiers, source: &dyn RowSource) {
		if modifiers.shift {
			self.select_range(id, source);
		} else if modifiers.platform || modifiers.control {
			self.toggle(id);
		} else {
			self.select_only(id);
		}
	}

	/// A secondary click on `id`, before its menu opens (R-SEL-5): an
	/// unselected row is selected alone, a selected one keeps the selection.
	pub fn context_click(&mut self, id: RowId) {
		if !self.contains(id) {
			self.select_only(id);
		}
	}

	/// Replace the selection with `ids`, leaving anchor and focus, as a
	/// marquee does (`DragSelect.tsx:125-151`).
	pub fn select_ids(&mut self, ids: impl IntoIterator<Item = RowId>) {
		self.all = None;
		self.ids = ids.into_iter().collect();
	}

	/// Add `ids` to the selection, leaving anchor and focus.
	pub fn add_ids(&mut self, ids: impl IntoIterator<Item = RowId>) {
		match &mut self.all {
			Some(all) => {
				for id in ids {
					all.except.remove(&id);
				}
			}
			None => self.ids.extend(ids),
		}
	}

	/// The selected ids that `source` holds, in its order.
	pub fn selected(&self, source: &dyn RowSource) -> Vec<RowId> {
		(0..source.len())
			.filter_map(|index| source.row(index).map(|row| row.id))
			.filter(|id| self.contains(*id))
			.collect()
	}

	/// Where the focused row is in `source`.
	pub fn focus_index(&self, source: &dyn RowSource) -> Option<usize> {
		self.focus.and_then(|id| source.locate(id))
	}

	/// Drop what `source` no longer holds, as React's restore does when a
	/// listing loads (`SelectionContext.tsx:306-339`).
	pub fn retain_present(&mut self, source: &dyn RowSource) {
		match &mut self.all {
			Some(all) => {
				all.len = source.len();
				all.except.retain(|id| source.locate(*id).is_some());
			}
			None => self.ids.retain(|id| source.locate(*id).is_some()),
		}
		if self.anchor.is_some_and(|id| source.locate(id).is_none()) {
			self.anchor = None;
		}
		if self.focus.is_some_and(|id| source.locate(id).is_none()) {
			self.focus = None;
		}
	}
}

#[cfg(test)]
mod tests {
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;
	use uuid::Uuid;

	use super::*;
	use crate::{Row, VecRowSource};

	fn source(len: usize) -> VecRowSource {
		let dir = local("/Users/demo");
		VecRowSource::new(
			(0..len)
				.map(|n| Row::from(&file(&dir, &format!("f{n}.txt"), EntryKind::File)))
				.collect(),
		)
	}

	fn id(source: &VecRowSource, index: usize) -> RowId {
		source.row(index).expect("row").id
	}

	fn indices(selection: &Selection, source: &VecRowSource) -> Vec<usize> {
		selection
			.selected(source)
			.into_iter()
			.filter_map(|id| source.locate(id))
			.collect()
	}

	fn shift() -> Modifiers {
		Modifiers {
			shift: true,
			..Modifiers::default()
		}
	}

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
	fn control_toggles_like_command() {
		let rows = source(3);
		let mut selection = Selection::default();
		selection.click(id(&rows, 0), &Modifiers::default(), &rows);
		let control = Modifiers {
			control: true,
			..Modifiers::default()
		};
		selection.click(id(&rows, 2), &control, &rows);
		assert_eq!(indices(&selection, &rows), vec![0, 2]);
	}

	#[test]
	fn select_all_of_an_empty_source() {
		let mut selection = Selection::default();
		selection.select_only(Uuid::from_u128(1));
		selection.select_all(&VecRowSource::new(Vec::new()));
		assert!(selection.is_empty());
	}

	#[test]
	fn shift_click_replaces_a_single_selection_with_the_range() {
		let rows = source(6);
		let mut selection = Selection::default();
		selection.click(id(&rows, 1), &Modifiers::default(), &rows);
		selection.click(id(&rows, 4), &shift(), &rows);
		assert_eq!(indices(&selection, &rows), vec![1, 2, 3, 4]);
		assert_eq!(selection.anchor, Some(id(&rows, 4)));
		// Ranging back from the moved anchor adds, never shrinks (G-SEL-7).
		selection.click(id(&rows, 2), &shift(), &rows);
		assert_eq!(indices(&selection, &rows), vec![1, 2, 3, 4]);
	}

	#[test]
	fn shift_click_adds_the_range_to_a_multi_selection() {
		let rows = source(8);
		let mut selection = Selection::default();
		selection.click(id(&rows, 0), &Modifiers::default(), &rows);
		selection.toggle(id(&rows, 5));
		selection.click(id(&rows, 7), &shift(), &rows);
		assert_eq!(indices(&selection, &rows), vec![0, 5, 6, 7]);
	}

	#[test]
	fn shift_click_with_no_anchor_only_moves_the_anchor() {
		let rows = source(4);
		let mut selection = Selection::default();
		selection.click(id(&rows, 2), &shift(), &rows);
		assert!(selection.is_empty());
		assert_eq!(selection.anchor, Some(id(&rows, 2)));
		selection.click(id(&rows, 0), &shift(), &rows);
		assert_eq!(indices(&selection, &rows), vec![0, 1, 2]);
	}

	#[test]
	fn context_click_keeps_a_selection_it_lands_in() {
		let rows = source(4);
		let mut selection = Selection::default();
		selection.select_only(id(&rows, 0));
		selection.toggle(id(&rows, 1));
		selection.context_click(id(&rows, 1));
		assert_eq!(indices(&selection, &rows), vec![0, 1]);
		selection.context_click(id(&rows, 3));
		assert_eq!(indices(&selection, &rows), vec![3]);
	}

	#[test]
	fn select_all_is_whole_and_toggles_out() {
		let rows = source(5);
		let mut selection = Selection::default();
		selection.select_only(id(&rows, 2));
		selection.select_all(&rows);
		assert!(selection.is_all());
		assert!(selection.ids.is_empty());
		assert_eq!(selection.len(), 5);
		assert_eq!(selection.anchor, Some(id(&rows, 4)));
		assert_eq!(selection.focus, Some(id(&rows, 2)));
		selection.toggle(id(&rows, 1));
		assert_eq!(selection.len(), 4);
		assert_eq!(indices(&selection, &rows), vec![0, 2, 3, 4]);
		selection.add_ids([id(&rows, 1)]);
		assert_eq!(selection.len(), 5);
		selection.select_only(id(&rows, 0));
		assert!(!selection.is_all());
		assert_eq!(selection.len(), 1);
	}

	#[test]
	fn marquee_ids_leave_anchor_and_focus() {
		let rows = source(4);
		let mut selection = Selection::default();
		selection.select_only(id(&rows, 0));
		selection.select_ids([id(&rows, 2), id(&rows, 3)]);
		assert_eq!(indices(&selection, &rows), vec![2, 3]);
		assert_eq!(selection.anchor, Some(id(&rows, 0)));
	}

	#[test]
	fn retain_present_drops_gone_rows() {
		let rows = source(4);
		let mut selection = Selection::default();
		selection.select_only(id(&rows, 3));
		selection.toggle(id(&rows, 0));
		let fewer = VecRowSource::new(vec![rows.row(0).expect("row").clone()]);
		selection.retain_present(&fewer);
		assert_eq!(selection.len(), 1);
		assert!(selection.contains(id(&rows, 0)));
		assert_eq!(selection.anchor, Some(id(&rows, 0)));
	}
}
