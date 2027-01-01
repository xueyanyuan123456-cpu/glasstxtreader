//! Single-line text field (drawn by us, so it composes with the
//! glass layers; native EDIT children would poke through them).
//! Build 23: real selection range, word ops, undo/redo.

use std::cell::Cell;
use std::time::Instant;

pub const MAX_CHARS: usize = 200;

type Snapshot = (Vec<char>, usize, usize);

#[derive(Clone)]
pub struct Field {
    pub chars: Vec<char>,
    pub caret: usize,
    /// Selection anchor; selection is anchor..caret (either order).
    pub anchor: usize,
    /// Compat shim: mod.rs open_search sets this; input syncs it
    /// into a real selection before editing.
    pub all: bool,
    pub selecting: bool,
    /// Horizontal scroll offset in px, maintained by draw_field
    /// (which only has &self) and read by click hit-testing.
    pub scroll: Cell<f32>,
    pub blink_base: Option<Instant>,
    pub last_click: Option<(Instant, f32)>,
    pub click_count: u32,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            chars: Vec::new(),
            caret: 0,
            anchor: 0,
            all: false,
            selecting: false,
            scroll: Cell::new(0.0),
            blink_base: None,
            last_click: None,
            click_count: 0,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

impl Field {
    pub fn set(&mut self, s: &str) {
        self.chars = s.chars().filter(|c| !c.is_control()).take(MAX_CHARS).collect();
        self.caret = self.chars.len();
        self.anchor = self.caret;
        self.all = false;
        self.undo.clear();
        self.redo.clear();
    }
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
    pub fn selection(&self) -> (usize, usize) {
        let (a, c) = (self.anchor.min(self.chars.len()), self.caret.min(self.chars.len()));
        if a <= c { (a, c) } else { (c, a) }
    }
    pub fn selected_text(&self) -> String {
        let (lo, hi) = self.selection();
        self.chars[lo..hi].iter().collect()
    }
    fn sync_all(&mut self) {
        let (lo, hi) = self.selection();
        self.all = lo == 0 && hi == self.chars.len() && !self.chars.is_empty();
    }
    pub fn sync_from_all(&mut self) {
        if self.all {
            self.anchor = 0;
            self.caret = self.chars.len();
        }
    }
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.chars.len();
        self.sync_all();
        self.reset_blink();
    }
    pub fn reset_blink(&mut self) {
        self.blink_base = Some(Instant::now());
    }
    pub fn caret_visible(&self) -> bool {
        match self.blink_base {
            None => true,
            Some(t) => (t.elapsed().as_millis() / 530) % 2 == 0,
        }
    }
    fn snapshot(&self) -> Snapshot {
        (self.chars.clone(), self.caret, self.anchor)
    }
    fn push_undo(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    fn restore(&mut self, s: Snapshot) {
        self.chars = s.0;
        self.caret = s.1.min(self.chars.len());
        self.anchor = s.2.min(self.chars.len());
        self.sync_all();
        self.reset_blink();
    }
    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(s) => {
                let cur = self.snapshot();
                self.redo.push(cur);
                self.restore(s);
                true
            }
            None => false,
        }
    }
    pub fn redo(&mut self) -> bool {
        match self.redo.pop() {
            Some(s) => {
                let cur = self.snapshot();
                self.undo.push(cur);
                self.restore(s);
                true
            }
            None => false,
        }
    }
    fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        if lo == hi {
            return false;
        }
        self.chars.drain(lo..hi);
        self.caret = lo;
        self.anchor = lo;
        true
    }
    /// Insert replacing the selection. Newlines/tabs become spaces;
    /// text past the 200-char cap is dropped, the part that fits
    /// is inserted.
    pub fn insert(&mut self, s: &str) {
        let clean: Vec<char> = s
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        if clean.is_empty() && self.selection().0 == self.selection().1 {
            return;
        }
        self.push_undo();
        self.delete_selection();
        let room = MAX_CHARS.saturating_sub(self.chars.len());
        for c in clean.into_iter().take(room) {
            self.chars.insert(self.caret, c);
            self.caret += 1;
        }
        self.anchor = self.caret;
        self.sync_all();
        self.reset_blink();
    }
    pub fn backspace(&mut self) {
        if self.selection().0 != self.selection().1 {
            self.push_undo();
            self.delete_selection();
        } else if self.caret > 0 {
            self.push_undo();
            self.caret -= 1;
            self.chars.remove(self.caret);
            self.anchor = self.caret;
        } else {
            return;
        }
        self.sync_all();
        self.reset_blink();
    }
    pub fn delete(&mut self) {
        if self.selection().0 != self.selection().1 {
            self.push_undo();
            self.delete_selection();
        } else if self.caret < self.chars.len() {
            self.push_undo();
            self.chars.remove(self.caret);
            self.anchor = self.caret;
        } else {
            return;
        }
        self.sync_all();
        self.reset_blink();
    }
    fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }
    pub fn word_left_pos(&self, mut pos: usize) -> usize {
        pos = pos.min(self.chars.len());
        while pos > 0 && !Self::is_word(self.chars[pos - 1]) {
            pos -= 1;
        }
        while pos > 0 && Self::is_word(self.chars[pos - 1]) {
            pos -= 1;
        }
        pos
    }
    pub fn word_right_pos(&self, mut pos: usize) -> usize {
        pos = pos.min(self.chars.len());
        while pos < self.chars.len() && !Self::is_word(self.chars[pos]) {
            pos += 1;
        }
        while pos < self.chars.len() && Self::is_word(self.chars[pos]) {
            pos += 1;
        }
        pos
    }
    pub fn word_range_at(&self, pos: usize) -> (usize, usize) {
        let pos = pos.min(self.chars.len());
        if self.chars.is_empty() {
            return (0, 0);
        }
        let i = if pos < self.chars.len() && Self::is_word(self.chars[pos]) {
            pos
        } else if pos > 0 && Self::is_word(self.chars[pos - 1]) {
            pos - 1
        } else {
            return (pos, pos);
        };
        let mut lo = i;
        while lo > 0 && Self::is_word(self.chars[lo - 1]) {
            lo -= 1;
        }
        let mut hi = i + 1;
        while hi < self.chars.len() && Self::is_word(self.chars[hi]) {
            hi += 1;
        }
        (lo, hi)
    }
    pub fn delete_word_back(&mut self) {
        if self.selection().0 != self.selection().1 {
            self.backspace();
            return;
        }
        let to = self.word_left_pos(self.caret);
        if to == self.caret {
            return;
        }
        self.push_undo();
        self.chars.drain(to..self.caret);
        self.caret = to;
        self.anchor = to;
        self.sync_all();
        self.reset_blink();
    }
    pub fn delete_word_fwd(&mut self) {
        if self.selection().0 != self.selection().1 {
            self.delete();
            return;
        }
        let to = self.word_right_pos(self.caret);
        if to == self.caret {
            return;
        }
        self.push_undo();
        self.chars.drain(self.caret..to);
        self.anchor = self.caret;
        self.sync_all();
        self.reset_blink();
    }
    /// Move caret; extend=true keeps the anchor (Shift selection).
    pub fn move_to(&mut self, pos: usize, extend: bool) {
        self.caret = pos.min(self.chars.len());
        if !extend {
            self.anchor = self.caret;
        }
        self.sync_all();
        self.reset_blink();
    }
    pub fn move_left(&mut self, extend: bool, word: bool) {
        let (lo, hi) = self.selection();
        if !extend && !word && lo != hi {
            self.move_to(lo, false);
        } else if word {
            self.move_to(self.word_left_pos(self.caret), extend);
        } else {
            self.move_to(self.caret.saturating_sub(1), extend);
        }
    }
    pub fn move_right(&mut self, extend: bool, word: bool) {
        let (lo, hi) = self.selection();
        if !extend && !word && lo != hi {
            self.move_to(hi, false);
        } else if word {
            self.move_to(self.word_right_pos(self.caret), extend);
        } else {
            self.move_to(self.caret + 1, extend);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(s: &str) -> Field {
        let mut f = Field::default();
        f.set(s);
        f
    }

    #[test]
    fn selection_replace_and_copy_range() {
        let mut f = field("hello world");
        f.anchor = 6;
        f.caret = 11;
        assert_eq!(f.selected_text(), "world");
        f.insert("there");
        assert_eq!(f.text(), "hello there");
        assert_eq!(f.selection(), (11, 11));
    }

    #[test]
    fn shift_extend_and_collapse() {
        let mut f = field("abcdef");
        f.move_to(2, false);
        f.move_right(true, false);
        f.move_right(true, false);
        assert_eq!(f.selected_text(), "cd");
        f.move_left(false, false);
        assert_eq!(f.caret, 2);
        assert_eq!(f.selection(), (2, 2));
    }

    #[test]
    fn undo_redo_roundtrip() {
        let mut f = field("abc");
        f.insert("d");
        f.backspace();
        assert_eq!(f.text(), "abc");
        assert!(f.undo());
        assert_eq!(f.text(), "abcd");
        assert!(f.undo());
        assert_eq!(f.text(), "abc");
        assert!(f.redo());
        assert_eq!(f.text(), "abcd");
    }

    #[test]
    fn word_jump_and_delete() {
        let mut f = field("foo bar  baz");
        f.move_to(12, false);
        f.move_left(false, true);
        assert_eq!(f.caret, 9);
        f.move_left(false, true);
        assert_eq!(f.caret, 4);
        f.delete_word_back();
        assert_eq!(f.text(), "foo   baz");
        assert_eq!(f.word_range_at(1), (0, 3));
    }

    #[test]
    fn cap_and_multiline_paste() {
        let mut f = field("");
        f.insert(&"x".repeat(250));
        assert_eq!(f.chars.len(), MAX_CHARS);
        let mut g = field("");
        g.insert("a\nb\tc");
        assert_eq!(g.text(), "a b c");
    }
}
