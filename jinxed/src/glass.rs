//! Liquid glass, in integers: what is behind a pane is frosted, bent at its
//! rim as a thick lens would bend it (Snell's law, a little more for blue
//! than for red), tinted, and lit from the top left. The look is that of
//! the mock-up's shader; here the processor draws it.
//!
//! A pane reads only what is under itself: to draw a part of it, all of
//! what is under it must be in the canvas (`Desktop::grow` sees to that).

use crate::gfx::{blend, isqrt, Canvas, Color, Rect};

/// The frosted copy of what is behind has one pixel for `CELL` x `CELL`.
const CELL: i32 = 4;
/// Steps of the rim's profile, from the edge to where the pane is flat.
const STEPS: usize = 64;
/// 1.0 in the profile's arithmetic.
const F: i64 = 1 << 12;

#[derive(Clone, Copy, Debug)]
pub struct Pane {
    pub r: Rect,
    pub radius: i32,
    /// How wide the bent rim is, and how thick the glass (pixels).
    pub bezel: i32,
    pub depth: i32,
    /// How frosted it is: passes over the small copy.
    pub soft: usize,
    pub tint: Color,
    pub opacity: u8,
    /// The brightness of the lit rim, out of 256.
    pub light: i32,
}

/// Room for the frosted copy of what is behind a pane.
pub struct Scratch {
    small: &'static mut [Color],
    tmp: &'static mut [Color],
}

/// Pixels `Scratch::new` needs for panes up to `w` x `h`.
pub const fn scratch_len(w: i32, h: i32) -> usize {
    2 * ((w / CELL + 1) * (h / CELL + 1)) as usize
}

impl Scratch {
    pub fn new(px: &'static mut [Color]) -> Scratch {
        let (small, tmp) = px.split_at_mut(px.len() / 2);
        Scratch { small, tmp }
    }
}

/// The rim at one distance from the edge.
#[derive(Clone, Copy, Default)]
struct Bend {
    /// Where red, green and blue come from: 1/16 pixels along the outward
    /// normal (negative: from further inside).
    off: [i32; 3],
    /// Out of 256: how much it mirrors, and how much light it holds.
    mirror: i32,
    glow: i32,
}

/// The rim's profile is a squircle's shoulder: steep at the edge, flat
/// `bezel` pixels in.
fn profile(p: &Pane) -> [Bend; STEPS + 1] {
    let root = |v: i64| isqrt((v.max(0) * F) as u64) as i64;
    core::array::from_fn(|i| {
        let k = F * (STEPS - i) as i64 / STEPS as i64;
        let k3 = k * k / F * k / F;
        let k4 = k3 * k / F;
        let body = (F - k4).max(1);
        let half = root(body);
        let height = root(half);
        let slope = (k3 * F / (half * height / F).max(1)).min(6 * F) * p.depth as i64 / p.bezel.max(1) as i64;
        let len = isqrt((F * F + slope * slope) as u64) as i64;
        let (nz, nx) = (F * F / len, slope * F / len);
        let thick = p.depth as i64 * 16 * (35 * F + 65 * height) * 19 / (1000 * F);
        let bent = |ior: i64| {
            let eta = F * 100 / ior;
            let cos = root(F - eta * eta / F * (F - nz * nz / F) / F);
            let along = eta * nz / F - cos;
            let down = eta - along * nz / F;
            (along * nx / F * thick / down.max(F * 15 / 100)) as i32
        };
        Bend {
            off: [bent(145), bent(150), bent(155)],
            mirror: ((F - nz) * (F - nz) / F * 140 / F) as i32,
            glow: (k4 * 256 / F) as i32,
        }
    })
}

/// How far a point is outside a round-cornered box, and which way is out.
/// Everything in 1/16 pixels, the direction out of 256.
struct Shape {
    cx: i32,
    cy: i32,
    hx: i32,
    hy: i32,
    r: i32,
}

impl Shape {
    fn new(r: Rect, radius: i32) -> Shape {
        let radius = radius.clamp(0, r.w.min(r.h) / 2);
        Shape { cx: r.x * 16 + r.w * 8, cy: r.y * 16 + r.h * 8, hx: (r.w * 8 - radius * 16), hy: (r.h * 8 - radius * 16), r: radius * 16 }
    }

    fn at(&self, x: i32, y: i32) -> (i32, i32, i32) {
        let (px, py) = (x * 16 + 8 - self.cx, y * 16 + 8 - self.cy);
        let (qx, qy) = (px.abs() - self.hx, py.abs() - self.hy);
        let (sx, sy) = (px.signum(), py.signum());
        if qx > 0 && qy > 0 {
            let len = isqrt((qx as i64 * qx as i64 + qy as i64 * qy as i64) as u64).max(1) as i32;
            (len - self.r, sx * qx * 256 / len, sy * qy * 256 / len)
        } else if qx > qy {
            (qx - self.r, sx * 256, 0)
        } else {
            (qy - self.r, 0, sy * 256)
        }
    }
}

/// `a` and `b` mixed, `t`/16 of `b`.
#[inline(always)]
fn mix(a: Color, b: Color, t: u32) -> Color {
    let rb = ((a & 0xFF00FF) * (16 - t) + (b & 0xFF00FF) * t) >> 4 & 0xFF00FF;
    let g = ((a & 0xFF00) * (16 - t) + (b & 0xFF00) * t) >> 4 & 0xFF00;
    rb | g
}

/// The frosted copy: `w` x `h` cells of what was under `area`.
struct Frost<'a> {
    px: &'a [Color],
    w: i32,
    h: i32,
}

impl Frost<'_> {
    /// The colour at a point of the area, in 1/16 pixels.
    #[inline(always)]
    fn at(&self, x: i32, y: i32) -> Color {
        let sx = (x - 8 * CELL).clamp(0, (self.w - 1) * 16 * CELL);
        let sy = (y - 8 * CELL).clamp(0, (self.h - 1) * 16 * CELL);
        let (x0, y0) = (sx / (16 * CELL), sy / (16 * CELL));
        let (fx, fy) = ((sx % (16 * CELL) / CELL) as u32, (sy % (16 * CELL) / CELL) as u32);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let p = |x: i32, y: i32| self.px[(y * self.w + x) as usize];
        mix(mix(p(x0, y0), p(x1, y0), fx), mix(p(x0, y1), p(x1, y1), fx), fy)
    }
}

/// Averages what is under `area` into cells, softens, saturates and tints
/// them. `None` if the scratch is too small.
fn frost<'a>(c: &Canvas, area: Rect, p: &Pane, s: &'a mut Scratch) -> Option<Frost<'a>> {
    let (w, h) = ((area.w + CELL - 1) / CELL, (area.h + CELL - 1) / CELL);
    let n = (w as i64 * h as i64) as usize;
    let small = s.small.get_mut(..n)?;
    let tmp = s.tmp.get_mut(..n)?;
    // The last cells are not whole: nothing past `area` is read.
    let seen = area.intersect(c.bounds());
    if seen.is_empty() {
        return None;
    }
    for cy in 0..h {
        let row = &mut small[(cy * w) as usize..((cy + 1) * w) as usize];
        for (cx, out) in row.iter_mut().enumerate() {
            let (mut rb, mut g) = (0u32, 0u32);
            for y in 0..CELL {
                let line = c.row((area.y + cy * CELL + y).clamp(seen.y, seen.bottom() - 1));
                let x = area.x + cx as i32 * CELL;
                let mut add = |p: Color| {
                    rb += p & 0xFF00FF;
                    g += p >> 8 & 0xFF;
                };
                match line.get(x.max(0) as usize..(x + CELL).max(0) as usize) {
                    Some(px) if x >= seen.x && x + CELL <= seen.right() => px.iter().for_each(|&p| add(p)),
                    _ => (0..CELL).for_each(|k| add(line[(x + k).clamp(seen.x, seen.right() - 1) as usize])),
                }
            }
            let n = (CELL * CELL) as u32;
            *out = (rb >> 16) / n << 16 | (g / n) << 8 | (rb & 0xFFFF) / n;
        }
    }
    // 1 2 1 along the rows, then along the columns.
    let soft = |a: Color, b: Color, c: Color| {
        let rb = ((a & 0xFF00FF) + 2 * (b & 0xFF00FF) + (c & 0xFF00FF) + 0x20002) >> 2 & 0xFF00FF;
        let g = ((a & 0xFF00) + 2 * (b & 0xFF00) + (c & 0xFF00) + 0x200) >> 2 & 0xFF00;
        rb | g
    };
    let (wu, hu) = (w as usize, h as usize);
    for _ in 0..p.soft {
        for (from, to) in small.chunks_exact(wu).zip(tmp.chunks_exact_mut(wu)) {
            for x in 0..wu {
                to[x] = soft(from[x.saturating_sub(1)], from[x], from[(x + 1).min(wu - 1)]);
            }
        }
        for y in 0..hu {
            let (up, down) = (y.saturating_sub(1) * wu, (y + 1).min(hu - 1) * wu);
            for x in 0..wu {
                small[y * wu + x] = soft(tmp[up + x], tmp[y * wu + x], tmp[down + x]);
            }
        }
    }
    for px in small.iter_mut() {
        let ch = |s: u32| (*px >> s & 0xFF) as i32;
        let grey = (54 * ch(16) + 183 * ch(8) + 19 * ch(0)) >> 8;
        let vivid = |v: i32| (grey + (v - grey) * 312 / 256).clamp(0, 255) as u32;
        *px = blend(vivid(ch(16)) << 16 | vivid(ch(8)) << 8 | vivid(ch(0)), p.tint, p.opacity);
    }
    Some(Frost { px: small, w, h })
}

/// Draws the part of `p` that is in `area` (all of it, or what shows of a
/// pane that goes on under something else), inside the canvas's clip.
pub fn pane(c: &mut Canvas, area: Rect, p: &Pane, s: &mut Scratch) {
    let clip = c.clip().intersect(area);
    if clip.is_empty() || p.r.is_empty() {
        return;
    }
    let bezel = p.bezel.clamp(1, (p.r.w.min(p.r.h) / 2).max(1));
    let p = &Pane { bezel, ..*p };
    let Some(f) = frost(c, area, p, s) else {
        c.fill_alpha(clip, p.tint, p.opacity.max(160));
        return;
    };
    let bends = profile(p);
    let shape = Shape::new(p.r, p.radius);
    let flat = p.bezel.max(p.radius.min(p.r.w.min(p.r.h) / 2));
    for y in clip.y..clip.bottom() {
        // The pixels of this row past the rim are only frosted.
        let (mut from, mut to) = (clip.right(), clip.right());
        if y >= p.r.y + p.bezel && y < p.r.bottom() - p.bezel {
            let straight = y >= p.r.y + p.radius && y < p.r.bottom() - p.radius;
            let side = if straight { p.bezel } else { flat };
            from = (p.r.x + side).clamp(clip.x, clip.right());
            to = (p.r.right() - side).clamp(from, clip.right());
        }
        let ly = (y - area.y) * 16 + 8;
        for x in (clip.x..from).chain(to..clip.right()) {
            rim(c, &f, &bends, &shape, p, area, x, y);
        }
        let row = c.row_mut(y);
        for (x, out) in (from..to).zip(&mut row[from as usize..to as usize]) {
            *out = f.at((x - area.x) * 16 + 8, ly);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rim(c: &mut Canvas, f: &Frost, bends: &[Bend; STEPS + 1], shape: &Shape, p: &Pane, area: Rect, x: i32, y: i32) {
    let (d, gx, gy) = shape.at(x, y);
    let cover = (8 - d).clamp(0, 16);
    if cover == 0 {
        return;
    }
    let (lx, ly) = ((x - area.x) * 16 + 8, (y - area.y) * 16 + 8);
    let step = (-d).max(0) as usize * STEPS / (p.bezel as usize * 16);
    let b = &bends[step.min(STEPS)];
    let from = |off: i32| f.at(lx + off * gx / 256, ly + off * gy / 256);
    let mut col = if step >= STEPS {
        from(0)
    } else {
        from(b.off[0]) & 0xFF0000 | from(b.off[1]) & 0xFF00 | from(b.off[2]) & 0xFF
    };
    if b.mirror > 0 {
        let m = from(-(20 + p.depth) * 16);
        let bright = |s: u32| ((m >> s & 0xFF) * 5 / 4 + 15).min(255) << s;
        col = blend(col, bright(16) | bright(8) | bright(0), b.mirror.min(255) as u8);
    }
    // The light comes from the top left, and leaves an echo opposite.
    let side = -(gx * 141 + gy * 213) / 256;
    let (lit, echo) = (side.max(0), (-side).max(0));
    let line = (256 - ((d + 18).abs() - 3).max(0) * 256 / 35).clamp(0, 256);
    let shine = line * (26 + 243 * lit / 256 * lit / 256 + 141 * echo / 256 * echo / 256 * echo / 256) / 256
        + b.glow * (41 * lit + 18 * echo) / 65536;
    let add = shine * p.light / 256 - b.glow * (256 - side.abs()) * 26 / 65536;
    let light = |s: u32| (((col >> s & 0xFF) as i32 + add).clamp(0, 255) as u32) << s;
    let col = light(16) | light(8) | light(0);
    let out = &mut c.row_mut(y)[x as usize];
    *out = if cover == 16 { col } else { mix(*out, col, cover as u32) };
}

/// How far a shadow goes, and how far below its pane it lies.
pub const SHADOW: i32 = 26;
const SHADOW_Y: i32 = 6;

/// The soft shadow round `r`, only outside of it; `dark` out of 255.
pub fn shadow(c: &mut Canvas, r: Rect, radius: i32, dark: i32) {
    let shape = Shape::new(r, radius);
    let low = Shape::new(r.offset(0, SHADOW_Y), radius);
    let all = r.inset(-SHADOW).union(r.offset(0, SHADOW_Y).inset(-SHADOW)).intersect(c.clip());
    for y in all.y..all.bottom() {
        // Nothing to darken inside the pane.
        let inside = if y >= r.y + radius && y < r.bottom() - radius {
            (r.x, r.right())
        } else if y >= r.y && y < r.bottom() {
            (r.x + radius, r.right() - radius)
        } else {
            (all.right(), all.right())
        };
        let from = inside.0.clamp(all.x, all.right());
        let to = inside.1.clamp(from, all.right());
        for x in (all.x..from).chain(to..all.right()) {
            if shape.at(x, y).0 <= -8 {
                continue;
            }
            let q = SHADOW * 16 - low.at(x, y).0.max(0);
            if q > 0 {
                let a = dark * q / (SHADOW * 16) * q / (SHADOW * 16);
                let out = &mut c.row_mut(y)[x as usize];
                *out = blend(*out, 0, a.clamp(0, 255) as u8);
            }
        }
    }
}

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
    for py in area.y..area.bottom() {
        let (y0, y1) = crate::image::span((py - r.y) as usize, size, n, 0);
        let row = c.row_mut(py);
        for px in area.x..area.right() {
            let (x0, x1) = crate::image::span((px - r.x) as usize, size, n, 0);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for &p in &from[sy * n + x0..sy * n + x1] {
                    for (k, s) in sum.iter_mut().enumerate() {
                        *s += p >> (8 * k) & 0xFF;
                    }
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as u32;
            let bare = 255 - sum[3] / n;
            let out = &mut row[px as usize];
            let ch = |k: usize| (sum[k] / n + ((*out >> (8 * k) & 0xFF) * bare + 127) / 255).min(255) << (8 * k);
            *out = ch(2) | ch(1) | ch(0);
        }
    }
}

#[cfg(test)]
mod tests;
