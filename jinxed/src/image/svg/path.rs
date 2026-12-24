//! Lines, curves and arcs in the plane: numbers and matrices, and the
//! outlines of shapes as points, curves being made of short lines.

use super::super::Error;
use super::xml::Numbers;

pub type Point = [f64; 2];

/// Newton's method, from half of the exponent.
pub fn sqrt(v: f64) -> f64 {
    if !(v > 1e-30) {
        return 0.0;
    }
    let first = f64::from_bits((v.to_bits() >> 1) + (0x1FF8 << 48));
    (0..4).fold(first, |y, _| (y + v / y) / 2.0)
}

const HALF_PI: f64 = core::f64::consts::FRAC_PI_2;

pub fn sin_cos(a: f64) -> (f64, f64) {
    // The nearest quarter turn, and what is left.
    let k = (a / HALF_PI + if a < 0.0 { -0.5 } else { 0.5 }) as i32;
    let r = a - k as f64 * HALF_PI;
    let q = r * r;
    let s = r * (1.0 - q / 6.0 * (1.0 - q / 20.0 * (1.0 - q / 42.0 * (1.0 - q / 72.0))));
    let c = 1.0 - q / 2.0 * (1.0 - q / 12.0 * (1.0 - q / 30.0 * (1.0 - q / 56.0 * (1.0 - q / 90.0))));
    match k & 3 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// The angle of the vector (`x`, `y`), from -pi to pi.
pub fn angle(y: f64, x: f64) -> f64 {
    let (ax, ay) = (x.abs(), y.abs());
    let most = ax.max(ay);
    if !(most > 0.0) {
        return 0.0;
    }
    let z = ax.min(ay) / most;
    let near = z * (0.785 + 0.273 * (1.0 - z));
    let (s, c) = sin_cos(near);
    let a = near + (z * c - s) / (c + z * s);
    let a = if ay > ax { HALF_PI - a } else { a };
    let a = if x < 0.0 { 2.0 * HALF_PI - a } else { a };
    if y < 0.0 { -a } else { a }
}

pub fn length(v: Point) -> f64 {
    let most = v[0].abs().max(v[1].abs());
    if most > 0.0 { most * sqrt((v[0] / most) * (v[0] / most) + (v[1] / most) * (v[1] / most)) } else { 0.0 }
}

/// x' = a x + c y + e, y' = b x + d y + f.
#[derive(Clone, Copy)]
pub struct Matrix(pub [f64; 6]);

impl Matrix {
    pub const SAME: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn at(x: f64, y: f64) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }

    pub fn scale(x: f64, y: f64) -> Matrix {
        Matrix([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    /// First `m`, then this.
    pub fn of(&self, m: Matrix) -> Matrix {
        let ([a, b, c, d, e, f], [p, q, r, s, t, u]) = (self.0, m.0);
        Matrix([a * p + c * q, b * p + d * q, a * r + c * s, b * r + d * s, a * t + c * u + e, b * t + d * u + f])
    }

    pub fn point(&self, [x, y]: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }

    pub fn inverse(&self) -> Option<Matrix> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !(det.abs() > 1e-20 && det.abs() < 1e20) {
            return None;
        }
        Some(Matrix([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det]))
    }

    /// How much longer lines become, at most.
    pub fn stretch(&self) -> f64 {
        length([self.0[0], self.0[1]]).max(length([self.0[2], self.0[3]]))
    }

    /// What a `transform` says.
    pub fn read(s: &[u8]) -> Matrix {
        let mut all = Matrix::SAME;
        for part in s.split(|&c| c == b')') {
            let Some(open) = part.iter().position(|&c| c == b'(') else { continue };
            let name = part[..open].rsplit(|c| c.is_ascii_whitespace() || *c == b',').find(|n| !n.is_empty()).unwrap_or(b"");
            let mut list = Numbers(&part[open + 1..]);
            let mut n = [0.0; 6];
            let mut got = 0;
            while let Some(v) = list.next().filter(|_| got < 6) {
                n[got] = v;
                got += 1;
                // Units, as CSS has them.
                list.0 = &list.0[list.0.iter().take_while(|c| c.is_ascii_alphabetic()).count()..];
            }
            let turn = |by: f64| sin_cos(by.clamp(-1e5, 1e5) * HALF_PI / 90.0);
            all = all.of(match (name, got) {
                (b"matrix", 6) => Matrix(n),
                (b"translate", 1 | 2) => Matrix::at(n[0], n[1]),
                (b"scale", 1) => Matrix::scale(n[0], n[0]),
                (b"scale", 2) => Matrix::scale(n[0], n[1]),
                (b"rotate", 1..=3) => {
                    let (s, c) = turn(n[0]);
                    Matrix::at(n[1], n[2]).of(Matrix([c, s, -s, c, 0.0, 0.0])).of(Matrix::at(-n[1], -n[2]))
                }
                (b"skewX" | b"skewY", 1) => {
                    let (s, c) = turn(n[0]);
                    let tan = if c != 0.0 { s / c } else { 0.0 };
                    Matrix(if name == b"skewX" { [1.0, 0.0, tan, 1.0, 0.0, 0.0] } else { [1.0, tan, 0.0, 1.0, 0.0, 0.0] })
                }
                _ => Matrix::SAME,
            });
        }
        all
    }
}

/// Outlines as points: after those of each one comes a mark, `[NAN, 1]` if
/// it is closed and `[NAN, 0]` if not.
pub struct Outline<'a> {
    room: &'a mut [Point],
    n: usize,
    /// Where the outline being made starts.
    first: usize,
    /// Pixels in a unit: how fine curves must be.
    pub fine: f64,
}

/// How far, in pixels, a line may be from the curve it stands for.
const OFF: f64 = 0.1;

/// The circle's part that a curve's handles take.
const ROUND: f64 = 0.552_284_8;

impl<'a> Outline<'a> {
    pub fn new(room: &'a mut [Point]) -> Outline<'a> {
        Outline { room, n: 0, first: 0, fine: 1.0 }
    }

    pub fn clear(&mut self) {
        (self.n, self.first) = (0, 0);
    }

    pub fn points(&self) -> &[Point] {
        &self.room[..self.first]
    }

    fn put(&mut self, p: Point) -> Result<(), Error> {
        *self.room.get_mut(self.n).ok_or(Error::TooBig)? = p;
        self.n += 1;
        Ok(())
    }

    pub fn end(&mut self, closed: bool) -> Result<(), Error> {
        // A move alone draws nothing.
        if self.n < self.first + 2 {
            self.n = self.first;
            return Ok(());
        }
        self.put([f64::NAN, closed as u32 as f64])?;
        self.first = self.n;
        Ok(())
    }

    pub fn start(&mut self, p: Point) -> Result<(), Error> {
        self.end(false)?;
        self.put(p)
    }

    pub fn line(&mut self, p: Point) -> Result<(), Error> {
        self.put(p)
    }

    pub fn curve(&mut self, a: Point, b: Point, c: Point, d: Point) -> Result<(), Error> {
        let bend = |a: Point, b: Point, c: Point| length([a[0] - 2.0 * b[0] + c[0], a[1] - 2.0 * b[1] + c[1]]);
        let n = steps(sqrt(bend(a, b, c).max(bend(b, c, d)) * self.fine * 0.75 / OFF));
        for i in 1..n {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            let at = |k: usize| u * u * u * a[k] + 3.0 * u * t * (u * b[k] + t * c[k]) + t * t * t * d[k];
            self.put([at(0), at(1)])?;
        }
        self.put(d)
    }

    /// An arc from `a` to `b` of an ellipse, as section 8.3.8 of SVG 2 says.
    fn arc(&mut self, a: Point, r: Point, turned: f64, large: bool, sweep: bool, b: Point) -> Result<(), Error> {
        let (mut rx, mut ry) = (r[0].abs(), r[1].abs());
        if !(rx > 1e-6 && ry > 1e-6) || a == b {
            return self.put(b);
        }
        let (s, c) = sin_cos(turned.clamp(-1e5, 1e5) * HALF_PI / 90.0);
        // The ellipse as a circle of radius 1: half the way between the ends.
        let (hx, hy) = ((a[0] - b[0]) / 2.0, (a[1] - b[1]) / 2.0);
        let (mut x, mut y) = ((c * hx + s * hy) / rx, (c * hy - s * hx) / ry);
        let far = length([x, y]);
        if far > 1.0 {
            (rx, ry, x, y) = (rx * far, ry * far, x / far, y / far);
        }
        let q = (x * x + y * y).min(1.0);
        let k = if q > 0.0 { sqrt((1.0 - q) / q) } else { 0.0 } * if large == sweep { -1.0 } else { 1.0 };
        let (cx, cy) = (k * y, -k * x);
        let from = angle(y - cy, x - cx);
        let mut by = angle(-y - cy, -x - cx) - from;
        if sweep && by < 0.0 {
            by += 4.0 * HALF_PI;
        } else if !sweep && by > 0.0 {
            by -= 4.0 * HALF_PI;
        }
        let n = steps(by.abs() * sqrt(rx.max(ry) * self.fine / (8.0 * OFF)));
        // The middle, from the start of the arc.
        let place = |ux: f64, uy: f64| [c * rx * ux - s * ry * uy, s * rx * ux + c * ry * uy];
        let o = place(x - cx, y - cy);
        for i in 1..n {
            let (sin, cos) = sin_cos(from + by * i as f64 / n as f64);
            let p = place(cos, sin);
            self.put([a[0] - o[0] + p[0], a[1] - o[1] + p[1]])?;
        }
        self.put(b)
    }

    pub fn ellipse(&mut self, x: f64, y: f64, rx: f64, ry: f64) -> Result<(), Error> {
        self.rect(x - rx, y - ry, 2.0 * rx, 2.0 * ry, rx, ry)
    }

    /// A rectangle with its corners rounded by `rx` and `ry`.
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, rx: f64, ry: f64) -> Result<(), Error> {
        let (rx, ry) = (rx.min(w / 2.0), ry.min(h / 2.0));
        let (r, b) = (x + w, y + h);
        if !(rx > 0.0 && ry > 0.0) {
            self.start([x, y])?;
            self.line([r, y])?;
            self.line([r, b])?;
            self.line([x, b])?;
            return self.end(true);
        }
        self.start([x + rx, y])?;
        // Each corner: where it starts, the corner itself and where it ends.
        for (from, corner, to) in [
            ([r - rx, y], [r, y], [r, y + ry]),
            ([r, b - ry], [r, b], [r - rx, b]),
            ([x + rx, b], [x, b], [x, b - ry]),
            ([x, y + ry], [x, y], [x + rx, y]),
        ] {
            let near = |p: Point| [p[0] + (corner[0] - p[0]) * ROUND, p[1] + (corner[1] - p[1]) * ROUND];
            self.line(from)?;
            self.curve(from, near(from), near(to), to)?;
        }
        self.end(true)
    }

    /// The outlines of a path's `d`; what is before a mistake is kept.
    pub fn path(&mut self, d: &[u8]) -> Result<(), Error> {
        let mut n = Numbers(d);
        let (mut at, mut first, mut open) = ([0.0f64; 2], [0.0f64; 2], false);
        // The last command, and the last handle of a cubic or square curve.
        let (mut how, mut handle, mut last) = (0u8, [0.0; 2], 0u8);
        loop {
            n.skip();
            let Some(&c) = n.0.first() else { break };
            if c.is_ascii_alphabetic() {
                how = c;
                n.0 = &n.0[1..];
            } else if matches!(how, 0 | b'z' | b'Z') {
                break;
            }
            let from = if how.is_ascii_lowercase() { at } else { [0.0; 2] };
            let mut point = || Some([n.next()? + from[0], n.next()? + from[1]]);
            let kind = how.to_ascii_uppercase();
            if kind == b'M' {
                let Some(p) = point() else { break };
                self.start(p)?;
                (at, first, open, last) = (p, p, true, 0);
                // More points after it are lines.
                how -= 1;
                continue;
            }
            if kind == b'Z' {
                self.end(true)?;
                (at, open, last) = (first, false, 0);
                continue;
            }
            // After a Z without a move, where it was closed is the start.
            if !open {
                self.start(at)?;
                (first, open) = (at, true);
            }
            let away = [2.0 * at[0] - handle[0], 2.0 * at[1] - handle[1]];
            let to = match kind {
                b'L' => {
                    let Some(p) = point() else { break };
                    self.line(p)?;
                    p
                }
                b'H' | b'V' => {
                    let k = (kind == b'V') as usize;
                    let Some(v) = n.next() else { break };
                    let mut p = at;
                    p[k] = v + from[k];
                    self.line(p)?;
                    p
                }
                b'C' | b'S' => {
                    let one = if kind == b'C' { point() } else { Some(if last == b'C' { away } else { at }) };
                    let (Some(one), Some(two), Some(p)) = (one, point(), point()) else { break };
                    self.curve(at, one, two, p)?;
                    handle = two;
                    p
                }
                b'Q' | b'T' => {
                    let one = if kind == b'Q' { point() } else { Some(if last == b'Q' { away } else { at }) };
                    let (Some(one), Some(p)) = (one, point()) else { break };
                    // The same curve with two handles.
                    let near = |p: Point| [(p[0] + 2.0 * one[0]) / 3.0, (p[1] + 2.0 * one[1]) / 3.0];
                    self.curve(at, near(at), near(p), p)?;
                    handle = one;
                    p
                }
                b'A' => {
                    let (Some(rx), Some(ry), Some(turned)) = (n.next(), n.next(), n.next()) else { break };
                    let (Some(large), Some(sweep)) = (n.flag(), n.flag()) else { break };
                    let (Some(x), Some(y)) = (n.next(), n.next()) else { break };
                    let p = [x + from[0], y + from[1]];
                    self.arc(at, [rx, ry], turned, large, sweep, p)?;
                    p
                }
                _ => break,
            };
            at = to;
            last = match kind {
                b'C' | b'S' => b'C',
                b'Q' | b'T' => b'Q',
                _ => 0,
            };
        }
        self.end(false)
    }
}

/// Lines for a curve that needs `n` of them.
fn steps(n: f64) -> usize {
    n.min(499.0) as usize + 1
}
