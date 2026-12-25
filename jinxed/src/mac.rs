//! What the glass look's windows are made of: the letters of Inter, round
//! corners, and the colours. No pixels are touched here, so jinxed's canvas
//! and the apps' (jui, which takes this very file) both draw with it.

/// The list on the left is a little lighter than the glass it is on: white
/// at so much of 255.
pub const SIDE_A: u8 = 20;
/// A group of settings on a page, its edge, and the lines in it.
pub const CARD: u32 = 0x272831;
pub const CARD_EDGE: u32 = 0x363845;
pub const RULE: u32 = 0x383a46;
/// Where one types, or the back of a table; a button; a chosen segment.
pub const FIELD: u32 = 0x17181e;
pub const BUTTON: u32 = 0x4a4c5a;
pub const RAISED: u32 = 0x666979;
pub const TEXT: u32 = 0xf3f4f8;
pub const DIM: u32 = 0xb0b3c2;
/// Hints and heads; `OFF` cannot be used now.
pub const GREY: u32 = 0xaab0c4;
pub const OFF: u32 = 0x686b7a;

/// `accent`, dark enough for white text on it.
pub fn deep(accent: u32) -> u32 {
    let ch = |k: u32| accent >> (8 * k) & 0xFF;
    let light = (ch(2) * 3 + ch(1) * 6 + ch(0)) / 10;
    if light <= 105 {
        return accent & 0xFF_FFFF;
    }
    let part = |k: u32| (ch(k) * 105 / light) << (8 * k);
    part(2) | part(1) | part(0)
}

/// How much of the pixel `x, y` is inside a `w` x `h` box with round corners.
pub fn cover(x: i32, y: i32, w: i32, h: i32, radius: i32) -> u8 {
    let radius = radius.min(w / 2).min(h / 2);
    // Twice the way from the corner's centre, 0 outside the corners.
    let far = |v: i32, len: i32| {
        if v < radius {
            2 * (radius - v) - 1
        } else if v >= len - radius {
            2 * (v - (len - radius)) + 1
        } else {
            0
        }
    };
    let (dx, dy) = (far(x, w), far(y, h));
    if dx == 0 || dy == 0 {
        return 255;
    }
    let d = (((dx * dx + dy * dy) as u32) * 64).isqrt() as i32;
    ((radius * 16 - d + 8).clamp(0, 16) * 255 / 16) as u8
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
pub const STRONG: Letters = Letters::new(include_bytes!("../assets/ui-13b.font"));
pub const TITLE: Letters = Letters::new(include_bytes!("../assets/ui-22b.font"));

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
            assert!(l.width("iiii") < l.width("WWWW"));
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
    fn corners_and_accents() {
        assert_eq!((cover(0, 0, 40, 30, 10), cover(39, 29, 40, 30, 10)), (0, 0));
        assert_eq!((cover(20, 0, 40, 30, 10), cover(0, 15, 40, 30, 10), cover(5, 5, 40, 30, 10)), (255, 255, 255));
        assert_eq!(cover(3, 2, 40, 30, 10), cover(36, 27, 40, 30, 10));
        assert_eq!(cover(0, 0, 4, 4, 0), 255);
        assert_eq!(deep(0x202020), 0x202020);
        assert!(deep(0xffffff) < 0x707070 && deep(0x48b4dc) & 0xFF > 0x80);
    }
}
