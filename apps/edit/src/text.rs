//! The text being written: the cursor, what is selected, undo and redo, and
//! the rows it is shown in (long lines go on in the next row).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Undo goes back over this many changes and bytes at most.
const UNDO_MAX: usize = 2000;
const UNDO_BYTES: usize = 8 << 20;
const TAB: usize = 4;

/// `old` at `at` became `new`.
struct Change {
    at: usize,
    old: String,
    new: String,
    /// The state before it (see `Text::state`).
    before: u64,
}

pub struct Text {
    pub text: String,
    /// In bytes, at a character's start, like all places here.
    pub cursor: usize,
    /// The other end of what is selected.
    pub mark: Option<usize>,
    /// Where each row starts. A row ends before the next one, or its `\n`.
    rows: Vec<usize>,
    cols: usize,
    /// The column Up and Down keep to.
    goal: Option<usize>,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    /// Each text that was has a number: the same one is the same text.
    pub state: u64,
    next: u64,
    /// The next letter typed is one change with the last.
    typing: bool,
}

/// Columns `c` takes when it starts at `col`.
fn width(c: char, col: usize) -> usize {
    if c == '\t' { TAB - col % TAB } else { 1 }
}

/// Where the rows of `text` start, broken after a space if there is one.
fn rows_of(text: &str, cols: usize) -> Vec<usize> {
    let mut rows = Vec::from([0]);
    let mut col = 0;
    // After the last space of this row, and the columns up to there.
    let mut space = None;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            rows.push(i + 1);
            (col, space) = (0, None);
            continue;
        }
        let w = width(c, col);
        // Spaces hang over the edge.
        if col + w > cols && c != ' ' {
            let (at, before) = space.unwrap_or((i, col));
            rows.push(at);
            (col, space) = (col - before, None);
        }
        col += width(c, col);
        if c == ' ' || c == '\t' {
            space = Some((i + 1, col));
        }
    }
    rows
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Text {
    pub fn new(text: String, cols: usize) -> Text {
        let rows = rows_of(&text, cols);
        Text { text, cursor: 0, mark: None, rows, cols, goal: None, undo: VecDeque::new(), redo: Vec::new(), state: 0, next: 1, typing: false }
    }

    // Rows.

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn row_of(&self, at: usize) -> usize {
        self.rows.partition_point(|&r| r <= at) - 1
    }

    /// Where row `i` starts and ends, without its `\n`.
    pub fn row(&self, i: usize) -> (usize, usize) {
        let start = self.rows[i];
        let end = self.rows.get(i + 1).copied().unwrap_or(self.text.len());
        (start, if self.text[start..end].ends_with('\n') { end - 1 } else { end })
    }

    /// The characters of row `i`: where each is, and its column and width.
    pub fn cells(&self, i: usize) -> impl Iterator<Item = (usize, char, usize, usize)> + '_ {
        let (start, end) = self.row(i);
        let mut col = 0;
        self.text[start..end].char_indices().map(move |(k, c)| {
            let (at, w) = (col, width(c, col));
            col += w;
            (start + k, c, at, w)
        })
    }

    /// The column of `at` in its row.
    pub fn col(&self, at: usize) -> usize {
        let row = self.row_of(at);
        self.cells(row).take_while(|c| c.0 < at).last().map_or(0, |(_, _, col, w)| col + w)
    }

    /// The place nearest column `col` of row `i`.
    pub fn place(&self, i: usize, col: usize) -> usize {
        let i = i.min(self.rows.len() - 1);
        let (start, end) = self.row(i);
        if let Some(c) = self.cells(i).find(|(_, _, at, w)| col < at + w.div_ceil(2)) {
            return c.0;
        }
        // The end of a row that goes on is the start of the next one.
        let on = self.rows.get(i + 1) == Some(&end);
        if on { self.before(end).max(start) } else { end }
    }

    /// The line and the column of the cursor, from 1, as people count.
    pub fn line_col(&self) -> (usize, usize) {
        let up = &self.text[..self.cursor];
        let start = up.rfind('\n').map_or(0, |i| i + 1);
        (up.bytes().filter(|b| *b == b'\n').count() + 1, up[start..].chars().count() + 1)
    }

    // Moves.

    fn before(&self, at: usize) -> usize {
        at - self.text[..at].chars().next_back().map_or(0, char::len_utf8)
    }

    fn after(&self, at: usize) -> usize {
        at + self.text[at..].chars().next().map_or(0, char::len_utf8)
    }

    /// The cursor goes to `at`, selecting on the way if `select`.
    pub fn go(&mut self, at: usize, select: bool) {
        self.mark = if select { self.mark.or(Some(self.cursor)) } else { None };
        self.cursor = at;
        self.goal = None;
        self.typing = false;
    }

    pub fn left(&mut self, select: bool) {
        let to = match self.selected() {
            Some((a, _)) if !select => a,
            _ => self.before(self.cursor),
        };
        self.go(to, select);
    }

    pub fn right(&mut self, select: bool) {
        let to = match self.selected() {
            Some((_, b)) if !select => b,
            _ => self.after(self.cursor),
        };
        self.go(to, select);
    }

    /// `n` rows down (up if negative), in the same column.
    pub fn rows_down(&mut self, n: isize, select: bool) {
        let col = self.goal.unwrap_or_else(|| self.col(self.cursor));
        let row = self.row_of(self.cursor).checked_add_signed(n);
        let to = match row {
            None => 0,
            Some(r) if r >= self.rows.len() => self.text.len(),
            Some(r) => self.place(r, col),
        };
        self.go(to, select);
        self.goal = Some(col);
    }

    /// The start of the row, or its end.
    pub fn edge(&mut self, end: bool, select: bool) {
        let row = self.row_of(self.cursor);
        let to = if end { self.place(row, usize::MAX) } else { self.rows[row] };
        self.go(to, select);
    }

    /// Selects the word at `at`.
    pub fn choose_word(&mut self, at: usize) {
        let kind = |c: char| if word(c) { 0 } else if c.is_whitespace() { 1 } else { 2 };
        let Some(k) = self.text[at..].chars().next().filter(|c| *c != '\n').map(kind) else { return self.go(at, false) };
        let same = |c: char| c != '\n' && kind(c) == k;
        let start = at - self.text[..at].chars().rev().take_while(|c| same(*c)).map(char::len_utf8).sum::<usize>();
        let end = at + self.text[at..].chars().take_while(|c| same(*c)).map(char::len_utf8).sum::<usize>();
        self.go(start, false);
        self.go(end, true);
    }

    pub fn choose_all(&mut self) {
        self.go(0, false);
        self.go(self.text.len(), true);
    }

    pub fn selected(&self) -> Option<(usize, usize)> {
        let m = self.mark.filter(|m| *m != self.cursor)?;
        Some((m.min(self.cursor), m.max(self.cursor)))
    }

    // Changes.

    /// `a..b` becomes `new`: every change to the text.
    fn swap(&mut self, a: usize, b: usize, new: &str) -> String {
        let old = String::from(&self.text[a..b]);
        self.text.replace_range(a..b, new);
        self.rows = rows_of(&self.text, self.cols);
        self.mark = None;
        self.goal = None;
        self.cursor = a + new.len();
        old
    }

    fn replace(&mut self, a: usize, b: usize, new: &str) {
        if a == b && new.is_empty() {
            return;
        }
        let one = new.chars().count() == 1 && a == b && !new.contains([' ', '\t', '\n']);
        let old = self.swap(a, b, new);
        self.redo.clear();
        let before = core::mem::replace(&mut self.state, self.next);
        self.next += 1;
        match self.undo.back_mut() {
            Some(c) if one && self.typing && c.at + c.new.len() == a => c.new.push_str(new),
            _ => self.undo.push_back(Change { at: a, old, new: String::from(new), before }),
        }
        self.typing = one;
        let bytes = |c: &Change| c.old.len() + c.new.len();
        let mut all: usize = self.undo.iter().map(bytes).sum();
        while self.undo.len() > UNDO_MAX || all > UNDO_BYTES && self.undo.len() > 1 {
            all -= self.undo.pop_front().map_or(0, |c| bytes(&c));
        }
    }

    /// Puts `s` at the cursor, in place of what is selected.
    pub fn insert(&mut self, s: &str) {
        let (a, b) = self.selected().unwrap_or((self.cursor, self.cursor));
        self.replace(a, b, s);
    }

    /// The rows for a window of `cols` columns.
    pub fn set_cols(&mut self, cols: usize) {
        if cols != self.cols {
            self.cols = cols;
            self.rows = rows_of(&self.text, cols);
            self.goal = None;
        }
    }

    /// A new line that starts with the spaces of this one.
    pub fn new_line(&self) -> String {
        let at = self.selected().map_or(self.cursor, |s| s.0);
        let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line = &self.text[start..at];
        let spaces = line.len() - line.trim_start_matches([' ', '\t']).len();
        alloc::format!("\n{}", &line[..spaces])
    }

    /// Backspace, or Delete if `ahead`.
    pub fn delete(&mut self, ahead: bool) {
        let (a, b) = match self.selected() {
            Some(s) => s,
            None if ahead => (self.cursor, self.after(self.cursor)),
            None => (self.before(self.cursor), self.cursor),
        };
        self.replace(a, b, "");
    }

    /// One change back. False if there is none.
    pub fn undo(&mut self) -> bool {
        let Some(c) = self.undo.pop_back() else { return false };
        self.swap(c.at, c.at + c.new.len(), &c.old);
        self.typing = false;
        let before = core::mem::replace(&mut self.state, c.before);
        self.redo.push(Change { before, ..c });
        true
    }

    /// The last undo, undone.
    pub fn redo(&mut self) -> bool {
        let Some(c) = self.redo.pop() else { return false };
        self.swap(c.at, c.at + c.old.len(), &c.new);
        self.typing = false;
        let before = core::mem::replace(&mut self.state, c.before);
        self.undo.push_back(Change { before, ..c });
        true
    }

    /// Selects the next `what` (A and a are the same) after the cursor, from
    /// the start again at the end. False if there is none.
    pub fn find(&mut self, what: &str) -> bool {
        let (text, w) = (self.text.as_bytes(), what.as_bytes());
        if w.is_empty() || w.len() > text.len() {
            return false;
        }
        let is = |i: &usize| text[*i..*i + w.len()].eq_ignore_ascii_case(w);
        let last = text.len() - w.len();
        let from = self.cursor.min(last + 1);
        let Some(i) = (from..=last).chain(0..from).find(is) else { return false };
        self.go(i, false);
        self.go(i + w.len(), true);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(t: &Text) -> Vec<&str> {
        (0..t.row_count()).map(|i| t.row(i)).map(|(a, b)| &t.text[a..b]).collect()
    }

    #[test]
    fn long_lines_go_on_in_the_next_row() {
        let t = Text::new("one two three\n\nabcdefghijkl\nend\n".into(), 8);
        assert_eq!(shown(&t), ["one two ", "three", "", "abcdefgh", "ijkl", "end", ""]);
        // A space may hang over the edge; a tab goes to the next stop.
        assert_eq!(shown(&Text::new("12345678 9".into(), 8)), ["12345678 ", "9"]);
        let t = Text::new("a\tb\té".into(), 20);
        assert_eq!(t.cells(0).map(|c| c.2).collect::<Vec<_>>(), [0, 1, 4, 5, 8]);
        assert_eq!((t.col(t.text.len()), t.place(0, 2), t.place(0, 3), t.place(9, 99)), (9, 1, 2, 6));
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut t = Text::new("0123456\nab\n0123456".into(), 80);
        t.go(5, false);
        t.rows_down(1, false);
        assert_eq!(t.cursor, 10);
        t.rows_down(1, true);
        assert_eq!((t.cursor, t.selected()), (16, Some((10, 16))));
        t.rows_down(1, false);
        assert_eq!(t.cursor, t.text.len());
        t.rows_down(-9, false);
        assert_eq!(t.cursor, 0);
        // The end of a row that goes on stays in that row.
        let mut t = Text::new("aaaa bbbb".into(), 5);
        t.edge(true, false);
        assert_eq!((t.cursor, t.row_of(t.cursor)), (4, 0));
    }

    #[test]
    fn undo_takes_words_and_knows_the_saved_text() {
        let mut t = Text::new("".into(), 80);
        for c in ["h", "é", "y", " ", "y", "o"] {
            t.insert(c);
        }
        let saved = t.state;
        t.choose_all();
        t.insert("new");
        assert!(t.undo() && t.text == "héy yo" && t.state == saved);
        assert!(t.undo() && t.text == "héy " && t.state != saved);
        assert!(t.undo() && t.undo() && t.text.is_empty() && !t.undo() && t.state == 0);
        while t.redo() {}
        assert_eq!(t.text, "new");
        t.undo();
        assert_eq!(t.state, saved);
        t.go(3, false);
        t.insert("!");
        assert!(!t.redo(), "a new change ends redo");
    }

    #[test]
    fn deleting_selecting_finding() {
        let mut t = Text::new("  let été = 1;\nEte".into(), 80);
        t.choose_word(8);
        assert_eq!(t.selected().map(|(a, b)| &t.text[a..b]), Some("été"));
        t.delete(false);
        t.delete(false);
        assert_eq!(t.text, "  let = 1;\nEte");
        t.go(10, false);
        t.insert(&t.new_line());
        assert_eq!(t.text, "  let = 1;\n  \nEte");
        t.delete(true);
        assert_eq!(t.text, "  let = 1;\n  Ete");
        assert!(t.find("e") && t.selected() == Some((13, 14)));
        assert!(t.find("e") && t.selected() == Some((15, 16)));
        assert!(t.find("LET") && t.selected() == Some((2, 5)));
        assert!(!t.find("nothing") && !t.find("") && !t.find(&"x".repeat(99)));
        t.left(false);
        assert_eq!(t.cursor, 2);
        assert_eq!(t.line_col(), (1, 3));
    }
}
