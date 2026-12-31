//! The apps' font: DejaVu Sans Mono at 13 px in 8x16 cells, rendered by
//! `tools/make-app-font.py` into `jui/assets/font.a8` (an 8-bit coverage
//! mask, 0 clear, 255 solid). It covers ASCII, Latin-1 Supplement, Latin
//! Extended-A and a few typographic signs ([`EXTRA`]); anything else is
//! drawn as `?`.

/// Width and height of a glyph cell, in pixels.
pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 16;

/// The characters after Latin Extended-A, in the order of the font file
/// (the same string as EXTRA in tools/make-app-font.py).
pub const EXTRA: &str = "‘’“”–—•…€™←→↑↓✓✕◦▪▾";

const FILE: &[u8] = include_bytes!("../assets/font.a8");
const GLYPH: usize = (CELL_W * CELL_H) as usize;
/// ASCII, Latin-1 Supplement, Latin Extended-A, EXTRA, then '?'.
const COUNT: usize = 95 + 96 + 128 + 19 + 1;
const QUESTION: usize = '?' as usize - 0x20;
/// A blank glyph, if the file were ever too short.
static BLANK: [u8; GLYPH] = [0; GLYPH];

/// The glyph index of `c`, or None when the font does not have it.
fn index(c: char) -> Option<usize> {
    let u = c as usize;
    match u {
        0x20..=0x7E => Some(u - 0x20),
        0xA0..=0xFF => Some(95 + u - 0xA0),
        0x100..=0x17F => Some(95 + 96 + u - 0x100),
        _ => EXTRA.chars().position(|e| e == c).map(|k| 95 + 96 + 128 + k),
    }
}

/// True when the font has a glyph of its own for `c`.
#[cfg(test)]
fn has(c: char) -> bool {
    index(c).is_some()
}

/// The 8x16 alpha mask of `c`, row after row; `?` when the font does not
/// have it.
pub fn glyph(c: char) -> &'static [u8; GLYPH] {
    let k = index(c).filter(|&k| k < COUNT).unwrap_or(QUESTION);
    let start = 4 + k * GLYPH;
    match FILE.get(start..start + GLYPH) {
        Some(g) => g.try_into().unwrap_or(&BLANK),
        None => &BLANK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_has_every_glyph() {
        assert_eq!(u16::from_le_bytes([FILE[0], FILE[1]]) as i32, CELL_W);
        let h = u16::from_le_bytes([FILE[2], FILE[3]]) as usize;
        assert_eq!(h, COUNT * CELL_H as usize);
        assert_eq!(FILE.len(), 4 + COUNT * GLYPH);
        assert_eq!(EXTRA.chars().count(), 19);
    }

    #[test]
    fn glyphs() {
        let ink = |c: char| glyph(c).iter().map(|&a| a as u32).sum::<u32>();
        assert_eq!(ink(' '), 0);
        assert_eq!(ink('\u{a0}'), 0);
        assert!(ink('A') > 0);
        assert!(ink('é') > ink('e'));
        assert!(ink('ž') > 0 && ink('—') > 0 && ink('✓') > 0 && ink('▾') > 0);
        // Missing characters are a question mark.
        assert_eq!(glyph('漢'), glyph('?'));
        assert!(!has('漢') && has('€') && has('Œ'));
        assert_ne!(glyph('A'), glyph('B'));
    }
}
