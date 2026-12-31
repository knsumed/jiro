//! What the desktop's windows are made of: the letters of Cozette and the
//! colours, cream and gold on warm black. No pixels are touched here, so
//! jinxed's canvas and the apps' (jui, which takes this very file) both draw
//! with it.

/// The back of windows, and of the taskbar and the menus.
pub const BACK: u32 = 0x1b1912;
/// A list on the left, a bar, a group of settings; its edge; the lines in it.
pub const CARD: u32 = 0x23211a;
pub const CARD_EDGE: u32 = 0x4b4636;
pub const RULE: u32 = 0x3a362a;
/// Where one types, or the back of a table; a button; a chosen segment.
pub const FIELD: u32 = 0x12110c;
pub const BUTTON: u32 = 0x2f2c22;
pub const RAISED: u32 = 0x4b4636;
pub const TEXT: u32 = 0xe4dac0;
pub const DIM: u32 = 0xaca389;
/// Hints and heads; `OFF` cannot be used now.
pub const GREY: u32 = 0x968e78;
pub const OFF: u32 = 0x6e684f;
/// The title bar of the window in front, and what is written on it.
pub const CREAM: u32 = 0xd3c6aa;
pub const INK: u32 = 0x1b1912;
/// Something wrong, something right.
pub const PINK: u32 = 0xe79aa6;
pub const GREEN: u32 = 0x8fb59a;

/// What is written on `back` (the accent, mostly): dark on a light colour,
/// light on a dark one.
pub fn on(back: u32) -> u32 {
    let ch = |k: u32| back >> (8 * k) & 0xFF;
    if (ch(2) * 3 + ch(1) * 6 + ch(0)) / 10 > 90 { INK } else { TEXT }
}

/// The characters after Latin Extended-A in the files, as in
/// tools/make-ui-font.js.
const EXTRA: &str = "‘’“”–—•…€™←→↑↓✓✕◦▪▾";

fn index(c: char) -> Option<usize> {
    let u = c as usize;
    match u {
        0x20..=0x7E => Some(u - 0x20),
        0xA0..=0xFF => Some(95 + u - 0xA0),
        0x100..=0x17F => Some(95 + 96 + u - 0x100),
        _ => EXTRA.chars().position(|e| e == c).map(|k| 95 + 96 + 128 + k),
    }
}

/// `s` starts with a name with a dot in it ("dl.flathub.org: ...",
/// "notes.txt"), to be shown as it is.
fn dotted(s: &str) -> bool {
    let word = s.split(' ').next().unwrap_or("").as_bytes();
    word.windows(2).any(|w| w[0] == b'.' && w[1].is_ascii_alphanumeric())
}

/// A file made by tools/make-ui-font.js.
#[derive(Clone, Copy)]
pub struct Letters {
    file: &'static [u8],
    /// The first letter of a text is drawn as a capital, unless it is the
    /// name of a host or a file (`dotted`).
    capital: bool,
}

/// A letter's coverage, `w` wide and as high as a line, `left` pixels after
/// where it starts.
pub struct Letter {
    pub w: i32,
    pub left: i32,
    /// To the next letter, in 1/64 pixel.
    step: i32,
    pub a: &'static [u8],
}

pub const PLAIN: Letters = Letters::new(include_bytes!("../assets/ui-13.font"));
pub const STRONG: Letters = Letters::new(include_bytes!("../assets/ui-13.font"));
pub const TITLE: Letters = Letters::new(include_bytes!("../assets/ui-26.font"));

impl Letters {
    const fn new(file: &'static [u8]) -> Letters {
        Letters { file, capital: false }
    }

    pub const fn capital(self) -> Letters {
        Letters { capital: true, ..self }
    }

    /// How high a line is.
    pub fn height(&self) -> i32 {
        self.file[0] as i32
    }

    fn letter(&self, c: char) -> Letter {
        let count = u16::from_le_bytes([self.file[2], self.file[3]]) as usize;
        let k = index(c).filter(|&k| k < count).unwrap_or('?' as usize - 0x20);
        let b = &self.file[4 + 8 * k..12 + 8 * k];
        let at = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
        Letter {
            w: b[0] as i32,
            left: b[1] as i8 as i32,
            step: u16::from_le_bytes([b[2], b[3]]) as i32,
            a: &self.file[at..at + b[0] as usize * self.file[0] as usize],
        }
    }

    /// Calls `put` with each letter of `s` and its x; returns the x after.
    pub fn each(&self, x: i32, s: &str, mut put: impl FnMut(i32, &Letter)) -> i32 {
        let mut at = 0i64;
        let capital = self.capital && !dotted(s);
        for (i, c) in s.chars().enumerate() {
            let l = self.letter(if i == 0 && capital { c.to_uppercase().next().unwrap_or(c) } else { c });
            put(x.saturating_add(((at + 32) / 64) as i32), &l);
            at += l.step as i64;
        }
        x.saturating_add(((at + 32) / 64).min(i32::MAX as i64) as i32)
    }

    pub fn width(&self, s: &str) -> i32 {
        self.each(0, s, |_, _| {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters() {
        for (l, h) in [(PLAIN, 16), (STRONG, 16), (TITLE, 32)] {
            assert_eq!(l.height(), h);
            let ink = |c| l.letter(c).a.iter().map(|&a| a as u32).sum::<u32>();
            assert_eq!(ink(' '), 0);
            assert!(ink('é') > ink('e') && ink('W') > ink('i'));
            assert_eq!(ink('漢'), ink('?'));
            assert_eq!(l.width("iiii"), l.width("WWWW"), "all as wide");
            assert_eq!(l.width(""), 0);
            assert_eq!(l.capital().width("wi-fi"), l.width("Wi-fi"));
            for name in ["dl.flathub.org: timed out", "notes.txt"] {
                assert_eq!(l.capital().width(name), l.width(name));
            }
            assert_eq!(l.capital().width("wi. fi..."), l.width("Wi. fi..."));
            // Every character has its pixels in the file.
            (0..0x3000).filter_map(char::from_u32).for_each(|c| assert!(l.letter(c).step > 0 || c > '~', "{c:?}"));
        }
        assert!(PLAIN.letter('…').w > 0 && PLAIN.letter('✕').w > 0);
    }

    #[test]
    fn words_on_a_colour() {
        assert_eq!([0xdbc46a, 0xffffff, 0xe8331c].map(on), [INK, INK, INK]);
        assert_eq!([0x202020, 0x000080].map(on), [TEXT, TEXT]);
    }
}
