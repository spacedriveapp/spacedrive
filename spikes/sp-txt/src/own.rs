//! Own thin single-line editor: the pure state machine (no gpui types), the part
//! UIK-6 would unit test. Byte offsets always sit on char boundaries.
use std::ops::Range;

#[derive(Default, Clone, Debug)]
pub struct Editor {
    text: String,
    sel: Range<usize>,
    marked: Option<Range<usize>>,
    undo: Vec<(String, Range<usize>)>,
    redo: Vec<(String, Range<usize>)>,
    pub masked: bool,
}

impl Editor {
    pub fn text(&self) -> &str { &self.text }
    pub fn selection(&self) -> Range<usize> { self.sel.clone() }
    pub fn marked(&self) -> Option<Range<usize>> { self.marked.clone() }
    pub fn display(&self) -> String {
        if self.masked { "•".repeat(self.text.chars().count()) } else { self.text.clone() }
    }
    fn snap(&mut self) { self.undo.push((self.text.clone(), self.sel.clone())); self.redo.clear(); }
    pub fn insert(&mut self, s: &str) {
        let s = s.replace(['\n', '\r'], " ");
        self.snap();
        self.text.replace_range(self.sel.clone(), &s);
        let p = self.sel.start + s.len();
        self.sel = p..p;
        self.marked = None;
    }
    /// IME preedit: replaces the marked range (or selection) and keeps it marked.
    pub fn mark(&mut self, s: &str) {
        if self.marked.is_none() { self.snap(); }
        let r = self.marked.clone().unwrap_or(self.sel.clone());
        self.text.replace_range(r.clone(), s);
        self.marked = Some(r.start..r.start + s.len());
        let p = r.start + s.len();
        self.sel = p..p;
    }
    pub fn commit(&mut self, s: &str) {
        let r = self.marked.take().unwrap_or(self.sel.clone());
        if r == self.sel && self.undo.last().is_none() { self.snap(); }
        self.text.replace_range(r.clone(), s);
        let p = r.start + s.len();
        self.sel = p..p;
    }
    fn prev(&self, i: usize) -> usize { self.text[..i].char_indices().next_back().map_or(0, |(j, _)| j) }
    fn next(&self, i: usize) -> usize { self.text[i..].chars().next().map_or(i, |c| i + c.len_utf8()) }
    pub fn backspace(&mut self) {
        if self.sel.is_empty() {
            if self.sel.start == 0 { return; }
            self.sel = self.prev(self.sel.start)..self.sel.end;
        }
        self.insert("");
    }
    pub fn left(&mut self, extend: bool) {
        let p = if !extend && !self.sel.is_empty() { self.sel.start } else { self.prev(self.sel.start) };
        self.sel = if extend { p..self.sel.end } else { p..p };
    }
    pub fn right(&mut self, extend: bool) {
        let p = if !extend && !self.sel.is_empty() { self.sel.end } else { self.next(self.sel.end) };
        self.sel = if extend { self.sel.start..p } else { p..p };
    }
    pub fn select_all(&mut self) { self.sel = 0..self.text.len(); }
    pub fn selected(&self) -> &str { &self.text[self.sel.clone()] }
    pub fn undo(&mut self) {
        if let Some((t, s)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.text, t), std::mem::replace(&mut self.sel, s)));
            self.marked = None;
        }
    }
    pub fn redo(&mut self) {
        if let Some((t, s)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.text, t), std::mem::replace(&mut self.sel, s)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typing_select_undo_redo() {
        let mut e = Editor::default();
        e.insert("héllo");
        e.left(true); e.left(true);
        assert_eq!(e.selected(), "lo");
        e.select_all();
        assert_eq!(e.selected(), "héllo");
        e.backspace();
        assert_eq!(e.text(), "");
        e.undo();
        assert_eq!(e.text(), "héllo");
        e.redo();
        assert_eq!(e.text(), "");
    }
    #[test]
    fn multibyte_backspace_is_safe() {
        let mut e = Editor::default();
        e.insert("a你😀");
        e.backspace(); e.backspace();
        assert_eq!(e.text(), "a");
    }
    #[test]
    fn composition_is_one_undo_step() {
        let mut e = Editor::default();
        e.mark("ni"); e.mark("你");
        assert_eq!(e.marked(), Some(0..3));
        e.commit("你");
        assert!(e.marked().is_none());
        assert_eq!(e.text(), "你");
        e.undo();
        assert_eq!(e.text(), "");
    }
    #[test]
    fn password_display_masks() {
        let mut e = Editor { masked: true, ..Default::default() };
        e.insert("secret");
        assert_eq!(e.display(), "••••••");
        assert_eq!(e.text(), "secret");
    }
    #[test]
    fn newlines_flattened_in_single_line() {
        let mut e = Editor::default();
        e.insert("a\nb");
        assert_eq!(e.text(), "a b");
    }
}
