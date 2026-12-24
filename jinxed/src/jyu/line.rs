//! The input line being edited at the jyu prompt.

use super::history::{History, MAX_LINE};
use crate::keyboard::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing changed.
    None,
    /// The line or the cursor changed: redraw the input row.
    Redraw,
    /// Enter: run `text()`.
    Submit,
    /// Ctrl+C: drop the line.
    Cancel,
    /// Ctrl+L: clear the screen.
    ClearScreen,
    /// Tab: complete the word before the cursor.
    Complete,
}

pub struct LineEditor {
    buf: [u8; MAX_LINE],
    len: usize,
    cursor: usize,
    /// History entry shown, or `None` while editing the draft.
    browsing: Option<usize>,
    draft: [u8; MAX_LINE],
    draft_len: usize,
}

impl LineEditor {
    pub const fn new() -> LineEditor {
        LineEditor { buf: [0; MAX_LINE], len: 0, cursor: 0, browsing: None, draft: [0; MAX_LINE], draft_len: 0 }
    }

    pub fn handle(&mut self, key: Key, history: &History) -> Action {
        match key {
            Key::Char(c) => {
                if c.is_control() || !self.insert(c) {
                    return Action::None;
                }
                Action::Redraw
            }
            Key::Backspace if self.cursor > 0 => {
                let to = self.before();
                self.buf.copy_within(self.cursor..self.len, to);
                self.len -= self.cursor - to;
                self.cursor = to;
                Action::Redraw
            }
            Key::Delete if self.cursor < self.len => {
                let next = self.after();
                self.buf.copy_within(next..self.len, self.cursor);
                self.len -= next - self.cursor;
                Action::Redraw
            }
            Key::Left if self.cursor > 0 => self.move_to(self.before()),
            Key::Right if self.cursor < self.len => self.move_to(self.after()),
            Key::Home if self.cursor > 0 => self.move_to(0),
            Key::End if self.cursor < self.len => self.move_to(self.len),
            Key::Up => {
                let target = match self.browsing {
                    _ if history.len() == 0 => return Action::None,
                    None => {
                        self.draft = self.buf;
                        self.draft_len = self.len;
                        history.len() - 1
                    }
                    Some(0) => return Action::None,
                    Some(i) => i - 1,
                };
                self.browsing = Some(target);
                self.load(history.get(target).unwrap_or("").as_bytes());
                Action::Redraw
            }
            Key::Down => match self.browsing {
                None => Action::None,
                Some(i) if i + 1 < history.len() => {
                    self.browsing = Some(i + 1);
                    self.load(history.get(i + 1).unwrap_or("").as_bytes());
                    Action::Redraw
                }
                Some(_) => {
                    self.browsing = None;
                    let draft = self.draft;
                    self.load(&draft[..self.draft_len]);
                    Action::Redraw
                }
            },
            Key::Enter => Action::Submit,
            Key::Tab => Action::Complete,
            Key::CtrlC => Action::Cancel,
            Key::CtrlL => Action::ClearScreen,
            _ => Action::None,
        }
    }

    fn move_to(&mut self, pos: usize) -> Action {
        self.cursor = pos;
        Action::Redraw
    }

    fn load(&mut self, text: &[u8]) {
        let n = text.len().min(MAX_LINE);
        self.buf[..n].copy_from_slice(&text[..n]);
        self.len = n;
        self.cursor = n;
    }

    /// Inserts `s` at the cursor (used by completion); stops at the length limit.
    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars() {
            if !self.insert(c) {
                break;
            }
        }
    }

    /// `c` at the cursor, if there is room.
    fn insert(&mut self, c: char) -> bool {
        let n = c.len_utf8();
        if self.len + n > MAX_LINE {
            return false;
        }
        self.buf.copy_within(self.cursor..self.len, self.cursor + n);
        c.encode_utf8(&mut self.buf[self.cursor..]);
        self.len += n;
        self.cursor += n;
        true
    }

    /// Where the letter before the cursor starts.
    fn before(&self) -> usize {
        self.text().floor_char_boundary(self.cursor.saturating_sub(1))
    }

    /// Where the letter at the cursor ends.
    fn after(&self) -> usize {
        self.text().ceil_char_boundary(self.cursor + 1)
    }

    pub fn text(&self) -> &str {
        // Only whole letters are ever stored.
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// Where the cursor is, in bytes.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The part of the line that a row of `width` characters shows, and
    /// where the cursor is in it. A longer line moves by half rows, so text
    /// shows around the cursor.
    pub fn shown(&self, width: usize) -> (&str, usize) {
        let text = self.text();
        let at = text[..self.cursor].chars().count();
        let from = (at + 1).saturating_sub(width).div_ceil(width / 2) * (width / 2);
        let byte = |text: &str, n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
        let shown = &text[byte(text, from)..];
        (&shown[..byte(shown, width)], at - from)
    }

    /// Empties the line after a submit or a cancel.
    pub fn clear(&mut self) {
        self.len = 0;
        self.cursor = 0;
        self.browsing = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;

    fn typed(e: &mut LineEditor, h: &History, s: &str) {
        for c in s.chars() {
            e.handle(Char(c), h);
        }
    }

    fn hist(lines: &[&str]) -> Box<History> {
        let mut h = Box::new(History::new());
        for l in lines {
            h.push(l);
        }
        h
    }

    #[test]
    fn typing_and_backspace() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, "jirx");
        assert_eq!(e.handle(Backspace, &h), Action::Redraw);
        typed(&mut e, &h, "o");
        assert_eq!(e.text(), "arcane");
        assert_eq!(e.cursor(), 4);
        assert_eq!(e.handle(Enter, &h), Action::Submit);
        e.clear();
        assert_eq!(e.text(), "");
        assert_eq!(e.handle(Backspace, &h), Action::None);
    }

    #[test]
    fn left_right_insert_in_middle() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, "jro");
        e.handle(Left, &h);
        e.handle(Left, &h);
        typed(&mut e, &h, "i");
        assert_eq!(e.text(), "arcane");
        assert_eq!(e.cursor(), 2);
        e.handle(Home, &h);
        e.handle(Delete, &h);
        assert_eq!(e.text(), "iro");
        e.handle(End, &h);
        assert_eq!(e.cursor(), 3);
        assert_eq!(e.handle(Right, &h), Action::None);
    }

    #[test]
    fn input_is_capped() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, &"a".repeat(MAX_LINE));
        assert_eq!(e.handle(Char('b'), &h), Action::None);
        e.insert_str("xyz");
        assert_eq!(e.text(), "a".repeat(MAX_LINE));
    }

    #[test]
    fn a_long_line_scrolls_in_its_row() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, "012345678");
        assert_eq!(e.shown(10), ("012345678", 9));
        typed(&mut e, &h, "9ab");
        assert_eq!(e.shown(10), ("56789ab", 7));
        for at in (0..12).rev() {
            e.handle(Left, &h);
            let (text, cursor) = e.shown(10);
            assert!(text.len() <= 10);
            assert_eq!(&text[cursor..cursor + 1], &e.text()[at..at + 1]);
        }
        assert_eq!(e.shown(10), ("0123456789", 0));
    }

    #[test]
    fn accents_are_one_letter() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, "été€");
        assert_eq!((e.text(), e.cursor(), e.shown(10)), ("été€", 8, ("été€", 4)));
        e.handle(Backspace, &h);
        e.handle(Left, &h);
        e.handle(Left, &h);
        assert_eq!((e.text(), e.cursor()), ("été", 2));
        e.handle(Delete, &h);
        e.handle(Char('à'), &h);
        assert_eq!((e.text(), e.cursor()), ("éàé", 4));
        e.handle(Home, &h);
        assert_eq!(e.handle(Left, &h), Action::None);
        e.handle(Right, &h);
        assert_eq!(e.cursor(), 2);
        // The last letter has no room for its second byte.
        e.clear();
        typed(&mut e, &h, &"é".repeat(MAX_LINE));
        assert_eq!(e.text(), "é".repeat(MAX_LINE / 2));
        let (text, at) = e.shown(10);
        assert!(text.chars().count() <= 10 && at <= 10);
    }

    #[test]
    fn up_stops_at_oldest() {
        let h = hist(&["a", "b"]);
        let mut e = LineEditor::new();
        assert_eq!(e.handle(Up, &h), Action::Redraw);
        assert_eq!(e.text(), "b");
        e.handle(Up, &h);
        assert_eq!(e.text(), "a");
        assert_eq!(e.handle(Up, &h), Action::None);
        assert_eq!(e.text(), "a");
        assert_eq!(e.cursor(), 1);
    }

    #[test]
    fn down_restores_draft() {
        let h = hist(&["a"]);
        let mut e = LineEditor::new();
        typed(&mut e, &h, "dr");
        e.handle(Up, &h);
        assert_eq!(e.text(), "a");
        assert_eq!(e.handle(Down, &h), Action::Redraw);
        assert_eq!(e.text(), "dr");
        assert_eq!(e.handle(Down, &h), Action::None);
    }

    #[test]
    fn other_keys_map_to_actions() {
        let h = hist(&[]);
        let mut e = LineEditor::new();
        assert_eq!(e.handle(Tab, &h), Action::Complete);
        assert_eq!(e.handle(CtrlC, &h), Action::Cancel);
        assert_eq!(e.handle(CtrlL, &h), Action::ClearScreen);
        assert_eq!(e.handle(Up, &h), Action::None); // empty history
    }
}
