//! The system's icons (/arcane/system/icons), and those of listed programs:
//! pictures with a coverage, drawn at any smaller size.

use crate::gfx::{over, Canvas, Rect};

/// An icon's side, as the files hold it.
pub const ICON: usize = 128;
/// The files: "ICON", then `ICON` x `ICON` pixels of blue, green, red (each
/// already times the coverage) and coverage.
pub const ICON_FILE: usize = 4 + ICON * ICON * 4;

#[derive(Clone, Copy)]
pub struct Icon {
    px: &'static [u32],
}

impl Icon {
    /// The icon in `file`, unpacked into `px`; `None` if it is not one.
    pub fn read(file: &[u8], px: &'static mut [u32]) -> Option<Icon> {
        let body = file.strip_prefix(b"ICON")?;
        if body.len() != ICON * ICON * 4 || px.len() != ICON * ICON {
            return None;
        }
        for (out, b) in px.iter_mut().zip(body.chunks_exact(4)) {
            // Never more colour than coverage, whatever the file says.
            let ch = |i: usize| b[i].min(b[3]) as u32;
            *out = (b[3] as u32) << 24 | ch(2) << 16 | ch(1) << 8 | ch(0);
        }
        Some(Icon { px })
    }

    /// Draws it `size` pixels wide (at most `ICON`) at `x, y`.
    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, size: i32) {
        icon(c, self.px, ICON, Rect::new(x, y, size, size));
    }
}

/// Draws `from`, `n` x `n` premultiplied pixels, in the square `r` (no wider
/// than that when it is to look good).
pub fn icon(c: &mut Canvas, from: &[u32], n: usize, r: Rect) {
    let size = r.w.max(1) as usize;
    let area = Rect::new(r.x, r.y, r.w, r.w).intersect(c.clip());
    if area.is_empty() {
        return;
    }
    let mut cols = [(0, 0); ICON];
    for (px, col) in (area.x..area.right()).zip(&mut cols) {
        *col = crate::image::span((px - r.x) as usize, size, n, 0);
    }
    // One over how many pixels are in a box: they are the same size, or
    // nearly.
    let (mut boxed, mut part) = (0, 0);
    const TWO: u64 = 0x0000_00FF_0000_00FF;
    for py in area.y..area.bottom() {
        let (y0, y1) = crate::image::span((py - r.y) as usize, size, n, 0);
        let row = &mut c.row_mut(py)[area.x as usize..area.right() as usize];
        for (i, out) in row.iter_mut().enumerate() {
            let (x0, x1) = cols.get(i).copied().unwrap_or_else(|| crate::image::span(i + (area.x - r.x) as usize, size, n, 0));
            // Blue and red, green and the coverage.
            let (mut br, mut ga) = (0u64, 0u64);
            for sy in y0..y1 {
                for &p in &from[sy * n + x0..sy * n + x1] {
                    let p = p as u64;
                    br += (p | p << 16) & TWO;
                    ga += (p >> 8 | p << 8) & TWO;
                }
            }
            let count = ((x1 - x0) * (y1 - y0)) as u64;
            if count != boxed {
                (boxed, part) = (count, (1u64 << 32) / count + 1);
            }
            let of = |sum: u64| ((sum & 0xFFFF_FFFF) * part >> 32) as u32;
            *out = over(of(ga >> 32) << 24 | of(br >> 32) << 16 | of(ga) << 8 | of(br), *out);
        }
    }
}

#[cfg(test)]
mod tests;
