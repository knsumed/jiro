//! Small copies of the pictures that show, in place of their kind's icon.
//! One is made at a time, while nothing else happens; a picture that would
//! take too much of anything keeps the icon.

use alloc::string::String;
use alloc::vec::Vec;

use jinxed::image;
use jui::{Canvas, Rect};

// How a camera was held.
#[path = "../../view/src/exif.rs"]
mod exif;

use crate::Os;

/// The largest file read, and the most memory its pixels may take: jinxed
/// stops a program that asks for more memory than there is, and a machine of
/// 96 MiB has little left.
// shortcut: photos of more than about 3 million pixels keep the icon, until
// the JPEG decoder can make a small picture without all of the large one.
const FILE_MAX: u32 = 3 << 20;
const MEMORY_MAX: u64 = 16 << 20;
/// How many are kept: about 50 KiB each.
const KEPT: usize = 64;
/// Behind what one sees through.
const PAPER: u32 = 0xf4f4f6;

/// A picture that fits in `side` x `side`.
pub struct Small {
    pub w: i32,
    pub h: i32,
    px: Vec<u32>,
}

impl Small {
    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        let seen = Rect::new(x, y, self.w, self.h).intersect(c.clip).intersect(c.bounds());
        for py in seen.y..seen.bottom() {
            let from = ((py - y) * self.w + seen.x - x) as usize;
            let to = (py * c.w + seen.x) as usize;
            c.px[to..to + seen.w as usize].copy_from_slice(&self.px[from..from + seen.w as usize]);
        }
    }
}

/// A file as it was: by its path and its size.
struct Made {
    path: String,
    size: u32,
    /// At each of the sizes asked for; none if it cannot be shown.
    at: Vec<Small>,
}

#[derive(Default)]
pub struct Previews {
    made: Vec<Made>,
}

impl Previews {
    pub fn get(&self, path: &str, size: u32) -> Option<&Vec<Small>> {
        self.made.iter().find(|m| m.path == path && m.size == size).map(|m| &m.at).filter(|at| !at.is_empty())
    }

    /// Makes the first of `wanted` that is not made yet, at each of `sides`:
    /// false if there is nothing to do.
    pub fn step(&mut self, os: &mut impl Os, wanted: &[(String, u32)], sides: &[i32]) -> bool {
        let is = |m: &Made, w: &(String, u32)| m.path == w.0 && m.size == w.1;
        let Some(next) = wanted.iter().find(|w| !self.made.iter().any(|m| is(m, w))) else { return false };
        if self.made.len() >= KEPT {
            // More show than are kept: the others keep their icons.
            let Some(old) = self.made.iter().position(|m| !wanted.iter().any(|w| is(m, w))) else { return false };
            self.made.remove(old);
        }
        let at = make(os, &next.0, next.1, sides).unwrap_or_default();
        self.made.push(Made { path: next.0.clone(), size: next.1, at });
        true
    }
}

fn zeros<T: Clone + Default>(n: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, T::default());
    Some(v)
}

fn make(os: &mut impl Os, path: &str, size: u32, sides: &[i32]) -> Option<Vec<Small>> {
    if size == 0 || size > FILE_MAX {
        return None;
    }
    let file = os.read_at(path, 0, size as usize)?;
    let side = *sides.iter().max()? as u32;
    let i = image::info_filling(&file, side, side).ok()?;
    if i.w as u64 * i.h as u64 * 4 + i.scratch as u64 > MEMORY_MAX {
        return None;
    }
    let mut px = zeros(i.w as usize * i.h as usize)?;
    let mut scratch = zeros(i.scratch)?;
    if i.moving {
        // Its first picture.
        image::next(&file, &i, &mut image::Play::default(), &mut scratch, &mut px).ok()?;
    } else {
        image::decode(&file, &i, &mut scratch, &mut px).ok()?;
    }
    let turns = exif::turns(&file);
    Some(sides.iter().map(|&s| small(&px, i.w as usize, i.h as usize, turns, s as usize)).collect())
}

/// `px` turned, and no larger than `side` x `side`.
fn small(px: &[u32], sw: usize, sh: usize, turns: u8, side: usize) -> Small {
    let most = sw.max(sh);
    let fit = |n: usize| if most <= side { n } else { (n * side / most).max(1) };
    let (w, h) = (fit(sw), fit(sh));
    let at = |x: usize, y: usize| image::average_over(px, sw, image::span(x, w, sw, 0), image::span(y, h, sh, 0), PAPER) & 0xFF_FFFF;
    let (dw, dh) = if turns % 2 == 0 { (w, h) } else { (h, w) };
    let mut out = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        for x in 0..dw {
            out.push(match turns {
                0 => at(x, y),
                1 => at(y, h - 1 - x),
                2 => at(w - 1 - x, h - 1 - y),
                _ => at(w - 1 - y, x),
            });
        }
    }
    Small { w: dw as i32, h: dh as i32, px: out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    /// A BMP of `w` x `h` whose first row is red, the others blue.
    fn bmp(w: u32, h: u32) -> Vec<u8> {
        let row = (w * 3).div_ceil(4) * 4;
        let mut b = b"BM".to_vec();
        for n in [54 + row * h, 0, 54, 40, w, h, 1 | 24 << 16, 0, row * h, 0, 0, 0, 0] {
            b.extend(n.to_le_bytes());
        }
        for y in 0..h {
            // The last row comes first.
            let one: [u8; 3] = if y == h - 1 { [0, 0, 255] } else { [255, 0, 0] };
            let mut line: Vec<u8> = one.repeat(w as usize);
            line.resize(row as usize, 0);
            b.extend(line);
        }
        b
    }

    #[test]
    fn small_copies_of_what_can_be_shown() {
        let mut os = Fake::with(&["/a/", "/a/bad.png=no picture"]);
        for (name, b) in [("one.bmp", bmp(200, 100)), ("tiny.bmp", bmp(3, 2)), ("huge.bmp", bmp(8000, 8000)[..60].to_vec())] {
            os.append(&["/a/", name].concat(), &b).unwrap();
        }
        let mut wanted: Vec<(String, u32)> = ["one.bmp", "tiny.bmp", "huge.bmp", "bad.png", "gone.png"].map(|n| (["/a/", n].concat(), 0)).to_vec();
        for w in &mut wanted {
            w.1 = os.size(&w.0).unwrap_or(9);
        }
        let mut p = Previews::default();
        let mut steps = 0;
        while p.step(&mut os, &wanted, &[96, 20]) {
            steps += 1;
        }
        assert_eq!(steps, 5, "each once, those that fail too");
        let one = p.get(&wanted[0].0, wanted[0].1).unwrap();
        assert_eq!(one.iter().map(|s| (s.w, s.h)).collect::<Vec<_>>(), [(96, 48), (20, 10)]);
        assert_eq!((one[0].px[0] >> 16 > 0x70, one[0].px[96 * 40]), (true, 0xff));
        assert_eq!(p.get(&wanted[1].0, wanted[1].1).unwrap()[0].w, 3, "never larger than it is");
        assert!(wanted[2..].iter().all(|w| p.get(&w.0, w.1).is_none()));
        assert!(p.get(&wanted[0].0, 7).is_none(), "another file by now");
        // Half out of the canvas.
        let mut px = [0; 100];
        one[1].draw(&mut Canvas::new(&mut px, 10, 10), -15, 5);
        assert_eq!((px[0], px[94], px[95]), (0, 0xff, 0));
    }

    #[test]
    fn no_more_are_kept_than_there_is_room_for() {
        let mut os = Fake::with(&["/a/"]);
        let wanted: Vec<(String, u32)> = (0..KEPT + 9).map(|i| (alloc::format!("/a/{i}"), 5)).collect();
        let mut p = Previews::default();
        while p.step(&mut os, &wanted, &[8]) {}
        assert_eq!(p.made.len(), KEPT);
        // Others show now: they take the place of the first.
        assert!(p.step(&mut os, &wanted[KEPT..], &[8]));
        assert_eq!((p.made.len(), p.made.last().unwrap().path.as_str()), (KEPT, wanted[KEPT].0.as_str()));
    }

    #[test]
    fn a_photo_is_turned() {
        // 1 2 3
        // 4 5 6
        let turned = |t| small(&[1, 2, 3, 4, 5, 6].map(|n| n | 0xFF00_0000), 3, 2, t, 9).px;
        assert_eq!(turned(0), [1, 2, 3, 4, 5, 6]);
        assert_eq!(turned(1), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(2), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(3), [3, 6, 2, 5, 1, 4]);
    }
}
