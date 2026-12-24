//! Fills and strokes outlines. The edges are floating point only until they
//! are laid down: jinxed and its programs have no SSE, and what is done for
//! each line and pixel must be quick.

use super::super::{blend, carve, room, Error, Plain, OPAQUE};
use super::path::{angle, length, sin_cos, sqrt, Matrix, Point};
use crate::gfx::{isqrt, Color};

/// Lines looked at in each row of pixels; across, coverage is exact.
const LINES: i32 = 16;
/// The edges one shape may have.
const MAX_EDGES: usize = 1 << 16;

/// A line going down: from line `y0` to before `y1`, in 1/LINES of a pixel,
/// at `x` on line `y0` and `dx` further right on each, in 1/65536.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Edge {
    x: i64,
    dx: i64,
    y0: i32,
    y1: i32,
    /// 1, or -1 if the outline goes up here.
    turn: i32,
    _none: i32,
}
impl Plain for Edge {}

/// Which places are inside an outline that crosses itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}

pub struct Pen<'a> {
    pub width: f64,
    pub cap: Cap,
    pub join: Join,
    pub miter: f64,
    /// Lengths of dashes and gaps, in turn, and where in them it starts.
    pub dash: &'a [f64],
    pub start: f64,
}

/// What a gradient does past its ends.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    Pad,
    Repeat,
    Reflect,
}

pub enum Brush<'a> {
    Plain(Color),
    /// The matrix takes a pixel to where the gradient goes from 0 to 1 along
    /// x, or from the point `focus` to the circle of radius 1 around 0, 0.
    Gradient { colours: &'a [Color; 256], from: Matrix, spread: Spread, focus: Option<Point> },
}

impl Brush<'_> {
    /// What one pixel costs.
    fn cost(&self) -> usize {
        match self {
            Brush::Plain(c) if c >> 24 == 255 => 2,
            Brush::Plain(_) => 8,
            Brush::Gradient { focus: None, .. } => 16,
            Brush::Gradient { .. } => 32,
        }
    }

    /// Lays the colours of row `y` from `x` on over `out`, as far as they
    /// cover each pixel.
    fn row(&self, x: usize, y: usize, out: &mut [Color], cover: &[i32]) {
        let mix = |p: &mut Color, c: Color, cover: i32| {
            if cover >= FULL && c >> 24 == 255 {
                *p = c;
            } else if cover > 0 {
                let a = ((c >> 24) * cover.min(FULL) as u32 + FULL as u32 / 2) / FULL as u32;
                *p = blend(a << 24 | c & !OPAQUE, *p);
            }
        };
        let (colours, from, spread, focus) = match self {
            Brush::Plain(c) => return out.iter_mut().zip(cover).for_each(|(p, &v)| mix(p, *c, v)),
            Brush::Gradient { colours, from, spread, focus } => (colours, from, *spread, *focus),
        };
        // Places in 1/2^32, so that small steps add up right.
        let start = from.point([x as f64 + 0.5, y as f64 + 0.5]);
        let big = |v: f64| (v * 65536.0 * 65536.0) as i64;
        let (mut u, mut v, du, dv) = (big(start[0]), big(start[1]), big(from.0[0]), big(from.0[1]));
        let small = |v: f64| (v * 65536.0) as i64;
        let [fx, fy] = focus.unwrap_or_default().map(small);
        let a = ((1 << 32) - fx * fx - fy * fy >> 16).max(1);
        for (p, &cover) in out.iter_mut().zip(cover) {
            if cover > 0 {
                let mut t = u >> 16;
                if focus.is_some() {
                    // t such that this place is on the circle t of the way
                    // from the focus: a t² - 2 b t - |place - focus|² = 0.
                    let far = 1 << 24;
                    let (px, py) = (t.clamp(-far, far) - fx, (v >> 16).clamp(-far, far) - fy);
                    let b = px * fx + py * fy >> 16;
                    let root = isqrt((b * b + a * (px * px + py * py >> 16)).max(0) as u64) as i64;
                    t = ((b + root) << 16) / a;
                }
                let t = match spread {
                    Spread::Pad => t.clamp(0, 0xFFFF),
                    Spread::Repeat => t & 0xFFFF,
                    Spread::Reflect => (t & 0x1FFFF).min(0x1FFFF - (t & 0x1FFFF)),
                };
                mix(p, colours[t as usize >> 8], cover);
            }
            (u, v) = (u.wrapping_add(du), v.wrapping_add(dv));
        }
    }
}

pub struct Raster<'a> {
    out: &'a mut [Color],
    w: usize,
    h: usize,
    /// Whole pictures drawn apart, clear when not in use; how many are in
    /// use, and which part of each has something in it (from x, y to x, y).
    layers: &'a mut [Color],
    level: usize,
    used: [[usize; 4]; MAX_LAYERS],
    edges: &'a mut [Edge],
    n: usize,
    /// The edges that are in the row, and where they cross the line looked
    /// at: across, in 1/256 of a pixel, and the turn.
    active: &'a mut [u32],
    cross: &'a mut [[i32; 2]],
    /// How much of each pixel is covered, by itself and with all after it.
    cover: &'a mut [i32],
    after: &'a mut [i32],
    /// Nothing is drawn outside of it (from x, y to x, y).
    pub window: [usize; 4],
    /// How far from its line a stroke may be, in pixels.
    reach: f64,
    /// Steps left: what is not a drawing but a way to keep arcane busy ends.
    pub work: u64,
}

/// All of a pixel, as coverage.
const FULL: i32 = 256 * LINES;

/// What the kernel or a program may do for one picture. What is done costs
/// about its nanoseconds without SSE.
pub const WORK: u64 = 1 << 31;

/// Layers there may be: more than elements can be inside each other.
const MAX_LAYERS: usize = 48;

/// The pixels in all layers: 6 as big as the picture, or two of 2560 x 1440.
pub fn layers(w: usize, h: usize) -> usize {
    (6 * w * h).min(8 << 20)
}

pub fn scratch(w: usize, h: usize) -> usize {
    room::<Color>(layers(w, h)) + room::<Edge>(MAX_EDGES) + room::<u32>(MAX_EDGES) + room::<[i32; 2]>(MAX_EDGES + 1) + 2 * room::<i32>(w + 2)
}

impl<'a> Raster<'a> {
    pub fn new(out: &'a mut [Color], w: usize, h: usize, pool: usize, work: u64, scratch: &mut &'a mut [u8]) -> Result<Raster<'a>, Error> {
        out.fill(0);
        let r = Raster {
            out,
            w,
            h,
            layers: carve(scratch, pool)?,
            level: 0,
            used: [NOTHING; MAX_LAYERS],
            edges: carve(scratch, MAX_EDGES)?,
            n: 0,
            active: carve(scratch, MAX_EDGES)?,
            cross: carve(scratch, MAX_EDGES + 1)?,
            cover: carve(scratch, w + 2)?,
            after: carve(scratch, w + 2)?,
            window: [0, 0, w, h],
            reach: 0.0,
            work,
        };
        // Scratch holds anything.
        r.cover.fill(0);
        r.after.fill(0);
        r.layers.fill(0);
        Ok(r)
    }

    /// Draws into a new layer from now on; false if there is none left.
    pub fn push(&mut self) -> bool {
        let room = self.level < MAX_LAYERS && (self.level + 1) * self.w * self.h <= self.layers.len();
        self.level += room as usize;
        room
    }

    /// Gives the last layer's rows that have something in them to `f`, each
    /// with the same part of what is under it, clears them and goes on there.
    /// `each` is what `f` costs.
    fn pop(&mut self, each: usize, f: impl Fn(&mut Color, Color)) -> Result<(), Error> {
        self.level -= 1;
        let (k, size) = (self.level, self.w * self.h);
        let [x0, y0, x1, y1] = core::mem::replace(&mut self.used[k], NOTHING);
        if x0 >= x1 {
            return Ok(());
        }
        let (under, top) = self.layers.split_at_mut(k * size);
        let under = if k == 0 { &mut *self.out } else { &mut under[(k - 1) * size..] };
        let mut cost = (x1 - x0) * (y1 - y0);
        for y in y0..y1 {
            let row = y * self.w + x0..y * self.w + x1;
            for (to, from) in under[row.clone()].iter_mut().zip(&mut top[row]) {
                cost += if *from != 0 { each } else { 0 };
                f(to, *from);
                *from = 0;
            }
        }
        if k > 0 {
            grow(&mut self.used[k - 1], [x0, y0, x1, y1]);
        }
        self.spend(cost)
    }

    /// Lays the last layer over what is under it.
    pub fn over(&mut self, alpha: f64) -> Result<(), Error> {
        let alpha = (alpha * 256.0 + 0.5) as u32;
        self.pop(8, |to, c| *to = blend(((c >> 24) * alpha + 128 >> 8) << 24 | c & !OPAQUE, *to))
    }

    /// Keeps what is under the last layer only as far as that is there, or
    /// as `bright` as it is.
    pub fn mask(&mut self, bright: bool) -> Result<(), Error> {
        // Outside of it nothing is kept: it must have all of the other.
        let k = self.level - 1;
        if k > 0 {
            let [x0, y0, x1, y1] = self.used[k - 1];
            if x0 < x1 {
                grow(&mut self.used[k], [x0, y0, x1, y1]);
            }
        }
        self.pop(2, |to, c| {
            let mut a = c >> 24;
            if bright {
                a = a * ((c >> 16 & 0xFF) * 54 + (c >> 8 & 0xFF) * 183 + (c & 0xFF) * 19) / (255 * 256 - 1);
            }
            *to = ((*to >> 24) * a.min(255) / 255) << 24 | *to & !OPAQUE;
        })
    }

    /// Makes the window no bigger than the box from 0, 0 to `w`, `h`; of one
    /// that is turned, than what is around it.
    pub fn narrow(&mut self, m: &Matrix, w: f64, h: f64) {
        let corners = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]].map(|p| m.point(p));
        for k in 0..2 {
            let at = |v: f64| (v + 0.5) as usize;
            self.window[k] = self.window[k].max(at(corners.iter().fold(f64::MAX, |v, p| v.min(p[k]))));
            self.window[k + 2] = self.window[k + 2].min(at(corners.iter().fold(f64::MIN, |v, p| v.max(p[k]))));
        }
    }

    /// Whether a stroke from `a` to `b`, in pixels, is all outside.
    fn misses(&self, a: Point, b: Point) -> bool {
        (0..2).any(|k| {
            let (from, to) = (self.window[k] as f64 - self.reach, self.window[k + 2] as f64 + self.reach);
            a[k] < from && b[k] < from || a[k] > to && b[k] > to
        })
    }

    pub fn spend(&mut self, work: usize) -> Result<(), Error> {
        self.work = self.work.checked_sub(work as u64).ok_or(Error::TooBig)?;
        Ok(())
    }

    fn edge(&mut self, a: Point, b: Point) -> Result<(), Error> {
        let (a, b, turn) = if a[1] > b[1] { (b, a, -1) } else { (a, b, 1) };
        // The first line whose middle is not above a point.
        let line = |y: f64| {
            let v = (y * LINES as f64 - 0.5).clamp(-1e9, 1e9);
            let i = v as i32;
            (if (i as f64) < v { i + 1 } else { i }).clamp(0, self.h as i32 * LINES)
        };
        let (y0, y1) = (line(a[1]), line(b[1]));
        // What is right of the picture changes nothing left of it.
        if y0 >= y1 || a[0] > self.w as f64 && b[0] > self.w as f64 {
            return Ok(());
        }
        let slope = (b[0] - a[0]) / (b[1] - a[1]);
        let x = a[0] + ((y0 as f64 + 0.5) / LINES as f64 - a[1]) * slope;
        let e = Edge { x: (x * 65536.0) as i64, dx: (slope * (65536 / LINES) as f64) as i64, y0, y1, turn, _none: 0 };
        *self.edges.get_mut(self.n).ok_or(Error::TooBig)? = e;
        self.n += 1;
        Ok(())
    }

    /// Fills the outlines `points`, in user space.
    pub fn fill(&mut self, points: &[Point], m: &Matrix, rule: Rule, brush: &Brush) -> Result<(), Error> {
        self.n = 0;
        for (line, _) in outlines(points) {
            let mut before = m.point(line[line.len() - 1]);
            for &p in line {
                let p = m.point(p);
                self.edge(before, p)?;
                before = p;
            }
        }
        self.paint(rule, brush)
    }

    /// Adds a convex shape: `middle`, and points on one side around it, which
    /// become pixels.
    fn piece(&mut self, m: &Matrix, middle: Point, around: &mut [Point]) -> Result<(), Error> {
        self.spend(around.len() * 512)?;
        let mut area = 0.0;
        let first = m.point(middle);
        let mut before = first;
        for to in &mut *around {
            let p = m.point(*to);
            *to = p;
            area += (before[0] - first[0]) * (p[1] - first[1]) - (before[1] - first[1]) * (p[0] - first[0]);
            before = p;
        }
        // All go the same way round, so that none takes away from another.
        before = first;
        for &p in around.iter().chain([&first]) {
            if area < 0.0 { self.edge(p, before)? } else { self.edge(before, p)? };
            before = p;
        }
        Ok(())
    }

    /// Strokes the outlines `points`, in user space.
    pub fn stroke(&mut self, points: &[Point], m: &Matrix, pen: &Pen, brush: &Brush) -> Result<(), Error> {
        self.n = 0;
        // Square caps and miters go further than the pen is wide; and a
        // matrix may stretch more between the axes than along them.
        let tip = if pen.join == Join::Miter { pen.miter.max(1.5) } else { 1.5 };
        self.reach = pen.width / 2.0 * m.stretch() * tip * 1.5;
        let whole: f64 = pen.dash.iter().sum();
        for (line, closed) in outlines(points) {
            if !(whole > 0.0) {
                self.line(line, closed, m, pen)?;
                continue;
            }
            // The dash it starts in, and what is left of it.
            let mut left = pen.start - (pen.start / whole) as i32 as f64 * whole;
            left = if left < 0.0 { left + whole } else { left };
            if !(left >= 0.0 && left < whole) {
                left = 0.0;
            }
            let mut k = 0;
            while left >= pen.dash[k] && left > 0.0 {
                left -= pen.dash[k];
                k = (k + 1) % pen.dash.len();
            }
            left = pen.dash[k] - left;
            let mut dash = [[0.0; 2]; 64];
            let mut n = 0;
            for i in 1..line.len() + closed as usize {
                let (mut a, b) = (line[i - 1], line[i % line.len()]);
                if n == 0 {
                    (dash[0], n) = (a, 1);
                }
                let mut far = length([b[0] - a[0], b[1] - a[1]]);
                while far > left {
                    self.spend(512)?;
                    let part = left / far;
                    a = [a[0] + (b[0] - a[0]) * part, a[1] + (b[1] - a[1]) * part];
                    far -= left;
                    dash[n] = a;
                    if k % 2 == 0 {
                        self.line(&dash[..n + 1], false, m, pen)?;
                    }
                    (dash[0], n) = (a, 1);
                    k = (k + 1) % pen.dash.len();
                    left = pen.dash[k];
                }
                left -= far;
                dash[n] = b;
                n += 1;
                if n == dash.len() - 1 {
                    // A long dash is drawn in parts.
                    if k % 2 == 0 {
                        self.line(&dash[..n], false, m, pen)?;
                    }
                    (dash[0], n) = (b, 1);
                }
            }
            if k % 2 == 0 && n > 1 {
                self.line(&dash[..n], false, m, pen)?;
            }
        }
        self.paint(Rule::NonZero, brush)
    }

    /// Adds the pieces of one line as wide as the pen.
    fn line(&mut self, line: &[Point], closed: bool, m: &Matrix, pen: &Pen) -> Result<(), Error> {
        let r = pen.width / 2.0;
        // Radians that a round part may turn in one step.
        let step = sqrt(0.8 / (r * m.stretch()).max(0.1));
        let mut before: Option<(Point, Point)> = None;
        let mut first = None;
        let n = line.len();
        self.spend((n + 1) * 1024)?;
        let mut to = m.point(line[0]);
        for i in 1..n + closed as usize {
            let (a, b) = (line[i - 1], line[i % n]);
            let from = core::mem::replace(&mut to, m.point(b));
            let d = [b[0] - a[0], b[1] - a[1]];
            let l = length(d);
            if !(l > 1e-9) {
                continue;
            }
            let d = [d[0] / l, d[1] / l];
            let side = [-d[1] * r, d[0] * r];
            if !self.misses(from, to) {
                self.piece(m, add(a, side, 1.0), &mut [add(b, side, 1.0), add(b, side, -1.0), add(a, side, -1.0)])?;
            }
            match before {
                Some((_, was)) => self.join(m, a, was, d, pen, step)?,
                None => first = Some((a, d)),
            }
            before = Some((b, d));
        }
        match (first, before) {
            (Some((a, d)), Some((_, was))) if closed => self.join(m, a, was, d, pen, step),
            (Some((a, d)), Some((b, was))) => {
                self.cap(m, a, [-d[0], -d[1]], pen, step)?;
                self.cap(m, b, was, pen, step)
            }
            // A line that goes nowhere has only its two caps.
            _ => {
                self.cap(m, line[0], [1.0, 0.0], pen, step)?;
                self.cap(m, line[0], [-1.0, 0.0], pen, step)
            }
        }
    }

    /// Fills the gap at `p` between a line that comes in direction `a` and
    /// one that goes in direction `b`.
    fn join(&mut self, m: &Matrix, p: Point, a: Point, b: Point, pen: &Pen, step: f64) -> Result<(), Error> {
        let (cross, dot) = (a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1]);
        let at = m.point(p);
        if cross.abs() < 1e-6 && dot > 0.0 || self.misses(at, at) {
            return Ok(());
        }
        // The gap is on the outside of the turn.
        let r = if cross > 0.0 { -pen.width / 2.0 } else { pen.width / 2.0 };
        let (from, to) = ([-a[1] * r, a[0] * r], [-b[1] * r, b[0] * r]);
        match pen.join {
            Join::Round => self.fan(m, p, from, angle(cross, dot), step),
            Join::Miter if pen.miter * pen.miter * (1.0 + dot) >= 2.0 && dot > -0.9999 => {
                let tip = [(from[0] + to[0]) / (1.0 + dot), (from[1] + to[1]) / (1.0 + dot)];
                self.piece(m, p, &mut [add(p, from, 1.0), add(p, tip, 1.0), add(p, to, 1.0)])
            }
            _ => self.piece(m, p, &mut [add(p, from, 1.0), add(p, to, 1.0)]),
        }
    }

    /// Ends a line at `p` that comes in direction `d`.
    fn cap(&mut self, m: &Matrix, p: Point, d: Point, pen: &Pen, step: f64) -> Result<(), Error> {
        let r = pen.width / 2.0;
        let side = [d[1] * r, -d[0] * r];
        let at = m.point(p);
        match pen.cap {
            _ if self.misses(at, at) => Ok(()),
            Cap::Butt => Ok(()),
            Cap::Round => self.fan(m, p, side, core::f64::consts::PI, step),
            Cap::Square => {
                let end = add(p, d, r);
                self.piece(m, add(p, side, 1.0), &mut [add(end, side, 1.0), add(end, side, -1.0), add(p, side, -1.0)])
            }
        }
    }

    /// A slice of a disc around `p`, from `p + side`, turning by `by`.
    fn fan(&mut self, m: &Matrix, p: Point, side: Point, by: f64, step: f64) -> Result<(), Error> {
        let mut around = [[0.0; 2]; 66];
        let n = (by.abs() / step).min(64.0) as usize + 1;
        self.spend(n * 256)?;
        for (i, to) in around.iter_mut().enumerate().take(n + 1) {
            let (s, c) = sin_cos(by * i as f64 / n as f64);
            *to = add(p, [side[0] * c - side[1] * s, side[0] * s + side[1] * c], 1.0);
        }
        self.piece(m, p, &mut around[..n + 1])
    }

    /// Paints what is inside the edges.
    fn paint(&mut self, rule: Rule, brush: &Brush) -> Result<(), Error> {
        let n = self.n;
        self.spend(n * 128)?;
        let [x0, y0, x1, y1] = self.window;
        self.edges[..n].sort_unstable_by_key(|e| e.y0);
        let (mut next, mut in_row) = (0, 0);
        let mut y = self.edges[..n].first().map_or(self.h, |e| (e.y0 / LINES) as usize);
        while y < y1 && (in_row > 0 || next < n) {
            let top = y as i32 * LINES;
            while next < n && self.edges[next].y0 < top + LINES {
                self.active[in_row] = next as u32;
                (in_row, next) = (in_row + 1, next + 1);
            }
            // From the first pixel that something covers to the last.
            let (mut left, mut right) = (self.w, 0);
            for line in top..top + LINES {
                let mut crossed = 0;
                for &e in &self.active[..in_row] {
                    let e = &mut self.edges[e as usize];
                    if e.y0 <= line && line < e.y1 {
                        self.cross[crossed] = [(e.x >> 8).clamp(0, self.w as i64 * 256) as i32, e.turn];
                        crossed += 1;
                        e.x = e.x.wrapping_add(e.dx);
                    }
                }
                // What is still open at the right goes on past the picture.
                self.cross[crossed] = [self.w as i32 * 256, 0];
                crossed += 1;
                self.cross[..crossed].sort_unstable_by_key(|c| c[0]);
                let mut turns = 0;
                for i in 1..crossed {
                    let [[a, turn], [b, _]] = [self.cross[i - 1], self.cross[i]];
                    turns += turn;
                    if a == b || turns == 0 || rule == Rule::EvenOdd && turns % 2 == 0 {
                        continue;
                    }
                    let (p, q) = (a as usize / 256, b as usize / 256);
                    (left, right) = (left.min(p), right.max(q));
                    // `after` counts from a pixel on, `cover` in it alone.
                    self.after[p] += 256;
                    self.cover[p] -= a % 256;
                    self.after[q] -= 256;
                    self.cover[q] += b % 256;
                }
            }
            // Many that cross take long to sort.
            let each = 4 + in_row.checked_ilog2().unwrap_or(0) as usize;
            let (from, end) = (left.max(x0), (right + 1).min(x1));
            let shown = y >= y0 && from < end;
            self.spend((in_row + 1) * LINES as usize * each + if shown { (end - from) * brush.cost() } else { 0 })?;
            if left <= right {
                let mut all = 0;
                for (c, a) in self.cover[left..=right].iter_mut().zip(&mut self.after[left..=right]) {
                    all += *a;
                    *c += all;
                    *a = 0;
                }
                if shown {
                    let at = y * self.w;
                    let row = match self.level {
                        0 => &mut self.out[at..at + self.w],
                        k => {
                            grow(&mut self.used[k - 1], [from, y, end, y + 1]);
                            &mut self.layers[(k - 1) * self.w * self.h + at..][..self.w]
                        }
                    };
                    brush.row(from, y, &mut row[from..end], &self.cover[from..end]);
                }
                self.cover[left..=right].fill(0);
            }
            y += 1;
            // What ends before the next row is done with.
            let mut kept = 0;
            for i in 0..in_row {
                if self.edges[self.active[i] as usize].y1 > top + LINES {
                    self.active[kept] = self.active[i];
                    kept += 1;
                }
            }
            in_row = kept;
            if in_row == 0 && next < n {
                y = y.max((self.edges[next].y0 / LINES) as usize);
            }
        }
        Ok(())
    }
}

/// A part with nothing in it.
const NOTHING: [usize; 4] = [usize::MAX, usize::MAX, 0, 0];

fn grow(part: &mut [usize; 4], by: [usize; 4]) {
    *part = [part[0].min(by[0]), part[1].min(by[1]), part[2].max(by[2]), part[3].max(by[3])];
}

fn add(p: Point, d: Point, by: f64) -> Point {
    [p[0] + d[0] * by, p[1] + d[1] * by]
}

/// Each outline's points, and whether it is closed.
fn outlines(points: &[Point]) -> impl Iterator<Item = (&[Point], bool)> {
    points.split_inclusive(|p| p[0].is_nan()).filter(|l| l.len() > 1).map(|l| (&l[..l.len() - 1], l[l.len() - 1][1] == 1.0))
}
