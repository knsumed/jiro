//! What the mouse chose in jyu's window, to copy it (Ctrl+Shift+C).

use crate::screen::{HEIGHT, WIDTH};

/// Room for all of the screen's text, a new line after each row.
pub const TEXT_MAX: usize = (WIDTH + 1) * HEIGHT;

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

    /// Its text from the screen's `cells`: no spaces at the end of a row,
    /// and no new line after a full row (a long line goes on below it).
    pub fn text<'a>(&self, cells: &[u16; WIDTH * HEIGHT], out: &'a mut [u8; TEXT_MAX]) -> &'a str {
        let last = self.from.max(self.to).0.min(HEIGHT - 1);
        let mut n = 0;
        for row in self.from.min(self.to).0..=last {
            let start = n;
            for col in (0..WIDTH).filter(|&c| self.has(row, c)) {
                let b = cells[row * WIDTH + col] as u8;
                out[n] = if (0x20..0x7F).contains(&b) { b } else { b' ' };
                n += 1;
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

    #[test]
    fn copies_what_is_chosen() {
        let mut cells = [0x0F20u16; WIDTH * HEIGHT];
        let mut put = |row: usize, s: &str| {
            for (c, b) in s.bytes().enumerate() {
                cells[row * WIDTH + c] = 0x0F00 | b as u16;
            }
        };
        put(1, "jsh> ls");
        put(2, "notes.txt  pictures/");
        put(4, &"x".repeat(WIDTH));
        put(5, "yz");
        let mut out = [0; TEXT_MAX];
        let mut text = |from, to| Selection { from, to }.text(&cells, &mut out).to_string();
        assert_eq!(text((2, 0), (2, 8)), "notes.txt");
        assert_eq!(text((2, 8), (2, 0)), "notes.txt", "dragged to the left");
        assert_eq!(text((1, 5), (3, 10)), "ls\nnotes.txt  pictures/\n");
        assert_eq!(text((4, WIDTH - 2), (5, 40)), "xxyz", "one long line");
        assert!(text((0, 0), (HEIGHT - 1, WIDTH - 1)).starts_with("\njsh> ls\nnotes"));
        assert!(!Selection { from: (1, 5), to: (3, 10) }.has(3, 11));
    }
}
