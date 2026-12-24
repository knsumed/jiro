//! Text screen writer over a cell buffer (VGA text layout: low byte =
//! character, high byte = color): 80x25, or up to 240x67 in jyu's window. Characters
//! are `latin`'s, but in the PC's own text mode (`Screen::new`).

use crate::latin;

pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;

/// The most jyu's window shows, at any size.
pub const MAX_COLS: usize = 240;
pub const MAX_ROWS: usize = 67;
/// The cells of a screen that can change its size (`Screen::sizable`):
/// `MAX_COLS` a row, whatever shows.
pub type Cells = [u16; MAX_COLS * MAX_ROWS];

/// The colour that stands for arcane's accent (red, 0xe8331c, in `PALETTE`):
/// the jyu window draws it in the accent chosen in the settings.
pub const ACCENT_INDEX: u8 = 12;
/// The 16 colours of a cell attribute as jyu draws them on the graphics
/// screen: the VGA colours, a little softer (index 12 is arcane's red).
pub const PALETTE: [u32; 16] = [
    0x000000, 0x2040aa, 0x20aa40, 0x20a0a0, 0xaa2020, 0xaa20aa, 0xaa6020, 0xa8a8a8, 0x6a6a6a, 0x5070ff, 0x60ff60,
    0x60ffff, 0xe8331c, 0xff60ff, 0xffff60, 0xe6e6e6,
];

/// The index in the first `n` colours of `PALETTE` nearest to `c`
/// (0xRRGGBB). On VGA text, backgrounds 8-15 blink: use `n` = 8 for them.
pub fn nearest(c: u32, n: usize) -> u8 {
    let part = |v: u32, s: u32| ((v >> s) & 0xFF) as i32;
    let dist = |p: u32| (0..3).map(|k| (part(c, 8 * k) - part(p, 8 * k)).pow(2)).sum::<i32>();
    let n = n.clamp(1, PALETTE.len());
    (0..n).min_by_key(|&i| dist(PALETTE[i])).unwrap_or(0) as u8
}

/// An empty cell: a space, white on black.
const BLANK: u16 = 0x0F20;

/// How many rows that scrolled away `Past` keeps.
pub const PAST: usize = 1000;

/// The last rows that scrolled off the top of the screen. All zeros is an
/// empty one.
pub struct Past {
    rows: [[u16; MAX_COLS]; PAST],
    /// Where the next row goes.
    next: usize,
    len: usize,
}

impl Past {
    fn push(&mut self, row: impl Iterator<Item = u16>) {
        let row = row.chain(core::iter::repeat(BLANK));
        for (to, v) in self.rows[self.next].iter_mut().zip(row) {
            *to = v;
        }
        self.next = (self.next + 1) % PAST;
        self.len = (self.len + 1).min(PAST);
    }

    /// Row `i`, 0 being the newest.
    pub fn row(&self, i: usize) -> Option<&[u16; MAX_COLS]> {
        (i < self.len).then(|| &self.rows[(self.next + PAST - 1 - i) % PAST])
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

pub struct Screen<'a> {
    cells: &'a mut [u16],
    /// Cells from one row to the next.
    stride: usize,
    cols: usize,
    rows: usize,
    row: usize,
    col: usize,
    color: u8,
    past: Option<&'a mut Past>,
    /// The cells are the PC's own, with its letters.
    vga: bool,
}

impl<'a> Screen<'a> {
    /// Wraps a buffer of exactly `WIDTH * HEIGHT` cells. Color is white on black.
    pub fn new(cells: &'a mut [u16]) -> Screen<'a> {
        assert!(cells.len() == WIDTH * HEIGHT);
        Screen { cells, stride: WIDTH, cols: WIDTH, rows: HEIGHT, row: 0, col: 0, color: 0x0F, past: None, vga: true }
    }

    /// A screen of `WIDTH` x `HEIGHT` that `resize` can change.
    pub fn sizable(cells: &'a mut Cells) -> Screen<'a> {
        Screen { cells, stride: MAX_COLS, cols: WIDTH, rows: HEIGHT, row: 0, col: 0, color: 0x0F, past: None, vga: false }
    }

    /// (rows, columns).
    pub fn size(&self) -> (usize, usize) {
        (self.rows, self.cols)
    }

    /// Another size, for a `sizable` one: the row written on stays in
    /// sight. What a narrower screen cuts comes back on a wider one.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let (rows, cols) = (rows.clamp(1, self.cells.len() / self.stride), cols.clamp(1, self.stride));
        while self.row >= rows {
            self.scroll();
            self.row -= 1;
        }
        // Rows that were out of sight.
        for i in self.rows.min(rows) * self.stride..self.rows.max(rows) * self.stride {
            self.set(i, BLANK);
        }
        (self.rows, self.cols) = (rows, cols);
        self.col = self.col.min(cols);
    }

    /// From now on, rows that scroll away go to `past`.
    pub fn keep_past(&mut self, past: &'a mut Past) {
        self.past = Some(past);
    }

    pub fn past(&mut self) -> Option<&mut Past> {
        self.past.as_deref_mut()
    }

    /// Copies the cells, `up` rows further back, to `out` (as many cells).
    pub fn view(&self, up: usize, out: &mut [u16]) {
        for (r, line) in out.chunks_exact_mut(self.stride).enumerate().take(self.rows) {
            match self.past.as_ref().filter(|_| r < up).and_then(|p| p.row(up - r - 1)) {
                Some(row) => line.copy_from_slice(&row[..self.stride]),
                None => {
                    for (c, v) in line.iter_mut().enumerate() {
                        *v = self.get(r.saturating_sub(up) * self.stride + c);
                    }
                }
            }
        }
    }

    /// Puts `cells` (as many) on the screen as they are.
    pub fn show(&mut self, cells: &[u16]) {
        for (i, &v) in cells.iter().take(self.rows * self.stride).enumerate() {
            self.set(i, v);
        }
    }

    /// Copies what shows to the cells of a `sizable` screen.
    pub fn copy_to(&self, out: &mut Cells) {
        out.fill(BLANK);
        for (r, line) in out.chunks_exact_mut(MAX_COLS).enumerate().take(self.rows) {
            for (c, v) in line.iter_mut().enumerate().take(self.cols) {
                let cell = self.get(r * self.stride + c);
                *v = if self.vga { cell & 0xFF00 | latin::from_vga(cell as u8) as u16 } else { cell };
            }
        }
    }

    pub fn clear(&mut self) {
        for i in 0..self.stride * self.rows {
            self.put(i, b' ');
        }
        self.row = 0;
        self.col = 0;
    }

    pub fn write_str(&mut self, s: &str) {
        for c in s.chars() {
            match c {
                '\n' => self.newline(),
                // To the next column that is a multiple of 8.
                '\t' => {
                    self.write_byte(b' ');
                    while self.col % 8 != 0 {
                        self.write_byte(b' ');
                    }
                }
                _ => {
                    let b = latin::code(c).unwrap_or(b'?');
                    self.write_byte(if self.vga { latin::to_vga(b) } else { b });
                }
            }
        }
    }

    /// Color for text written from now on (VGA attribute: background << 4 | foreground).
    pub fn set_color(&mut self, color: u8) {
        self.color = color;
    }

    /// Where the next character goes, as (row, column).
    pub fn position(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// Moves where the next character goes (clamped to the screen).
    pub fn set_position(&mut self, row: usize, col: usize) {
        self.row = row.min(self.rows - 1);
        self.col = col.min(self.cols);
    }

    /// Blanks the current row from the current column to its end.
    pub fn clear_to_end_of_row(&mut self) {
        for c in self.col..self.stride {
            self.put(self.row * self.stride + c, b' ');
        }
    }

    fn write_byte(&mut self, b: u8) {
        if self.col == self.cols {
            self.newline();
        }
        self.put(self.row * self.stride + self.col, b);
        self.col += 1;
    }

    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll();
        }
    }

    fn scroll(&mut self) {
        if let Some(past) = self.past.take() {
            past.push((0..self.stride).map(|i| self.get(i)));
            self.past = Some(past);
        }
        let last = self.stride * (self.rows - 1);
        for i in 0..last {
            let v = self.get(i + self.stride);
            self.set(i, v);
        }
        for i in last..last + self.stride {
            self.put(i, b' ');
        }
    }

    fn put(&mut self, i: usize, b: u8) {
        self.set(i, (self.color as u16) << 8 | b as u16);
    }

    // Volatile access: on bare metal the buffer is the VGA memory at 0xB8000.
    fn get(&self, i: usize) -> u16 {
        unsafe { self.cells.as_ptr().add(i).read_volatile() }
    }

    fn set(&mut self, i: usize, v: u16) {
        unsafe { self.cells.as_mut_ptr().add(i).write_volatile(v) }
    }
}

impl core::fmt::Write for Screen<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        Screen::write_str(self, s);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(cells: &[u16], row: usize, col: usize) -> u8 {
        (cells[row * WIDTH + col] & 0xFF) as u8
    }

    fn row_text(cells: &[u16], row: usize) -> String {
        (0..WIDTH).map(|c| ch(cells, row, c) as char).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn another_size() {
        let mut cells = Box::new([0u16; MAX_COLS * MAX_ROWS]);
        let mut past: Box<Past> = unsafe { Box::new_zeroed().assume_init() };
        let mut s = Screen::sizable(&mut cells);
        s.keep_past(&mut past);
        s.clear();
        s.resize(40, 120);
        for i in 0..40 {
            s.write_str(&format!("{}{i}", if i > 0 { "\n" } else { "" }));
        }
        s.write_str(&"x".repeat(110));
        assert_eq!((s.size(), s.position()), ((40, 120), (39, 112)));
        // Smaller: the last row stays, the first ones go to the past.
        s.resize(25, 80);
        assert_eq!((s.position(), s.past().unwrap().len()), ((24, 80), 15));
        s.write_str("y\n");
        assert_eq!(s.position(), (24, 0));
        // Larger again: nothing old under it.
        s.resize(1000, 1000);
        assert_eq!((s.size(), s.position()), ((MAX_ROWS, MAX_COLS), (24, 0)));
        let line = |cells: &[u16], r: usize| cells[r * MAX_COLS..(r + 1) * MAX_COLS].iter().map(|&v| v as u8 as char).collect::<String>().trim_end().to_string();
        assert_eq!(line(&cells[..], 0), "17");
        assert_eq!(line(&cells[..], 22), format!("39{}", "x".repeat(110)));
        assert_eq!(line(&cells[..], 23), "y");
        assert!((24..MAX_ROWS).all(|r| line(&cells[..], r).is_empty()));
    }

    #[test]
    fn nearest_colours() {
        assert_eq!(nearest(0xe8331c, 16), 12, "arcane's red is its own");
        assert_eq!(nearest(0x3a7bd5, 16), 9, "a blue accent");
        assert_eq!(nearest(0xe8331c, 8), 4, "red, as a background that does not blink");
        assert_eq!(nearest(0xffffff, 16), 15);
        assert_eq!(nearest(0x123456, 0), 0);
    }

    #[test]
    fn writes_arcane_at_top_left() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("arcane");
        for (i, b) in b"arcane".iter().enumerate() {
            assert_eq!(cells[i] & 0xFF, *b as u16);
            assert_eq!(cells[i] >> 8, 0x0F);
        }
    }

    #[test]
    fn newline_moves_to_next_row() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("a\nb");
        assert_eq!(ch(&cells, 0, 0), b'a');
        assert_eq!(ch(&cells, 1, 0), b'b');
    }

    #[test]
    fn wraps_long_lines() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        let line: String = "x".repeat(WIDTH) + "y";
        s.write_str(&line);
        assert_eq!(ch(&cells, 0, WIDTH - 1), b'x');
        assert_eq!(ch(&cells, 1, 0), b'y');
    }

    #[test]
    fn scrolls_when_full() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        for i in 1..=HEIGHT + 1 {
            s.write_str(&format!("line{}", i));
            if i != HEIGHT + 1 {
                s.write_str("\n");
            }
        }
        assert_eq!(row_text(&cells, 0), "line2");
        assert_eq!(row_text(&cells, HEIGHT - 1), format!("line{}", HEIGHT + 1));
    }

    #[test]
    fn rows_that_scroll_away_are_kept() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        // SAFETY: all zeros is an empty one.
        let mut past: Box<Past> = unsafe { Box::new_zeroed().assume_init() };
        let mut s = Screen::new(&mut cells);
        s.keep_past(&mut past);
        s.clear();
        let mut seen = vec![0u16; WIDTH * HEIGHT];
        s.view(0, &mut seen);
        assert_eq!(row_text(&seen, 0), "");
        for i in 0..PAST + HEIGHT + 9 {
            s.write_str(&format!("line{i}\n"));
        }
        // On the screen: from line PAST + 10, then an empty row.
        s.view(0, &mut seen);
        assert_eq!(row_text(&seen, 0), format!("line{}", PAST + 10));
        s.view(3, &mut seen);
        assert_eq!(row_text(&seen, 0), format!("line{}", PAST + 7));
        assert_eq!(row_text(&seen, 3), format!("line{}", PAST + 10));
        assert_eq!(row_text(&seen, HEIGHT - 1), format!("line{}", PAST + 31));
        s.view(PAST, &mut seen);
        assert_eq!(row_text(&seen, 0), "line10");
        assert_eq!(row_text(&seen, HEIGHT - 1), "line34");
        let past = s.past().unwrap();
        assert_eq!((past.len(), past.row(PAST)), (PAST, None));
        past.clear();
        assert!(past.is_empty() && past.row(0).is_none());
    }

    #[test]
    fn tabs_go_to_the_next_stop() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("ab\tc\td");
        assert_eq!(row_text(&cells, 0), "ab      c       d");
    }

    #[test]
    fn accents_show_in_both_modes() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("é日È");
        // The PC's text mode has é (0x82) and no È.
        let mut wide = [0; MAX_COLS * MAX_ROWS];
        s.copy_to(&mut wide);
        assert_eq!([0, 1, 2, 3].map(|c| ch(&cells, 0, c)), [0x82, b'?', b'E', b' ']);
        assert_eq!([0, 1, 2].map(|c| wide[c] as u8), [0xE9, b'?', b'E']);
        let mut s = Screen::sizable(&mut wide);
        s.clear();
        s.write_str("é日È€");
        assert_eq!([0, 1, 2, 3].map(|c| wide[c] as u8), [0xE9, b'?', 0xC8, 0x80]);
    }

    #[test]
    fn set_color_applies_to_new_text() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.set_color(0x4F);
        s.clear();
        s.write_str("x");
        assert_eq!(cells[0], 0x4F00 | b'x' as u16);
        assert_eq!(cells[1] >> 8, 0x4F);
    }

    #[test]
    fn position_tracks_cursor() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("ab\ncd");
        assert_eq!(s.position(), (1, 2));
    }

    #[test]
    fn set_position_then_write() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.set_position(3, 5);
        s.write_str("x");
        assert_eq!(ch(&cells, 3, 5), b'x');
        let mut s = Screen::new(&mut cells);
        s.set_position(100, 100);
        assert_eq!(s.position(), (HEIGHT - 1, WIDTH));
    }

    #[test]
    fn clear_to_end_of_row_keeps_start() {
        let mut cells = vec![0u16; WIDTH * HEIGHT];
        let mut s = Screen::new(&mut cells);
        s.clear();
        s.write_str("abcdef\nnext");
        s.set_position(0, 3);
        s.clear_to_end_of_row();
        assert_eq!(s.position(), (0, 3));
        assert_eq!(row_text(&cells, 0), "abc");
        assert_eq!(row_text(&cells, 1), "next");
    }
}
