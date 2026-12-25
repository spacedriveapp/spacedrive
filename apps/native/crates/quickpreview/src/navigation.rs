//! What the arrows step through. With several files selected the preview steps through the
//! selection; with one it steps through the listing, from that file. Neither wraps around
//! (R-QP-6).

use sd_native_model::{Row, RowId, RowSource, Selection};

#[derive(Clone, Debug, PartialEq)]
pub struct Navigation {
	rows: Vec<Row>,
	index: usize,
}

impl Navigation {
	/// `rows`, previewing the one at `index` (clamped). `None` when `rows` is empty.
	pub fn new(rows: Vec<Row>, index: usize) -> Option<Navigation> {
		if rows.is_empty() {
			return None;
		}
		let index = index.min(rows.len() - 1);
		Some(Navigation { rows, index })
	}

	/// The navigation list for a Space press: the selected rows when more than one is selected,
	/// otherwise the whole listing. `None` when nothing selected is in the listing.
	pub fn from_selection(source: &dyn RowSource, selection: &Selection) -> Option<Navigation> {
		let listing = || (0..source.len()).filter_map(|index| source.row(index));
		if selection.len() > 1 {
			let rows: Vec<Row> = listing()
				.filter(|row| selection.contains(row.id))
				.cloned()
				.collect();
			let index = selection
				.focus
				.and_then(|focus| rows.iter().position(|row| row.id == focus))
				.unwrap_or(0);
			return Navigation::new(rows, index);
		}
		let id = selection
			.focus
			.filter(|id| selection.contains(*id))
			.or_else(|| selection.ids.iter().next().copied())?;
		let index = source.locate(id)?;
		Navigation::new(listing().cloned().collect(), index)
	}

	pub fn current(&self) -> &Row {
		&self.rows[self.index]
	}

	pub fn index(&self) -> usize {
		self.index
	}

	pub fn len(&self) -> usize {
		self.rows.len()
	}

	pub fn is_empty(&self) -> bool {
		self.rows.is_empty()
	}

	/// The prev and next buttons and the footer's navigate hint show only when there is
	/// somewhere to go.
	pub fn has_navigation(&self) -> bool {
		self.rows.len() > 1
	}

	pub fn can_prev(&self) -> bool {
		self.index > 0
	}

	pub fn can_next(&self) -> bool {
		self.index + 1 < self.rows.len()
	}

	/// Step back; false at the first row.
	pub fn go_prev(&mut self) -> bool {
		if self.can_prev() {
			self.index -= 1;
			true
		} else {
			false
		}
	}

	/// Step forward; false at the last row.
	pub fn go_next(&mut self) -> bool {
		if self.can_next() {
			self.index += 1;
			true
		} else {
			false
		}
	}

	/// Move to the row with `id`, if the list has it.
	pub fn go_to(&mut self, id: RowId) -> bool {
		match self.rows.iter().position(|row| row.id == id) {
			Some(index) => {
				self.index = index;
				true
			}
			None => false,
		}
	}
}

#[cfg(test)]
mod tests {
	use sd_native_model::VecRowSource;
	use sd_native_services::memory::{file, local};
	use sd_native_services::wire::EntryKind;

	use super::*;

	fn source(names: &[&str]) -> VecRowSource {
		let dir = local("/Users/demo");
		VecRowSource::new(
			names
				.iter()
				.map(|name| Row::from(&file(&dir, name, EntryKind::File)))
				.collect(),
		)
	}

	fn id(source: &VecRowSource, index: usize) -> RowId {
		source.row(index).expect("row").id
	}

	#[test]
	fn one_selected_file_steps_through_the_listing() {
		let source = source(&["a.txt", "b.txt", "c.txt"]);
		let mut selection = Selection::default();
		selection.select_only(id(&source, 1));
		let mut nav = Navigation::from_selection(&source, &selection).expect("navigation");
		assert_eq!((nav.index(), nav.len()), (1, 3));
		assert_eq!(nav.current().name, "b.txt");
		assert!(nav.has_navigation());
		assert!(nav.go_next());
		assert_eq!(nav.current().name, "c.txt");
		assert!(!nav.go_next(), "no wraparound");
		assert!(nav.go_prev() && nav.go_prev());
		assert!(!nav.go_prev(), "no wraparound");
		assert_eq!(nav.current().name, "a.txt");
	}

	#[test]
	fn several_selected_files_step_through_the_selection() {
		let source = source(&["a.txt", "b.txt", "c.txt", "d.txt"]);
		let mut selection = Selection::default();
		selection.select_only(id(&source, 3));
		selection.toggle(id(&source, 1));
		let nav = Navigation::from_selection(&source, &selection).expect("navigation");
		// In listing order, starting at the focused one.
		assert_eq!(nav.len(), 2);
		assert_eq!(nav.current().name, "b.txt");
	}

	#[test]
	fn nothing_selected_or_not_listed_opens_nothing() {
		let source = source(&["a.txt"]);
		assert!(Navigation::from_selection(&source, &Selection::default()).is_none());
		let mut selection = Selection::default();
		selection.select_only(RowId::from_u128(99));
		assert!(Navigation::from_selection(&source, &selection).is_none());
	}

	#[test]
	fn a_lone_file_has_no_navigation() {
		let source = source(&["a.txt"]);
		let mut selection = Selection::default();
		selection.select_only(id(&source, 0));
		let nav = Navigation::from_selection(&source, &selection).expect("navigation");
		assert!(!nav.has_navigation());
	}

	#[test]
	fn go_to_follows_a_selection_change() {
		let source = source(&["a.txt", "b.txt"]);
		let mut nav = Navigation::from_selection(&source, &{
			let mut selection = Selection::default();
			selection.select_only(id(&source, 0));
			selection
		})
		.expect("navigation");
		assert!(nav.go_to(id(&source, 1)));
		assert_eq!(nav.current().name, "b.txt");
		assert!(!nav.go_to(RowId::from_u128(7)));
	}
}
