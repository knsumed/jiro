//! The neko look for apps: letters and colours (`glass`), buttons and
//! the system's icons.

use alloc::vec::Vec;

use crate::{Button, Canvas, Rect};

pub use crate::glass::*;

pub(crate) fn button(c: &mut Canvas, r: Rect, label: &str, kind: Button, accent: u32) {
    match kind {
        Button::Main => c.fill(r, accent),
        Button::Plain => c.fill_alpha(r, 0xffffff, 44),
        Button::Off => c.fill_alpha(r, 0xffffff, 16),
    }
    centred(c, r, &fit(label, r.w - 8), match kind {
        Button::Main => mac::on(accent),
        Button::Plain => mac::TEXT,
        Button::Off => mac::OFF,
    });
}

/// `p`, times its coverage already, over `back`, clear (0xFF in its top byte) or not.
pub fn over(p: u32, back: u32) -> u32 {
    let bare = 255 - (p >> 24);
    let ch = |k: u32| ((p >> k & 0xFF) + ((back >> k & 0xFF) * bare + 127) / 255).min(255) << k;
    ((back >> 24) * bare + 127) / 255 << 24 | ch(16) | ch(8) | ch(0)
}

/// One of the system's icons at one size, each colour already times the
/// coverage.
pub struct Picture {
    size: i32,
    px: Vec<u32>,
}

const SIDE: usize = 128;

impl Picture {
    /// `name` ("files") at each of `sizes`, if the system has it.
    pub fn load(name: &str, sizes: &[usize]) -> Option<Vec<Picture>> {
        let mut file = Vec::new();
        if !jrt::sys::read_file(&alloc::format!("/arcane/system/icons/{name}.icon"), &mut file) {
            return None;
        }
        let body = file.strip_prefix(b"ICON").filter(|b| b.len() == SIDE * SIDE * 4)?;
        Some(sizes.iter().map(|&n| Picture::small(body, n.clamp(1, SIDE))).collect())
    }

    /// Each pixel is the middle of the ones it stands for.
    fn small(body: &[u8], n: usize) -> Picture {
        let mut px = Vec::with_capacity(n * n);
        let span = |i: usize| (i * SIDE / n, ((i + 1) * SIDE).div_ceil(n));
        for y in 0..n {
            for x in 0..n {
                let ((x0, x1), (y0, y1)) = (span(x), span(y));
                let mut sum = [0u32; 4];
                for sy in y0..y1 {
                    for b in body[(sy * SIDE + x0) * 4..(sy * SIDE + x1) * 4].chunks_exact(4) {
                        for (s, v) in sum.iter_mut().zip(b) {
                            *s += *v as u32;
                        }
                    }
                }
                let count = ((x1 - x0) * (y1 - y0)) as u32;
                px.push(u32::from_le_bytes(sum.map(|s| (s / count) as u8)));
            }
        }
        Picture { size: n as i32, px }
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        let seen = Rect::new(x, y, self.size, self.size).intersect(c.clip).intersect(c.bounds());
        for py in seen.y..seen.bottom() {
            for px in seen.x..seen.right() {
                let out = &mut c.px[(py * c.w + px) as usize];
                *out = over(self.px[((py - y) * self.size + px - x) as usize], *out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_picture_keeps_its_colours() {
        let body: Vec<u8> = (0..SIDE * SIDE).flat_map(|_| [10, 20, 30, 128]).collect();
        let p = Picture::small(&body, 20);
        assert_eq!((p.px.len(), p.px[0]), (400, 0x801e140a));
        let mut px = [0xffffff; 100];
        // Half out of the canvas.
        p.draw(&mut Canvas::new(&mut px, 10, 10), -15, 5);
        assert_eq!((px[0], px[99]), (0xffffff, 0xffffff));
        assert_eq!(px[50], 0x9d9389);
        // Over nothing, half of nothing still shows.
        px[50] = 0xFF00_0000;
        p.draw(&mut Canvas::new(&mut px, 10, 10), -15, 5);
        assert_eq!(px[50], 0x7f1e140a);
    }
}
