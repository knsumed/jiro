//! arcane's own pictures, in two colours on near-black: a grey picture
//! (jinxed/assets/*.grey, drawn by tools/make-assets.js as the mockups
//! login-simple.html and desktop-simple.html do) put through an ordered
//! (Bayer 8x8) dither onto three colours: the background, the accent and
//! sand, in square dots of a few pixels.

use crate::gfx::{Canvas, Color, Rect};

/// The ramp's dark and light ends; the accent is the middle.
pub const BG: Color = 0x232323;
pub const SAND: Color = 0xc9b98f;

/// The login's picture and the default wallpaper: width and height (u16
/// LE each), then a zlib stream of a byte a pixel.
pub const LOGIN: &[u8] = include_bytes!("../../assets/login-arcane.grey");
pub const WALL: &[u8] = include_bytes!("../../assets/wall-arcane.grey");

const BAYER: [u8; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54,
    22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29,
    53, 21,
];

/// A grey picture, a byte a pixel, row after row.
#[derive(Clone, Copy)]
pub struct Grey<'a> {
    pub w: usize,
    pub h: usize,
    pub px: &'a [u8],
}

/// The width and height of the picture in `file`.
pub fn size(file: &[u8]) -> (usize, usize) {
    match file {
        [a, b, c, d, ..] => (u16::from_le_bytes([*a, *b]) as usize, u16::from_le_bytes([*c, *d]) as usize),
        _ => (0, 0),
    }
}

/// Unpacks `file` into `out`, which holds at least its width x height.
pub fn unpack<'a>(file: &[u8], out: &'a mut [u8]) -> Option<Grey<'a>> {
    let (w, h) = size(file);
    let out = out.get_mut(..w * h)?;
    let n = crate::image::inflate::zlib(file[4..].iter().copied(), out).ok()?;
    (n == w * h && n > 0).then_some(Grey { w, h, px: out })
}

/// The dots' size on a screen `w` pixels wide: 3 at 1280, as the mockups'
/// at 1440.
pub fn dot(w: i32) -> i32 {
    ((w + 240) / 480).max(1)
}

/// The ramp's colour (0, 1 or 2) a grey gets at dot `x, y`.
pub fn level(grey: u8, x: i32, y: i32) -> usize {
    let b = BAYER[((y & 7) * 8 + (x & 7)) as usize] as u32;
    ((grey as u32 * 256 + (2 * b + 1) * 255) / (255 * 128)).min(2) as usize
}

/// The ramp in the accent now.
pub fn ramp() -> [Color; 3] {
    [BG, crate::appearance::accent(), SAND]
}

/// `g` drawn to cover `r` (cut to its shape, centred), in dots of `dot`
/// pixels, inside the canvas's clip.
pub fn paint(c: &mut Canvas, g: Grey, r: Rect, dot: i32, ramp: [Color; 3]) {
    let clip = c.clip().intersect(r);
    if clip.is_empty() || g.w == 0 || g.h == 0 || dot <= 0 {
        return;
    }
    let (gw, gh, rw, rh) = (g.w as i64, g.h as i64, r.w as i64, r.h as i64);
    let (dw, dh) = if rw * gh >= rh * gw { (rw, (rw * gh / gw).max(1)) } else { ((rh * gw / gh).max(1), rh) };
    let (ox, oy) = ((rw - dw) / 2, (rh - dh) / 2);
    let mut y = clip.y;
    while y < clip.bottom() {
        let dy = (y - r.y) / dot;
        let rows = (r.y + (dy + 1) * dot).min(clip.bottom()) - y;
        let sy = ((((dy * dot + dot / 2) as i64 - oy) * gh / dh).clamp(0, gh - 1)) as usize;
        let line = &g.px[sy * g.w..(sy + 1) * g.w];
        let mut x = clip.x;
        while x < clip.right() {
            let dx = (x - r.x) / dot;
            let cols = (r.x + (dx + 1) * dot).min(clip.right()) - x;
            let sx = ((((dx * dot + dot / 2) as i64 - ox) * gw / dw).clamp(0, gw - 1)) as usize;
            c.fill(Rect::new(x, y, cols, rows), ramp[level(line[sx], dx, dy)]);
            x += cols;
        }
        y += rows;
    }
}

#[cfg(test)]
mod tests;
