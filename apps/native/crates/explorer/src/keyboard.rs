//! Keyboard navigation over [`crate::ViewGeometry`], React's explorer key
//! handlers (`routes/explorer/hooks/useExplorerKeyboard.ts:233-311@723724b`,
//! `views/GridView/GridView.tsx:242-286@723724b`,
//! `views/ListView/ListView.tsx:109-146@723724b`).
//!
//! One handler reads the displayed order for every view (G-SEL-2). Arrows
//! move by one, and Up and Down by the view's column count, clamped at both
//! ends (R-SEL-6, R-SEL-7); the list has one column and no Left or Right.
//! With nothing focused the first arrow selects the first row (G-SEL-4, not
//! replicated). Shift extends from the anchor. Home and End go to the first
//! and last row, per the W1-10 card (R-SEL-12 notes React has none). Esc
//! clears (R-SEL-10). Command-[ and Command-] go back and forward.
//!
//! Keys bound in [`crate::actions`] (Command-A, Command-O, Command-Up, Space,
//! Command-I, Enter) arrive as actions; this module handles the keys that
//! have no action. The explorer's keys apply only while the pane itself
//! holds focus, so a focused text field inside it keeps its keys
//! ([`explorer_has_focus`], G-SEL-1 not replicated).

use std::time::Instant;

use gpui::{Action, FocusHandle, Keystroke, Window};
use sd_native_model::{RowSource, Selection};

use crate::actions::{Back, Forward};
use crate::typeahead::Typeahead;
use crate::ViewGeometry;

/// A direction keys move the focus in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
	Up,
	Down,
	Left,
	Right,
	Home,
	End,
}

/// What a key asks of the explorer.
#[derive(Debug, PartialEq)]
pub enum KeyCommand {
	/// Move the focus, extending the selection when `extend` is set.
	Move { nav: Nav, extend: bool },
	/// Clear the selection.
	Clear,
	/// Go back in history.
	Back,
	/// Go forward in history.
	Forward,
}

/// What handling a key did.
pub enum KeyOutcome {
	/// Not an explorer key: let it propagate.
	Ignored,
	/// Handled here; stop propagation.
	Handled,
	/// Handled by dispatching this action.
	Dispatch(Box<dyn Action>),
}

impl std::fmt::Debug for KeyOutcome {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			KeyOutcome::Ignored => f.write_str("Ignored"),
			KeyOutcome::Handled => f.write_str("Handled"),
			KeyOutcome::Dispatch(action) => write!(f, "Dispatch({})", action.name()),
		}
	}
}

/// The explorer command `keystroke` asks for, if any.
pub fn command_for(keystroke: &Keystroke) -> Option<KeyCommand> {
	let modifiers = &keystroke.modifiers;
	let plain = !modifiers.modified();
	let shift_only = modifiers.shift
		&& !modifiers.control
		&& !modifiers.alt
		&& !modifiers.platform
		&& !modifiers.function;
	let nav = match keystroke.key.as_str() {
		"up" => Some(Nav::Up),
		"down" => Some(Nav::Down),
		"left" => Some(Nav::Left),
		"right" => Some(Nav::Right),
		"home" => Some(Nav::Home),
		"end" => Some(Nav::End),
		_ => None,
	};
	if let Some(nav) = nav {
		return (plain || shift_only).then_some(KeyCommand::Move {
			nav,
			extend: shift_only,
		});
	}
	let secondary_only = modifiers.secondary()
		&& !modifiers.shift
		&& !modifiers.alt
		&& modifiers.number_of_modifiers() == 1;
	match keystroke.key.as_str() {
		"escape" if plain => Some(KeyCommand::Clear),
		"[" if secondary_only => Some(KeyCommand::Back),
		"]" if secondary_only => Some(KeyCommand::Forward),
		_ => None,
	}
}

/// Whether the explorer's keys apply: the pane itself holds focus, not a
/// text field inside it.
pub fn explorer_has_focus(focus: &FocusHandle, window: &Window) -> bool {
	focus.is_focused(window)
}

/// Move the focus by `nav` and select the row it lands on, alone or, with
/// `extend`, as a range from the anchor. Returns the new focus index.
pub fn move_focus(
	nav: Nav,
	extend: bool,
	geometry: &dyn ViewGeometry,
	source: &dyn RowSource,
	selection: &mut Selection,
) -> Option<usize> {
	let last = source.len().checked_sub(1)?;
	let cols = geometry.cols().max(1);
	if cols == 1 && matches!(nav, Nav::Left | Nav::Right) {
		return None;
	}
	let target = match (selection.focus_index(source), nav) {
		(_, Nav::Home) => 0,
		(_, Nav::End) => last,
		(None, _) => 0,
		(Some(at), Nav::Up) => at.saturating_sub(cols),
		(Some(at), Nav::Down) => (at + cols).min(last),
		(Some(at), Nav::Left) => at.saturating_sub(1),
		(Some(at), Nav::Right) => (at + 1).min(last),
	};
	let id = source.row(target)?.id;
	if extend && selection.anchor.is_some() {
		selection.select_range(id, source);
	} else {
		selection.select_only(id);
	}
	geometry.scroll_to(target);
	Some(target)
}

/// The explorer's per-pane key state.
#[derive(Debug, Default)]
pub struct ExplorerKeyboard {
	pub typeahead: Typeahead,
}

impl ExplorerKeyboard {
	/// Handle a key the bindings did not take. Call only while
	/// [`explorer_has_focus`].
	pub fn key_down(
		&mut self,
		keystroke: &Keystroke,
		now: Instant,
		geometry: &dyn ViewGeometry,
		source: &dyn RowSource,
		selection: &mut Selection,
	) -> KeyOutcome {
		match command_for(keystroke) {
			Some(KeyCommand::Move { nav, extend }) => {
				match move_focus(nav, extend, geometry, source, selection) {
					Some(_) => KeyOutcome::Handled,
					None => KeyOutcome::Ignored,
				}
			}
			Some(KeyCommand::Clear) => {
				if selection.is_empty() {
					KeyOutcome::Ignored
				} else {
					selection.clear();
					KeyOutcome::Handled
				}
			}
			Some(KeyCommand::Back) => KeyOutcome::Dispatch(Box::new(Back)),
			Some(KeyCommand::Forward) => KeyOutcome::Dispatch(Box::new(Forward)),
			None => {
				if self
					.typeahead
					.key_down(keystroke, now, geometry, source, selection)
				{
					KeyOutcome::Handled
				} else {
					KeyOutcome::Ignored
				}
			}
		}
	}
}

/// Key-sequence tests over list and grid geometry, without a window.
#[cfg(test)]
pub(crate) mod testkit {
	use std::cell::Cell;
	use std::time::{Duration, Instant};

	use gpui::{point, px, size, Bounds, Keystroke, Pixels, Point};
	use sd_native_model::{Row, RowId, RowSource, Selection, VecRowSource};
	use sd_native_services::wire::{ContentKind, SdPath};

	use super::{ExplorerKeyboard, KeyOutcome};
	use crate::ViewGeometry;

	/// Rows named `names`, in order, with ids 1, 2, 3...
	pub fn rows(names: &[&str]) -> VecRowSource {
		VecRowSource::new(
			names
				.iter()
				.enumerate()
				.map(|(n, name)| {
					let ext = name
						.rsplit_once('.')
						.filter(|(stem, _)| !stem.is_empty())
						.map(|(_, ext)| ext.to_owned().into());
					Row {
						id: RowId::from_u128(n as u128 + 1),
						sd_path: SdPath::Physical {
							device_slug: "laptop".into(),
							path: format!("/Users/demo/{name}").into(),
						},
						name: name.to_string().into(),
						ext,
						kind: ContentKind::Unknown,
						is_dir: false,
						size: 0,
						modified: "2026-01-01T00:00:00Z".into(),
						tags: Vec::new(),
					}
				})
				.collect(),
		)
	}

	/// Fixed cells: `cols` across, `cell` wide and `height` tall.
	pub struct Cells {
		pub cols: usize,
		pub len: usize,
		pub cell: Pixels,
		pub height: Pixels,
		scrolled: Cell<Option<usize>>,
	}

	impl Cells {
		pub fn scrolled(&self) -> Option<usize> {
			self.scrolled.get()
		}

		pub fn bounds(&self, index: usize) -> Bounds<Pixels> {
			Bounds::new(
				point(
					self.cell * (index % self.cols) as f32,
					self.height * (index / self.cols) as f32,
				),
				size(self.cell, self.height),
			)
		}
	}

	impl ViewGeometry for Cells {
		fn cols(&self) -> usize {
			self.cols
		}

		fn index_at(&self, at: Point<Pixels>) -> Option<usize> {
			(0..self.len).find(|&index| self.bounds(index).contains(&at))
		}

		fn rect_range(&self, rect: Bounds<Pixels>) -> Vec<usize> {
			(0..self.len)
				.filter(|&index| self.bounds(index).intersects(&rect))
				.collect()
		}

		fn scroll_to(&self, index: usize) {
			self.scrolled.set(Some(index));
		}
	}

	pub struct Kit {
		pub source: VecRowSource,
		pub geometry: Cells,
		pub selection: Selection,
		pub keyboard: ExplorerKeyboard,
		pub now: Instant,
		/// Names of the actions keys dispatched.
		pub dispatched: Vec<&'static str>,
	}

	/// A list: one 36px row per line, as React's `ROW_HEIGHT`.
	pub fn list(names: &[&str]) -> Kit {
		kit(names, 1, px(800.0), px(36.0))
	}

	/// A grid of 100px cells, `cols` across.
	pub fn grid(cols: usize, len: usize) -> Kit {
		let names: Vec<String> = (0..len).map(|n| format!("item{n:02}.jpg")).collect();
		let names: Vec<&str> = names.iter().map(String::as_str).collect();
		kit(&names, cols, px(100.0), px(100.0))
	}

	fn kit(names: &[&str], cols: usize, cell: Pixels, height: Pixels) -> Kit {
		Kit {
			source: rows(names),
			geometry: Cells {
				cols,
				len: names.len(),
				cell,
				height,
				scrolled: Cell::new(None),
			},
			selection: Selection::default(),
			keyboard: ExplorerKeyboard::default(),
			now: Instant::now(),
			dispatched: Vec::new(),
		}
	}

	impl Kit {
		/// Press each whitespace-separated keystroke in gpui syntax
		/// (`shift-down`, `cmd-[`, `g`), 10 ms apart.
		pub fn press(&mut self, keys: &str) {
			for key in keys.split_whitespace() {
				let mut keystroke = Keystroke::parse(key).expect("keystroke");
				let m = &keystroke.modifiers;
				if keystroke.key_char.is_none()
					&& keystroke.key.chars().count() == 1
					&& !(m.platform || m.control || m.alt)
				{
					keystroke.key_char = Some(keystroke.key.clone());
				}
				self.now += Duration::from_millis(10);
				let outcome = self.keyboard.key_down(
					&keystroke,
					self.now,
					&self.geometry,
					&self.source,
					&mut self.selection,
				);
				if let KeyOutcome::Dispatch(action) = outcome {
					self.dispatched.push(action.name());
				}
			}
		}

		/// The selected indices, in order.
		pub fn selected(&self) -> Vec<usize> {
			self.selection
				.selected(&self.source)
				.into_iter()
				.filter_map(|id| self.source.locate(id))
				.collect()
		}

		pub fn focus(&self) -> Option<usize> {
			self.selection.focus_index(&self.source)
		}
	}
}

#[cfg(test)]
mod tests {
	use super::testkit::{grid, list};
	use super::*;

	#[test]
	fn first_arrow_selects_the_first_item() {
		for key in ["down", "right", "up", "left"] {
			let mut kit = grid(4, 10);
			kit.press(key);
			assert_eq!(kit.selected(), vec![0], "grid {key}");
		}
		let mut kit = list(&["a", "b", "c"]);
		kit.press("down");
		assert_eq!(kit.selected(), vec![0]);
	}

	#[test]
	fn grid_arrows_wrap_rows_and_move_by_columns() {
		let mut kit = grid(4, 10);
		kit.press("right right right right right");
		assert_eq!(kit.focus(), Some(4), "right wraps onto the next row");
		kit.press("down");
		assert_eq!(kit.focus(), Some(8));
		kit.press("down");
		assert_eq!(kit.focus(), Some(9), "down on the last row clamps");
		kit.press("up up up");
		assert_eq!(kit.focus(), Some(0), "up on the first row clamps to 0");
		kit.press("left");
		assert_eq!(kit.focus(), Some(0));
		assert_eq!(kit.selected(), vec![0]);
		assert_eq!(kit.geometry.scrolled(), Some(0));
	}

	#[test]
	fn list_moves_one_row_and_ignores_left_right() {
		let mut kit = list(&["a", "b", "c", "d"]);
		kit.press("down down down down down");
		assert_eq!(kit.focus(), Some(3));
		kit.press("up");
		assert_eq!(kit.focus(), Some(2));
		kit.press("left right");
		assert_eq!(kit.focus(), Some(2));
		assert_eq!(kit.geometry.scrolled(), Some(2));
	}

	#[test]
	fn shift_extends_from_the_anchor() {
		let mut kit = list(&["a", "b", "c", "d", "e", "f"]);
		kit.press("down down shift-down shift-down");
		assert_eq!(kit.selected(), vec![1, 2, 3]);
		// React's union: Shift+Up grows on the other side, never shrinks.
		kit.press("shift-up");
		assert_eq!(kit.selected(), vec![1, 2, 3]);
		kit.press("down");
		assert_eq!(kit.selected(), vec![3]);
	}

	#[test]
	fn shift_extends_in_the_grid_by_columns() {
		let mut kit = grid(3, 9);
		kit.press("right shift-down");
		assert_eq!(kit.selected(), vec![0, 1, 2, 3]);
	}

	#[test]
	fn shift_arrow_with_nothing_selected_selects_one() {
		let mut kit = grid(3, 9);
		kit.press("shift-right");
		assert_eq!(kit.selected(), vec![0]);
	}

	#[test]
	fn home_end_and_escape() {
		let mut kit = grid(4, 10);
		kit.press("end");
		assert_eq!(kit.selected(), vec![9]);
		kit.press("shift-home");
		assert_eq!(kit.selected(), (0..10).collect::<Vec<_>>());
		kit.press("home");
		assert_eq!(kit.selected(), vec![0]);
		kit.press("escape");
		assert!(kit.selection.is_empty());
		assert_eq!(kit.selection.focus, None);
		assert_eq!(kit.selection.anchor, None);
		// After Esc the next arrow starts again at the first item.
		kit.press("down");
		assert_eq!(kit.selected(), vec![0]);
	}

	#[test]
	fn escape_with_nothing_selected_is_not_taken() {
		let mut kit = list(&["a"]);
		let escape = Keystroke::parse("escape").expect("keystroke");
		let outcome = kit.keyboard.key_down(
			&escape,
			kit.now,
			&kit.geometry,
			&kit.source,
			&mut kit.selection,
		);
		assert!(matches!(outcome, KeyOutcome::Ignored));
	}

	#[test]
	fn history_keys_dispatch_back_and_forward() {
		let mut kit = list(&["a"]);
		kit.press("secondary-[ secondary-]");
		assert_eq!(kit.dispatched, vec!["explorer::Back", "explorer::Forward"]);
		assert!(kit.selection.is_empty(), "history keys are not typeahead");
	}

	#[test]
	fn modified_arrows_are_left_to_the_bindings() {
		assert_eq!(
			command_for(&Keystroke::parse("secondary-up").expect("keystroke")),
			None
		);
		assert_eq!(
			command_for(&Keystroke::parse("alt-down").expect("keystroke")),
			None
		);
	}

	#[test]
	fn arrows_on_an_empty_view_do_nothing() {
		let mut kit = list(&[]);
		kit.press("down end");
		assert!(kit.selection.is_empty());
	}

	#[test]
	fn typing_jumps_then_arrows_continue_from_the_match() {
		let mut kit = grid(4, 12);
		kit.press("i t e m 0 7");
		assert_eq!(kit.selected(), vec![7]);
		kit.press("down");
		assert_eq!(kit.selected(), vec![11]);
	}
}
