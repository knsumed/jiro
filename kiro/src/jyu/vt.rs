//! jyu as programs know terminals (`xterm-256color`): the escape sequences
//! they write become changes of the `Screen`, and answers; keys and the
//! mouse become the sequences they read.
//!
//! What is written is hostile: numbers are held to 16 bits, lists to
//! `PARAMS`, strings to `OSC` bytes, and a sequence that is not known is
//! read to its end and dropped.

use core::fmt::Write;

use crate::keyboard::Key;
use crate::screen::{self, width, Cell, Cells, Colour, Screen, MAX_COLS, PALETTE};
use crate::settings::draw::Buf;

const PARAMS: usize = 32;
/// The longest `ESC ]` string kept: a title; a longer one is cut.
const OSC: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Text,
    /// After ESC, and the byte after it that says there is more (`ESC ( B`).
    Esc,
    EscMore(u8),
    /// Inside `ESC [`.
    Csi,
    /// Inside `ESC ]`.
    Osc,
    /// Inside another string (`ESC P`, `ESC _`...): dropped.
    Str,
    /// ESC inside a string: the end of it, with `\`.
    StrEsc { osc: bool },
}

/// What `ESC 7` keeps.
#[derive(Clone, Copy)]
struct Saved {
    at: (usize, usize),
    pen: Option<Cell>,
    origin: bool,
    lines: [bool; 2],
    shift: usize,
}

const NOTHING_SAVED: Saved = Saved { at: (0, 0), pen: None, origin: false, lines: [false; 2], shift: 0 };

/// What the mouse does that the program hears of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mouse {
    #[default]
    Off,
    /// 1000: the button, down and up.
    Clicks,
    /// 1002: and moves with it down.
    Drags,
    /// 1003: and every move.
    Moves,
}

/// The shape of the cursor (`CSI n SP q`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    #[default]
    Underline,
    Block,
    Bar,
}

/// The keys held with another, or with the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    Down,
    Up,
    /// Moved with the button down.
    Drag,
    Move,
    /// The wheel: true away from the user.
    Wheel(bool),
}

pub struct Vt {
    state: State,
    params: [u16; PARAMS],
    n: usize,
    /// One bit a parameter: it came after `:`, a part of the one before.
    parts: u32,
    /// `?`, `>`, `<` or `=` first in the sequence; 0: none.
    mark: u8,
    /// The last byte from 0x20 to 0x2F in it; 0: none.
    inter: u8,
    /// The first bytes of a letter.
    letter: [u8; 4],
    letter_len: usize,
    osc: [u8; OSC],
    osc_len: usize,
    /// For the usual screen and for the alternate one.
    saved: [Saved; 2],
    /// G0 and G1 are DEC's lines; which one letters are read in.
    lines: [bool; 2],
    shift: usize,
    origin: bool,
    no_wrap: bool,
    insert: bool,
    /// Columns with a tab stop.
    tabs: [u64; MAX_COLS.div_ceil(64)],
    /// The last character shown, for `CSI b`.
    last: char,
    /// The alternate screen shows: the cursor and the size of the usual one.
    main: Option<((usize, usize), (usize, usize))>,
    /// Arrows are `ESC O A`, not `ESC [ A`.
    app_keys: bool,
    /// Pasted text comes between marks.
    pub paste: bool,
    pub mouse: Mouse,
    /// `ESC [ <` reports, that know no limit; else the first kind.
    sgr_mouse: bool,
    /// The program hears when the window gains and loses the keys.
    pub focus: bool,
    pub hidden: bool,
    pub shape: Shape,
    /// The screen is not whole yet (2026): show it when this ends.
    pub hold: bool,
    title: [u8; OSC],
    title_len: usize,
    /// The title changed since `take_title`.
    title_new: bool,
}

/// A tab stop every 8 columns.
const EIGHTS: u64 = 0x0101_0101_0101_0101;

/// ANSI's 8 colours in `PALETTE`, whose red and blue are the PC's.
const ANSI: [u8; 8] = [0, 4, 2, 6, 1, 5, 3, 7];

/// Colour `i` of the 256.
fn colour(i: u16) -> Colour {
    match i {
        // `ACCENT_INDEX` is shown in the accent: this is only bright red.
        9 => Colour::rgb(PALETTE[12]),
        0..16 => Colour::index(ANSI[i as usize % 8] + (i as u8 & 8)),
        16..232 => {
            let i = i as u32 - 16;
            let part = |v: u32| if v == 0 { 0 } else { 55 + 40 * v };
            Colour::rgb(part(i / 36) << 16 | part(i / 6 % 6) << 8 | part(i % 6))
        }
        232..256 => Colour::rgb((8 + 10 * (i as u32 - 232)) * 0x01_0101),
        _ => Colour::DEFAULT,
    }
}

impl Vt {
    pub const fn new() -> Vt {
        Vt {
            state: State::Text,
            params: [0; PARAMS],
            n: 0,
            parts: 0,
            mark: 0,
            inter: 0,
            letter: [0; 4],
            letter_len: 0,
            osc: [0; OSC],
            osc_len: 0,
            saved: [NOTHING_SAVED; 2],
            lines: [false; 2],
            shift: 0,
            origin: false,
            no_wrap: false,
            insert: false,
            tabs: [EIGHTS; MAX_COLS.div_ceil(64)],
            last: ' ',
            main: None,
            app_keys: false,
            paste: false,
            mouse: Mouse::Off,
            sgr_mouse: false,
            focus: false,
            hidden: false,
            shape: Shape::Underline,
            hold: false,
            title: [0; OSC],
            title_len: 0,
            title_new: false,
        }
    }

    /// The program ended: everything as jsh expects it. The usual screen
    /// comes back (from `kept`) if the other one shows.
    pub fn reset(&mut self, s: &mut Screen, kept: &mut Cells) {
        self.leave(s, kept);
        s.pen = Cell::default();
        let (rows, _) = s.size();
        s.set_margins(0, rows - 1);
        let title_new = core::mem::take(&mut self.title_len) > 0;
        *self = Vt { title_new, ..Vt::new() };
    }

    /// A full-screen program has the alternate screen.
    pub fn alternate(&self) -> bool {
        self.main.is_some()
    }

    /// The title the program gave (empty: none any more), once a change.
    pub fn take_title(&mut self) -> Option<&str> {
        core::mem::take(&mut self.title_new).then(|| core::str::from_utf8(&self.title[..self.title_len]).unwrap_or(""))
    }

    /// The program writes `data`. `kept`: where the usual screen waits while
    /// the alternate one shows. `answer` takes what the program asked for,
    /// to be read as if typed.
    pub fn feed(&mut self, data: &[u8], s: &mut Screen, kept: &mut Cells, answer: &mut dyn FnMut(&[u8])) {
        for &b in data {
            self.byte(b, s, kept, answer);
        }
    }

    fn byte(&mut self, b: u8, s: &mut Screen, kept: &mut Cells, answer: &mut dyn FnMut(&[u8])) {
        // These work inside a sequence too; CAN and SUB end it.
        let string = matches!(self.state, State::Osc | State::Str);
        match b {
            0x18 | 0x1A => {
                self.state = State::Text;
                return;
            }
            0x1B if string => {
                self.state = State::StrEsc { osc: self.state == State::Osc };
                return;
            }
            0x1B if !matches!(self.state, State::StrEsc { .. }) => {
                self.cut_letter(s);
                self.state = State::Esc;
                return;
            }
            0..0x20 if !string => {
                self.cut_letter(s);
                self.control(b, s);
                return;
            }
            _ => {}
        }
        match self.state {
            State::Text => self.text(b, s),
            State::Esc => self.escape(b, s, kept),
            State::EscMore(kind) => {
                match kind {
                    b'(' => self.lines[0] = b == b'0',
                    b')' => self.lines[1] = b == b'0',
                    // DECALN, a screen of E, to see its corners.
                    b'#' if b == b'8' => {
                        let (rows, cols) = s.size();
                        for row in 0..rows {
                            s.set_position(row, 0);
                            (0..cols).for_each(|_| s.put('E'));
                        }
                        s.set_position(0, 0);
                    }
                    _ => {}
                }
                self.state = State::Text;
            }
            State::Csi => self.csi_byte(b, s, kept, answer),
            State::Osc if b == 7 => {
                self.state = State::Text;
                self.osc(answer);
            }
            State::Osc => {
                if self.osc_len < OSC {
                    self.osc[self.osc_len] = b;
                    self.osc_len += 1;
                }
            }
            State::Str => {}
            State::StrEsc { osc } => {
                self.state = State::Text;
                if osc {
                    self.osc(answer);
                }
                match b {
                    b'\\' => {}
                    // Not the end the string should have: a new sequence.
                    0x1B => self.state = State::Esc,
                    _ => self.escape(b, s, kept),
                }
            }
        }
    }

    /// A letter whose end did not come shows as one that is not known.
    fn cut_letter(&mut self, s: &mut Screen) {
        if core::mem::take(&mut self.letter_len) > 0 {
            self.show('\u{fffd}', s);
        }
    }

    fn text(&mut self, b: u8, s: &mut Screen) {
        if b < 0x80 {
            self.cut_letter(s);
            if b != 0x7F {
                self.show(b as char, s);
            }
            return;
        }
        if b & 0xC0 != 0x80 {
            self.cut_letter(s);
        }
        self.letter[self.letter_len] = b;
        self.letter_len += 1;
        match core::str::from_utf8(&self.letter[..self.letter_len]) {
            Ok(t) => {
                let c = t.chars().next().unwrap_or(' ');
                self.letter_len = 0;
                self.show(c, s);
            }
            Err(e) if e.error_len().is_some() => {
                // `b` may start the next letter; it cannot if it is alone.
                self.letter_len -= 1;
                if self.letter_len == 0 {
                    self.show('\u{fffd}', s);
                } else {
                    self.cut_letter(s);
                    self.text(b, s);
                }
            }
            Err(_) => {}
        }
    }

    fn show(&mut self, c: char, s: &mut Screen) {
        if c.is_control() {
            return;
        }
        let c = if self.lines[self.shift] { dec_line(c) } else { c };
        let (w, (row, col), (_, cols)) = (width(c), s.position(), s.size());
        if w == 0 {
            return;
        }
        self.last = c;
        if self.no_wrap && col + w > cols {
            s.set_position(row, cols.saturating_sub(w));
        }
        if self.insert && s.position().1 + w <= cols {
            s.move_cells(w, false);
        }
        s.put(c);
    }

    fn control(&mut self, b: u8, s: &mut Screen) {
        let (row, col) = s.position();
        let cols = s.size().1;
        match b {
            8 => s.set_position(row, col.min(cols - 1).saturating_sub(1)),
            9 => self.tab(1, s),
            10..=12 => {
                s.set_position(row, col.min(cols - 1));
                s.down();
            }
            13 => s.set_position(row, 0),
            14 | 15 => self.shift = (b == 14) as usize,
            _ => {}
        }
    }

    fn tab(&mut self, n: usize, s: &mut Screen) {
        let ((row, mut col), (_, cols)) = (s.position(), s.size());
        for _ in 0..n.min(cols) {
            col = (col + 1..cols).find(|&c| self.tabs[c / 64] >> (c % 64) & 1 != 0).unwrap_or(cols - 1);
        }
        s.set_position(row, col);
    }

    fn escape(&mut self, b: u8, s: &mut Screen, kept: &mut Cells) {
        self.state = State::Text;
        let (row, col) = s.position();
        match b {
            b'[' => {
                (self.n, self.parts, self.mark, self.inter) = (0, 0, 0, 0);
                self.params = [0; PARAMS];
                self.state = State::Csi;
            }
            b']' => {
                self.osc_len = 0;
                self.state = State::Osc;
            }
            b'P' | b'X' | b'^' | b'_' => self.state = State::Str,
            0x20..=0x2F => self.state = State::EscMore(b),
            b'7' => self.save(s),
            b'8' => self.restore(s),
            b'D' => s.down(),
            b'E' => s.newline(),
            b'H' => self.tabs[col.min(MAX_COLS - 1) / 64] |= 1 << (col.min(MAX_COLS - 1) % 64),
            b'M' => {
                let (top, bottom) = s.margins();
                if row == top {
                    s.move_rows(top, bottom, 1, false);
                } else {
                    s.set_position(row.saturating_sub(1), col);
                }
            }
            b'c' => {
                self.reset(s, kept);
                s.clear();
            }
            _ => {}
        }
    }

    fn save(&mut self, s: &Screen) {
        self.saved[self.alternate() as usize] = Saved { at: s.position(), pen: Some(s.pen), origin: self.origin, lines: self.lines, shift: self.shift };
    }

    fn restore(&mut self, s: &mut Screen) {
        let k = self.saved[self.alternate() as usize];
        s.pen = k.pen.unwrap_or_default();
        (self.origin, self.lines, self.shift) = (k.origin, k.lines, k.shift);
        s.set_position(k.at.0, k.at.1);
    }

    /// The alternate screen, empty; the usual one waits in `kept`.
    fn enter(&mut self, s: &mut Screen, kept: &mut Cells) {
        if self.alternate() {
            return;
        }
        s.copy_to(kept);
        let at = s.position();
        self.main = Some((at, s.size()));
        s.forget = true;
        s.clear();
        s.set_position(at.0, at.1);
    }

    fn leave(&mut self, s: &mut Screen, kept: &mut Cells) {
        let Some((at, was)) = self.main.take() else { return };
        // The window may have another size than when it left.
        let now = s.size();
        s.resize(was.0, was.1);
        s.show(kept);
        s.set_position(at.0, at.1);
        s.forget = false;
        s.resize(now.0, now.1);
    }

    fn csi_byte(&mut self, b: u8, s: &mut Screen, kept: &mut Cells, answer: &mut dyn FnMut(&[u8])) {
        match b {
            b'0'..=b'9' => {
                self.n = self.n.max(1);
                if self.n <= PARAMS {
                    let p = &mut self.params[self.n - 1];
                    *p = p.saturating_mul(10).saturating_add((b - b'0') as u16);
                }
            }
            b';' | b':' => {
                self.n = (self.n.max(1) + 1).min(PARAMS + 1);
                if b == b':' && self.n <= PARAMS {
                    self.parts |= 1 << (self.n - 1);
                }
            }
            b'<'..=b'?' => self.mark = b,
            0x20..=0x2F => self.inter = b,
            0x40..=0x7E => {
                self.state = State::Text;
                self.n = self.n.min(PARAMS);
                self.csi(b, s, kept, answer);
            }
            // Not a sequence after all.
            _ => self.state = State::Text,
        }
    }

    /// Parameter `i`, 0 standing for `or`.
    fn param(&self, i: usize, or: usize) -> usize {
        match self.params.get(i) {
            Some(&p) if p != 0 => p as usize,
            _ => or,
        }
    }

    /// To `row`, `col`, from the top of the margins in origin mode.
    fn go(&self, row: usize, col: usize, s: &mut Screen) {
        let (top, bottom) = if self.origin { s.margins() } else { (0, s.size().0 - 1) };
        let cols = s.size().1;
        s.set_position((top + row).min(bottom), col.min(cols - 1));
    }

    fn csi(&mut self, b: u8, s: &mut Screen, kept: &mut Cells, answer: &mut dyn FnMut(&[u8])) {
        let n = self.param(0, 1);
        let ((rows, cols), (row, col)) = (s.size(), s.position());
        let col = col.min(cols - 1);
        let (top, bottom) = s.margins();
        let mut out = Buf::<40>::new();
        match (self.mark, self.inter, b) {
            (0, 0, b'@' | b'P' | b'X') => {
                s.set_position(row, col);
                match b {
                    b'X' => s.erase(row, col..(col + n).min(cols)),
                    _ => s.move_cells(n, b == b'P'),
                }
            }
            // Up and down stop at the margins, from inside them.
            (0, 0, b'A' | b'F') => {
                let stop = if row >= top { top } else { 0 };
                s.set_position(row.saturating_sub(n).max(stop), if b == b'F' { 0 } else { col });
            }
            (0, 0, b'B' | b'e' | b'E') => {
                let stop = if row <= bottom { bottom } else { rows - 1 };
                s.set_position((row + n).min(stop), if b == b'E' { 0 } else { col });
            }
            (0, 0, b'C' | b'a') => s.set_position(row, (col + n).min(cols - 1)),
            (0, 0, b'D') => s.set_position(row, col.saturating_sub(n)),
            (0, 0, b'G' | b'`') => s.set_position(row, (n - 1).min(cols - 1)),
            (0, 0, b'd') => self.go(n - 1, col, s),
            (0, 0, b'H' | b'f') => self.go(n - 1, self.param(1, 1) - 1, s),
            (0, 0, b'I') => self.tab(n, s),
            (0, 0, b'Z') => {
                let mut to = col;
                for _ in 0..n.min(cols) {
                    to = (0..to).rev().find(|&c| self.tabs[c / 64] >> (c % 64) & 1 != 0).unwrap_or(0);
                }
                s.set_position(row, to);
            }
            (0, 0, b'g') => match self.param(0, 0) {
                0 => self.tabs[col / 64] &= !(1 << (col % 64)),
                3 => self.tabs = [0; MAX_COLS.div_ceil(64)],
                _ => {}
            },
            (0 | b'?', 0, b'J') => match self.param(0, 0) {
                0 => {
                    s.erase(row, col..usize::MAX);
                    (row + 1..rows).for_each(|r| s.erase(r, 0..usize::MAX));
                }
                1 => {
                    (0..row).for_each(|r| s.erase(r, 0..usize::MAX));
                    s.erase(row, 0..col + 1);
                }
                2 => (0..rows).for_each(|r| s.erase(r, 0..usize::MAX)),
                3 => s.past().into_iter().for_each(|p| p.clear()),
                _ => {}
            },
            (0 | b'?', 0, b'K') => match self.param(0, 0) {
                0 => s.erase(row, col..usize::MAX),
                1 => s.erase(row, 0..col + 1),
                2 => s.erase(row, 0..usize::MAX),
                _ => {}
            },
            (0, 0, b'L' | b'M') if (top..=bottom).contains(&row) => {
                s.move_rows(row, bottom, n, b == b'M');
                s.set_position(row, 0);
            }
            (0, 0, b'S') => s.scroll_up(n.min(rows)),
            // With more numbers it is a kind of mouse report nothing uses.
            (0, 0, b'T') if self.n <= 1 => s.move_rows(top, bottom, n, false),
            (0, 0, b'b') => {
                // Programs use it inside a row.
                for _ in 0..n.min(cols) {
                    self.show(self.last, s);
                }
            }
            (0, 0, b'm') => self.sgr(s),
            (0, 0, b'r') => {
                let last = self.param(1, rows).min(rows);
                if n < last {
                    s.set_margins(n - 1, last - 1);
                    self.go(0, 0, s);
                }
            }
            (0, 0, b's') => self.save(s),
            (0, 0, b'u') => self.restore(s),
            (0 | b'?', 0, b'h' | b'l') => {
                for i in 0..self.n {
                    self.mode(self.params[i], b == b'h', s, kept);
                }
            }
            // What it is: a VT220 with colours; then the kind of xterm.
            (0, 0, b'c') if self.param(0, 0) == 0 => answer(b"\x1b[?62;22c"),
            (b'>', 0, b'c') if self.param(0, 0) == 0 => answer(b"\x1b[>0;277;0c"),
            (0, 0, b'n') if n == 5 => answer(b"\x1b[0n"),
            (0 | b'?', 0, b'n') if n == 6 => {
                let row = if self.origin { row.saturating_sub(top) } else { row };
                let _ = write!(out, "\x1b[{}{};{}R", if self.mark == 0 { "" } else { "?" }, row + 1, col + 1);
            }
            (0, 0, b't') if n == 18 => {
                let _ = write!(out, "\x1b[8;{rows};{cols}t");
            }
            (0 | b'?', b'$', b'p') => {
                let state = self.asked(self.param(0, 0) as u16, s);
                let _ = write!(out, "\x1b[{}{};{}$y", if self.mark == 0 { "" } else { "?" }, self.params[0], state);
            }
            (0, b'!', b'p') => {
                // A soft reset: how things are written, not what is there.
                (self.origin, self.no_wrap, self.insert, self.app_keys, self.hidden) = (false, false, false, false, false);
                (self.lines, self.shift, self.saved[self.alternate() as usize]) = ([false; 2], 0, NOTHING_SAVED);
                s.pen = Cell::default();
                s.set_margins(0, rows - 1);
            }
            (0, b' ', b'q') => {
                self.shape = match self.param(0, 0) {
                    1 | 2 => Shape::Block,
                    5 | 6 => Shape::Bar,
                    _ => Shape::Underline,
                }
            }
            _ => {}
        }
        if !out.as_str().is_empty() {
            answer(out.as_str().as_bytes());
        }
    }

    fn mode(&mut self, n: u16, on: bool, s: &mut Screen, kept: &mut Cells) {
        if self.mark == 0 {
            if n == 4 {
                self.insert = on;
            }
            return;
        }
        let mouse = |m| if on { m } else { Mouse::Off };
        match n {
            1 => self.app_keys = on,
            6 => {
                self.origin = on;
                self.go(0, 0, s);
            }
            7 => self.no_wrap = !on,
            25 => self.hidden = !on,
            1000 => self.mouse = mouse(Mouse::Clicks),
            1002 => self.mouse = mouse(Mouse::Drags),
            1003 => self.mouse = mouse(Mouse::Moves),
            1004 => self.focus = on,
            1006 => self.sgr_mouse = on,
            47 | 1047 => if on { self.enter(s, kept) } else { self.leave(s, kept) },
            1048 => if on { self.save(s) } else { self.restore(s) },
            1049 if on => {
                if !self.alternate() {
                    self.save(s);
                }
                self.enter(s, kept);
            }
            1049 if self.alternate() => {
                self.leave(s, kept);
                self.restore(s);
            }
            2004 => self.paste = on,
            2026 => self.hold = on,
            _ => {}
        }
    }

    /// What `CSI ? n $ p` answers: 1 on, 2 off, 0 not known.
    fn asked(&self, n: u16, s: &Screen) -> u8 {
        let on = match (self.mark, n) {
            (0, 4) => self.insert,
            (0, _) => return 0,
            (_, 1) => self.app_keys,
            (_, 6) => self.origin,
            (_, 7) => !self.no_wrap,
            (_, 25) => !self.hidden,
            (_, 1000) => self.mouse == Mouse::Clicks,
            (_, 1002) => self.mouse == Mouse::Drags,
            (_, 1003) => self.mouse == Mouse::Moves,
            (_, 1004) => self.focus,
            (_, 1006) => self.sgr_mouse,
            (_, 47 | 1047 | 1049) => s.forget,
            (_, 2004) => self.paste,
            (_, 2026) => self.hold,
            _ => return 0,
        };
        2 - on as u8
    }

    /// `CSI m`: how what comes next is written.
    fn sgr(&mut self, s: &mut Screen) {
        use screen::*;
        let n = self.n.max(1);
        let part = |i: usize| i < n && self.parts >> i & 1 != 0;
        let mut i = 0;
        while i < n {
            // This one, and its parts after `:`.
            let end = (i + 1..n).find(|&k| !part(k)).unwrap_or(n);
            let p = self.params[i];
            let mut next = end;
            let pen = &mut s.pen;
            match p {
                0 => *pen = Cell::default(),
                1 => pen.flags(BOLD, 0),
                2 => pen.flags(DIM, 0),
                3 => pen.flags(ITALIC, 0),
                4 if end > i + 1 && self.params[i + 1] == 0 => pen.flags(0, UNDERLINE),
                4 | 21 => pen.flags(UNDERLINE, 0),
                7 => pen.flags(INVERSE, 0),
                8 => pen.flags(HIDDEN, 0),
                9 => pen.flags(STRIKE, 0),
                22 => pen.flags(0, BOLD | DIM),
                23 => pen.flags(0, ITALIC),
                24 => pen.flags(0, UNDERLINE),
                27 => pen.flags(0, INVERSE),
                28 => pen.flags(0, HIDDEN),
                29 => pen.flags(0, STRIKE),
                30..=37 => pen.fg = colour(p - 30),
                39 => pen.fg = Colour::DEFAULT,
                40..=47 => pen.bg = colour(p - 40),
                49 => pen.bg = Colour::DEFAULT,
                90..=97 => pen.fg = colour(p - 82),
                100..=107 => pen.bg = colour(p - 92),
                38 | 48 | 58 => {
                    let list = if end > i + 1 { &self.params[i + 1..end] } else { &self.params[i + 1..n] };
                    let (c, used) = wide_colour(list, end > i + 1);
                    if end == i + 1 {
                        next = i + 1 + used;
                    }
                    match (c, p) {
                        (Some(c), 38) => pen.fg = c,
                        (Some(c), 48) => pen.bg = c,
                        // 58 is the colour of the line under: dropped.
                        _ => {}
                    }
                }
                _ => {}
            }
            i = next;
        }
    }

    fn osc(&mut self, answer: &mut dyn FnMut(&[u8])) {
        let text = &self.osc[..self.osc_len];
        let cut = text.iter().position(|&b| b == b';').unwrap_or(text.len());
        let (number, rest) = (&text[..cut], text.get(cut + 1..).unwrap_or(&[]));
        match number {
            b"0" | b"2" => {
                let whole = rest.len() - crate::latin::cut(rest);
                let Ok(t) = core::str::from_utf8(&rest[..whole]) else { return };
                if t.chars().any(|c| c.is_control()) || t.as_bytes() == &self.title[..self.title_len] {
                    return;
                }
                self.title[..t.len()].copy_from_slice(t.as_bytes());
                self.title_len = t.len();
                self.title_new = true;
            }
            // Which colours the screen has of its own: programs choose
            // theirs for a dark one.
            b"10" | b"11" if rest == b"?" => {
                let c = PALETTE[if number == b"10" { screen::FRONT } else { screen::BACK } as usize];
                let mut out = Buf::<40>::new();
                let part = |s: u32| (c >> s & 0xFF) * 0x101;
                let _ = write!(out, "\x1b]{};rgb:{:04x}/{:04x}/{:04x}\x1b\\", number[1] - b'0' + 10, part(16), part(8), part(0));
                answer(out.as_str().as_bytes());
            }
            // Links (8) show as their text. The clipboard (52) is the
            // user's: no program reads or changes it from here.
            _ => {}
        }
    }

    /// What the program reads for key `k`: how many bytes of `out`.
    pub fn key(&self, k: Key, m: Mods, out: &mut [u8; 16]) -> usize {
        let mut w = Buf::<16>::new();
        let held = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
        let alt = if m.alt { "\x1b" } else { "" };
        let _ = match k {
            Key::Char(c) => write!(w, "{alt}{c}"),
            Key::Ctrl(c) => write!(w, "{alt}{}", if c == '/' { '\x1f' } else { (c as u8 & 0x1F) as char }),
            Key::Enter => write!(w, "{alt}\r"),
            Key::Backspace => write!(w, "{alt}\x7f"),
            Key::Tab if m.shift => w.write_str("\x1b[Z"),
            Key::Tab => w.write_str("\t"),
            Key::Escape => write!(w, "{alt}\x1b"),
            Key::CtrlC => w.write_str("\x03"),
            Key::CtrlD => w.write_str("\x04"),
            Key::CtrlL => w.write_str("\x0c"),
            Key::Up | Key::Down | Key::Right | Key::Left | Key::End | Key::Home | Key::F(1..=4) => {
                let end = match k {
                    Key::Up => 'A',
                    Key::Down => 'B',
                    Key::Right => 'C',
                    Key::Left => 'D',
                    Key::End => 'F',
                    Key::Home => 'H',
                    Key::F(n) => (b'O' + n) as char,
                    _ => ' ',
                };
                if held > 1 {
                    write!(w, "\x1b[1;{held}{end}")
                } else {
                    write!(w, "\x1b{}{end}", if self.app_keys || matches!(k, Key::F(_)) { 'O' } else { '[' })
                }
            }
            Key::Insert | Key::Delete | Key::PageUp | Key::PageDown | Key::F(5..=12) => {
                let n = match k {
                    Key::Insert => 2,
                    Key::Delete => 3,
                    Key::PageUp => 5,
                    Key::PageDown => 6,
                    Key::F(n) => [15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5],
                    _ => 0,
                };
                if held > 1 { write!(w, "\x1b[{n};{held}~") } else { write!(w, "\x1b[{n}~") }
            }
            _ => Ok(()),
        };
        let b = w.as_str().as_bytes();
        out[..b.len()].copy_from_slice(b);
        b.len()
    }

    /// What the program reads for the mouse at `row`, `col`; nothing if it
    /// did not ask for that.
    pub fn point(&self, what: Point, (row, col): (usize, usize), m: Mods, out: &mut [u8; 16]) -> usize {
        let least = match what {
            Point::Move => Mouse::Moves,
            Point::Drag => Mouse::Drags,
            _ => Mouse::Clicks,
        };
        if self.mouse < least {
            return 0;
        }
        let held = 4 * m.shift as u8 + 8 * m.alt as u8 + 16 * m.ctrl as u8;
        let code = held
            + match what {
                Point::Down => 0,
                Point::Up => if self.sgr_mouse { 0 } else { 3 },
                Point::Drag => 32,
                Point::Move => 35,
                Point::Wheel(up) => 64 + !up as u8,
            };
        if self.sgr_mouse {
            let mut w = Buf::<16>::new();
            let _ = write!(w, "\x1b[<{code};{};{}{}", col + 1, row + 1, if what == Point::Up { 'm' } else { 'M' });
            let b = w.as_str().as_bytes();
            out[..b.len()].copy_from_slice(b);
            return b.len();
        }
        // The first kind of report ends at column 223.
        let (Ok(x), Ok(y)) = (u8::try_from(col + 33), u8::try_from(row + 33)) else { return 0 };
        out[..6].copy_from_slice(&[0x1B, b'[', b'M', 32 + code, x, y]);
        6
    }
}

impl Default for Vt {
    fn default() -> Vt {
        Vt::new()
    }
}

/// The colour after 38 or 48: `5;n` or `2;r;g;b` (after `:`, a colour
/// space may come before r), and how many numbers it took.
fn wide_colour(list: &[u16], parts: bool) -> (Option<Colour>, usize) {
    match list {
        [5, n, ..] => (Some(colour(*n)).filter(|_| *n < 256), 2),
        [2, _, r, g, b, ..] if parts => (rgb(*r, *g, *b), 5),
        [2, r, g, b, ..] => (rgb(*r, *g, *b), 4),
        _ => (None, list.len()),
    }
}

fn rgb(r: u16, g: u16, b: u16) -> Option<Colour> {
    (r.max(g).max(b) < 256).then(|| Colour::rgb((r as u32) << 16 | (g as u32) << 8 | b as u32))
}

/// DEC's special graphics, for `_` to `~`.
fn dec_line(c: char) -> char {
    const LINES: &str = " ◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    match c {
        '_'..='~' => LINES.chars().nth(c as usize - '_' as usize).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
mod tests;
