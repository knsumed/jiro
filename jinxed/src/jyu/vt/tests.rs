use super::*;
use crate::screen::{BOLD, DIM, HEIGHT, INVERSE, ITALIC, MAX_ROWS, TAIL, UNDERLINE, WIDTH};

/// A terminal of `rows` x `cols` and what it answered.
struct Term {
    vt: Vt,
    s: Screen<'static>,
    kept: Box<Cells>,
    answers: Vec<u8>,
}

fn cells() -> Box<Cells> {
    vec![Cell::default(); MAX_COLS * MAX_ROWS].try_into().unwrap()
}

fn term(rows: usize, cols: usize) -> Term {
    let mut s = Screen::sizable(Box::leak(cells()));
    s.resize(rows, cols);
    // SAFETY: all zeros is an empty one.
    s.keep_past(Box::leak(unsafe { Box::new_zeroed().assume_init() }));
    Term { vt: Vt::new(), s, kept: cells(), answers: Vec::new() }
}

impl Term {
    fn put(&mut self, t: &str) -> &mut Self {
        self.bytes(t.as_bytes())
    }

    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        let answers = &mut self.answers;
        self.vt.feed(b, &mut self.s, &mut self.kept, &mut |a| answers.extend_from_slice(a));
        self
    }

    fn row(&self, r: usize) -> String {
        (0..self.s.size().1).map(|c| self.s.cell(r, c)).filter(|c| !c.has(TAIL)).map(|c| c.ch()).collect::<String>().trim_end().to_string()
    }

    /// The rows, `/` between them, without the empty ones at the end.
    fn text(&self) -> String {
        (0..self.s.size().0).map(|r| self.row(r)).collect::<Vec<_>>().join("/").trim_end_matches('/').to_string()
    }

    fn at(&self) -> (usize, usize) {
        self.s.position()
    }

    fn asks(&mut self, t: &str) -> String {
        self.answers.clear();
        self.put(t);
        String::from_utf8(self.answers.clone()).unwrap()
    }
}

#[test]
fn text_moves_and_wraps() {
    let mut t = term(4, 10);
    t.put("ab\r\ncd\ne\x08\x08f");
    assert_eq!((t.text(), t.at()), ("ab/cd/ fe".into(), (2, 2)));
    // The last column: the cursor waits there until the next character.
    t.put("\x1b[2J\x1b[H0123456789");
    assert_eq!((t.asks("\x1b[6n"), t.at()), ("\x1b[1;10R".into(), (0, 10)));
    t.put("\ra\x1b[1;10Hb");
    assert_eq!(t.text(), "a12345678b");
    t.put("cd");
    assert_eq!((t.text(), t.at()), ("a12345678b/cd".into(), (1, 2)));
    // Without wrap, the last column is written over.
    t.put("\x1b[?7l\x1b[4;1H0123456789xyz\x1b[?7h");
    assert_eq!(t.row(3), "012345678z");
    assert_eq!(t.row(0), "a12345678b", "nothing scrolled");
}

#[test]
fn moves_stay_on_the_screen() {
    let mut t = term(5, 10);
    for (seq, at) in [
        ("\x1b[3;4H", (2, 3)),
        ("\x1b[A", (1, 3)),
        ("\x1b[0A", (0, 3)),
        ("\x1b[9B", (4, 3)),
        ("\x1b[99C", (4, 9)),
        ("\x1b[3D", (4, 6)),
        ("\x1b[2G", (4, 1)),
        ("\x1b[2d", (1, 1)),
        ("\x1b[E", (2, 0)),
        ("\x1b[;5f", (0, 4)),
        ("\x1b[65535;99999999999999H", (4, 9)),
        ("\x1b[F", (3, 0)),
        ("\t", (3, 8)),
        ("\t", (3, 9)),
        ("\x1b[Z", (3, 8)),
        ("\x1b[4GH\r\x1b[3g\x1b[4G\x1bH\r\t", (3, 3)),
        ("\t", (3, 9)),
    ] {
        t.put(seq);
        assert_eq!(t.at(), at, "{seq:?}");
    }
}

#[test]
fn erases_and_shifts() {
    let mut t = term(3, 8);
    let fill = "\x1b[Habcdefgh\r\nijklmnop\r\nqrstuvwx\x1b[2;4H";
    for (seq, text) in [
        ("\x1b[K", "abcdefgh/ijk/qrstuvwx"),
        ("\x1b[1K", "abcdefgh/    mnop/qrstuvwx"),
        ("\x1b[2K", "abcdefgh//qrstuvwx"),
        ("\x1b[J", "abcdefgh/ijk"),
        ("\x1b[1J", "/    mnop/qrstuvwx"),
        ("\x1b[2J", ""),
        ("\x1b[2P", "abcdefgh/ijknop/qrstuvwx"),
        ("\x1b[2@", "abcdefgh/ijk  lmn/qrstuvwx"),
        ("\x1b[2X", "abcdefgh/ijk  nop/qrstuvwx"),
        ("\x1b[L", "abcdefgh//ijklmnop"),
        ("\x1b[M", "abcdefgh/qrstuvwx"),
        ("\x1b[99M", "abcdefgh"),
        ("\x1b[S", "ijklmnop/qrstuvwx"),
        ("\x1b[T", "/abcdefgh/ijklmnop"),
        ("\x1b[4hXY\x1b[4l", "abcdefgh/ijkXYlmn/qrstuvwx"),
        ("Z\x1b[3b", "abcdefgh/ijkZZZZp/qrstuvwx"),
        ("\x1b#8", "EEEEEEEE/EEEEEEEE/EEEEEEEE"),
    ] {
        t.put(fill).put(seq);
        assert_eq!(t.text(), text, "{seq:?}");
    }
    // What is erased takes the colour behind.
    t.put("\x1b[41m\x1b[2J\x1b[m");
    assert_eq!(t.s.cell(2, 7), Cell::empty(Colour::index(4)));
}

#[test]
fn part_of_the_screen_scrolls() {
    let mut t = term(5, 4);
    t.put("a\r\nb\r\nc\r\nd\r\ne\x1b[2;4r");
    assert_eq!(t.at(), (0, 0));
    t.put("\x1b[4;1H\nX");
    assert_eq!(t.text(), "a/c/d/X/e");
    t.put("\x1b[2;1H\x1bMY");
    assert_eq!(t.text(), "a/Y/c/d/e");
    // Down stops at the last row that scrolls; below it, nothing does.
    assert_eq!(t.put("\x1b[9B").at(), (3, 1));
    assert_eq!(t.put("\x1b[5;1H\n\n").at(), (4, 0));
    assert_eq!(t.text(), "a/Y/c/d/e");
    // In origin mode, rows count from the top of the part.
    assert_eq!(t.put("\x1b[?6h").at(), (1, 0));
    assert_eq!(t.asks("\x1b[9;2H\x1b[6n"), "\x1b[3;2R");
    assert_eq!(t.at(), (3, 1));
    t.put("\x1b[?6l\x1b[r");
    assert_eq!((t.at(), t.s.margins()), ((0, 0), (0, 4)));
    // Margins that make no sense change nothing.
    t.put("\x1b[4;2r\x1b[3;3r\x1b[0;999r");
    assert_eq!(t.s.margins(), (0, 4));
    // Only what leaves the top of the screen is kept.
    assert_eq!(t.s.past().unwrap().len(), 0);
    t.put("\x1b[5;1H\n");
    assert_eq!(t.s.past().unwrap().row(0).unwrap()[0].ch(), 'a');
    t.put("\x1b[3J");
    assert!(t.s.past().unwrap().is_empty());
}

#[test]
fn colours_and_weights() {
    let mut t = term(3, 40);
    let mut pen = |seq: &str| {
        t.put("\x1b[m").put(seq);
        t.s.pen
    };
    let p = pen("\x1b[1;2;3;4;7m");
    assert!([BOLD, DIM, ITALIC, UNDERLINE, INVERSE].iter().all(|&f| p.has(f)));
    assert_eq!(pen("\x1b[1;2;3;4;7;22;23;24;27m"), Cell::default());
    assert_eq!(pen("\x1b[31;44m").fg, Colour::index(4));
    assert_eq!(pen("\x1b[31;44m").bg, Colour::index(1));
    assert_eq!(pen("\x1b[91m").fg, Colour::rgb(PALETTE[12]), "bright red is not the accent");
    assert_eq!(pen("\x1b[92;103m").bg, Colour::index(14));
    for red in ["\x1b[38;2;255;0;16m", "\x1b[38:2:255:0:16m", "\x1b[38:2::255:0:16m", "\x1b[1;38;2;255;0;16m"] {
        assert_eq!(pen(red).fg, Colour::rgb(0xFF0010), "{red:?}");
    }
    assert_eq!(pen("\x1b[48;5;196m").bg, Colour::rgb(0xFF0000));
    assert_eq!(pen("\x1b[38;5;244;1m").fg, Colour::rgb(0x808080));
    assert!(pen("\x1b[38;5;244;1m").has(BOLD));
    assert_eq!(pen("\x1b[38;5;2m").fg, Colour::index(2));
    // Parts that are not colours, or are cut short.
    for seq in ["\x1b[38;5;256m", "\x1b[38;2;1;2m", "\x1b[38m", "\x1b[48;9;1m", "\x1b[38;2;1;2;300m", "\x1b[58:5:3m", "\x1b[58;2;1;2;3m", "\x1b[4:0m"] {
        assert_eq!(pen(seq), Cell::default(), "{seq:?}");
    }
    assert!(pen("\x1b[4:3m").has(UNDERLINE));
    assert_eq!(pen("\x1b[>4;2m"), Cell::default(), "xterm's keys, not a colour");
    t.put("\x1b[H\x1b[1;32mok\x1b[0m.");
    assert_eq!((t.s.cell(0, 1).fg, t.s.cell(0, 2).fg), (Colour::index(2), Colour::DEFAULT));
}

#[test]
fn the_other_screen() {
    let mut t = term(4, 10);
    t.put("jsh> vim\r\n\x1b[31m\x1b[?1049h");
    assert_eq!((t.text(), t.vt.alternate()), ("".into(), true));
    t.put("\x1b[m\x1b[H1\r\n2\r\n3\r\n4\r\n5\x1b[?25l");
    assert_eq!((t.text(), t.vt.hidden), ("2/3/4/5".into(), true));
    assert!(t.s.past().unwrap().is_empty(), "a full screen program's rows are not kept");
    t.put("\x1b[?1049h\x1b[?1049l\x1b[?25h");
    assert_eq!((t.text(), t.at(), t.s.pen.fg), ("jsh> vim".into(), (1, 0), Colour::index(4)));
    t.put("\x1b[?1049l");
    assert_eq!(t.text(), "jsh> vim");
    // The window changed meanwhile: smaller, then as jsh finds it.
    t.put("\x1b[m\x1b[4;1Hlast\x1b[?1049hfull");
    t.s.resize(2, 6);
    t.put("\x1b[Htwo\x1b]2;t\x07\x1b[2;2r\x1b[?1;1003;2004h\x1b[4m");
    t.vt.reset(&mut t.s, &mut t.kept);
    assert_eq!((t.text(), t.at()), ("/last".into(), (1, 4)));
    assert_eq!((t.s.pen, t.s.margins()), (Cell::default(), (0, 1)));
    assert!(!t.vt.paste && t.vt.mouse == Mouse::Off && !t.vt.alternate());
    assert_eq!(t.vt.take_title(), Some(""));
    assert_eq!(t.vt.take_title(), None);
}

#[test]
fn the_pcs_text_screen_too() {
    let mut vga = vec![0u16; WIDTH * HEIGHT];
    let mut s = Screen::new(&mut vga);
    let (mut vt, mut kept) = (Vt::new(), cells());
    s.clear();
    let mut feed = |s: &mut Screen, t: &str| vt.feed(t.as_bytes(), s, &mut kept, &mut |_| {});
    feed(&mut s, "jsh\x1b[?1049h\x1b[1;1H\x1b[41;97m┌é\x1b[2;24r\x1b[24;1H\n\x1b(0lqk\x1b(B");
    let read = |s: &Screen, r, n| (0..n).map(|c| s.cell(r, c).ch()).collect::<String>();
    assert_eq!((read(&s, 0, 2), read(&s, 23, 3)), ("┌é".into(), "┌─┐".into()));
    feed(&mut s, "\x1b[?1049l");
    assert_eq!(read(&s, 0, 4), "jsh ");
    assert_eq!(vga[0], 0x0F00 | b'j' as u16);
}

#[test]
fn saved_and_soft_reset() {
    let mut t = term(4, 10);
    t.put("\x1b[2;3H\x1b[1m\x1b(0\x1b7\x1b[H\x1b[m\x1b(Bq\x1b8q");
    assert_eq!((t.text(), t.at()), ("q/  ─".into(), (1, 3)));
    assert!(t.s.pen.has(BOLD));
    t.put("\x1b[2;3r\x1b[?25l\x1b[4h\x1b[!p");
    assert_eq!((t.s.pen, t.s.margins(), t.vt.hidden, t.vt.insert), (Cell::default(), (0, 3), false, false));
    // Nothing saved: the corner.
    assert_eq!(t.put("\x1b8").at(), (0, 0));
    t.put("\x1bc");
    assert_eq!(t.text(), "");
}

#[test]
fn letters_of_every_size() {
    let mut t = term(3, 6);
    t.put("Ж│日本é");
    assert_eq!((t.text(), t.at()), ("Ж│日本/é".into(), (1, 1)));
    // Cut anywhere, and wrong.
    let mut t = term(3, 20);
    for b in "é日😀".bytes() {
        t.bytes(&[b]);
    }
    assert_eq!(t.row(0), "é日😀");
    t.put("\r\n").bytes(b"a\xffb\xc3(\xe6\x97\x1b[1mc\xf0\x9f\n");
    assert_eq!(t.row(1), "a\u{fffd}b\u{fffd}(\u{fffd}c\u{fffd}");
    t.put("\u{9b}31m\x7f\0ok");
    assert_eq!(t.row(2).trim(), "31mok", "no 8-bit sequences");
}

#[test]
fn answers() {
    let mut t = term(24, 80);
    for (ask, answer) in [
        ("\x1b[c", "\x1b[?62;22c"),
        ("\x1b[>c", "\x1b[>0;277;0c"),
        ("\x1b[=c", ""),
        ("\x1b[5n", "\x1b[0n"),
        ("\x1b[3;7H\x1b[6n", "\x1b[3;7R"),
        ("\x1b[?6n", "\x1b[?3;7R"),
        ("\x1b[18t", "\x1b[8;24;80t"),
        ("\x1b[21t", ""),
        ("\x1b[?2026$p", "\x1b[?2026;2$y"),
        ("\x1b[?2026h\x1b[?2026$p\x1b[?2026l", "\x1b[?2026;1$y"),
        ("\x1b[?7$p", "\x1b[?7;1$y"),
        ("\x1b[?1234$p", "\x1b[?1234;0$y"),
        ("\x1b[?1049h\x1b[?1049$p\x1b[?1049l", "\x1b[?1049;1$y"),
        ("\x1b]11;?\x07", "\x1b]11;rgb:0000/0000/0000\x1b\\"),
        ("\x1b]10;?\x1b\\", "\x1b]10;rgb:e6e6/e6e6/e6e6\x1b\\"),
        // The clipboard, a link, a string of the device: nothing, and
        // nothing on the screen but the link's text.
        ("\x1b[2J\x1b[H\x1b]52;c;?\x07\x1b]52;c;aGk=\x07", ""),
        ("\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\\x1bP+q544e\x1b\\\x1b_x\x1b\\", ""),
    ] {
        assert_eq!(t.asks(ask), answer, "{ask:?}");
    }
    assert_eq!(t.text(), "link");
}

#[test]
fn titles() {
    let mut t = term(3, 9);
    t.put("\x1b]0;vim é\x07");
    assert_eq!(t.vt.take_title(), Some("vim é"));
    assert_eq!(t.vt.take_title(), None);
    t.put("\x1b]2;a\x1b\\\x1b]2;b\x1b[31m");
    assert_eq!((t.vt.take_title(), t.s.pen.fg), (Some("b"), Colour::index(4)), "one with no end");
    t.put("\x1b]2;c\x18d").put(&format!("\x1b]2;{}é{}\x07", "x".repeat(OSC - 3), "y".repeat(5000)));
    assert_eq!(t.vt.take_title(), Some(&"x".repeat(OSC - 3)[..]), "cut at a whole letter");
    t.put("\x1b]2;a\nb\x07\x1b]2\x07\x1b]\x07");
    assert_eq!((t.text(), t.vt.take_title()), ("d".into(), Some("")));
}

#[test]
fn keys_and_mouse() {
    let mut t = term(3, 9);
    let key = |t: &Term, k, m| {
        let mut out = [0; 16];
        let n = t.vt.key(k, m, &mut out);
        String::from_utf8(out[..n].to_vec()).unwrap()
    };
    let (none, shift, alt, ctrl) = (Mods::default(), Mods { shift: true, ..Mods::default() }, Mods { alt: true, ..Mods::default() }, Mods { ctrl: true, ..Mods::default() });
    for (k, m, s) in [
        (Key::Char('é'), none, "é"),
        (Key::Char('x'), alt, "\x1bx"),
        (Key::Ctrl('['), ctrl, "\x1b"),
        (Key::Ctrl('z'), ctrl, "\x1a"),
        (Key::Ctrl(' '), ctrl, "\0"),
        (Key::Ctrl('/'), ctrl, "\x1f"),
        (Key::Enter, none, "\r"),
        (Key::Backspace, none, "\x7f"),
        (Key::Tab, shift, "\x1b[Z"),
        (Key::Up, none, "\x1b[A"),
        (Key::Left, ctrl, "\x1b[1;5D"),
        (Key::Delete, none, "\x1b[3~"),
        (Key::PageUp, shift, "\x1b[5;2~"),
        (Key::F(1), none, "\x1bOP"),
        (Key::F(5), none, "\x1b[15~"),
        (Key::F(12), alt, "\x1b[24;3~"),
        (Key::Copy, none, ""),
    ] {
        assert_eq!(key(&t, k, m), s, "{k:?}");
    }
    t.put("\x1b[?1h");
    assert_eq!([Key::Up, Key::Home, Key::PageUp].map(|k| key(&t, k, none)), ["\x1bOA", "\x1bOH", "\x1b[5~"]);

    let point = |t: &Term, p, at, m| {
        let mut out = [0; 16];
        let n = t.vt.point(p, at, m, &mut out);
        out[..n].to_vec()
    };
    assert!(point(&t, Point::Down, (0, 0), none).is_empty());
    t.put("\x1b[?1000h");
    assert_eq!(point(&t, Point::Down, (1, 2), none), b"\x1b[M #\"");
    assert_eq!(point(&t, Point::Up, (1, 2), none), b"\x1b[M##\"");
    assert!(point(&t, Point::Drag, (1, 2), none).is_empty() && point(&t, Point::Down, (0, 230), none).is_empty());
    t.put("\x1b[?1002;1006h");
    assert_eq!(point(&t, Point::Drag, (1, 2), shift), b"\x1b[<36;3;2M");
    assert_eq!(point(&t, Point::Up, (66, 239), none), b"\x1b[<0;240;67m");
    assert_eq!(point(&t, Point::Wheel(true), (0, 0), ctrl), b"\x1b[<80;1;1M");
    assert!(point(&t, Point::Move, (1, 2), none).is_empty());
    t.put("\x1b[?1003h");
    assert_eq!(point(&t, Point::Move, (1, 2), none), b"\x1b[<35;3;2M");
    t.put("\x1b[?1003l\x1b[4 q");
    assert_eq!((t.vt.mouse, t.vt.shape), (Mouse::Off, Shape::Underline));
    assert_eq!(t.put("\x1b[2 q").vt.shape, Shape::Block);
}

/// Anything at all: no panic, and the cursor stays on the screen.
#[test]
fn noise() {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    const PIECES: [&str; 20] = [
        "\x1b[", "\x1b]", "\x1bP", "\x1b", ";", ":", "?", "$", " ", "99999", "65535", "0", "1", "\x1b\\", "日", "\u{301}", "1049", "2;3", "\x07", "\n",
    ];
    let mut t = term(5, 11);
    for i in 0..200_000 {
        let r = next();
        match r % 4 {
            0 => t.put(PIECES[(r >> 8) as usize % PIECES.len()]),
            1 => t.bytes(&[(r >> 8) as u8 & 0x7F]),
            2 => t.bytes(&[(r >> 8) as u8]),
            _ => t.put("\x1b[").bytes(&[b'0' + (r >> 8) as u8 % 10, 0x40 + (r >> 16) as u8 % 0x3F]),
        };
        if i % 5000 == 0 {
            t.s.resize(1 + (r >> 24) as usize % MAX_ROWS, 1 + (r >> 32) as usize % MAX_COLS);
        }
        let ((row, col), (rows, cols), (top, bottom)) = (t.at(), t.s.size(), t.s.margins());
        assert!(row < rows && col <= cols && top <= bottom && bottom < rows);
    }
    assert!(t.answers.len() < 4_000_000);
}
