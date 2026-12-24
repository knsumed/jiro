//! Text screen writer over a cell buffer: the PC's own text mode (80x25,
//! low byte = character, high byte = color), or `Cell`s in memory, up to
//! 240x67 in jyu's window. jsh writes lines on it; `jyu::vt` does what
//! terminals do with the same cells.

use core::ops::Range;

use crate::latin;

pub const WIDTH: usize = 80;
pub const HEIGHT: usize = 25;

/// The most jyu's window shows, at any size.
pub const MAX_COLS: usize = 240;
pub const MAX_ROWS: usize = 67;
/// The cells of a screen that can change its size (`Screen::sizable`):
/// `MAX_COLS` a row, whatever shows. All zeros is an empty one.
pub type Cells = [Cell; MAX_COLS * MAX_ROWS];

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

/// A cell's colour: the screen's own (white on black), one of `PALETTE`,
/// or any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Colour(u32);

impl Colour {
    pub const DEFAULT: Colour = Colour(0);

    pub const fn index(i: u8) -> Colour {
        Colour(1 << 24 | (i & 15) as u32)
    }

    pub const fn rgb(c: u32) -> Colour {
        Colour(2 << 24 | c & 0xFF_FFFF)
    }

    /// Its place in `PALETTE`, if it is there; the screen's own is `own`.
    pub fn palette(self, own: u8) -> Option<u8> {
        match self.0 >> 24 {
            0 => Some(own),
            1 => Some(self.0 as u8),
            _ => None,
        }
    }

    /// 0xRRGGBB.
    pub fn value(self, own: u8) -> u32 {
        self.palette(own).map_or(self.0 & 0xFF_FFFF, |i| PALETTE[i as usize])
    }
}

/// The colours of `Colour::DEFAULT`, for the letters and behind them.
pub const FRONT: u8 = 15;
pub const BACK: u8 = 0;

/// One character on the screen. All zeros is an empty one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    /// The character (0: a space) and the flags above it.
    bits: u32,
    pub fg: Colour,
    pub bg: Colour,
}

pub const BOLD: u32 = 1 << 24;
pub const DIM: u32 = 1 << 25;
pub const ITALIC: u32 = 1 << 26;
pub const UNDERLINE: u32 = 1 << 27;
pub const INVERSE: u32 = 1 << 28;
pub const HIDDEN: u32 = 1 << 29;
pub const STRIKE: u32 = 1 << 30;
/// The second half of the wide character in the cell before.
pub const TAIL: u32 = 1 << 31;
const CHAR: u32 = 0x1F_FFFF;

impl Cell {
    pub const BLANK: Cell = Cell { bits: 0, fg: Colour::DEFAULT, bg: Colour::DEFAULT };

    /// An empty one that is not the default colour behind.
    pub fn empty(bg: Colour) -> Cell {
        Cell { bg, ..Cell::default() }
    }

    pub fn ch(&self) -> char {
        match self.bits & CHAR {
            0 => ' ',
            c => char::from_u32(c).unwrap_or(' '),
        }
    }

    pub fn has(&self, flag: u32) -> bool {
        self.bits & flag != 0
    }

    pub fn flags(&mut self, on: u32, off: u32) {
        self.bits = self.bits & !off | on;
    }

    fn with(self, c: char) -> Cell {
        Cell { bits: self.bits & !CHAR | if c == ' ' { 0 } else { c as u32 }, ..self }
    }

    /// The colours it shows in, inverse or not: 0xRRGGBB in front, and
    /// behind. `colour` gives those of `PALETTE`.
    pub fn colours(&self, colour: impl Fn(u8) -> u32) -> (u32, u32) {
        let of = |c: Colour, own| c.palette(own).map_or_else(|| c.value(own), &colour);
        let (mut fg, mut bg) = (of(self.fg, FRONT), of(self.bg, BACK));
        if self.has(INVERSE) {
            core::mem::swap(&mut fg, &mut bg);
        }
        if self.has(DIM) {
            // Two thirds of the way from what is behind.
            fg = (0..3).map(|k| 8 * k).fold(0, |v, s| v | ((fg >> s & 0xFF) * 2 + (bg >> s & 0xFF)) / 3 << s);
        }
        (if self.has(HIDDEN) { bg } else { fg }, bg)
    }

    /// As the PC's text mode shows it.
    fn to_vga(self) -> u16 {
        let (mut fg, mut bg) = (self.fg, self.bg);
        let (mut own_fg, mut own_bg) = (FRONT, BACK);
        if self.has(INVERSE) {
            (fg, bg, own_fg, own_bg) = (bg, fg, own_bg, own_fg);
        }
        let near = |c: Colour, own, n| c.palette(own).filter(|&i| (i as usize) < n).unwrap_or_else(|| nearest(c.value(own), n));
        let mut front = near(fg, own_fg, 16);
        // There is one weight of letters: bright and dark stand for it.
        if self.has(BOLD) && !self.has(INVERSE) && (1..8).contains(&front) {
            front += 8;
        }
        if self.has(DIM) && front == FRONT {
            front = 7;
        }
        let back = near(bg, own_bg, 8);
        let c = if self.has(TAIL | HIDDEN) { b' ' } else { latin::pc(self.ch()) };
        (back << 4 | front) as u16 * 256 + c as u16
    }

    fn from_vga(v: u16) -> Cell {
        let (fg, bg) = ((v >> 8) as u8 & 15, (v >> 12) as u8);
        Cell::colour(fg, bg).with(latin::from_pc(v as u8))
    }

    /// An empty one to write with, in two colours of `PALETTE`.
    fn colour(fg: u8, bg: u8) -> Cell {
        let of = |i, own| if i == own { Colour::DEFAULT } else { Colour::index(i) };
        Cell { bits: 0, fg: of(fg, FRONT), bg: of(bg, BACK) }
    }
}

/// How many cells `c` takes: none for the marks that go on the letter
/// before, two for the signs of East Asia and most emoji (Unicode's East
/// Asian Width W and F, by blocks).
pub fn width(c: char) -> usize {
    const NONE: [(u32, u32); 24] = [
        (0x300, 0x36F), (0x483, 0x489), (0x591, 0x5BD), (0x610, 0x61A), (0x64B, 0x65F), (0x6D6, 0x6DC), (0x93C, 0x93C),
        (0x941, 0x948), (0x94D, 0x94D), (0xE31, 0xE31), (0xE34, 0xE3A), (0xE47, 0xE4E), (0x1160, 0x11FF), (0x1AB0, 0x1AFF),
        (0x1DC0, 0x1DFF), (0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x2064), (0x20D0, 0x20F0), (0x3099, 0x309A),
        (0xFE00, 0xFE0F), (0xFE20, 0xFE2F), (0xFEFF, 0xFEFF), (0xE0100, 0xE01EF),
    ];
    const TWO: [(u32, u32); 40] = [
        (0x1100, 0x115F), (0x231A, 0x231B), (0x2329, 0x232A), (0x23E9, 0x23EC), (0x23F0, 0x23F0), (0x23F3, 0x23F3),
        (0x25FD, 0x25FE), (0x2614, 0x2615), (0x2648, 0x2653), (0x267F, 0x267F), (0x2693, 0x2693), (0x26A1, 0x26A1),
        (0x26AA, 0x26AB), (0x26BD, 0x26BE), (0x26C4, 0x26C5), (0x26CE, 0x26CE), (0x26D4, 0x26D4), (0x26EA, 0x26EA),
        (0x26F2, 0x26F5), (0x26FA, 0x26FD), (0x2705, 0x2705), (0x270A, 0x270B), (0x2728, 0x2728), (0x274C, 0x274E),
        (0x2753, 0x2757), (0x2795, 0x2797), (0x27B0, 0x27BF), (0x2B1B, 0x2B1C), (0x2B50, 0x2B55), (0x2E80, 0x303E),
        (0x3041, 0xA4CF), (0xA960, 0xA97F), (0xAC00, 0xD7A3), (0xF900, 0xFAFF), (0xFE30, 0xFE6F), (0xFF00, 0xFF60),
        (0xFFE0, 0xFFE6), (0x1F18E, 0x1F19A), (0x1F200, 0x1FAFF), (0x20000, 0x3FFFD),
    ];
    // One-cell signs inside the wide emoji blocks.
    const ONE: [(u32, u32); 8] = [
        (0x1F321, 0x1F32C), (0x1F336, 0x1F336), (0x1F394, 0x1F39F), (0x1F3CB, 0x1F3CE), (0x1F3D4, 0x1F3DF), (0x1F3F1, 0x1F3F3),
        (0x1F53E, 0x1F54A), (0x1F650, 0x1F67F),
    ];
    let c = c as u32;
    let within = |list: &[(u32, u32)]| list.iter().any(|&(a, b)| (a..=b).contains(&c));
    match c {
        ..0x300 => 1,
        _ if within(&NONE) => 0,
        _ if within(&TWO) && !within(&ONE) => 2,
        _ => 1,
    }
}

/// How many rows that scrolled away `Past` keeps.
pub const PAST: usize = 1000;

/// The last rows that scrolled off the top of the screen. All zeros is an
/// empty one.
pub struct Past {
    rows: [[Cell; MAX_COLS]; PAST],
    /// Where the next row goes.
    next: usize,
    len: usize,
}

impl Past {
    fn push(&mut self, row: impl Iterator<Item = Cell>) {
        let row = row.chain(core::iter::repeat(Cell::default()));
        for (to, v) in self.rows[self.next].iter_mut().zip(row) {
            *to = v;
        }
        self.next = (self.next + 1) % PAST;
        self.len = (self.len + 1).min(PAST);
    }

    /// Row `i`, 0 being the newest.
    pub fn row(&self, i: usize) -> Option<&[Cell; MAX_COLS]> {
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

/// Where the cells are: in memory, or the PC's own, with its letters and
/// its 16 colours.
enum Store<'a> {
    Rich(&'a mut Cells),
    Vga(&'a mut [u16]),
}

pub struct Screen<'a> {
    cells: Store<'a>,
    /// Cells from one row to the next.
    stride: usize,
    cols: usize,
    rows: usize,
    row: usize,
    col: usize,
    /// How the next character is written: colours and flags, no character.
    pub pen: Cell,
    /// The first and the last row that scroll (all of them, but for a
    /// program that asked otherwise).
    margins: (usize, usize),
    past: Option<&'a mut Past>,
    /// Rows that scroll away are not for `past` (a full-screen program's).
    pub forget: bool,
}

impl<'a> Screen<'a> {
    /// Wraps a buffer of exactly `WIDTH * HEIGHT` cells. Color is white on black.
    pub fn new(cells: &'a mut [u16]) -> Screen<'a> {
        assert!(cells.len() == WIDTH * HEIGHT);
        Screen::over(Store::Vga(cells), WIDTH)
    }

    /// A screen of `WIDTH` x `HEIGHT` that `resize` can change.
    pub fn sizable(cells: &'a mut Cells) -> Screen<'a> {
        Screen::over(Store::Rich(cells), MAX_COLS)
    }

    fn over(cells: Store<'a>, stride: usize) -> Screen<'a> {
        Screen { cells, stride, cols: WIDTH, rows: HEIGHT, row: 0, col: 0, pen: Cell::default(), margins: (0, HEIGHT - 1), past: None, forget: false }
    }

    /// (rows, columns).
    pub fn size(&self) -> (usize, usize) {
        (self.rows, self.cols)
    }

    /// Another size, for a `sizable` one: the row written on stays in
    /// sight. What a narrower screen cuts comes back on a wider one.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let most = if matches!(self.cells, Store::Rich(_)) { MAX_ROWS } else { HEIGHT };
        let (rows, cols) = (rows.clamp(1, most), cols.clamp(1, self.stride));
        self.margins = (0, self.rows - 1);
        while self.row >= rows {
            self.scroll_up(1);
            self.row -= 1;
        }
        // Rows that were out of sight.
        for i in self.rows.min(rows) * self.stride..self.rows.max(rows) * self.stride {
            self.set(i, Cell::default());
        }
        (self.rows, self.cols) = (rows, cols);
        self.margins = (0, rows - 1);
        self.col = self.col.min(cols);
    }

    /// From now on, rows that scroll away go to `past`.
    pub fn keep_past(&mut self, past: &'a mut Past) {
        self.past = Some(past);
    }

    pub fn past(&mut self) -> Option<&mut Past> {
        self.past.as_deref_mut()
    }

    /// Copies the cells, `up` rows further back, to `out`.
    pub fn view(&self, up: usize, out: &mut Cells) {
        for (r, line) in out.chunks_exact_mut(MAX_COLS).enumerate().take(self.rows) {
            match self.past.as_ref().filter(|_| r < up).and_then(|p| p.row(up - r - 1)) {
                Some(row) => line.copy_from_slice(row),
                None => {
                    for (c, v) in line.iter_mut().enumerate().take(self.stride) {
                        *v = self.get(r.saturating_sub(up) * self.stride + c);
                    }
                }
            }
        }
    }

    /// Puts `cells` on the screen as they are.
    pub fn show(&mut self, cells: &Cells) {
        for (r, line) in cells.chunks_exact(MAX_COLS).enumerate().take(self.rows) {
            for (c, &v) in line.iter().enumerate().take(self.stride) {
                self.set(r * self.stride + c, v);
            }
        }
    }

    /// Copies what shows to the cells of a `sizable` screen.
    pub fn copy_to(&self, out: &mut Cells) {
        out.fill(Cell::default());
        self.view(0, out);
    }

    pub fn clear(&mut self) {
        for row in 0..self.rows {
            self.erase(row, 0..self.stride);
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
                    self.put(' ');
                    while self.col % 8 != 0 {
                        self.put(' ');
                    }
                }
                c if c.is_control() => self.put('?'),
                _ => self.put(c),
            }
        }
    }

    /// Color for text written from now on (VGA attribute: background << 4 | foreground).
    pub fn set_color(&mut self, color: u8) {
        self.pen = Cell::colour(color & 15, color >> 4);
    }

    /// Where the next character goes, as (row, column). The column after
    /// the last one: on the next row, unless the cursor moves first.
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
        self.erase(self.row, self.col..self.stride);
    }

    /// Blanks columns `cols` of `row`, in the colour behind the pen.
    pub fn erase(&mut self, row: usize, cols: Range<usize>) {
        let blank = Cell::empty(self.pen.bg);
        for c in cols.start..cols.end.min(self.stride) {
            self.set(row * self.stride + c, blank);
        }
    }

    /// Writes `c` at the cursor, which goes after it.
    pub fn put(&mut self, c: char) {
        let n = width(c).min(self.cols);
        if n == 0 {
            // shortcut: marks that go on the letter before are dropped; give
            // a cell room for one when a language that needs them is used.
            return;
        }
        if self.col + n > self.cols {
            self.newline();
        }
        let at = self.row * self.stride + self.col;
        // Half of a wide character written over: its other half goes too.
        if self.get(at).has(TAIL) && self.col > 0 {
            self.set(at - 1, Cell::empty(self.get(at).bg));
        }
        if self.col + n < self.cols && self.get(at + n).has(TAIL) {
            self.set(at + n, Cell::empty(self.get(at + n).bg));
        }
        self.set(at, self.pen.with(c));
        if n == 2 {
            let mut tail = self.pen;
            tail.flags(TAIL, 0);
            self.set(at + 1, tail);
        }
        self.col += n;
    }

    pub fn newline(&mut self) {
        self.col = 0;
        self.down();
    }

    /// The cursor goes down a row; at the last one that scrolls, the rows
    /// go up instead.
    pub fn down(&mut self) {
        if self.row == self.margins.1 {
            self.scroll_up(1);
        } else if self.row + 1 < self.rows {
            self.row += 1;
        }
    }

    pub fn margins(&self) -> (usize, usize) {
        self.margins
    }

    /// Only rows `top..=bottom` scroll.
    pub fn set_margins(&mut self, top: usize, bottom: usize) {
        self.margins = (top, bottom.min(self.rows - 1));
    }

    /// The rows that scroll go up by `n`.
    pub fn scroll_up(&mut self, n: usize) {
        let (top, bottom) = self.margins;
        if top == 0 && !self.forget {
            if let Some(past) = self.past.take() {
                for r in 0..n.min(bottom + 1) {
                    past.push((0..self.stride).map(|i| self.get(r * self.stride + i)));
                }
                self.past = Some(past);
            }
        }
        self.move_rows(top, bottom, n, true);
    }

    /// Rows `top..=bottom` go `n` up or down; blank ones come in.
    pub fn move_rows(&mut self, top: usize, bottom: usize, n: usize, up: bool) {
        let count = bottom + 1 - top;
        let n = n.min(count);
        if let Store::Rich(cells) = &mut self.cells {
            let (from, to) = if up { (top + n, top) } else { (top, top + n) };
            cells.copy_within(from * MAX_COLS..(from + count - n) * MAX_COLS, to * MAX_COLS);
        }
        for k in 0..if matches!(self.cells, Store::Vga(_)) { count - n } else { 0 } {
            let (to, from) = if up { (top + k, top + k + n) } else { (bottom - k, bottom - k - n) };
            for c in 0..self.stride {
                let v = self.get(from * self.stride + c);
                self.set(to * self.stride + c, v);
            }
        }
        for k in 0..n {
            self.erase(if up { bottom - k } else { top + k }, 0..self.stride);
        }
    }

    /// The cells of the cursor's row from its column on go `n` to the left
    /// (the first ones are deleted) or to the right (blank ones come in).
    pub fn move_cells(&mut self, n: usize, left: bool) {
        let (row, from) = (self.row * self.stride, self.col.min(self.cols));
        let n = n.min(self.cols - from);
        for k in 0..self.cols - from - n {
            let (to, at) = if left { (from + k, from + k + n) } else { (self.cols - 1 - k, self.cols - 1 - k - n) };
            let v = self.get(row + at);
            self.set(row + to, v);
        }
        self.erase(self.row, if left { self.cols - n..self.cols } else { from..from + n });
    }

    pub fn cell(&self, row: usize, col: usize) -> Cell {
        self.get(row.min(self.rows - 1) * self.stride + col.min(self.cols - 1))
    }

    // Volatile access: on bare metal the buffer is the VGA memory at 0xB8000.
    fn get(&self, i: usize) -> Cell {
        match &self.cells {
            Store::Rich(cells) => cells[i],
            Store::Vga(cells) => {
                assert!(i < cells.len());
                // SAFETY: checked.
                Cell::from_vga(unsafe { cells.as_ptr().add(i).read_volatile() })
            }
        }
    }

    fn set(&mut self, i: usize, v: Cell) {
        match &mut self.cells {
            Store::Rich(cells) => cells[i] = v,
            Store::Vga(cells) => {
                assert!(i < cells.len());
                // SAFETY: checked.
                unsafe { cells.as_mut_ptr().add(i).write_volatile(v.to_vga()) }
            }
        }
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

    fn rich() -> Box<Cells> {
        vec![Cell::default(); MAX_COLS * MAX_ROWS].try_into().unwrap()
    }

    fn line(cells: &[Cell], row: usize) -> String {
        cells[row * MAX_COLS..(row + 1) * MAX_COLS].iter().map(|v| v.ch()).collect::<String>().trim_end().to_string()
    }

    fn row_text(cells: &[u16], row: usize) -> String {
        (0..WIDTH).map(|c| ch(cells, row, c) as char).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn another_size() {
        let mut cells = rich();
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
        let mut seen = rich();
        s.view(0, &mut seen);
        assert_eq!(line(&seen[..], 0), "");
        for i in 0..PAST + HEIGHT + 9 {
            s.write_str(&format!("line{i}\n"));
        }
        // On the screen: from line PAST + 10, then an empty row.
        s.view(0, &mut seen);
        assert_eq!(line(&seen[..], 0), format!("line{}", PAST + 10));
        s.view(3, &mut seen);
        assert_eq!(line(&seen[..], 0), format!("line{}", PAST + 7));
        assert_eq!(line(&seen[..], 3), format!("line{}", PAST + 10));
        assert_eq!(line(&seen[..], HEIGHT - 1), format!("line{}", PAST + 31));
        s.view(PAST, &mut seen);
        assert_eq!(line(&seen[..], 0), "line10");
        assert_eq!(line(&seen[..], HEIGHT - 1), "line34");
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
        // The PC's text mode has é (0x82) and no È; a wide sign takes two.
        let mut wide = rich();
        s.copy_to(&mut wide);
        assert_eq!([0, 1, 2, 3, 4].map(|c| ch(&cells, 0, c)), [0x82, b'?', b' ', b'E', b' ']);
        assert_eq!([0, 1, 3].map(|c| wide[c].ch()), ['é', '?', 'E']);
        let mut s = Screen::sizable(&mut wide);
        s.clear();
        s.write_str("é日È€│Жe\u{301}");
        assert_eq!([0, 1, 3, 4, 5, 6, 7, 8].map(|c| wide[c].ch()), ['é', '日', 'È', '€', '│', 'Ж', 'e', ' ']);
        assert!(wide[2].has(TAIL) && !wide[1].has(TAIL));
    }

    #[test]
    fn half_a_wide_character_goes_whole() {
        let mut cells = rich();
        let mut s = Screen::sizable(&mut cells);
        s.write_str("日本");
        s.set_position(0, 1);
        s.write_str("ab");
        assert_eq!(line(&cells[..], 0), " ab");
        assert!(!cells[3].has(TAIL));
        // One that has no room at the end goes to the next row.
        let mut s = Screen::sizable(&mut cells);
        s.clear();
        s.write_str(&("x".repeat(WIDTH - 1) + "日"));
        assert_eq!(s.position(), (1, 2));
        assert_eq!((s.cell(0, WIDTH - 1).ch(), s.cell(1, 0).ch()), (' ', '日'));
        assert_eq!("a日é\u{301}😀│\u{200d}한🏋".chars().map(width).collect::<Vec<_>>(), [1, 2, 1, 0, 2, 1, 0, 2, 1]);
    }

    #[test]
    fn cells_keep_their_look_on_the_pcs_screen() {
        // What was read from the PC's cells is written back the same.
        for v in 0..=u16::MAX {
            let c = Cell::from_vga(v);
            if v >> 15 == 0 && !matches!(v as u8, 0 | 0xFF) {
                assert_eq!(c.to_vga(), v, "{v:#x} {c:?}");
            }
        }
        let mut c = Cell { fg: Colour::rgb(0xF02020), ..Cell::default() }.with('╭');
        assert_eq!(c.to_vga(), 0x0CDA);
        c.flags(INVERSE, 0);
        assert_eq!(c.to_vga(), 0x40DA);
        assert_eq!(c.colours(|i| PALETTE[i as usize]), (0, 0xF02020));
        c.flags(DIM, INVERSE);
        assert_eq!(c.colours(|i| PALETTE[i as usize]), (0xA01515, 0));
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
