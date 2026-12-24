//! What the mouse chose in jyu's window, to copy it (Ctrl+Shift+C).

use crate::screen::{Cells, MAX_COLS, MAX_ROWS, TAIL};

/// Room for all of the screen's text, a new line after each row: up to 4
/// bytes for a character.
pub const TEXT_MAX: usize = (4 * MAX_COLS + 1) * MAX_ROWS;

/// The cells (row, column) from where the button went down to where the
/// pointer is, in reading order, both in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub from: (usize, usize),
    pub to: (usize, usize),
}

impl Selection {
    pub fn has(&self, row: usize, col: usize) -> bool {
        (self.from.min(self.to)..=self.from.max(self.to)).contains(&(row, col))
    }

    /// Its text from the screen's `cells`, `size` (rows, columns) of them: no spaces at the end of a row,
    /// and no new line after a full row (a long line goes on below it).
    pub fn text<'a>(&self, cells: &Cells, size: (usize, usize), out: &'a mut [u8; TEXT_MAX]) -> &'a str {
        let last = self.from.max(self.to).0.min(size.0 - 1);
        let mut n = 0;
        for row in self.from.min(self.to).0..=last {
            let start = n;
            let line = &cells[row * MAX_COLS..row * MAX_COLS + size.1];
            for (_, cell) in line.iter().enumerate().filter(|(c, v)| self.has(row, *c) && !v.has(TAIL)) {
                n += cell.ch().encode_utf8(&mut out[n..]).len();
            }
            let full = n > start && out[n - 1] != b' ';
            while n > start && out[n - 1] == b' ' {
                n -= 1;
            }
            if row < last && !full {
                out[n] = b'\n';
                n += 1;
            }
        }
        core::str::from_utf8(&out[..n]).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Cell, Screen, HEIGHT, WIDTH};

    #[test]
    fn copies_what_is_chosen() {
        let mut cells = [Cell::default(); MAX_COLS * MAX_ROWS];
        let mut screen = Screen::sizable(&mut cells);
        let mut put = |row, s: &str| {
            screen.set_position(row, 0);
            screen.write_str(s);
        };
        put(0, "日│");
        put(1, "jsh> ls");
        put(2, "notes.txt  pictures/");
        put(4, &"x".repeat(WIDTH));
        put(5, "yz");
        let mut out = [0; TEXT_MAX];
        let mut text = |from, to| Selection { from, to }.text(&cells, (HEIGHT, WIDTH), &mut out).to_string();
        assert_eq!(text((2, 0), (2, 8)), "notes.txt");
        assert_eq!(text((2, 8), (2, 0)), "notes.txt", "dragged to the left");
        assert_eq!(text((1, 5), (3, 10)), "ls\nnotes.txt  pictures/\n");
        assert_eq!(text((4, WIDTH - 2), (5, 40)), "xxyz", "one long line");
        assert!(text((0, 0), (HEIGHT - 1, WIDTH - 1)).starts_with("日│\njsh> ls\nnotes"));
        assert!(!Selection { from: (1, 5), to: (3, 10) }.has(3, 11));
    }
}
