//! Vorbis I in Ogg, as its specification at xiph.org has it.
//! shortcut: no floor of type 0, which only the first beta encoders wrote
//! (such a file is `Unsupported`); it needs a cosine for each line.

use alloc::vec::Vec;

use crate::bits::{Code, LowBits};
use crate::ogg::{self, Packets};
use crate::trig::{cos, sin, turn};
use crate::{stereo, tags, Error, Frame, Input, Tags, RATES};

const CHANNELS_MAX: usize = 8;
/// Entries of all codebooks together, and the numbers they stand for:
/// real files stay far below.
const ENTRIES_MAX: usize = 1 << 19;
const VALUES_MAX: usize = 1 << 20;
/// The bits after the point of a residue, a floor and a line.
const RESIDUE: i32 = 12;
const FLOOR: i32 = 40;
const LINE: i32 = 28;

struct Book {
    dims: usize,
    code: Code,
    /// `dims` numbers for each entry; empty: it is only for its symbols.
    values: Vec<i32>,
}

struct Class {
    dims: usize,
    /// Bits that choose one of `books`, and the book they are read with.
    bits: u32,
    master: usize,
    books: [Option<u8>; 8],
}

struct Floor {
    parts: Vec<u8>,
    classes: Vec<Class>,
    multiplier: u32,
    /// Where the curve's points are, and for each: the nearest one before it
    /// in the list on its left, and on its right.
    x: Vec<u32>,
    near: Vec<(usize, usize)>,
    /// The points from left to right.
    order: Vec<usize>,
}

struct Residue {
    kind: u32,
    from: usize,
    to: usize,
    part: usize,
    classes: usize,
    master: usize,
    /// For each class, the book of each pass.
    books: Vec<[Option<u8>; 8]>,
}

struct Mapping {
    couples: Vec<(usize, usize)>,
    /// For each channel, its submap; then each one's floor and residue.
    of: [usize; CHANNELS_MAX],
    parts: Vec<(usize, usize)>,
}

struct Setup {
    channels: usize,
    books: Vec<Book>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    /// Is it a long block, and its mapping.
    modes: Vec<(bool, usize)>,
    /// Short and long blocks.
    blocks: [Block; 2],
    /// What a floor's step is, 1 << `FLOOR` each.
    steps: Vec<i64>,
}

pub struct Vorbis {
    s: Setup,
    packets: Packets,
    /// The first page with sound.
    from: u64,
    /// Each channel's second half of the last block.
    over: Vec<Vec<i64>>,
    /// The next frame; not known after a seek until a page says it.
    now: u64,
    known: bool,
    /// Frames before this one are left out.
    want: u64,
    frames: u64,
}

/// How many bits `n` takes.
fn width(n: u32) -> u32 {
    32 - n.leading_zeros()
}

/// `n` 2^`exp`, `point` bits after the point, no bigger than an i32.
fn fixed(n: i64, exp: i32, point: i32) -> i64 {
    let up = exp + point;
    let v = match up {
        0..=62 if n.unsigned_abs().leading_zeros() as i32 > up => n << up,
        0.. => if n == 0 { 0 } else { i64::MAX * n.signum() },
        -62..=-1 => (n + (1 << (-up - 1))) >> -up,
        _ => 0,
    };
    v.clamp(i32::MIN as i64 / 4, i32::MAX as i64 / 4)
}

/// One of the setup's floats: a number, and the power of 2 it is times.
fn float(v: u32) -> (i64, i32) {
    let n = (v & 0x1F_FFFF) as i64;
    (if v >> 31 == 1 { -n } else { n }, (v >> 21 & 0x3FF) as i32 - 788)
}

impl Book {
    fn read(r: &mut LowBits, room: &mut (usize, usize)) -> Option<Book> {
        if r.get(24) != 0x56_4342 {
            return None;
        }
        let (dims, entries) = (r.get(16) as usize, r.get(24) as usize);
        room.0 = room.0.checked_sub(entries)?;
        let mut lengths = alloc::vec![0u8; entries];
        if r.bit() {
            // Ordered: how many there are of each length.
            let (mut at, mut len) = (0, r.get(5) + 1);
            while at < entries {
                let n = r.get(width((entries - at) as u32)) as usize;
                if len > 32 || r.over() {
                    return None;
                }
                lengths.get_mut(at..at + n)?.fill(len as u8);
                (at, len) = (at + n, len + 1);
            }
        } else {
            let sparse = r.bit();
            for l in &mut lengths {
                if !sparse || r.bit() {
                    *l = r.get(5) as u8 + 1;
                }
            }
            if r.over() {
                return None;
            }
        }
        let code = Book::codes(&lengths)?;
        let kind = r.get(4);
        let mut values = Vec::new();
        if kind == 1 || kind == 2 {
            let (low, step) = (float(r.get(32)), float(r.get(32)));
            let (bits, adds) = (r.get(4) + 1, r.bit());
            let all = entries.checked_mul(dims)?;
            room.1 = room.1.checked_sub(all)?;
            // Kind 1: every combination of a few numbers.
            let few = if kind == 1 { (1..=entries).take_while(|n| n.checked_pow(dims as u32).is_some_and(|p| p <= entries)).last()? } else { all };
            let each: Vec<i64> = (0..few).map(|_| r.get(bits) as i64).collect();
            if r.over() || dims == 0 {
                return None;
            }
            let low = fixed(low.0, low.1, RESIDUE);
            values.reserve_exact(all);
            for e in 0..entries {
                let (mut rest, mut before) = (e, 0i64);
                for d in 0..dims {
                    let n = if kind == 1 { each[rest % few] } else { each[e * dims + d] };
                    rest /= few;
                    let v = low + fixed(n * step.0, step.1, RESIDUE) + before;
                    let v = v.clamp(i32::MIN as i64 / 2, i32::MAX as i64 / 2);
                    if adds {
                        before = v;
                    }
                    values.push(v as i32);
                }
            }
        } else if kind != 0 {
            return None;
        }
        Some(Book { dims, code, values })
    }

    /// Each entry gets the lowest code of its length that is free.
    fn codes(lengths: &[u8]) -> Option<Code> {
        let mut codes = Vec::new();
        // For each length, a free code of that length, if there is one.
        let mut free = [None; 33];
        free[0] = Some(0u32);
        for (i, &len) in lengths.iter().enumerate().filter(|(_, l)| **l > 0) {
            let len = len as usize;
            let from = (0..=len).rev().find(|l| free[*l].is_some())?;
            let code = free[from].take()?;
            // What is left of it: the other half at each length.
            for l in from + 1..=len {
                free[l] = Some(code | 1 << (32 - l));
            }
            codes.push((code, len as u8, i as u32));
        }
        // A book of one entry has the code 0, and any bit will do.
        if let [(0, 1, only)] = codes[..] {
            codes.push((1 << 31, 1, only));
        } else if codes.len() > 1 && free.iter().any(|f| f.is_some()) {
            return None;
        }
        Some(Code::new(codes))
    }

    /// The numbers of the next entry.
    fn next(&self, r: &mut LowBits) -> Option<&[i32]> {
        let e = r.code(&self.code)? as usize;
        self.values.get(e * self.dims..(e + 1) * self.dims)
    }
}

impl Floor {
    fn read(r: &mut LowBits, books: usize) -> Option<Floor> {
        let parts: Vec<u8> = (0..r.get(5)).map(|_| r.get(4) as u8).collect();
        let count = parts.iter().map(|c| *c as usize + 1).max().unwrap_or(0);
        let mut classes = Vec::new();
        for _ in 0..count {
            let (dims, bits) = (r.get(3) as usize + 1, r.get(2));
            let master = if bits > 0 { r.get(8) as usize } else { 0 };
            let mut own = [None; 8];
            for b in &mut own[..1 << bits] {
                *b = (r.get(8) as u8).checked_sub(1);
                if b.is_some_and(|b| b as usize >= books) {
                    return None;
                }
            }
            if master >= books {
                return None;
            }
            classes.push(Class { dims, bits, master, books: own });
        }
        let multiplier = r.get(2) + 1;
        let bits = r.get(4);
        let mut x = Vec::from([0, 1 << bits]);
        for c in &parts {
            for _ in 0..classes[*c as usize].dims {
                x.push(r.get(bits));
            }
        }
        if x.len() > 65 || r.over() {
            return None;
        }
        let mut order: Vec<usize> = (0..x.len()).collect();
        order.sort_by_key(|i| x[*i]);
        if order.windows(2).any(|w| x[w[0]] == x[w[1]]) {
            return None;
        }
        let near = (0..x.len()).map(|i| {
            let left = (0..i).filter(|k| x[*k] < x[i]).max_by_key(|k| x[*k]);
            let right = (0..i).filter(|k| x[*k] > x[i]).min_by_key(|k| x[*k]);
            (left.unwrap_or(0), right.unwrap_or(1))
        });
        let near = near.collect();
        Some(Floor { parts, classes, multiplier, x, near, order })
    }

    /// The points of a block's curve, where they are used; `None` for a
    /// channel that is silent.
    fn points(&self, r: &mut LowBits, books: &[Book]) -> Option<Vec<Option<i32>>> {
        if !r.bit() {
            return None;
        }
        let range = [256, 128, 86, 64][self.multiplier as usize - 1];
        let bits = width(range as u32 - 1);
        let mut y = Vec::from([r.get(bits) as i32, r.get(bits) as i32]);
        for c in &self.parts {
            let c = &self.classes[*c as usize];
            let mut which = if c.bits > 0 { r.code(&books[c.master].code)? } else { 0 };
            for _ in 0..c.dims {
                let book = c.books[(which & ((1 << c.bits) - 1)) as usize];
                which >>= c.bits;
                y.push(match book {
                    Some(b) => r.code(&books[b as usize].code)? as i32,
                    None => 0,
                });
            }
        }
        if r.over() {
            return None;
        }
        let mut out: Vec<Option<i32>> = Vec::from([Some(y[0]), Some(y[1])]);
        // What each point is, used or not.
        let mut is = Vec::from([y[0], y[1]]);
        for i in 2..y.len() {
            let (l, h) = self.near[i];
            let guess = line(self.x[l], is[l], self.x[h], is[h], self.x[i]);
            let (over, under) = (range - guess, guess);
            let v = y[i];
            if v == 0 {
                out.push(None);
                is.push(guess);
                continue;
            }
            // Its neighbours are points of the curve too.
            (out[l], out[h]) = (Some(is[l]), Some(is[h]));
            let both = 2 * over.min(under);
            let v = if v >= both {
                if over > under { v - under + guess } else { guess - v + over - 1 }
            } else if v % 2 == 1 {
                guess - (v + 1) / 2
            } else {
                guess + v / 2
            };
            let v = v.clamp(0, range - 1);
            out.push(Some(v));
            is.push(v);
        }
        Some(out)
    }

    /// Multiplies `lines` (residues) with the curve.
    fn apply(&self, points: &[Option<i32>], steps: &[i64], lines: &mut [i32]) {
        let n = lines.len();
        let mut put = |x: usize, y: i32| {
            let step = steps[(y as usize).min(255)];
            let v = (lines[x] as i128 * step as i128) >> (RESIDUE + FLOOR - LINE);
            lines[x] = v.clamp(-(1 << 30), 1 << 30) as i32;
        };
        let by = self.multiplier as i32;
        let mut points = self.order.iter().filter_map(|&i| Some((self.x[i] as usize, points[i]? * by)));
        let Some((mut lx, mut ly)) = points.next() else { return };
        for (hx, hy) in points {
            // Bresenham's line, as the specification draws it.
            let (dx, dy) = ((hx - lx) as i32, hy - ly);
            let base = dy / dx;
            let (rest, sy) = (dy.abs() - (base * dx).abs(), if dy < 0 { base - 1 } else { base + 1 });
            let (mut y, mut err) = (ly, 0);
            for x in lx..hx.min(n) {
                put(x, y);
                err += rest;
                if err >= dx {
                    err -= dx;
                    y += sy;
                } else {
                    y += base;
                }
            }
            (lx, ly) = (hx, hy);
        }
        for x in lx..n {
            put(x, ly);
        }
    }
}

/// Where the line from (`x0`, `y0`) to (`x1`, `y1`) is at `x`.
fn line(x0: u32, y0: i32, x1: u32, y1: i32, x: u32) -> i32 {
    let (dy, dx) = (y1 - y0, (x1 - x0) as i32);
    let off = dy.abs() * (x - x0) as i32 / dx;
    if dy < 0 { y0 - off } else { y0 + off }
}

impl Residue {
    fn read(r: &mut LowBits, books: &[Book]) -> Option<Residue> {
        let kind = r.get(16);
        let (from, to, part) = (r.get(24) as usize, r.get(24) as usize, r.get(24) as usize + 1);
        let (classes, master) = (r.get(6) as usize + 1, r.get(8) as usize);
        let used: Vec<u32> = (0..classes)
            .map(|_| {
                let low = r.get(3);
                low | if r.bit() { r.get(5) << 3 } else { 0 }
            })
            .collect();
        let mut all = Vec::new();
        for used in used {
            let mut own = [None; 8];
            for (_, b) in own.iter_mut().enumerate().filter(|(k, _)| used >> k & 1 == 1) {
                let n = r.get(8) as u8;
                // It must stand for numbers that fill a part.
                let book = books.get(n as usize)?;
                if book.values.is_empty() || part % book.dims != 0 {
                    return None;
                }
                *b = Some(n);
            }
            all.push(own);
        }
        let ok = kind <= 2 && to >= from && books.get(master)?.dims > 0 && !r.over();
        ok.then_some(Residue { kind, from, to, part, classes, master, books: all })
    }

    /// Adds what is read to `out`, a vector for each channel; `on` says which
    /// ones there is something for. The end of the packet ends it.
    fn read_all(&self, r: &mut LowBits, books: &[Book], out: &mut [Vec<i32>], on: &[bool]) {
        if !on.iter().any(|o| *o) {
            return;
        }
        if self.kind == 2 {
            // One vector, its numbers dealt to the channels in turn.
            let c = out.len();
            let n = out[0].len() * c;
            let mut all = alloc::vec![0; n];
            self.passes(r, books, core::slice::from_mut(&mut all), &[true]);
            for (i, v) in all.into_iter().enumerate() {
                out[i % c][i / c] = v;
            }
        } else {
            self.passes(r, books, out, on);
        }
    }

    fn passes(&self, r: &mut LowBits, books: &[Book], out: &mut [Vec<i32>], on: &[bool]) -> Option<()> {
        let n = out[0].len();
        let (from, to) = (self.from.min(n), self.to.min(n));
        let parts = (to - from) / self.part;
        let master = &books[self.master];
        let mut class = alloc::vec![0u8; parts * out.len()];
        for pass in 0..8 {
            for first in (0..parts).step_by(master.dims) {
                if pass == 0 {
                    for (c, _) in on.iter().enumerate().filter(|o| *o.1) {
                        let mut v = r.code(&master.code)? as usize;
                        // The last digit is the last part's.
                        for i in (0..master.dims).rev() {
                            if first + i < parts {
                                class[c * parts + first + i] = (v % self.classes) as u8;
                            }
                            v /= self.classes;
                        }
                    }
                }
                for p in first..(first + master.dims).min(parts) {
                    for (c, _) in on.iter().enumerate().filter(|o| *o.1) {
                        let Some(b) = self.books[class[c * parts + p] as usize][pass] else { continue };
                        let book = &books[b as usize];
                        let at = from + p * self.part;
                        let lines = &mut out[c][at..at + self.part];
                        let steps = self.part / book.dims;
                        for s in 0..steps {
                            for (d, v) in book.next(r)?.iter().enumerate() {
                                let i = if self.kind == 0 { s + d * steps } else { s * book.dims + d };
                                lines[i] = lines[i].saturating_add(*v);
                            }
                        }
                    }
                }
            }
        }
        Some(())
    }
}

impl Mapping {
    fn read(r: &mut LowBits, channels: usize, floors: usize, residues: usize) -> Option<Mapping> {
        if r.get(16) != 0 {
            return None;
        }
        let parts = if r.bit() { r.get(4) as usize + 1 } else { 1 };
        let mut couples = Vec::new();
        if r.bit() {
            let bits = width(channels as u32 - 1);
            for _ in 0..r.get(8) + 1 {
                let (m, a) = (r.get(bits) as usize, r.get(bits) as usize);
                if m == a || m >= channels || a >= channels {
                    return None;
                }
                couples.push((m, a));
            }
        }
        if r.get(2) != 0 {
            return None;
        }
        let mut of = [0; CHANNELS_MAX];
        if parts > 1 {
            for o in &mut of[..channels] {
                *o = r.get(4) as usize;
            }
        }
        let parts: Vec<_> = (0..parts)
            .map(|_| {
                r.get(8);
                (r.get(8) as usize, r.get(8) as usize)
            })
            .collect();
        let ok = of.iter().all(|o| *o < parts.len()) && parts.iter().all(|p| p.0 < floors && p.1 < residues);
        (ok && !r.over()).then_some(Mapping { couples, of, parts })
    }
}

impl Setup {
    fn read(b: &[u8], channels: usize, sizes: [usize; 2]) -> Result<Setup, Error> {
        let mut r = LowBits::new(b);
        let r = &mut r;
        let mut room = (ENTRIES_MAX, VALUES_MAX);
        let bad = Error::Damaged;
        let books = (0..r.get(8) + 1).map(|_| Book::read(r, &mut room)).collect::<Option<Vec<_>>>().ok_or(bad)?;
        for _ in 0..r.get(6) + 1 {
            if r.get(16) != 0 {
                return Err(bad);
            }
        }
        let mut floors = Vec::new();
        for _ in 0..r.get(6) + 1 {
            match r.get(16) {
                0 => return Err(Error::Unsupported),
                1 => floors.push(Floor::read(r, books.len()).ok_or(bad)?),
                _ => return Err(bad),
            }
        }
        let residues = (0..r.get(6) + 1).map(|_| Residue::read(r, &books)).collect::<Option<Vec<_>>>().ok_or(bad)?;
        let mappings = (0..r.get(6) + 1).map(|_| Mapping::read(r, channels, floors.len(), residues.len())).collect::<Option<Vec<_>>>().ok_or(bad)?;
        let mut modes = Vec::new();
        for _ in 0..r.get(6) + 1 {
            let long = r.bit();
            let plain = r.get(32) == 0;
            let mapping = r.get(8) as usize;
            if !plain || mapping >= mappings.len() {
                return Err(bad);
            }
            modes.push((long, mapping));
        }
        if !r.bit() || r.over() {
            return Err(bad);
        }
        // The table of floor steps: the same ratio each time, from 1.065e-7
        // to 1.
        let mut steps = alloc::vec![0i64; 256];
        let mut v = 1i128 << 100;
        for s in steps.iter_mut().rev() {
            *s = (v >> (100 - FLOOR)) as i64;
            v = v / 1_064_985_633 * 1_000_000_000;
        }
        Ok(Setup { channels, books, floors, residues, mappings, modes, blocks: sizes.map(Block::new), steps })
    }
}

/// The transform for blocks of one size.
struct Block {
    size: usize,
    /// The rising half of the window.
    slope: Vec<i64>,
    /// exp(-i pi (8n + 1) / (4 size)), and exp(-2 i pi n / (size / 4)) for
    /// the first half of the circle.
    twist: Vec<(i64, i64)>,
    circle: Vec<(i64, i64)>,
}

type Complex = (i64, i64);

/// Wrapping: in a good file nothing is near that big.
fn times(a: Complex, b: Complex) -> Complex {
    let m = |x: i64, y: i64| x.wrapping_mul(y);
    (m(a.0, b.0).wrapping_sub(m(a.1, b.1)) >> 30, m(a.0, b.1).wrapping_add(m(a.1, b.0)) >> 30)
}

impl Block {
    fn new(size: usize) -> Block {
        let n = size as u64;
        let slope = (0..n / 2).map(|i| {
            let s = sin(turn(2 * i + 1, 4 * n));
            // sin(pi / 2 * s^2): a quarter turn is 1 << 30.
            sin(((s * s) >> 30) as u32)
        });
        let slope = slope.collect();
        let twist = (0..n / 4).map(|k| turn(8 * k + 1, 8 * n)).map(|t| (cos(t), -sin(t))).collect();
        let circle = (0..n / 8).map(|k| turn(4 * k, n)).map(|t| (cos(t), -sin(t))).collect();
        Block { size, slope, twist, circle }
    }

    /// The samples of a block, before its window, of `size / 2` lines.
    fn samples(&self, lines: &[i32]) -> Vec<i64> {
        // A DCT-IV of the lines, by a Fourier transform half as long.
        let half = self.size / 2;
        let quarter = half / 2;
        let bits = quarter.trailing_zeros();
        let mut z = alloc::vec![(0, 0); quarter];
        for n in 0..quarter {
            let v = (lines[2 * n] as i64, lines[half - 1 - 2 * n] as i64);
            z[n.reverse_bits() >> (usize::BITS - bits)] = times(v, self.twist[n]);
        }
        let mut len = 1;
        while len < quarter {
            let step = quarter / 2 / len;
            for part in z.chunks_exact_mut(2 * len) {
                let (a, b) = part.split_at_mut(len);
                for (k, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let t = times(*b, self.circle[k * step]);
                    *b = (a.0.wrapping_sub(t.0), a.1.wrapping_sub(t.1));
                    *a = (a.0.wrapping_add(t.0), a.1.wrapping_add(t.1));
                }
            }
            len *= 2;
        }
        let mut u = alloc::vec![0; half];
        for (k, (z, t)) in z.iter().zip(&self.twist).enumerate() {
            let y = times(*z, *t);
            (u[2 * k], u[half - 1 - 2 * k]) = (y.0, y.1.wrapping_neg());
        }
        // The block is that, unfolded.
        let mut out = Vec::with_capacity(self.size);
        out.extend_from_slice(&u[quarter..]);
        out.extend(u.iter().rev().map(|v| v.wrapping_neg()));
        out.extend(u[..quarter].iter().map(|v| v.wrapping_neg()));
        out
    }
}

fn header(packet: &[u8], kind: u8) -> Option<&[u8]> {
    packet.strip_prefix(&[kind]).and_then(|p| p.strip_prefix(b"vorbis"))
}

/// The stream's first packets: its serial number and what the first says.
fn stream(input: &mut Input, start: u64) -> Result<Packets, Error> {
    let mut at = start;
    // Other streams may start before it.
    for _ in 0..16 {
        let p = ogg::find(input, at, input.size, None).filter(|p| p.first).ok_or(Error::Unsupported)?;
        let mut packets = Packets::new(p.serial, p.at);
        if packets.read(input).is_some() && header(&packets.packet, 1).is_some() {
            return Ok(packets);
        }
        at = p.at + p.len as u64;
    }
    Err(Error::Unsupported)
}

/// The picture in the comments.
pub fn cover(input: &mut Input) -> Option<Vec<u8>> {
    let mut packets = stream(input, 0).ok()?;
    packets.read(input)?;
    tags::picture_in_comments(header(&packets.packet, 3)?)
}

impl Vorbis {
    pub fn open(input: &mut Input, start: u64, tags: &mut Tags) -> Result<(Vorbis, u32, u64), Error> {
        let mut packets = stream(input, start)?;
        let id: [u8; 23] = header(&packets.packet, 1).and_then(|b| b.get(..23)).ok_or(Error::Damaged)?.try_into().unwrap();
        let (channels, rate) = (id[4] as usize, u32::from_le_bytes(id[5..9].try_into().unwrap()));
        let sizes = [id[21] & 15, id[21] >> 4].map(|b| 1usize << b);
        if id[..4] != [0; 4] || channels == 0 || !RATES.contains(&rate) || sizes[0] > sizes[1] || !sizes.iter().all(|s| (64..=8192).contains(s)) {
            return Err(Error::Damaged);
        }
        if channels > CHANNELS_MAX {
            return Err(Error::Unsupported);
        }
        packets.read(input).ok_or(Error::Damaged)?;
        tags::comments(header(&packets.packet, 3).ok_or(Error::Damaged)?, tags);
        packets.read(input).ok_or(Error::Damaged)?;
        let s = Setup::read(header(&packets.packet, 5).ok_or(Error::Damaged)?, channels, sizes)?;
        let from = packets.next;
        let frames = ogg::last(input, packets.serial).map_or(0, |p| p.granule as u64);
        let over = alloc::vec![Vec::new(); channels];
        Ok((Vorbis { s, packets, from, over, now: 0, known: true, want: 0, frames }, rate, frames))
    }

    pub fn next(&mut self, input: &mut Input, out: &mut Vec<Frame>) -> Result<bool, Error> {
        loop {
            let Some(ends) = self.packets.read(input) else { return Ok(false) };
            let had = out.len();
            if self.block(out).is_none() {
                // No sound, or damaged: silence for as long as is known.
                out.truncate(had);
            }
            let n = (out.len() - had) as u64;
            match (self.known, ends.granule) {
                (false, Some(g)) => (self.known, self.now) = (true, g as u64),
                (false, None) => {}
                (true, _) => {
                    let start = self.now;
                    self.now += n;
                    let end = if ends.last { ends.granule.map_or(self.now, |g| self.now.min(g as u64)) } else { self.now };
                    out.truncate(had + end.saturating_sub(start) as usize);
                    let early = self.want.saturating_sub(start).min((out.len() - had) as u64) as usize;
                    out.drain(had..had + early);
                    if out.len() > had {
                        return Ok(true);
                    }
                    continue;
                }
            }
            out.truncate(had);
        }
    }

    /// Decodes the packet: the frames from the middle of the last block to
    /// the middle of this one.
    fn block(&mut self, out: &mut Vec<Frame>) -> Option<()> {
        let s = &self.s;
        let mut r = LowBits::new(&self.packets.packet);
        if r.bit() {
            return None;
        }
        let &(long, mapping) = s.modes.get(r.get(width(s.modes.len() as u32 - 1)) as usize)?;
        // Are the blocks before and after it long ones?
        let (before, after) = if long { (r.bit(), r.bit()) } else { (false, false) };
        if r.over() {
            return None;
        }
        let m = &s.mappings[mapping];
        let block = &s.blocks[long as usize];
        let n = block.size;
        let points: Vec<_> = (0..s.channels).map(|c| s.floors[m.parts[m.of[c]].0].points(&mut r, &s.books)).collect();
        let mut on: Vec<bool> = points.iter().map(|p| p.is_some()).collect();
        for &(a, b) in &m.couples {
            if on[a] || on[b] {
                (on[a], on[b]) = (true, true);
            }
        }
        let mut lines = alloc::vec![Vec::new(); s.channels];
        for (i, (_, residue)) in m.parts.iter().enumerate() {
            let own: Vec<usize> = (0..s.channels).filter(|c| m.of[*c] == i).collect();
            if own.is_empty() {
                continue;
            }
            let on: Vec<bool> = own.iter().map(|c| on[*c]).collect();
            let mut part = alloc::vec![alloc::vec![0i32; n / 2]; own.len()];
            s.residues[*residue].read_all(&mut r, &s.books, &mut part, &on);
            for (c, p) in own.into_iter().zip(part) {
                lines[c] = p;
            }
        }
        for &(a, b) in m.couples.iter().rev() {
            for i in 0..n / 2 {
                let (m, d) = (lines[a][i], lines[b][i]);
                (lines[a][i], lines[b][i]) = match (m > 0, d > 0) {
                    (true, true) => (m, m.saturating_sub(d)),
                    (true, false) => (m.saturating_add(d), m),
                    (false, true) => (m, m.saturating_add(d)),
                    (false, false) => (m.saturating_sub(d), m),
                };
            }
        }
        let slopes = [&s.blocks[before as usize].slope, &s.blocks[after as usize].slope];
        let had = self.over[0].len();
        let count = if had == 0 { 0 } else { (had + n / 2) / 2 };
        let mut sound = Vec::with_capacity(s.channels);
        for (c, mut lines) in lines.into_iter().enumerate() {
            let mut y = match &points[c] {
                Some(p) => {
                    s.floors[m.parts[m.of[c]].0].apply(p, &s.steps, &mut lines);
                    block.samples(&lines)
                }
                None => alloc::vec![0; n],
            };
            let (left, right) = y.split_at_mut(n / 2);
            // Each half rises in the middle of it.
            for (half, slope, back) in [(left, slopes[0], false), (right, slopes[1], true)] {
                let edge = (n / 2 - slope.len()) / 2;
                for i in 0..n / 2 {
                    let at = if back { n / 2 - 1 - i } else { i };
                    half[at] = match i.checked_sub(edge) {
                        None => 0,
                        Some(k) => slope.get(k).map_or(half[at], |w| half[at].wrapping_mul(*w) >> 30),
                    };
                }
            }
            let over = core::mem::replace(&mut self.over[c], y[n / 2..].to_vec());
            let from = n / 2 - count.min(n / 2);
            let skip = count.saturating_sub(n / 2);
            sound.push((0..count).map(|i| {
                let new = if i >= skip { y[from + i - skip] } else { 0 };
                let v = over.get(i).copied().unwrap_or(0).wrapping_add(new);
                ((v + (1 << (LINE - 24))) >> (LINE - 23)).clamp(-(1 << 26), 1 << 26) as i32
            }).collect::<Vec<i32>>());
        }
        // The order FLAC has them in.
        let order: &[usize] = match s.channels {
            3 => &[0, 2, 1],
            5 => &[0, 2, 1, 3, 4],
            6 => &[0, 2, 1, 5, 3, 4],
            7 => &[0, 2, 1, 6, 5, 3, 4],
            8 => &[0, 2, 1, 7, 5, 6, 3, 4],
            _ => &[0, 1, 2, 3],
        };
        let mut one = [0; CHANNELS_MAX];
        for i in 0..count {
            for (o, c) in one[..s.channels].iter_mut().zip(order) {
                *o = sound[*c][i];
            }
            out.push(stereo(&one[..s.channels]));
        }
        Some(())
    }

    /// Goes to frame `to`: to the last page that ends before it, whose end
    /// says where that is.
    pub fn seek(&mut self, input: &mut Input, to: u64) -> Result<u64, Error> {
        let to = if self.frames > 0 { to.min(self.frames) } else { to };
        let (mut low, mut high) = (self.from, input.size);
        let mut best = None;
        while low < high {
            let mid = low + (high - low) / 2;
            let mut p = ogg::find(input, mid, high, Some(self.packets.serial));
            // One that a packet goes on through does not say.
            for _ in 0..64 {
                let Some(q) = p.filter(|p| p.granule < 0) else { break };
                p = ogg::find(input, q.at + q.len as u64, high, Some(self.packets.serial));
            }
            match p.filter(|p| p.granule >= 0 && p.granule as u64 <= to) {
                Some(p) => {
                    best = Some(p.at);
                    low = p.at + p.len as u64;
                }
                None => high = mid,
            }
        }
        self.over.iter_mut().for_each(Vec::clear);
        self.packets.go(best.unwrap_or(self.from));
        (self.known, self.now, self.want) = (best.is_none(), 0, to);
        Ok(to)
    }
}
