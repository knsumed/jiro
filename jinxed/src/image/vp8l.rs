//! VP8L, lossless WebP (RFC 9649, section 3): pixels as Huffman codes,
//! repeats and recent colours, after changes that made them easier to pack,
//! which are undone in place at the end.

use super::{argb, carve, check_size, room, Error};
use crate::gfx::Color;

struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    buf: u64,
    cnt: u32,
}

impl Bits<'_> {
    /// The next `n` bits (up to 32), lowest first; zeros past the end,
    /// which `check` tells.
    fn get(&mut self, n: u32) -> u32 {
        while self.cnt < n {
            self.buf |= (self.d.get(self.at).copied().unwrap_or(0) as u64) << self.cnt;
            self.at += 1;
            self.cnt += 8;
        }
        let v = self.buf & ((1 << n) - 1);
        self.buf >>= n;
        self.cnt -= n;
        v as u32
    }

    fn check(&self) -> Result<(), Error> {
        if self.at > self.d.len() + self.cnt as usize / 8 { Err(Error::Damaged) } else { Ok(()) }
    }

    /// A symbol of the canonical code `c`: its longest length, how many
    /// codes there are of 1 bit, 2 bits and so on, and the symbols in order.
    fn symbol(&mut self, c: &[u16]) -> usize {
        let longest = c[0] as usize;
        let (counts, symbols) = c[1..].split_at(longest);
        let (mut code, mut first, mut index) = (0, 0, 0);
        for &n in counts {
            code |= self.get(1) as usize;
            let n = n as usize;
            if code < first + n {
                return symbols[index + code - first] as usize;
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        // Only a code of one symbol, which takes no bits, comes here.
        symbols[0] as usize
    }
}

/// Room for Huffman codes, filled from the front.
struct Arena<'a> {
    room: &'a mut [u16],
    used: usize,
}

impl Arena<'_> {
    fn push(&mut self, v: u16) -> Result<(), Error> {
        *self.room.get_mut(self.used).ok_or(Error::NoRoom)? = v;
        self.used += 1;
        Ok(())
    }

    /// Adds the code giving symbol `i` one of `lens[i]` bits, as `symbol`
    /// reads it.
    fn code(&mut self, lens: &[u8]) -> Result<(), Error> {
        let mut counts = [0u16; 16];
        lens.iter().for_each(|&l| counts[l as usize & 15] += 1);
        counts[0] = 0;
        let all = counts.iter().sum::<u16>();
        if all == 1 {
            self.push(0)?;
            return self.push(lens.iter().position(|&l| l > 0).unwrap_or(0) as u16);
        }
        // Every string of bits must be one: then no symbol is ever missing.
        let left = counts[1..].iter().fold(1i32, |left, &n| left * 2 - n as i32);
        let full = counts[1..].iter().try_fold(1i32, |left, &n| Some(left * 2 - n as i32).filter(|&l| l >= 0));
        if left != 0 || full.is_none() {
            return Err(Error::Damaged);
        }
        let longest = counts.iter().rposition(|&n| n > 0).unwrap_or(0);
        self.push(longest as u16)?;
        for &n in &counts[1..=longest] {
            self.push(n)?;
        }
        let mut next = self.used;
        let mut starts = [0; 16];
        for (l, start) in starts.iter_mut().enumerate() {
            *start = next;
            next += counts[l] as usize;
        }
        let to = &mut *self.room;
        self.used = next;
        if next > to.len() {
            return Err(Error::NoRoom);
        }
        for (s, &l) in lens.iter().enumerate().filter(|(_, &l)| l > 0) {
            to[starts[l as usize]] = s as u16;
            starts[l as usize] += 1;
        }
        Ok(())
    }

    /// Reads one of the five codes of a group, for `n` symbols.
    fn read(&mut self, bits: &mut Bits, n: usize) -> Result<(), Error> {
        let mut lens = [0u8; 256 + 24 + 2048];
        if bits.get(1) == 1 {
            let two = bits.get(1) == 1;
            let wide = bits.get(1);
            lens[bits.get(1 + 7 * wide) as usize] = 1;
            if two {
                lens[bits.get(8) as usize] = 1;
            }
            // Past `n` they would be symbols there are not.
            return if lens[n.min(256)..256].contains(&1) { Err(Error::Damaged) } else { self.code(&lens[..n]) };
        }
        const ORDER: [u8; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut kinds = [0u8; 19];
        for &i in &ORDER[..4 + bits.get(4) as usize] {
            kinds[i as usize] = bits.get(3) as u8;
        }
        let mut left = n;
        if bits.get(1) == 1 {
            let size = 2 + 2 * bits.get(3);
            left = 2 + bits.get(size) as usize;
            if left > n {
                return Err(Error::Damaged);
            }
        }
        // The code of the lengths is only needed here.
        let start = self.used;
        self.code(&kinds)?;
        let (mut i, mut last) = (0, 8);
        while i < n && left > 0 {
            left -= 1;
            let (len, times) = match bits.symbol(&self.room[start..self.used]) {
                16 => (last, 3 + bits.get(2)),
                17 => (0, 3 + bits.get(3)),
                18 => (0, 11 + bits.get(7)),
                l => (l as u8, 1),
            };
            if len > 0 {
                last = len;
            }
            lens.get_mut(i..i + times as usize).filter(|_| i + times as usize <= n).ok_or(Error::Damaged)?.fill(len);
            i += times as usize;
        }
        self.used = start;
        self.code(&lens[..n])
    }
}

/// How the pixels were changed before they were packed.
enum Change<'a> {
    /// Less a guess from the pixels next to them; which one, by squares of
    /// `1 << 1st` pixels.
    Guess(u32, &'a [Color]),
    /// Less some of their other colours.
    Colour(u32, &'a [Color]),
    /// Red and blue less green.
    Green,
    /// Places in a palette, `1 << 1st` of them in a pixel.
    Palette(u32, [Color; 256]),
}

/// The width, height and whether there may be alpha.
pub fn size(d: &[u8]) -> Result<(u32, u32), Error> {
    let mut b = Bits { d, at: 0, buf: 0, cnt: 0 };
    if b.get(8) != 0x2F {
        return Err(Error::Damaged);
    }
    let (w, h) = (b.get(14) + 1, b.get(14) + 1);
    b.get(1);
    if b.get(3) != 0 {
        return Err(Error::Damaged);
    }
    b.check()?;
    check_size(w, h)?;
    Ok((w, h))
}

/// Units in the arena for the codes of `len` bytes: codes of one symbol
/// take the most for their bits.
fn arena(len: usize) -> usize {
    (6 * len + (32 << 10)).min(8 << 20)
}

/// Pixels in a picture of a value for each square of 4 x 4, the least.
fn squares(w: usize, h: usize) -> usize {
    w.div_ceil(4) * h.div_ceil(4)
}

const CACHE: usize = 1 << 11;

/// The scratch `decode` needs for `len` bytes.
pub fn scratch(w: usize, h: usize, len: usize) -> usize {
    room::<u16>(arena(len)) + 3 * room::<Color>(squares(w, h)) + room::<Color>(CACHE)
}

/// Decodes `d` into the `w` x `h` pixels `out`; `bare`: it has no header.
pub fn decode(d: &[u8], w: usize, h: usize, bare: bool, mut scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let mut b = Bits { d, at: 0, buf: 0, cnt: 0 };
    if !bare {
        if size(d)? != (w as u32, h as u32) {
            return Err(Error::Damaged);
        }
        b.get(40);
    }
    let mut arena = Arena { room: carve(&mut scratch, arena(d.len()))?, used: 0 };
    let cache: &mut [Color] = carve(&mut scratch, CACHE)?;
    let mut changes: [Option<Change>; 4] = [const { None }; 4];
    let mut wide = w;
    let mut seen = 0;
    for change in &mut changes {
        if b.get(1) == 0 {
            break;
        }
        let kind = b.get(2);
        if seen >> kind & 1 == 1 {
            return Err(Error::Damaged);
        }
        seen |= 1 << kind;
        *change = Some(match kind {
            2 => Change::Green,
            3 => {
                let n = b.get(8) as usize + 1;
                let mut colours = [0; 256];
                pixels(&mut b, &mut arena, cache, n, None, &mut colours[..n])?;
                for i in 1..n {
                    colours[i] = add(colours[i], colours[i - 1]);
                }
                let bits = match n {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                wide = w.div_ceil(1 << bits);
                Change::Palette(bits, colours)
            }
            _ => {
                let bits = b.get(3) + 2;
                let data = squares_of(&mut b, &mut arena, cache, wide, h, bits, &mut scratch)?;
                if kind == 0 { Change::Guess(bits, data) } else { Change::Colour(bits, data) }
            }
        });
    }
    if changes[3].is_some() && b.get(1) == 1 {
        return Err(Error::Damaged);
    }
    pixels(&mut b, &mut arena, cache, wide, Some((h, &mut scratch)), &mut out[..wide * h])?;
    for change in changes.iter().rev().flatten() {
        undo(change, wide, w, h, out);
        if let Change::Palette(..) = change {
            wide = w;
        }
    }
    Ok(())
}

/// Reads a picture with a pixel for each square of `1 << bits` pixels.
fn squares_of<'a>(b: &mut Bits, arena: &mut Arena, cache: &mut [Color], w: usize, h: usize, bits: u32, scratch: &mut &'a mut [u8]) -> Result<&'a [Color], Error> {
    let (w, h) = (w.div_ceil(1 << bits), h.div_ceil(1 << bits));
    let to = carve(scratch, w * h)?;
    pixels(b, arena, cache, w, None, to)?;
    Ok(to)
}

/// The number that prefix `p` starts, with its extra bits.
fn number(b: &mut Bits, p: usize) -> usize {
    if p < 4 {
        return p + 1;
    }
    let extra = (p - 2) >> 1;
    ((2 + (p & 1)) << extra) + b.get(extra as u32) as usize + 1
}

/// Reads pixels in rows of `w`. The main picture (`main`: its height, and
/// room) may use other codes in other places.
fn pixels(b: &mut Bits, arena: &mut Arena, cache: &mut [Color], w: usize, main: Option<(usize, &mut &mut [u8])>, out: &mut [Color]) -> Result<(), Error> {
    let cache_bits = if b.get(1) == 1 { b.get(4) } else { 0 };
    if cache_bits > 11 {
        return Err(Error::Damaged);
    }
    let cached = if cache_bits > 0 { 1 << cache_bits } else { 0 };
    let (mut groups, mut square, mut which): (_, _, &[Color]) = (1, 0, &[]);
    if let Some((h, scratch)) = main {
        if b.get(1) == 1 {
            square = b.get(3) + 2;
            which = squares_of(b, arena, cache, w, h, square, scratch)?;
            groups = which.iter().map(|p| (p >> 8 & 0xFFFF) as usize).max().unwrap_or(0) + 1;
        }
    }
    // Where each group is, then the groups: the lengths of their first four
    // codes, then the five codes.
    arena.used = groups * 2;
    if arena.used > arena.room.len() {
        return Err(Error::NoRoom);
    }
    for g in 0..groups {
        let start = arena.used;
        (arena.room[2 * g], arena.room[2 * g + 1]) = (start as u16, (start >> 16) as u16);
        for _ in 0..4 {
            arena.push(0)?;
        }
        for (i, n) in [256 + 24 + cached, 256, 256, 256, 40].into_iter().enumerate() {
            let from = arena.used;
            arena.read(b, n)?;
            if i < 4 {
                arena.room[start + i] = (arena.used - from) as u16;
            }
        }
        b.check()?;
    }
    let all: &[u16] = arena.room;
    let group = |g: usize| {
        let mut at = all[2 * g] as usize | (all[2 * g + 1] as usize) << 16;
        let lens = &all[at..at + 4];
        at += 4;
        let mut codes = [&all[at..]; 5];
        for (i, &l) in lens.iter().enumerate() {
            codes[i + 1] = &codes[i][l as usize..];
        }
        codes
    };
    cache[..cached].fill(0);
    let mut codes = group(0);
    let (mut at, mut x, mut y, mut stored) = (0, 0, 0, 0);
    let across = w.div_ceil(1 << square);
    let mut now = 0;
    while at < out.len() {
        if !which.is_empty() {
            let g = which[(y >> square) * across + (x >> square)] >> 8 & 0xFFFF;
            if g != now {
                codes = group(g as usize);
                now = g;
            }
        }
        let s = b.symbol(codes[0]);
        let len = match s {
            0..256 => {
                let (r, bl, a) = (b.symbol(codes[1]), b.symbol(codes[2]), b.symbol(codes[3]));
                out[at] = argb(a as u8, r as u8, s as u8, bl as u8);
                1
            }
            256..280 => {
                let len = number(b, s - 256);
                let p = b.symbol(codes[4]);
                let far = number(b, p);
                let back = match NEAR.get(far - 1) {
                    Some(&(dx, dy)) => (dx as isize + dy as isize * w as isize).max(1) as usize,
                    None => far - NEAR.len(),
                };
                if back > at || len > out.len() - at {
                    return Err(Error::Damaged);
                }
                for i in at..at + len {
                    out[i] = out[i - back];
                }
                len
            }
            _ => {
                // The cache is brought up to date only when it is read.
                for &p in &out[stored..at] {
                    cache[(p.wrapping_mul(0x1E35_A7BD) >> (32 - cache_bits)) as usize] = p;
                }
                stored = at;
                out[at] = cache[s - 280];
                1
            }
        };
        at += len;
        x += len;
        if x >= w {
            (x, y) = (x % w, y + x / w);
            b.check()?;
        }
    }
    b.check()
}

/// Adds the four parts of two pixels, each by itself.
fn add(a: Color, b: Color) -> Color {
    let ag = (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00;
    let rb = (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF;
    ag | rb
}

fn half(a: Color, b: Color) -> Color {
    ((a ^ b) & 0xFEFE_FEFE) / 2 + (a & b)
}

fn undo(change: &Change, wide: usize, w: usize, h: usize, out: &mut [Color]) {
    match change {
        Change::Green => {
            for p in &mut out[..wide * h] {
                let g = *p >> 8 & 0xFF;
                *p = add(*p, g << 16 | g);
            }
        }
        Change::Colour(bits, how) => {
            let across = wide.div_ceil(1 << bits);
            for (y, row) in out[..wide * h].chunks_exact_mut(wide).enumerate() {
                for (x, p) in row.iter_mut().enumerate() {
                    let [_, rb, gb, gr] = how[(y >> bits) * across + (x >> bits)].to_be_bytes();
                    let part = |t: u8, c: u8| ((t as i8 as i32 * c as i8 as i32) >> 5) as u8;
                    let [a, r, g, b] = p.to_be_bytes();
                    let r = r.wrapping_add(part(gr, g));
                    *p = argb(a, r, g, b.wrapping_add(part(gb, g)).wrapping_add(part(rb, r)));
                }
            }
        }
        Change::Guess(bits, how) => {
            let across = wide.div_ceil(1 << bits);
            for y in 0..h {
                for x in 0..wide {
                    let at = y * wide + x;
                    let guess = match (x, y) {
                        (0, 0) => 0xFF00_0000,
                        (_, 0) => out[at - 1],
                        (0, _) => out[at - wide],
                        // Past the right end is the next row's first pixel.
                        _ => guess(how[(y >> bits) * across + (x >> bits)] >> 8 & 15, out[at - 1], &out[at - wide - 1..at - wide + 2]),
                    };
                    out[at] = add(out[at], guess);
                }
            }
        }
        Change::Palette(bits, colours) => {
            // In place, from the end: no pixel is written before it is read.
            let (per, size) = ((1usize << bits) - 1, 8 >> bits);
            for y in (0..h).rev() {
                for x in (0..w).rev() {
                    let all = out[y * wide + (x >> bits)] >> 8 & 0xFF;
                    let i = all >> ((x & per) * size) & ((1 << size) - 1);
                    out[y * w + x] = colours[i as usize];
                }
            }
        }
    }
}

/// Guess number `mode` for a pixel, from the one on its left and the three
/// above it.
fn guess(mode: u32, l: Color, above: &[Color]) -> Color {
    let (tl, t, tr) = (above[0], above[1], above[2]);
    // Each part by itself, then kept in range.
    let each = |f: &dyn Fn(i32, i32, i32) -> i32| {
        let part = |s: u32| (f((l >> s & 0xFF) as i32, (t >> s & 0xFF) as i32, (tl >> s & 0xFF) as i32).clamp(0, 255) as u32) << s;
        part(24) | part(16) | part(8) | part(0)
    };
    match mode {
        1 => l,
        2 => t,
        3 => tr,
        4 => tl,
        5 => half(half(l, tr), t),
        6 => half(l, tl),
        7 => half(l, t),
        8 => half(tl, t),
        9 => half(t, tr),
        10 => half(half(l, tl), half(t, tr)),
        11 => {
            // Left or above, whichever is nearer to left + above - corner.
            let far = |a: Color| [24, 16, 8, 0].map(|s| (a >> s & 0xFF).abs_diff(tl >> s & 0xFF)).iter().sum::<u32>();
            if far(t) < far(l) { l } else { t }
        }
        12 => each(&|l, t, tl| l + t - tl),
        13 => each(&|l, t, tl| (l + t) / 2 + ((l + t) / 2 - tl) / 2),
        _ => 0xFF00_0000,
    }
}

/// The places that the first distances name: how far left and up (3.6.2.2).
const NEAR: [(i8, i8); 120] = [
    (0, 1), (1, 0), (1, 1), (-1, 1), (0, 2), (2, 0), (1, 2), (-1, 2), (2, 1), (-2, 1), (2, 2), (-2, 2), (0, 3), (3, 0),
    (1, 3), (-1, 3), (3, 1), (-3, 1), (2, 3), (-2, 3), (3, 2), (-3, 2), (0, 4), (4, 0), (1, 4), (-1, 4), (4, 1), (-4, 1),
    (3, 3), (-3, 3), (2, 4), (-2, 4), (4, 2), (-4, 2), (0, 5), (3, 4), (-3, 4), (4, 3), (-4, 3), (5, 0), (1, 5), (-1, 5),
    (5, 1), (-5, 1), (2, 5), (-2, 5), (5, 2), (-5, 2), (4, 4), (-4, 4), (3, 5), (-3, 5), (5, 3), (-5, 3), (0, 6), (6, 0),
    (1, 6), (-1, 6), (6, 1), (-6, 1), (2, 6), (-2, 6), (6, 2), (-6, 2), (4, 5), (-4, 5), (5, 4), (-5, 4), (3, 6), (-3, 6),
    (6, 3), (-6, 3), (0, 7), (7, 0), (1, 7), (-1, 7), (5, 5), (-5, 5), (7, 1), (-7, 1), (4, 6), (-4, 6), (6, 4), (-6, 4),
    (2, 7), (-2, 7), (7, 2), (-7, 2), (3, 7), (-3, 7), (7, 3), (-7, 3), (5, 6), (-5, 6), (6, 5), (-6, 5), (8, 0), (4, 7),
    (-4, 7), (7, 4), (-7, 4), (8, 1), (8, 2), (6, 6), (-6, 6), (8, 3), (5, 7), (-5, 7), (7, 5), (-7, 5), (8, 4), (6, 7),
    (-6, 7), (7, 6), (-7, 6), (8, 5), (7, 7), (-7, 7), (8, 6), (8, 7),
];
