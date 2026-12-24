//! Typeahead selection, React's `useTypeaheadSearch`
//! (`routes/explorer/hooks/useTypeaheadSearch.ts:14-79@723724b`, R-SEL-11):
//! typed characters build a buffer, the first row whose name (without its
//! extension) starts with it, case-insensitive, is selected alone and
//! scrolled to, and the buffer resets 500 ms after the last key.
//!
//! It reads the displayed order, not a second listing (G-SEL-3). The reset is
//! checked when the next key arrives, so no timer is needed.

use std::time::{Duration, Instant};

use gpui::Keystroke;
use sd_native_model::{Row, RowSource, Selection};

use crate::ViewGeometry;

/// How long the buffer lives after the last key.
pub const RESET_AFTER: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub struct Typeahead {
	buffer: String,
	last_key: Option<Instant>,
}

impl Typeahead {
	/// The typed character a keystroke carries, if it feeds typeahead: one
	/// printable character with no Command, Control or Alt (Shift allowed).
	pub fn char_of(keystroke: &Keystroke) -> Option<char> {
		let modifiers = &keystroke.modifiers;
		if modifiers.platform || modifiers.control || modifiers.alt || modifiers.function {
			return None;
		}
		let text = keystroke.key_char.as_deref()?;
		let mut chars = text.chars();
		let ch = chars.next()?;
		(chars.next().is_none() && !ch.is_control()).then_some(ch)
	}

	/// The buffer as typed so far.
	pub fn buffer(&self) -> &str {
		&self.buffer
	}

	/// Add `ch` at `now` and return the first matching row's index.
	pub fn push(&mut self, ch: char, now: Instant, source: &dyn RowSource) -> Option<usize> {
		if self
			.last_key
			.is_some_and(|last| now.saturating_duration_since(last) >= RESET_AFTER)
		{
			self.buffer.clear();
		}
		self.last_key = Some(now);
		self.buffer.extend(ch.to_lowercase());
		(0..source.len()).find(|&index| {
			source
				.row(index)
				.is_some_and(|row| stem(row).to_lowercase().starts_with(&self.buffer))
		})
	}

	/// Feed `keystroke` and, on a match, select that row alone and scroll to
	/// it. Returns whether the key was taken as typeahead; a typed key with
	/// no match is still taken, as React's is.
	pub fn key_down(
		&mut self,
		keystroke: &Keystroke,
		now: Instant,
		geometry: &dyn ViewGeometry,
		source: &dyn RowSource,
		selection: &mut Selection,
	) -> bool {
		let Some(ch) = Self::char_of(keystroke) else {
			return false;
		};
		if source.is_empty() {
			return false;
		}
		if let Some(index) = self.push(ch, now, source) {
			if let Some(row) = source.row(index) {
				selection.select_only(row.id);
				geometry.scroll_to(index);
			}
		}
		true
	}
}

/// A row's name without its extension.
fn stem(row: &Row) -> &str {
	let name = row.name.as_ref();
	row.ext
		.as_deref()
		.and_then(|ext| name.strip_suffix(ext))
		.and_then(|rest| rest.strip_suffix('.'))
		.filter(|rest| !rest.is_empty())
		.unwrap_or(name)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::keyboard::testkit::{list, rows};

	#[test]
	fn prefix_match_ignores_case_and_extension() {
		let source = rows(&["alpha.txt", "Beta.md", "beach.jpg", "test"]);
		let mut typeahead = Typeahead::default();
		let now = Instant::now();
		assert_eq!(typeahead.push('b', now, &source), Some(1));
		assert_eq!(typeahead.push('e', now, &source), Some(1));
		assert_eq!(typeahead.push('a', now, &source), Some(2));
		// The extension is not part of the name typeahead reads.
		assert_eq!(typeahead.push('c', now, &source), Some(2));
		assert_eq!(typeahead.push('h', now, &source), Some(2));
		assert_eq!(typeahead.push('.', now, &source), None);
	}

	#[test]
	fn buffer_resets_after_500ms() {
		let source = rows(&["alpha", "test", "tea"]);
		let mut typeahead = Typeahead::default();
		let start = Instant::now();
		typeahead.push('t', start, &source);
		assert_eq!(
			typeahead.push('e', start + Duration::from_millis(499), &source),
			Some(1)
		);
		assert_eq!(typeahead.buffer(), "te");
		let later = start + Duration::from_millis(499) + RESET_AFTER;
		assert_eq!(typeahead.push('a', later, &source), Some(0));
		assert_eq!(typeahead.buffer(), "a");
	}

	#[test]
	fn key_down_selects_and_scrolls_the_match() {
		let mut kit = list(&["alpha", "beta", "gamma"]);
		kit.press("g");
		assert_eq!(kit.selected(), vec![2]);
		assert_eq!(kit.geometry.scrolled(), Some(2));
		// Command keys are not typeahead.
		let cmd_b = Keystroke::parse("cmd-b").expect("keystroke");
		let mut typeahead = Typeahead::default();
		assert!(!typeahead.key_down(
			&cmd_b,
			Instant::now(),
			&kit.geometry,
			&kit.source,
			&mut kit.selection
		));
	}
}
