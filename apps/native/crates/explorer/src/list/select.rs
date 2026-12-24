//! What a click does to the selection, from React's `selectFile(file, files,
//! multi, range)` (`views/ListView/TableRow.tsx:68-75@723724b`): Command or
//! Control extends one row at a time, Shift extends a range, a plain click
//! selects one row. The changes go through `model::Selection`.

use gpui::Modifiers;
use sd_native_model::{RowSource, Selection};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickMods {
	/// Command or Control: `e.metaKey || e.ctrlKey`.
	pub multi: bool,
	/// Shift.
	pub range: bool,
}

impl From<Modifiers> for ClickMods {
	fn from(modifiers: Modifiers) -> Self {
		ClickMods {
			multi: modifiers.platform || modifiers.control,
			range: modifiers.shift,
		}
	}
}

/// Apply a click on row `index`.
pub fn click(selection: &mut Selection, source: &dyn RowSource, index: usize, mods: ClickMods) {
	let Some(row) = source.row(index) else {
		return;
	};
	let id = row.id;
	if mods.range {
		let anchor = selection
			.anchor
			.and_then(|anchor| source.locate(anchor).map(|at| (anchor, at)));
		let Some((anchor, anchor_at)) = anchor else {
			selection.select_only(id);
			return;
		};
		let (from, to) = (anchor_at.min(index), anchor_at.max(index));
		if !mods.multi {
			selection.ids.clear();
		}
		selection
			.ids
			.extend((from..=to).filter_map(|at| source.row(at).map(|row| row.id)));
		// A range keeps the anchor it grew from; only the focus moves.
		selection.anchor = Some(anchor);
		selection.focus = Some(id);
	} else if mods.multi {
		selection.toggle(id);
	} else {
		selection.select_only(id);
	}
}

/// A right-click: select the row if it is not selected yet
/// (`TableRow.tsx:96-108@723724b`).
pub fn context_click(selection: &mut Selection, source: &dyn RowSource, index: usize) {
	let Some(row) = source.row(index) else {
		return;
	};
	if !selection.contains(row.id) {
		selection.select_only(row.id);
	}
}

/// Whether the rows above and below `index` are selected, for joining
/// adjacent selected rows.
pub fn neighbors_selected(
	selection: &Selection,
	source: &dyn RowSource,
	index: usize,
) -> (bool, bool) {
	let selected = |at: Option<usize>| {
		at.and_then(|at| source.row(at))
			.is_some_and(|row| selection.contains(row.id))
	};
	(
		selected(index.checked_sub(1)),
		selected(index.checked_add(1)),
	)
}

#[cfg(test)]
mod tests {
	use gpui::SharedString;
	use sd_native_model::{Row, RowId, VecRowSource};
	use sd_native_services::wire::{ContentKind, SdPath};

	use super::*;

	pub(crate) fn row(n: u128) -> Row {
		Row {
			id: RowId::from_u128(n),
			sd_path: SdPath::Physical {
				device_slug: "laptop".into(),
				path: format!("/f{n}").into(),
			},
			name: SharedString::from(format!("f{n}")),
			ext: None,
			kind: ContentKind::Unknown,
			is_dir: false,
			size: n as u64,
			modified: "2026-12-04T00:00:00Z".into(),
			tags: Vec::new(),
		}
	}

	fn source(len: u128) -> VecRowSource {
		VecRowSource::new((0..len).map(row).collect())
	}

	fn id(n: u128) -> RowId {
		RowId::from_u128(n)
	}

	const PLAIN: ClickMods = ClickMods {
		multi: false,
		range: false,
	};
	const MULTI: ClickMods = ClickMods {
		multi: true,
		range: false,
	};
	const RANGE: ClickMods = ClickMods {
		multi: false,
		range: true,
	};

	#[test]
	fn a_plain_click_selects_one_row() {
		let source = source(5);
		let mut selection = Selection::default();
		click(&mut selection, &source, 1, PLAIN);
		click(&mut selection, &source, 3, PLAIN);
		assert_eq!(selection.len(), 1);
		assert!(selection.contains(id(3)));
		assert_eq!(selection.anchor, Some(id(3)));
		assert_eq!(selection.focus, Some(id(3)));
	}

	#[test]
	fn a_command_click_toggles_a_row() {
		let source = source(5);
		let mut selection = Selection::default();
		click(&mut selection, &source, 1, PLAIN);
		click(&mut selection, &source, 3, MULTI);
		assert_eq!(selection.len(), 2);
		click(&mut selection, &source, 1, MULTI);
		assert!(!selection.contains(id(1)));
		assert!(selection.contains(id(3)));
	}

	#[test]
	fn a_shift_click_selects_the_range_from_the_anchor() {
		let source = source(10);
		let mut selection = Selection::default();
		click(&mut selection, &source, 2, PLAIN);
		click(&mut selection, &source, 5, RANGE);
		assert_eq!(selection.len(), 4);
		assert!((2..=5).all(|n| selection.contains(id(n))));
		assert_eq!(selection.anchor, Some(id(2)));
		assert_eq!(selection.focus, Some(id(5)));

		// Shifting back past the anchor replaces the range, not grows it.
		click(&mut selection, &source, 0, RANGE);
		assert_eq!(selection.len(), 3);
		assert!((0..=2).all(|n| selection.contains(id(n))));
		assert_eq!(selection.anchor, Some(id(2)));
	}

	#[test]
	fn shift_with_command_adds_the_range() {
		let source = source(10);
		let mut selection = Selection::default();
		click(&mut selection, &source, 0, PLAIN);
		click(&mut selection, &source, 5, MULTI);
		click(
			&mut selection,
			&source,
			7,
			ClickMods {
				multi: true,
				range: true,
			},
		);
		assert!(selection.contains(id(0)));
		assert!((5..=7).all(|n| selection.contains(id(n))));
		assert_eq!(selection.len(), 4);
	}

	#[test]
	fn a_shift_click_with_no_anchor_selects_one_row() {
		let source = source(4);
		let mut selection = Selection::default();
		click(&mut selection, &source, 2, RANGE);
		assert_eq!(selection.len(), 1);
		assert_eq!(selection.anchor, Some(id(2)));
	}

	#[test]
	fn a_click_past_the_end_changes_nothing() {
		let source = source(2);
		let mut selection = Selection::default();
		click(&mut selection, &source, 1, PLAIN);
		click(&mut selection, &source, 9, PLAIN);
		assert!(selection.contains(id(1)));
		assert_eq!(selection.len(), 1);
	}

	#[test]
	fn a_right_click_keeps_a_selection_it_lands_in() {
		let source = source(6);
		let mut selection = Selection::default();
		click(&mut selection, &source, 1, PLAIN);
		click(&mut selection, &source, 3, MULTI);
		context_click(&mut selection, &source, 3);
		assert_eq!(selection.len(), 2);
		context_click(&mut selection, &source, 5);
		assert_eq!(selection.len(), 1);
		assert!(selection.contains(id(5)));
	}

	#[test]
	fn neighbors_join_selected_rows() {
		let source = source(6);
		let mut selection = Selection::default();
		click(&mut selection, &source, 1, PLAIN);
		click(&mut selection, &source, 3, RANGE);
		assert_eq!(neighbors_selected(&selection, &source, 0), (false, true));
		assert_eq!(neighbors_selected(&selection, &source, 1), (false, true));
		assert_eq!(neighbors_selected(&selection, &source, 2), (true, true));
		assert_eq!(neighbors_selected(&selection, &source, 3), (true, false));
		assert_eq!(neighbors_selected(&selection, &source, 5), (false, false));
	}

	#[test]
	fn modifiers_map_as_react_reads_them() {
		let command = Modifiers {
			platform: true,
			..Modifiers::default()
		};
		let control = Modifiers {
			control: true,
			..Modifiers::default()
		};
		let shift = Modifiers {
			shift: true,
			..Modifiers::default()
		};
		assert!(ClickMods::from(command).multi);
		assert!(ClickMods::from(control).multi);
		assert!(!ClickMods::from(shift).multi && ClickMods::from(shift).range);
		assert_eq!(ClickMods::from(Modifiers::default()), PLAIN);
	}
}
