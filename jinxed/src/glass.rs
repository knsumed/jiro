//! Liquid glass, in integers: what is behind a pane is frosted, bent at its
//! rim as a thick lens would bend it (Snell's law, a little more for blue
//! than for red), tinted, and lit from the top left. The look is that of
//! the mock-up's shader; here the processor draws it.
//!
//! A pane reads only what is under itself: to draw a part of it, all of
//! what is under it must be in the canvas (`Desktop::grow` sees to that).

use crate::gfx::{apart, blend, isqrt, lighten, over, scale_add, two, Canvas, Color, Rect, Two, G2, RB2};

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

/// Room for the frosted copy of what is behind a pane, and for lines of it.
pub struct Scratch {
    px: &'static mut [Color],
}

/// Lines of cells a pane is drawn from at once: a colour of the rim's each,
/// and what it mirrors.
const LINES: usize = 4;

/// Pixels `Scratch::new` needs for panes up to `w` x `h`.
pub const fn scratch_len(w: i32, h: i32) -> usize {
    (2 * (h / CELL + 1) as usize + LINES) * (w / CELL + 1) as usize
}

impl Scratch {
    pub fn new(px: &'static mut [Color]) -> Scratch {
        Scratch { px }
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
            let len = ((qx * qx + qy * qy) as u32).isqrt().max(1) as i32;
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

/// Where a point of the area, in 1/16 pixels, is among `n` cells: between
/// which two, and how near the second (of 16).
#[inline(always)]
fn place(v: i32, n: i32) -> (usize, usize, u32) {
    let s = (v - 8 * CELL).clamp(0, (n - 1) * 16 * CELL);
    let a = s / (16 * CELL);
    (a as usize, (a + 1).min(n - 1) as usize, (s % (16 * CELL) / CELL) as u32)
}

/// The frosted copy: `w` x `h` cells of what was under `area`.
struct Frost<'a> {
    px: &'a [Color],
    w: i32,
    h: i32,
}

impl Frost<'_> {
    /// The colour at a point of the area, in 1/16 pixels.
    fn at(&self, x: i32, y: i32) -> Color {
        let ((x0, x1, fx), (y0, y1, fy)) = (place(x, self.w), place(y, self.h));
        let p = |x: usize, y: usize| self.px[y * self.w as usize + x];
        mix(mix(p(x0, y0), p(x0, y1), fy), mix(p(x1, y0), p(x1, y1), fy), fx)
    }

    /// The cells' colours along the area's line `y` (1/16 pixels).
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.page_glass")]
    fn line(&self, y: i32, out: &mut [Color]) {
        let (y0, y1, f) = place(y, self.h);
        let row = |y: usize| &self.px[y * self.w as usize..][..self.w as usize];
        let ((out, last), (a, a1), (b, b1)) = (out.as_chunks_mut::<2>(), row(y0).as_chunks::<2>(), row(y1).as_chunks::<2>());
        let (t, s) = (f as Two, 16 - f as Two);
        for ((out, a), b) in out.iter_mut().zip(a).zip(b) {
            let (a, b) = (two(a), two(b));
            *out = apart(((a & RB2) * s + (b & RB2) * t) >> 4 & RB2 | ((a & G2) * s + (b & G2) * t) >> 4 & G2);
        }
        for ((out, &a), &b) in last.iter_mut().zip(a1).zip(b1) {
            *out = mix(a, b, f);
        }
    }
}

/// `line`'s colours for the area's pixels from `x` on, each given to `put`
/// with what is in `out`: as `Frost::at`, a pixel after the other.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_spread")]
fn spread(line: &[Color], x: i32, out: &mut [Color], put: impl Fn(&mut Color, Color)) {
    const HALF: i32 = CELL / 2;
    // Before the first cell's middle, and past the last one's.
    let first = ((HALF - x).max(0) as usize).min(out.len());
    let (head, out) = out.split_at_mut(first);
    head.iter_mut().for_each(|o| put(o, line[0]));
    let mut x = x + first as i32 - HALF;
    let mut out = out;
    while !out.is_empty() {
        let (m, j) = ((x / CELL) as usize, x % CELL);
        let Some(&[a, b]) = line.get(m..m + 2) else {
            let last = line[line.len() - 1];
            out.iter_mut().for_each(|o| put(o, last));
            return;
        };
        let n = ((CELL - j) as usize).min(out.len());
        let (now, rest) = out.split_at_mut(n);
        // Both parts of the pixel times 16; what is added wraps where it is
        // less than nothing, and comes out right in the sum.
        let (a, b) = ([a & 0xFF00FF, a & 0xFF00], [b & 0xFF00FF, b & 0xFF00]);
        let step = |k: usize| b[k].wrapping_sub(a[k]);
        let start = |k: usize| (a[k] << 4).wrapping_add(step(k).wrapping_mul(2 + 4 * j as u32));
        let (mut rb, mut g) = (start(0), start(1));
        if let [o0, o1, o2, o3] = now {
            // Two at once, and then the two after them.
            let pair = |k: usize, at: u32| (at as Two).wrapping_add(((at.wrapping_add(step(k) << 2)) as Two) << 32);
            let on = |k: usize, v: Two| {
                let n = (step(k) << 3) as i32 as i64 as Two;
                v.wrapping_add(n).wrapping_add(n << 32)
            };
            let (rb, g) = (pair(0, rb), pair(1, g));
            let [c0, c1] = apart(rb >> 4 & RB2 | g >> 4 & G2);
            let [c2, c3] = apart(on(0, rb) >> 4 & RB2 | on(1, g) >> 4 & G2);
            put(o0, c0);
            put(o1, c1);
            put(o2, c2);
            put(o3, c3);
            (x, out) = (x + CELL, rest);
            continue;
        }
        for o in now {
            put(o, rb >> 4 & 0xFF00FF | g >> 4 & 0xFF00);
            rb = rb.wrapping_add(step(0) << 2);
            g = g.wrapping_add(step(1) << 2);
        }
        (x, out) = (x + n as i32, rest);
    }
}

/// `lines`' pixels from `x` on, averaged into cells: none but those `seen`.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_glass")]
fn mean(cells: &mut [Color], lines: [&[Color]; CELL as usize], x: i32, seen: Rect) {
    for (x, out) in (x..).step_by(CELL as usize).zip(cells) {
        // Two pixels at a time: red and blue of both, and green.
        let (mut rb, mut g) = (0u64, 0u64);
        for line in lines {
            let px: [Color; CELL as usize] = match line.get(x.max(0) as usize..).and_then(|l| l.first_chunk()) {
                Some(px) if x >= seen.x && x + CELL <= seen.right() => *px,
                _ => core::array::from_fn(|k| line[(x + k as i32).clamp(seen.x, seen.right() - 1) as usize]),
            };
            for px in [two(&[px[0], px[1]]), two(&[px[2], px[3]])] {
                rb += px & RB2;
                g += px >> 8 & RB2;
            }
        }
        let (rb, g) = ((rb + (rb >> 32)) as u32, (g + (g >> 32)) as u32);
        // Of CELL * CELL pixels.
        *out = rb >> 4 & 0xFF00FF | (g >> 4 & 0xFF) << 8;
    }
}

/// More vivid, then tinted.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_glass")]
fn stain(cells: &mut [Color], tint: Color, opacity: u8) {
    for px in cells {
        let ch = |s: u32| (*px >> s & 0xFF) as i32;
        let grey = (54 * ch(16) + 183 * ch(8) + 19 * ch(0)) >> 8;
        let vivid = |v: i32| (grey + (v - grey) * 312 / 256).clamp(0, 255) as u32;
        *px = blend(vivid(ch(16)) << 16 | vivid(ch(8)) << 8 | vivid(ch(0)), tint, opacity);
    }
}

/// Averages what is under `area` into cells, softens, saturates and tints
/// them. `None` if the scratch is too small.
fn frost<'a>(c: &Canvas, area: Rect, p: &Pane, s: &'a mut Scratch) -> Option<(Frost<'a>, &'a mut [Color])> {
    let (w, h) = ((area.w + CELL - 1) / CELL, (area.h + CELL - 1) / CELL);
    let n = (w as i64 * h as i64) as usize;
    let (small, rest) = s.px.split_at_mut_checked(n)?;
    let (tmp, lines) = rest.split_at_mut_checked(n)?;
    let lines = lines.get_mut(..LINES * w as usize)?;
    // The last cells are not whole: nothing past `area` is read.
    let seen = area.intersect(c.bounds());
    if seen.is_empty() {
        return None;
    }
    for cy in 0..h {
        let row = &mut small[(cy * w) as usize..((cy + 1) * w) as usize];
        let lines: [&[Color]; CELL as usize] = core::array::from_fn(|y| c.row((area.y + cy * CELL + y as i32).clamp(seen.y, seen.bottom() - 1)));
        mean(row, lines, area.x, seen);
    }
    // 1 2 1 along the rows, then along the columns.
    #[inline(always)]
    fn soft(a: Color, b: Color, c: Color) -> Color {
        let rb = ((a & 0xFF00FF) + 2 * (b & 0xFF00FF) + (c & 0xFF00FF) + 0x20002) >> 2 & 0xFF00FF;
        let g = ((a & 0xFF00) + 2 * (b & 0xFF00) + (c & 0xFF00) + 0x200) >> 2 & 0xFF00;
        rb | g
    }
    /// `to`: a line from those before, at and after it, two cells at a time.
    #[inline(never)]
    #[cfg_attr(target_os = "none", link_section = ".text.page_glass")]
    fn soft_line(to: &mut [Color], a: &[Color], b: &[Color], c: &[Color]) {
        let n = to.len();
        let ((to, last), (a2, _), (b2, _), (c2, _)) = (to.as_chunks_mut::<2>(), a.as_chunks::<2>(), b.as_chunks::<2>(), c.as_chunks::<2>());
        for (((to, a), b), c) in to.iter_mut().zip(a2).zip(b2).zip(c2) {
            let (a, b, c) = (two(a), two(b), two(c));
            let rb = ((a & RB2) + 2 * (b & RB2) + (c & RB2) + 0x0002_0002_0002_0002) >> 2 & RB2;
            let g = ((a & G2) + 2 * (b & G2) + (c & G2) + 0x0000_0200_0000_0200) >> 2 & G2;
            *to = apart(rb | g);
        }
        if let [last] = last {
            *last = soft(a[n - 1], b[n - 1], c[n - 1]);
        }
    }
    let (wu, hu) = (w as usize, h as usize);
    for _ in 0..p.soft {
        for (from, to) in small.chunks_exact(wu).zip(tmp.chunks_exact_mut(wu)) {
            to[0] = soft(from[0], from[0], from[1.min(wu - 1)]);
            to[wu - 1] = soft(from[wu.max(2) - 2], from[wu - 1], from[wu - 1]);
            if wu > 2 {
                soft_line(&mut to[1..wu - 1], &from[..wu - 2], &from[1..wu - 1], &from[2..]);
            }
        }
        for (y, out) in small.chunks_exact_mut(wu).enumerate() {
            let row = |y: usize| &tmp[y * wu..][..wu];
            soft_line(out, row(y.saturating_sub(1)), row(y), row((y + 1).min(hu - 1)));
        }
    }
    stain(small, p.tint, p.opacity);
    Some((Frost { px: small, w, h }, lines))
}

/// Draws the part of `p` that is in `area` (all of it, or what shows of a
/// pane that goes on under something else), inside the canvas's clip.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_pane")]
pub fn pane(c: &mut Canvas, area: Rect, p: &Pane, s: &mut Scratch) {
    let clip = c.clip().intersect(area);
    if clip.is_empty() || p.r.is_empty() {
        return;
    }
    let bezel = p.bezel.clamp(1, (p.r.w.min(p.r.h) / 2).max(1));
    let p = &Pane { bezel, ..*p };
    let Some((f, lines)) = frost(c, area, p, s) else {
        c.fill_alpha(clip, p.tint, p.opacity.max(160));
        return;
    };
    let bends = profile(p);
    let shape = Shape::new(p.r, p.radius);
    // So far from a side, all that bends does it towards another one.
    let deep = p.bezel.max(p.radius.min(p.r.w.min(p.r.h) / 2));
    let within = |side: i32| {
        let from = (p.r.x + side).clamp(clip.x, clip.right());
        (from, (p.r.right() - side).clamp(from, clip.right()))
    };
    let cells = f.w as usize;
    // Along a straight side the rim is the same on every line.
    let mut sides = [const { [const { None }; 32] }; 2];
    for (side, gx) in sides.iter_mut().zip([-256, 256]) {
        for (d, t) in (0..p.bezel).zip(side) {
            *t = tone(&bends, p, -(d * 16 + 8), gx, 0);
        }
    }
    for y in clip.y..clip.bottom() {
        let up = y - p.r.y < p.r.bottom() - 1 - y;
        let edge = (y - p.r.y).min(p.r.bottom() - 1 - y);
        let (from, to) = within(if edge >= deep { p.bezel } else { deep });
        let mut ly = (y - area.y) * 16 + 8;
        if edge >= deep {
            // Frosted, two lines are nearly the same: they are drawn as one.
            let second = (y - area.y) & 1;
            if second == 1 && y > clip.y && y - 1 >= p.r.y + deep {
                c.as_above(y, clip.x, clip.right());
                continue;
            }
            ly = (y - second - area.y) * 16 + 16;
            // Straight sides: all of it comes from this line.
            let line = &mut lines[..cells];
            f.line(ly, line);
            let row = c.row_mut(y);
            for (x, gx) in (clip.x..from).map(|x| (x, -1)).chain((to..clip.right()).map(|x| (x, 1))) {
                let d = if gx < 0 { x - p.r.x } else { p.r.right() - 1 - x };
                let far = if d < 32 { None } else { tone(&bends, p, -(d * 16 + 8), gx * 256, 0) };
                let Some(t) = sides[(gx > 0) as usize].get(d as usize).map_or(far.as_ref(), Option::as_ref) else { continue };
                let lx = (x - area.x) * 16 + 8;
                row[x as usize] = t.colour(|off| {
                    let (a, b, f) = place(lx + off * gx, f.w);
                    mix(line[a], line[b], f)
                });
            }
        } else {
            for x in (clip.x..from).chain(to..clip.right()) {
                let (d, gx, gy) = shape.at(x, y);
                let cover = (8 - d).clamp(0, 16);
                let Some(t) = tone(&bends, p, d, gx, gy).filter(|_| cover > 0) else { continue };
                let lx = (x - area.x) * 16 + 8;
                let col = t.colour(|off| f.at(lx + off * gx / 256, ly + off * gy / 256));
                let out = &mut c.row_mut(y)[x as usize];
                *out = if cover == 16 { col } else { mix(*out, col, cover as u32) };
            }
        }
        let row = &mut c.row_mut(y)[from as usize..to as usize];
        let x = from - area.x;
        if edge >= p.bezel {
            // Past the rim it is only frosted.
            let line = &mut lines[..cells];
            f.line(ly, line);
            spread(line, x, row, |o, v| *o = v);
            continue;
        }
        // The straight rim above or below.
        let gy = if up { -1 } else { 1 };
        let Some(t) = tone(&bends, p, -(edge * 16 + 8), 0, gy * 256) else { continue };
        for (k, line) in lines.chunks_exact_mut(cells).enumerate() {
            f.line(ly + if k < 3 { t.off[k] } else { t.across } * gy, line);
        }
        let line = |k: usize| &lines[k * cells..(k + 1) * cells];
        spread(line(0), x, row, |o, v| *o = v & 0xFF0000);
        spread(line(1), x, row, |o, v| *o |= v & 0xFF00);
        spread(line(2), x, row, |o, v| *o |= v & 0xFF);
        if t.mirror > 0 {
            spread(line(3), x, row, |o, v| *o = t.lit(*o, v));
        } else {
            row.iter_mut().for_each(|o| *o = lighten(*o, t.add));
        }
    }
}

/// How the rim looks at one distance from the edge, on one side.
struct Tone {
    /// As in `Bend`, and from where it mirrors.
    off: [i32; 3],
    across: i32,
    mirror: u8,
    /// How much lighter it is.
    add: i32,
}

impl Tone {
    /// The colour of a pixel; `from`: what is behind so far along the normal.
    #[inline(always)]
    fn colour(&self, from: impl Fn(i32) -> Color) -> Color {
        let [r, g, b] = self.off;
        let col = from(r) & 0xFF0000 | from(g) & 0xFF00 | from(b) & 0xFF;
        self.lit(col, if self.mirror > 0 { from(self.across) } else { 0 })
    }

    #[inline(always)]
    fn lit(&self, col: Color, mirrored: Color) -> Color {
        // A little brighter than what is there.
        let bright = scale_add(mirrored, 64, lighten(mirrored, 15));
        lighten(if self.mirror > 0 { blend(col, bright, self.mirror) } else { col }, self.add)
    }
}

/// At `d` 1/16 pixels outside the edge, `gx, gy` (of 256) being the way out.
/// `None`: outside.
#[inline(always)]
fn tone(bends: &[Bend; STEPS + 1], p: &Pane, d: i32, gx: i32, gy: i32) -> Option<Tone> {
    if d >= 8 {
        return None;
    }
    let step = (-d).max(0) as usize * STEPS / (p.bezel as usize * 16);
    let b = &bends[step.min(STEPS)];
    // The light comes from the top left, and leaves an echo opposite.
    let side = -(gx * 141 + gy * 213) / 256;
    let (lit, echo) = (side.max(0), (-side).max(0));
    let line = (256 - ((d + 18).abs() - 3).max(0) * 256 / 35).clamp(0, 256);
    let shine = line * (26 + 243 * lit / 256 * lit / 256 + 141 * echo / 256 * echo / 256 * echo / 256) / 256
        + b.glow * (41 * lit + 18 * echo) / 65536;
    let add = shine * p.light / 256 - b.glow * (256 - side.abs()) * 26 / 65536;
    Some(Tone { off: b.off, across: -(20 + p.depth) * 16, mirror: b.mirror.clamp(0, 255) as u8, add: add.clamp(-255, 255) })
}

/// How far a shadow goes, and how far below its pane it lies.
pub const SHADOW: i32 = 26;
const SHADOW_Y: i32 = 6;

/// The soft shadow round `r`, only outside of it; `dark` out of 255.
#[inline(never)]
#[cfg_attr(target_os = "none", link_section = ".text.page_shadow")]
pub fn shadow(c: &mut Canvas, r: Rect, radius: i32, dark: i32) {
    let shape = Shape::new(r, radius);
    let low = Shape::new(r.offset(0, SHADOW_Y), radius);
    let all = r.inset(-SHADOW).union(r.offset(0, SHADOW_Y).inset(-SHADOW)).intersect(c.clip());
    // So far outside, in 1/16 pixels.
    let at = |d: i32| {
        let q = (SHADOW * 16 - d.max(0)).max(0);
        (dark * q / (SHADOW * 16) * q / (SHADOW * 16)).clamp(0, 255) as u8
    };
    // Beside the straight sides it is the same on every line, and above and
    // below them along the whole line.
    let beside: [u8; SHADOW as usize] = core::array::from_fn(|i| at(i as i32 * 16 + 8));
    let mid = Rect::new(r.x + radius, all.y, r.w - 2 * radius, all.h).intersect(all);
    for y in all.y..all.bottom() {
        if y >= r.y + radius + SHADOW_Y && y < r.bottom() - radius {
            let row = c.row_mut(y);
            for x in (all.x..r.x.clamp(all.x, all.right())).chain(r.right().clamp(all.x, all.right())..all.right()) {
                let i = if x < r.x { r.x - 1 - x } else { x - r.right() };
                if let Some(&a) = beside.get(i as usize) {
                    row[x as usize] = blend(row[x as usize], 0, a);
                }
            }
            continue;
        }
        let (from, to) = if mid.is_empty() { (all.right(), all.right()) } else { (mid.x, mid.right()) };
        // The left and the right are each other's mirror.
        let mirror = 2 * r.x + r.w - 1;
        let (left, right) = (all.x..from, to..all.right());
        let row = c.row_mut(y);
        let (start, end) = (mirror + 1 - right.end, mirror + 1 - right.start);
        let corner = match (left.is_empty(), right.is_empty()) {
            (true, _) => start..end,
            (_, true) => left.clone(),
            _ => left.start.min(start)..left.end.max(end),
        };
        for x in corner {
            if shape.at(x, y).0 > -8 {
                let a = at(low.at(x, y).0);
                for (x, there) in [(x, &left), (mirror - x, &right)] {
                    if there.contains(&x) {
                        row[x as usize] = blend(row[x as usize], 0, a);
                    }
                }
            }
        }
        if y < r.y || y >= r.bottom() {
            c.fill_alpha(Rect::new(from, y, to - from, 1), 0, at(low.at((from + to) / 2, y).0));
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
