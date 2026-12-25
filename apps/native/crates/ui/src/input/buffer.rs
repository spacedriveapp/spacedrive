//! The text and selection behind a [`TextInput`](super::TextInput), with no
//! gpui: editing, IME marked text, UTF-16 offsets for the platform, and undo.
//! Offsets are UTF-8 byte offsets on char boundaries unless a name says UTF-16.

use std::ops::Range;

/// How many undo steps a buffer keeps.
const UNDO_LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
	text: String,
	selected: Range<usize>,
	reversed: bool,
}

/// What the last change was, so a run of typing undoes as one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastEdit {
	None,
	Typing,
	Other,
}

#[derive(Clone, Debug)]
pub(crate) struct Buffer {
	text: String,
	selected: Range<usize>,
	/// The cursor is at `selected.start` rather than `selected.end`.
	reversed: bool,
	/// The IME's uncommitted composition, if any.
	marked: Option<Range<usize>>,
	undo: Vec<Snapshot>,
	redo: Vec<Snapshot>,
	last_edit: LastEdit,
}

impl Buffer {
	/// A buffer holding `text`, with the cursor at its end and no history.
	pub fn new(text: impl Into<String>) -> Self {
		let text = text.into();
		let end = text.len();
		Buffer {
			text,
			selected: end..end,
			reversed: false,
			marked: None,
			undo: Vec::new(),
			redo: Vec::new(),
			last_edit: LastEdit::None,
		}
	}

	pub fn text(&self) -> &str {
		&self.text
	}

	pub fn selected(&self) -> Range<usize> {
		self.selected.clone()
	}

	pub fn reversed(&self) -> bool {
		self.reversed
	}

	pub fn marked(&self) -> Option<Range<usize>> {
		self.marked.clone()
	}

	pub fn cursor(&self) -> usize {
		if self.reversed {
			self.selected.start
		} else {
			self.selected.end
		}
	}

	pub fn selected_text(&self) -> &str {
		self.text.get(self.selected.clone()).unwrap_or_default()
	}

	/// Replace the whole text, as a program does; this clears the history.
	pub fn set_text(&mut self, text: impl Into<String>) {
		*self = Buffer::new(text);
	}

	// Selection

	pub fn move_to(&mut self, offset: usize) {
		let offset = self.clamp(offset);
		self.selected = offset..offset;
		self.reversed = false;
		self.last_edit = LastEdit::None;
	}

	/// Move the cursor end of the selection, keeping the anchor.
	pub fn select_to(&mut self, offset: usize) {
		let offset = self.clamp(offset);
		if self.reversed {
			self.selected.start = offset;
		} else {
			self.selected.end = offset;
		}
		if self.selected.end < self.selected.start {
			self.reversed = !self.reversed;
			self.selected = self.selected.end..self.selected.start;
		}
		self.last_edit = LastEdit::None;
	}

	pub fn select_range(&mut self, range: Range<usize>) {
		self.selected = self.clamp_range(range);
		self.reversed = false;
		self.last_edit = LastEdit::None;
	}

	pub fn select_all(&mut self) {
		self.select_range(0..self.text.len());
	}

	/// Select the name up to its last dot, as rename does
	/// (`routes/explorer/File/Title.tsx:42-56@723724b`).
	pub fn select_name_without_extension(&mut self) {
		self.select_range(0..stem_end(&self.text));
	}

	pub fn select_word_at(&mut self, offset: usize) {
		let range = self.word_range_at(offset);
		self.select_range(range);
	}

	pub fn left(&mut self) {
		if self.selected.is_empty() {
			self.move_to(self.previous_boundary(self.cursor()));
		} else {
			self.move_to(self.selected.start);
		}
	}

	pub fn right(&mut self) {
		if self.selected.is_empty() {
			self.move_to(self.next_boundary(self.cursor()));
		} else {
			self.move_to(self.selected.end);
		}
	}

	pub fn select_left(&mut self) {
		self.select_to(self.previous_boundary(self.cursor()));
	}

	pub fn select_right(&mut self) {
		self.select_to(self.next_boundary(self.cursor()));
	}

	// Editing

	/// Delete the selection, or the character before the cursor. False when
	/// there was nothing to delete.
	pub fn backspace(&mut self) -> bool {
		if self.selected.is_empty() {
			let previous = self.previous_boundary(self.cursor());
			if previous == self.cursor() {
				return false;
			}
			self.select_to(previous);
		}
		self.edit(None, "", LastEdit::Other);
		true
	}

	/// Delete the selection, or the character after the cursor.
	pub fn delete(&mut self) -> bool {
		if self.selected.is_empty() {
			let next = self.next_boundary(self.cursor());
			if next == self.cursor() {
				return false;
			}
			self.select_to(next);
		}
		self.edit(None, "", LastEdit::Other);
		true
	}

	/// Replace `range`, else the marked text, else the selection, with
	/// `text`, and put the cursor after it: the platform's `insertText`.
	pub fn insert(&mut self, range: Option<Range<usize>>, text: &str) {
		let kind = if text.is_empty() || text.chars().any(char::is_whitespace) {
			LastEdit::Other
		} else {
			LastEdit::Typing
		};
		self.edit(range, text, kind);
	}

	/// Insert clipboard text. A single-line field turns line breaks into
	/// spaces.
	pub fn paste(&mut self, text: &str) {
		let line = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
		self.edit(None, &line, LastEdit::Other);
	}

	/// The IME's `setMarkedText`: replace like [`Buffer::insert`], mark the
	/// new text as the composition, and select `selected_utf16`, which is
	/// relative to `text` and in UTF-16 units.
	pub fn replace_and_mark(
		&mut self,
		range: Option<Range<usize>>,
		text: &str,
		selected_utf16: Option<Range<usize>>,
	) {
		let range = self.target(range);
		if self.marked.is_none() {
			self.push_undo();
		}
		self.text.replace_range(range.clone(), text);
		self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
		let end = range.start + text.len();
		self.selected = match selected_utf16 {
			Some(within) => self.clamp_range(
				range.start + utf16_to_utf8(text, within.start)
					..range.start + utf16_to_utf8(text, within.end),
			),
			None => end..end,
		};
		self.reversed = false;
		self.last_edit = LastEdit::Other;
	}

	/// Commit the composition as it stands.
	pub fn unmark(&mut self) {
		self.marked = None;
	}

	pub fn undo(&mut self) -> bool {
		let Some(snapshot) = self.undo.pop() else {
			return false;
		};
		self.redo.push(self.snapshot());
		self.restore(snapshot);
		true
	}

	pub fn redo(&mut self) -> bool {
		let Some(snapshot) = self.redo.pop() else {
			return false;
		};
		self.undo.push(self.snapshot());
		self.restore(snapshot);
		true
	}

	fn edit(&mut self, range: Option<Range<usize>>, text: &str, kind: LastEdit) {
		let range = self.target(range);
		let continues_typing = kind == LastEdit::Typing
			&& self.last_edit == LastEdit::Typing
			&& self.selected.is_empty();
		// A composition pushed its step when it started.
		if self.marked.is_none() && !continues_typing {
			self.push_undo();
		}
		self.text.replace_range(range.clone(), text);
		let cursor = range.start + text.len();
		self.selected = cursor..cursor;
		self.reversed = false;
		self.marked = None;
		self.last_edit = kind;
	}

	/// The range an edit replaces: the one given, else the composition,
	/// else the selection.
	fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
		range
			.map(|range| self.clamp_range(range))
			.or_else(|| self.marked.clone())
			.unwrap_or_else(|| self.selected.clone())
	}

	fn snapshot(&self) -> Snapshot {
		Snapshot {
			text: self.text.clone(),
			selected: self.selected.clone(),
			reversed: self.reversed,
		}
	}

	fn restore(&mut self, snapshot: Snapshot) {
		self.text = snapshot.text;
		self.selected = self.clamp_range(snapshot.selected);
		self.reversed = snapshot.reversed;
		self.marked = None;
		self.last_edit = LastEdit::None;
	}

	fn push_undo(&mut self) {
		self.undo.push(self.snapshot());
		if self.undo.len() > UNDO_LIMIT {
			self.undo.remove(0);
		}
		self.redo.clear();
	}

	// Offsets

	/// `offset`, no further than the end and moved back onto a char boundary.
	fn clamp(&self, offset: usize) -> usize {
		let mut offset = offset.min(self.text.len());
		while !self.text.is_char_boundary(offset) {
			offset -= 1;
		}
		offset
	}

	fn clamp_range(&self, range: Range<usize>) -> Range<usize> {
		let start = self.clamp(range.start);
		let end = self.clamp(range.end).max(start);
		start..end
	}

	pub fn offset_to_utf16(&self, offset: usize) -> usize {
		self.text
			.char_indices()
			.take_while(|(index, _)| *index < offset)
			.map(|(_, c)| c.len_utf16())
			.sum()
	}

	pub fn offset_from_utf16(&self, offset: usize) -> usize {
		utf16_to_utf8(&self.text, offset)
	}

	pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
		self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
	}

	pub fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
		self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
	}

	pub fn previous_boundary(&self, offset: usize) -> usize {
		cluster_starts(&self.text)
			.into_iter()
			.rev()
			.find(|start| *start < offset)
			.unwrap_or(0)
	}

	pub fn next_boundary(&self, offset: usize) -> usize {
		cluster_starts(&self.text)
			.into_iter()
			.find(|start| *start > offset)
			.unwrap_or(self.text.len())
	}

	/// The run of word characters around `offset`, or the one character
	/// there when it is not a word character.
	fn word_range_at(&self, offset: usize) -> Range<usize> {
		let offset = self.clamp(offset);
		let is_word = |c: char| c.is_alphanumeric() || c == '_';
		let before = self.text.get(..offset).unwrap_or_default();
		let after = self.text.get(offset..).unwrap_or_default();
		let start = before
			.char_indices()
			.rev()
			.take_while(|(_, c)| is_word(*c))
			.last()
			.map_or(offset, |(index, _)| index);
		let end = offset
			+ after
				.char_indices()
				.take_while(|(_, c)| is_word(*c))
				.last()
				.map_or(0, |(index, c)| index + c.len_utf8());
		if start == end {
			start..self.next_boundary(start)
		} else {
			start..end
		}
	}
}

/// Where a name's stem ends: its last dot, unless that is the first
/// character or there is none (`endRange > 0 ? endRange : length`).
pub fn stem_end(name: &str) -> usize {
	match name.rfind('.') {
		Some(dot) if dot > 0 => dot,
		_ => name.len(),
	}
}

/// The UTF-8 offset in `text` of UTF-16 offset `offset`.
fn utf16_to_utf8(text: &str, offset: usize) -> usize {
	let mut utf16 = 0;
	for (index, c) in text.char_indices() {
		if utf16 >= offset {
			return index;
		}
		utf16 += c.len_utf16();
	}
	text.len()
}

/// The start of every user-perceived character in `text`, plus its end.
///
/// An approximation of Unicode grapheme clusters without a new dependency:
/// combining marks, variation selectors, emoji modifiers and tags join the
/// character before them, and a zero-width joiner joins the characters on
/// both sides. Regional-indicator flags split in two.
fn cluster_starts(text: &str) -> Vec<usize> {
	let mut starts = Vec::new();
	let mut join_next = false;
	for (index, c) in text.char_indices() {
		if starts.is_empty() || !(join_next || extends(c)) {
			starts.push(index);
		}
		join_next = c == '\u{200D}';
	}
	starts.push(text.len());
	starts
}

fn extends(c: char) -> bool {
	matches!(
		c as u32,
		0x0300..=0x036F
			| 0x1AB0..=0x1AFF
			| 0x1DC0..=0x1DFF
			| 0x200D
			| 0x20D0..=0x20FF
			| 0x3099..=0x309A
			| 0xFE00..=0xFE0F
			| 0xFE20..=0xFE2F
			| 0x1F3FB..=0x1F3FF
			| 0xE0020..=0xE007F
			| 0xE0100..=0xE01EF
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn typed(text: &str) -> Buffer {
		let mut buffer = Buffer::new("");
		for c in text.chars() {
			buffer.insert(None, &c.to_string());
		}
		buffer
	}

	#[test]
	fn typing_inserts_at_the_cursor() {
		let mut buffer = typed("helo");
		buffer.left();
		buffer.insert(None, "l");
		assert_eq!(buffer.text(), "hello");
		assert_eq!(buffer.selected(), 4..4);
	}

	#[test]
	fn typing_replaces_the_selection() {
		let mut buffer = Buffer::new("photo.jpeg");
		buffer.select_name_without_extension();
		buffer.insert(None, "x");
		assert_eq!(buffer.text(), "x.jpeg");
	}

	#[test]
	fn stem_selection_follows_title_tsx() {
		assert_eq!(stem_end("Vacation photo.jpeg"), 14);
		assert_eq!(stem_end("archive.tar.gz"), 11);
		assert_eq!(stem_end(".gitignore"), 10);
		assert_eq!(stem_end("Makefile"), 8);
		let mut buffer = Buffer::new("写真.png");
		buffer.select_name_without_extension();
		assert_eq!(buffer.selected_text(), "写真");
	}

	#[test]
	fn backspace_and_delete_take_whole_characters() {
		let mut buffer = Buffer::new("aé👍🏽");
		assert!(buffer.backspace());
		assert_eq!(buffer.text(), "aé");
		buffer.move_to(0);
		assert!(buffer.delete());
		assert_eq!(buffer.text(), "é");
		buffer.move_to(0);
		assert!(!buffer.backspace());
		let mut decomposed = Buffer::new("e\u{301}x");
		decomposed.move_to(0);
		decomposed.right();
		assert_eq!(decomposed.cursor(), 3);
	}

	#[test]
	fn select_left_past_the_anchor_reverses() {
		let mut buffer = Buffer::new("abcd");
		buffer.move_to(2);
		buffer.select_right();
		buffer.select_left();
		buffer.select_left();
		assert_eq!(buffer.selected(), 1..2);
		assert!(buffer.reversed());
		assert_eq!(buffer.cursor(), 1);
	}

	#[test]
	fn a_run_of_typing_undoes_as_one_step_and_redoes() {
		let mut buffer = typed("hello world");
		assert!(buffer.undo());
		assert_eq!(buffer.text(), "hello ");
		assert!(buffer.undo());
		assert_eq!(buffer.text(), "hello");
		assert!(buffer.undo());
		assert_eq!(buffer.text(), "");
		assert!(!buffer.undo());
		assert!(buffer.redo());
		assert_eq!(buffer.text(), "hello");
	}

	#[test]
	fn a_new_edit_clears_redo() {
		let mut buffer = typed("ab");
		buffer.undo();
		buffer.insert(None, "c");
		assert!(!buffer.redo());
	}

	#[test]
	fn paste_is_one_line_and_one_step() {
		let mut buffer = typed("a");
		buffer.paste("b\r\nc\nd");
		assert_eq!(buffer.text(), "ab c d");
		buffer.undo();
		assert_eq!(buffer.text(), "a");
	}

	#[test]
	fn composition_marks_then_commits_as_one_step() {
		// Japanese IME: k, a → か, then convert to 蚊 and commit.
		let mut buffer = typed("x");
		buffer.replace_and_mark(None, "k", None);
		assert_eq!(buffer.marked(), Some(1..2));
		buffer.replace_and_mark(None, "か", Some(1..1));
		assert_eq!(buffer.text(), "xか");
		assert_eq!(buffer.marked(), Some(1..4));
		assert_eq!(buffer.selected(), 4..4);
		buffer.insert(None, "蚊");
		assert_eq!(buffer.text(), "x蚊");
		assert_eq!(buffer.marked(), None);
		assert_eq!(buffer.selected(), 4..4);
		buffer.undo();
		assert_eq!(buffer.text(), "x");
	}

	#[test]
	fn composition_selection_is_relative_to_the_marked_text() {
		let mut buffer = Buffer::new("ab");
		buffer.move_to(1);
		buffer.replace_and_mark(None, "にほん", Some(1..2));
		assert_eq!(buffer.text(), "aにほんb");
		assert_eq!(buffer.selected_text(), "ほ");
	}

	#[test]
	fn utf16_offsets_round_trip() {
		let buffer = Buffer::new("a😀b");
		assert_eq!(buffer.offset_to_utf16(5), 3);
		assert_eq!(buffer.offset_from_utf16(3), 5);
		assert_eq!(buffer.range_to_utf16(&(1..5)), 1..3);
		assert_eq!(buffer.offset_from_utf16(99), 6);
	}

	#[test]
	fn out_of_range_offsets_clamp_to_boundaries() {
		let mut buffer = Buffer::new("é");
		buffer.select_range(1..99);
		assert_eq!(buffer.selected(), 0..2);
		buffer.insert(Some(5..9), "!");
		assert_eq!(buffer.text(), "é!");
	}

	#[test]
	fn double_click_selects_a_word() {
		let mut buffer = Buffer::new("my file_name.txt");
		buffer.select_word_at(5);
		assert_eq!(buffer.selected_text(), "file_name");
		buffer.select_word_at(2);
		assert_eq!(buffer.selected_text(), "my");
		let mut spaced = Buffer::new("a  b");
		spaced.select_word_at(2);
		assert_eq!(spaced.selected_text(), " ");
	}
}
