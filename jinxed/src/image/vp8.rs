//! VP8 key frames (RFC 6386), what lossy WebP is. The whole frame is first
//! predicted and mended in planes in scratch, as prediction needs it, then
//! its block edges are smoothed, then its colours are stretched and turned
//! into RGB with libwebp's rounding, so that the pixels are the same.

use super::vp8_tables::{AC, COEFFS, DC, KEEP, MODES};
use super::{argb, carve, check_size, le16, room, Error};
use crate::gfx::Color;

/// The arithmetic decoder: `value` holds `8 + cnt` bits not yet used up.
struct Bools<'a> {
    d: &'a [u8],
    at: usize,
    value: u64,
    cnt: i32,
    range: u32,
}

impl<'a> Bools<'a> {
    fn new(d: &'a [u8]) -> Bools<'a> {
        Bools { d, at: 0, value: 0, cnt: -8, range: 255 }
    }

    /// A bit that is 0 `p` times of 256.
    fn bool(&mut self, p: u8) -> bool {
        while self.cnt < 0 {
            // Past the end come zeros; `cut` tells.
            self.value = self.value << 8 | self.d.get(self.at).copied().unwrap_or(0) as u64;
            self.at += 1;
            self.cnt += 8;
        }
        let split = 1 + ((self.range - 1) * p as u32 >> 8);
        let bit = self.value >> self.cnt >= split as u64;
        if bit {
            self.value -= (split as u64) << self.cnt;
            self.range -= split;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - 24;
        self.range <<= shift;
        self.cnt -= shift as i32;
        bit
    }

    fn flag(&mut self) -> bool {
        self.bool(128)
    }

    fn number(&mut self, bits: u32) -> i32 {
        (0..bits).fold(0, |v, _| v << 1 | self.flag() as i32)
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let v = self.number(bits);
        if self.flag() { -v } else { v }
    }

    /// A signed number if a flag says there is one, else 0.
    fn maybe(&mut self, bits: u32) -> i32 {
        if self.flag() { self.signed(bits) } else { 0 }
    }

    fn cut(&self) -> bool {
        self.at > self.d.len() + 2
    }
}

/// The width and height, from the start of the frame.
pub fn size(d: &[u8]) -> Result<(u32, u32), Error> {
    if d.first().is_none_or(|f| f & 1 != 0) || d.get(3..6) != Some(&[0x9D, 0x01, 0x2A]) {
        return Err(Error::Damaged);
    }
    let (w, h) = (le16(d, 6)? as u32 & 0x3FFF, le16(d, 8)? as u32 & 0x3FFF);
    check_size(w, h)?;
    Ok((w, h))
}

/// The scratch `decode` needs.
pub fn scratch(w: usize, h: usize) -> usize {
    let (mw, mh) = (w.div_ceil(16), h.div_ceil(16));
    mw * mh * 384 + mw * mh + mw * 4 + room::<u16>(mw)
}

/// What multiplies the first and the other coefficients of each kind.
#[derive(Clone, Copy, Default)]
struct Quant {
    y: [i32; 2],
    y2: [i32; 2],
    uv: [i32; 2],
}

/// The frame's planes; those of colour are half as wide and high.
struct Planes<'a> {
    y: &'a mut [u8],
    uv: [&'a mut [u8]; 2],
    mw: usize,
}

const DCT: u8 = 0;
const TM: u8 = 1;
const VE: u8 = 2;
const HE: u8 = 3;

/// Decodes the frame `d`, `w` x `h`, into `out`.
pub fn decode(d: &[u8], w: usize, h: usize, mut scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    if size(d)? != (w as u32, h as u32) {
        return Err(Error::Damaged);
    }
    let (mw, mh) = (w.div_ceil(16), h.div_ceil(16));
    let n = mw * mh;
    let mut p = Planes {
        y: carve(&mut scratch, n * 256)?,
        uv: [carve(&mut scratch, n * 64)?, carve(&mut scratch, n * 64)?],
        mw,
    };
    // How each macroblock's edges are smoothed: the level, and 64 if those
    // inside it are too.
    let smooth: &mut [u8] = carve(&mut scratch, n)?;
    // Of the macroblocks above: the modes of their lowest blocks, and which
    // of those had coefficients (a bit each: 4 Y, 2 U, 2 V, Y2).
    let above_modes: &mut [u8] = carve(&mut scratch, mw * 4)?;
    let above_full: &mut [u16] = carve(&mut scratch, mw)?;
    above_modes.fill(DCT);
    above_full.fill(0);

    let first = (d[0] as usize | (d[1] as usize) << 8 | (d[2] as usize) << 16) >> 5;
    let (head, rest) = d[10..].split_at_checked(first).ok_or(Error::Damaged)?;
    let b = &mut Bools::new(head);
    b.number(2); // the colour space, and whether values need clamping
    let (mut segments, mut absolute) = (false, false);
    let (mut seg_quant, mut seg_level, mut seg_prob) = ([0; 4], [0; 4], [255u8; 3]);
    let mut seg_map = false;
    if b.flag() {
        segments = true;
        seg_map = b.flag();
        if b.flag() {
            absolute = b.flag();
            seg_quant = [(); 4].map(|_| b.maybe(7));
            seg_level = [(); 4].map(|_| b.maybe(6));
        }
        if seg_map {
            seg_prob = [(); 3].map(|_| if b.flag() { b.number(8) as u8 } else { 255 });
        }
    }
    let simple = b.flag();
    let (level, sharp) = (b.number(6), b.number(3));
    let (mut key_delta, mut small_delta) = (0, 0);
    if b.flag() && b.flag() {
        // Only the first of each four is for key frames.
        for to in [&mut key_delta, &mut small_delta] {
            for i in 0..4 {
                if b.flag() {
                    let v = b.signed(6);
                    if i == 0 {
                        *to = v;
                    }
                }
            }
        }
    }
    let parts = 1usize << b.number(2);
    let base = b.number(7);
    let delta = [(); 5].map(|_| b.maybe(4));
    let quants: [Quant; 4] = core::array::from_fn(|s| {
        let q = if absolute { seg_quant[s] } else { base + seg_quant[s] };
        let get = |t: &[u16; 128], d: i32| t[(q + d).clamp(0, 127) as usize] as i32;
        Quant {
            y: [get(&DC, delta[0]), get(&AC, 0)],
            y2: [get(&DC, delta[1]) * 2, (get(&AC, delta[2]) * 155 / 100).max(8)],
            uv: [get(&DC, delta[3]).min(132), get(&AC, delta[4])],
        }
    });
    b.flag(); // whether the probabilities are kept for the next frame
    let mut probs = COEFFS;
    for (to, keep) in probs.as_flattened_mut().as_flattened_mut().as_flattened_mut().iter_mut().zip(KEEP.as_flattened().as_flattened().as_flattened()) {
        if b.bool(*keep) {
            *to = b.number(8) as u8;
        }
    }
    let skip_prob = if b.flag() { Some(b.number(8) as u8) } else { None };

    // The coefficients come in 1 to 8 parts, a row of macroblocks each in
    // turn. All but the last say how long they are.
    let (sizes, mut data) = rest.split_at_checked(3 * (parts - 1)).ok_or(Error::Damaged)?;
    let mut bools = [(); 8].map(|_| Bools::new(&[]));
    for (i, to) in bools.iter_mut().enumerate().take(parts) {
        let mine = match sizes.get(3 * i..3 * i + 3) {
            Some(s) => {
                let (mine, after) = data.split_at_checked(s[0] as usize | (s[1] as usize) << 8 | (s[2] as usize) << 16).ok_or(Error::Damaged)?;
                data = after;
                mine
            }
            None => data,
        };
        *to = Bools::new(mine);
    }

    for my in 0..mh {
        let c = &mut bools[my % parts];
        let (mut left_modes, mut left_full) = ([DCT; 4], 0u16);
        for mx in 0..mw {
            let s = match (segments && seg_map).then(|| b.bool(seg_prob[0])) {
                Some(false) => b.bool(seg_prob[1]) as usize,
                Some(true) => 2 + b.bool(seg_prob[2]) as usize,
                None => 0,
            };
            let skip = skip_prob.is_some_and(|p| b.bool(p));
            let above = &mut above_modes[mx * 4..mx * 4 + 4];
            let mut modes = [0u8; 16];
            // One mode for all of it, or one for each 4x4 block.
            let whole = b.bool(145);
            if whole {
                let m = match b.bool(156) {
                    false => if b.bool(163) { VE } else { DCT },
                    true => if b.bool(128) { TM } else { HE },
                };
                modes = [m; 16];
                above.fill(m);
                left_modes = [m; 4];
            } else {
                for (i, m) in modes.iter_mut().enumerate() {
                    let (x, y) = (i % 4, i / 4);
                    *m = small_mode(b, &MODES[above[x] as usize][left_modes[y] as usize]);
                    (above[x], left_modes[y]) = (*m, *m);
                }
            }
            let uv_mode = if !b.bool(142) {
                DCT
            } else if !b.bool(114) {
                VE
            } else if b.bool(183) {
                TM
            } else {
                HE
            };
            let mut coefs = [[0i16; 16]; 24];
            let mut full = false;
            if skip {
                // Whether there was a Y2 block is remembered past those
                // that have none.
                let keep = if whole { 0 } else { 1 << 8 };
                left_full &= keep;
                above_full[mx] &= keep;
            } else {
                full = residue(c, &probs, &quants[s], whole, &mut left_full, &mut above_full[mx], &mut coefs);
            }
            let mut l = if segments && absolute { seg_level[s] } else { level + seg_level[s] };
            l += key_delta + if whole { 0 } else { small_delta };
            smooth[my * mw + mx] = l.clamp(0, 63) as u8 | if !whole || full { 64 } else { 0 };
            p.luma(mx, my, whole, &modes, &coefs[..16]);
            for k in 0..2 {
                p.chroma(k, mx, my, uv_mode, &coefs[16 + 4 * k..20 + 4 * k]);
            }
        }
        if c.cut() || b.cut() {
            return Err(Error::Damaged);
        }
    }
    if level > 0 {
        for my in 0..mh {
            for mx in 0..mw {
                p.smooth(mx, my, smooth[my * mw + mx], sharp, simple);
            }
        }
    }
    p.colour(w, h, out);
    Ok(())
}

fn small_mode(b: &mut Bools, p: &[u8; 9]) -> u8 {
    // The tree of section 11.2: DC, TM, VE, then HE RD VR and LD VL HD HU.
    if !b.bool(p[0]) {
        DCT
    } else if !b.bool(p[1]) {
        TM
    } else if !b.bool(p[2]) {
        VE
    } else if !b.bool(p[3]) {
        if !b.bool(p[4]) { HE } else { 5 + b.bool(p[5]) as u8 }
    } else if !b.bool(p[6]) {
        4
    } else if !b.bool(p[7]) {
        7
    } else {
        8 + b.bool(p[8]) as u8
    }
}

/// The coefficients of a macroblock, dequantised; true if there are any.
fn residue(b: &mut Bools, probs: &[[[[u8; 11]; 3]; 8]; 4], q: &Quant, whole: bool, left: &mut u16, above: &mut u16, coefs: &mut [[i16; 16]; 24]) -> bool {
    let mut any = false;
    // Reads a block whose neighbours' bits are `l` and `a`.
    let mut read = |kind: usize, from: usize, l: usize, a: usize, q: [i32; 2], to: &mut [i16; 16]| {
        let near = (*left >> l & 1) + (*above >> a & 1);
        let end = block(b, &probs[kind], near as usize, from, q, to);
        let full = (end > from) as u16;
        *left = *left & !(1 << l) | full << l;
        *above = *above & !(1 << a) | full << a;
        end
    };
    let mut kind = 3;
    if whole {
        kind = 0;
        let mut y2 = [0; 16];
        read(1, 0, 8, 8, q.y2, &mut y2);
        for (c, dc) in coefs.iter_mut().zip(walsh(&y2)) {
            c[0] = dc;
            any |= dc != 0;
        }
    }
    let from = whole as usize;
    for (i, to) in coefs.iter_mut().enumerate() {
        let end = match i {
            0..16 => read(kind, from, i / 4, i % 4, q.y, to),
            _ => {
                let (plane, i) = ((i - 16) / 4 * 2 + 4, i % 4);
                read(2, 0, plane + i / 2, plane + i % 2, q.uv, to)
            }
        };
        any |= end > if i < 16 { from } else { 0 };
    }
    any
}

/// The order the coefficients come in.
const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const BANDS: [u8; 16] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7];

/// Reads a block's coefficients from `from` on; gives where they end.
fn block(b: &mut Bools, probs: &[[[u8; 11]; 3]; 8], near: usize, from: usize, q: [i32; 2], to: &mut [i16; 16]) -> usize {
    let mut p = &probs[BANDS[from] as usize][near];
    let mut i = from;
    while i < 16 {
        if !b.bool(p[0]) {
            return i;
        }
        // After a zero there is always more.
        while !b.bool(p[1]) {
            i += 1;
            if i == 16 {
                return 16;
            }
            p = &probs[BANDS[i] as usize][0];
        }
        let v = if !b.bool(p[2]) {
            1
        } else {
            let mut extra = |base: i32, p: &[u8]| base + p.iter().fold(0, |v, &p| v << 1 | b.bool(p) as i32);
            // 2 to 4, then ranges whose places in them follow.
            if extra(0, &p[3..4]) == 0 {
                if extra(0, &p[4..5]) == 0 { 2 } else { extra(3, &p[5..6]) }
            } else if extra(0, &p[6..7]) == 0 {
                if extra(0, &p[7..8]) == 0 { extra(5, &[159]) } else { extra(7, &[165, 145]) }
            } else {
                match extra(0, &p[8..9]) {
                    0 => if extra(0, &p[9..10]) == 0 { extra(11, &[173, 148, 140]) } else { extra(19, &[176, 155, 140, 135]) },
                    _ => {
                        if extra(0, &p[10..11]) == 0 {
                            extra(35, &[180, 157, 141, 134, 130])
                        } else {
                            extra(67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129])
                        }
                    }
                }
            }
        };
        let signed = if b.flag() { -v } else { v };
        to[ZIGZAG[i] as usize] = (signed * q[(i > 0) as usize]) as i16;
        i += 1;
        if i < 16 {
            p = &probs[BANDS[i] as usize][1 + (v > 1) as usize];
        }
    }
    16
}

/// The Y blocks' first coefficients from the Y2 block's (14.3).
fn walsh(y2: &[i16; 16]) -> [i16; 16] {
    let turn = |v: [i32; 4]| {
        let (a, b, c, d) = (v[0] + v[3], v[1] + v[2], v[1] - v[2], v[0] - v[3]);
        [a + b, c + d, a - b, d - c]
    };
    let mut t = [[0i32; 4]; 4];
    for x in 0..4 {
        let v = turn(core::array::from_fn(|y| y2[y * 4 + x] as i32));
        (0..4).for_each(|y| t[y][x] = v[y]);
    }
    let rows = t.map(turn);
    core::array::from_fn(|i| ((rows[i / 4][i % 4] + 3) >> 3) as i16)
}

/// Adds a block's coefficients, turned back into pixels (14.4), to the 4x4
/// pixels at `at`.
fn mend(px: &mut [u8], at: usize, stride: usize, c: &[i16; 16]) {
    if c.iter().all(|&v| v == 0) {
        return;
    }
    let turn = |v: [i32; 4]| {
        let (a, b) = (v[0] + v[2], v[0] - v[2]);
        // Two coefficients of a hostile file add up to more than 16 bits.
        let times = |v: i32, by: i64| (v as i64 * by >> 16) as i32;
        let (sin, cos) = (|v: i32| times(v, 35468), |v: i32| v + times(v, 20091));
        let (c, d) = (sin(v[1]) - cos(v[3]), cos(v[1]) + sin(v[3]));
        [a + d, b + c, b - c, a - d]
    };
    let mut t = [[0i32; 4]; 4];
    for x in 0..4 {
        let v = turn(core::array::from_fn(|y| c[y * 4 + x] as i32));
        (0..4).for_each(|y| t[y][x] = v[y]);
    }
    for (y, row) in t.into_iter().enumerate() {
        for (p, v) in px[at + y * stride..][..4].iter_mut().zip(turn(row)) {
            *p = (*p as i32 + ((v + 4) >> 3)).clamp(0, 255) as u8;
        }
    }
}

/// Fills the `n` x `n` pixels of `px`, whose first row and column hold what
/// is above and left of them, as mode `m` says; `up` and `aside` tell if
/// there is something there.
fn predict(px: &mut [u8], stride: usize, n: usize, m: u8, up: bool, aside: bool) {
    let at = |x: usize, y: usize| y * stride + x;
    let corner = px[0] as i32;
    let sum = |on: bool, s: &dyn Fn(usize) -> usize| if on { (1..=n).map(|i| px[s(i)] as usize).sum::<usize>() } else { 0 };
    let total = sum(up, &|i| at(i, 0)) + sum(aside, &|i| at(0, i));
    let of = n * (up as usize + aside as usize);
    let dc = if of == 0 { 128 } else { ((total + of / 2) / of) as u8 };
    for y in 1..=n {
        for x in 1..=n {
            px[at(x, y)] = match m {
                DCT => dc,
                TM => (px[at(0, y)] as i32 + px[at(x, 0)] as i32 - corner).clamp(0, 255) as u8,
                VE => px[at(x, 0)],
                _ => px[at(0, y)],
            };
        }
    }
}

/// Fills the 4x4 pixels at `at` from those around them (12.3).
fn predict_small(px: &mut [u8], at: usize, stride: usize, m: u8) {
    // What is around, from the lowest on the left up, the corner, then to
    // the right: e[4] is the corner.
    let e: [u32; 13] = core::array::from_fn(|i| px[if i < 4 { at + (3 - i) * stride - 1 } else { at - stride + i - 5 }] as u32);
    let two = |i: usize| (e[i] + e[i + 1] + 1) >> 1;
    let three = |a: u32, b: u32, c: u32| (a + 2 * b + c + 2) >> 2;
    let mid = |i: usize| three(e[i - 1], e[i], e[i + 1]);
    let dc = (e[..4].iter().sum::<u32>() + e[5..9].iter().sum::<u32>() + 4) >> 3;
    for y in 0..4 {
        for x in 0..4 {
            let v = match m {
                DCT => dc,
                TM => (e[3 - y] as i32 + e[5 + x] as i32 - e[4] as i32).clamp(0, 255) as u32,
                VE => mid(5 + x),
                HE => if y == 3 { three(e[1], e[0], e[0]) } else { mid(3 - y) },
                // Left and down.
                4 => if x + y == 6 { three(e[11], e[12], e[12]) } else { mid(6 + x + y) },
                // Right and down.
                5 => mid(4 + x - y),
                // Steep, to the right and to the left.
                6 => match (2 * x + 1).wrapping_sub(y) {
                    d @ (1 | 3 | 5 | 7) if y % 2 == 0 => two(4 + d / 2),
                    d if d < 8 => mid(4 + d / 2),
                    _ => mid(5 - y),
                },
                7 => match (x, y) {
                    (3, 2) => mid(10),
                    (3, 3) => mid(11),
                    _ if y % 2 == 0 => two(5 + x + y / 2),
                    _ => mid(6 + x + y / 2),
                },
                // Flat, down and up.
                8 => match (2 * y).wrapping_sub(x) {
                    d @ (0 | 2 | 4 | 6) => two(3 - d / 2),
                    d if d < 8 => mid(3 - d / 2),
                    d => mid(4 + d.wrapping_neg() - 1),
                },
                _ => match x + 2 * y {
                    d @ (0 | 2 | 4) => two(2 - d / 2),
                    d @ (1 | 3) => mid(2 - d / 2),
                    5 => three(e[1], e[0], e[0]),
                    _ => e[0],
                },
            };
            px[at + y * stride + x] = v as u8;
        }
    }
}

/// A row of pixels in the work space: the corner, 16 pixels and the four
/// above and to the right.
const WIDE: usize = 21;

impl Planes<'_> {
    /// Copies what is above and left of the block at `mx`, `my` of a plane
    /// into the work space: 127 above the frame and 129 left of it.
    fn around(plane: &[u8], stride: usize, n: usize, mx: usize, my: usize, px: &mut [u8]) {
        let at = my * n * stride + mx * n;
        px[..=n].fill(127);
        if my > 0 {
            px[1..=n].copy_from_slice(&plane[at - stride..][..n]);
            px[0] = if mx > 0 { plane[at - stride - 1] } else { 129 };
        }
        for y in 0..n {
            px[(y + 1) * WIDE] = if mx > 0 { plane[at + y * stride - 1] } else { 129 };
        }
    }

    /// Copies the `n` x `n` pixels of the work space into their place.
    fn place(plane: &mut [u8], stride: usize, n: usize, mx: usize, my: usize, px: &[u8]) {
        for (y, row) in px.chunks_exact(WIDE).skip(1).take(n).enumerate() {
            plane[(my * n + y) * stride + mx * n..][..n].copy_from_slice(&row[1..=n]);
        }
    }

    fn luma(&mut self, mx: usize, my: usize, whole: bool, modes: &[u8; 16], coefs: &[[i16; 16]]) {
        let stride = self.mw * 16;
        let mut px = [0u8; WIDE * 17];
        Self::around(self.y, stride, 16, mx, my, &mut px);
        if whole {
            predict(&mut px, WIDE, 16, modes[0], my > 0, mx > 0);
        } else {
            // The four pixels above and to the right are also those of the
            // blocks at the right in the rows below.
            let mut corner = [127; 4];
            if my > 0 {
                let at = (my * 16 - 1) * stride + mx * 16 + 16;
                corner = if mx + 1 < self.mw { *self.y[at..].first_chunk().unwrap_or(&corner) } else { [self.y[at - 1]; 4] };
            }
            for y in [0, 4, 8, 12] {
                px[y * WIDE + 17..][..4].copy_from_slice(&corner);
            }
        }
        for (i, c) in coefs.iter().enumerate() {
            let at = (i / 4 * 4 + 1) * WIDE + i % 4 * 4 + 1;
            if !whole {
                predict_small(&mut px, at, WIDE, modes[i]);
            }
            mend(&mut px, at, WIDE, c);
        }
        Self::place(self.y, stride, 16, mx, my, &px);
    }

    fn chroma(&mut self, k: usize, mx: usize, my: usize, m: u8, coefs: &[[i16; 16]]) {
        let stride = self.mw * 8;
        let mut px = [0u8; WIDE * 9];
        Self::around(self.uv[k], stride, 8, mx, my, &mut px);
        predict(&mut px, WIDE, 8, m, my > 0, mx > 0);
        for (i, c) in coefs.iter().enumerate() {
            mend(&mut px, (i / 2 * 4 + 1) * WIDE + i % 2 * 4 + 1, WIDE, c);
        }
        Self::place(self.uv[k], stride, 8, mx, my, &px);
    }

    /// Smooths the edges of a macroblock (section 15).
    fn smooth(&mut self, mx: usize, my: usize, how: u8, sharp: i32, simple: bool) {
        let (level, inside) = ((how & 63) as i32, how & 64 != 0);
        if level == 0 {
            return;
        }
        let mut inner = level;
        if sharp > 0 {
            inner = (inner >> if sharp > 4 { 2 } else { 1 }).min(9 - sharp);
        }
        let inner = inner.max(1);
        let limit = 2 * level + inner;
        let sharp_edge = (level >= 15) as i32 + (level >= 40) as i32;
        let mut edges = |across: bool| {
            let on_border = if across { mx == 0 } else { my == 0 };
            let plane = |px: &mut [u8], stride: usize, n: usize| {
                let start = my * n * stride + mx * n;
                let (step, along) = if across { (1, stride) } else { (stride, 1) };
                for e in (0..n).step_by(4) {
                    if e == 0 && on_border || e > 0 && !inside {
                        continue;
                    }
                    let outer = e == 0;
                    let edge = limit + if outer { 4 } else { 0 };
                    for i in 0..n {
                        let at = start + e * step + i * along;
                        if simple {
                            smooth_simple(px, at, step, edge);
                        } else {
                            smooth_normal(px, at, step, edge, inner, sharp_edge, outer);
                        }
                    }
                }
            };
            plane(self.y, self.mw * 16, 16);
            if !simple {
                for uv in &mut self.uv {
                    plane(uv, self.mw * 8, 8);
                }
            }
        };
        edges(true);
        edges(false);
    }

    /// Turns the planes into pixels; the colours are stretched between the
    /// nearest four.
    fn colour(&self, w: usize, h: usize, out: &mut [Color]) {
        let stride = self.mw * 8;
        // The sample of pixel `i`, and the next nearest of the `n` there are.
        let near = |i: usize, n: usize| (i / 2, if i % 2 == 0 { (i / 2).saturating_sub(1) } else { (i / 2 + 1).min(n - 1) });
        for (y, line) in out.chunks_exact_mut(w).enumerate() {
            let (y0, y1) = near(y, h.div_ceil(2));
            let luma = &self.y[y * stride * 2..][..w];
            let rows = [0, 1].map(|k| [y0, y1].map(|y| &self.uv[k][y * stride..][..stride]));
            for (x, (px, &l)) in line.iter_mut().zip(luma).enumerate() {
                let (x0, x1) = near(x, w.div_ceil(2));
                let [u, v] = rows.map(|[near, far]| {
                    let (a, b, c, d) = (near[x0] as i32, near[x1] as i32, far[x0] as i32, far[x1] as i32);
                    ((a + 3 * (b + c) + d + 8 >> 3) + a) >> 1
                });
                let l = l as i32 * 19077 >> 8;
                let c = |v: i32| (v >> 6).clamp(0, 255) as u8;
                *px = argb(
                    255,
                    c(l + (v * 26149 >> 8) - 14234),
                    c(l - (u * 6419 >> 8) - (v * 13320 >> 8) + 8708),
                    c(l + (u * 33050 >> 8) - 17685),
                );
            }
        }
    }
}

/// `v` within a signed byte.
fn byte(v: i32) -> i32 {
    v.clamp(-128, 127)
}

/// The two pixels before and the two after an edge at `at`, signed.
fn around(px: &[u8], at: usize, step: usize) -> [i32; 4] {
    [at - 2 * step, at - step, at, at + step].map(|i| px[i] as i32 - 128)
}

fn put(px: &mut [u8], at: usize, v: i32) {
    px[at] = (byte(v) + 128) as u8;
}

/// Brings the pixels at an edge nearer to each other; `outer`: using the
/// two next to them.
fn adjust(px: &mut [u8], at: usize, step: usize, outer: bool) -> i32 {
    let [p1, p0, q0, q1] = around(px, at, step);
    let a = byte(if outer { byte(p1 - q1) } else { 0 } + 3 * (q0 - p0));
    let (b, a) = (byte(a + 3) >> 3, byte(a + 4) >> 3);
    put(px, at, q0 - a);
    put(px, at - step, p0 + b);
    a
}

fn smooth_simple(px: &mut [u8], at: usize, step: usize, edge: i32) {
    let [p1, p0, q0, q1] = around(px, at, step);
    if (p0 - q0).abs() * 2 + (p1 - q1).abs() / 2 <= edge {
        adjust(px, at, step, true);
    }
}

fn smooth_normal(px: &mut [u8], at: usize, step: usize, edge: i32, inner: i32, sharp: i32, outer: bool) {
    let [p1, p0, q0, q1] = around(px, at, step);
    if (p0 - q0).abs() * 2 + (p1 - q1).abs() / 2 > edge {
        return;
    }
    let get = |i: usize| px[i] as i32 - 128;
    let (p3, p2, q2, q3) = (get(at - 4 * step), get(at - 3 * step), get(at + 2 * step), get(at + 3 * step));
    if [p3 - p2, p2 - p1, p1 - p0, q3 - q2, q2 - q1, q1 - q0].iter().any(|d| d.abs() > inner) {
        return;
    }
    if (p1 - p0).abs() > sharp || (q1 - q0).abs() > sharp {
        adjust(px, at, step, true);
    } else if outer {
        let w = byte(byte(p1 - q1) + 3 * (q0 - p0));
        for (k, (part, p, q)) in [(27, p0, q0), (18, p1, q1), (9, p2, q2)].into_iter().enumerate() {
            let a = byte((w * part + 63) >> 7);
            put(px, at + k * step, q - a);
            put(px, at - (k + 1) * step, p + a);
        }
    } else {
        let a = (adjust(px, at, step, false) + 1) >> 1;
        put(px, at + step, q1 - a);
        put(px, at - 2 * step, p1 + a);
    }
}
