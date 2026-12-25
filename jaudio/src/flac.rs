//! FLAC (RFC 9639): lossless, 4 to 32 bits, up to 8 channels.

use alloc::vec::Vec;

use crate::bits::Bits;
use crate::{stereo, tags, Error, Frame, Input, Tags, RATES};

/// The most a frame is looked at for: 8 channels of 65535 samples that are
/// not compressed take 2 MiB.
const FRAME_MAX: usize = 4 << 20;
/// Bytes of a frame's header.
const HEAD_MAX: usize = 17;

/// What does not change in a file.
#[derive(Clone, Copy)]
struct Stream {
    rate: u32,
    channels: usize,
    bits: u32,
    /// Samples in a block, when they are all as long.
    block: u32,
    frames: u64,
}

#[derive(Clone, Copy)]
struct Head {
    len: usize,
    block: usize,
    /// The first sample.
    first: u64,
    layout: u32,
    bits: u32,
}

pub struct Flac {
    s: Stream,
    /// The first frame, and where the next one is.
    from: u64,
    at: u64,
    /// The next frame's first sample that is wanted, after a seek.
    skip: usize,
    blocks: Vec<i64>,
}

impl Flac {
    pub fn open(input: &mut Input, start: u64, tags: &mut Tags) -> Result<(Flac, u32, u64), Error> {
        let mut at = start + 4;
        let mut s = None;
        loop {
            let h = input.array::<4>(at).ok_or(Error::Damaged)?;
            let len = u32::from_be_bytes([0, h[1], h[2], h[3]]) as u64;
            at += 4;
            match h[0] & 0x7F {
                0 if len >= 34 => {
                    let b = input.array::<18>(at).ok_or(Error::Damaged)?;
                    let word = u64::from_be_bytes(b[10..18].try_into().unwrap());
                    let (low, high) = (u16::from_be_bytes([b[0], b[1]]), u16::from_be_bytes([b[2], b[3]]));
                    s = Some(Stream {
                        rate: (word >> 44) as u32,
                        channels: (word >> 41 & 7) as usize + 1,
                        bits: (word >> 36 & 31) as u32 + 1,
                        block: if low == high { high as u32 } else { 0 },
                        frames: word & 0xF_FFFF_FFFF,
                    });
                }
                4 => tags::comments(&input.bytes(at, len, tags::COMMENTS_MAX).unwrap_or_default(), tags),
                6 => tags::picture(input, at, len, tags),
                _ => {}
            }
            at += len;
            if h[0] & 0x80 != 0 {
                break;
            }
        }
        let s = s.filter(|s| RATES.contains(&s.rate) && s.bits >= 4).ok_or(Error::Damaged)?;
        Ok((Flac { s, from: at, at, skip: 0, blocks: Vec::new() }, s.rate, s.frames))
    }

    /// A frame's header at the start of `b`, if it is one of this file's.
    fn head(&self, b: &[u8]) -> Option<Head> {
        if b.len() < 6 || b[0] != 0xFF || b[1] & 0xFE != 0xF8 {
            return None;
        }
        let mut r = Bits::new(b);
        r.at = 15;
        let own_sizes = r.bit();
        let (block, rate, layout, bits, zero) = (r.get(4), r.get(4), r.get(4), r.get(3), r.get(1));
        // The number, as UTF-8 writes one (of 36 bits at most).
        let first = r.get(8);
        let more = (!first as u8).leading_zeros();
        let mut number = match more {
            0 => first as u64,
            2..=7 => first as u64 & (0x7F >> more),
            _ => return None,
        };
        for _ in 1..more {
            let c = r.get(8);
            if c & 0xC0 != 0x80 {
                return None;
            }
            number = number << 6 | (c & 0x3F) as u64;
        }
        let block = match block {
            1 => 192,
            2..=5 => 144 << block,
            6 => r.get(8) + 1,
            7 => r.get(16) + 1,
            8..=15 => 1 << block,
            _ => return None,
        };
        let rate = match rate {
            0 => self.s.rate,
            1..=11 => [88_200, 176_400, 192_000, 8000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 96_000][rate as usize - 1],
            12 => r.get(8) * 1000,
            13 => r.get(16),
            14 => r.get(16) * 10,
            _ => return None,
        };
        let bits = match bits {
            0 => self.s.bits,
            3 => return None,
            b => [8, 12, 0, 16, 20, 24, 32][b as usize - 1],
        };
        let len = r.at / 8;
        let channels = if layout < 8 { layout as usize + 1 } else { 2 };
        let ours = rate == self.s.rate && bits == self.s.bits && channels == self.s.channels && layout <= 10 && zero == 0;
        if !ours || r.at + 8 > b.len() * 8 || crc8(&b[..len]) != b[len] {
            return None;
        }
        let first = if own_sizes { number } else { number * if self.s.block > 0 { self.s.block as u64 } else { block as u64 } };
        Some(Head { len: len + 1, block: block as usize, first, layout, bits })
    }

    /// The first frame at `at` or after it, not much further.
    fn find(&self, input: &mut Input, mut at: u64) -> Option<(u64, Head)> {
        let end = at + FRAME_MAX as u64;
        while at < end {
            let b = input.view(at, 32 << 10);
            if b.len() < 6 {
                return None;
            }
            for i in 0..b.len() - 1 {
                if b[i] == 0xFF && b[i + 1] & 0xFE == 0xF8 {
                    if let Some(h) = self.head(&b[i..(i + HEAD_MAX).min(b.len())]) {
                        return Some((at + i as u64, h));
                    }
                }
            }
            // A header may be over the edge.
            at += b.len().saturating_sub(HEAD_MAX).max(1) as u64;
        }
        None
    }

    pub fn next(&mut self, input: &mut Input, out: &mut Vec<Frame>) -> Result<bool, Error> {
        // What is between two frames is damaged: on to the next.
        let Some((at, h)) = self.find(input, self.at) else { return Ok(false) };
        let c = self.s.channels;
        self.blocks.clear();
        self.blocks.resize(h.block * c, 0);
        let mut room = 64 << 10;
        let done = loop {
            let b = input.view(at, room);
            let mut r = Bits::new(b);
            r.at = h.len * 8;
            let well = decode(&mut r, &h, c, &mut self.blocks).is_some();
            let n = r.at.div_ceil(8);
            if n + 2 <= b.len() {
                break (well && crc16(&b[..n]) == u16::from_be_bytes([b[n], b[n + 1]])).then_some(n + 2);
            }
            // It is longer than what was read, or than the file.
            if b.len() < room || room >= FRAME_MAX {
                break None;
            }
            room *= 2;
        };
        match done {
            Some(n) => self.at = at + n as u64,
            None => {
                // Silence as long as it should have been, and the next one
                // is looked for after its header.
                self.at = at + h.len as u64;
                self.blocks.fill(0);
            }
        }
        let from = core::mem::take(&mut self.skip).min(h.block);
        let mut one = [0i32; 8];
        for i in from..h.block {
            for (k, v) in one[..c].iter_mut().enumerate() {
                let x = self.blocks[k * h.block + i];
                *v = if h.bits > 24 { x >> (h.bits - 24) } else { x << (24 - h.bits) } as i32;
            }
            out.push(stereo(&one[..c]));
        }
        Ok(true)
    }

    /// Halves the part of the file where frame `to` can be, until one frame
    /// is left.
    pub fn seek(&mut self, input: &mut Input, to: u64) -> Result<u64, Error> {
        let (mut low, mut high) = (self.from, input.size);
        let mut best = None;
        while low < high {
            let mid = low + (high - low) / 2;
            match self.find(input, mid).filter(|f| f.0 < high && f.1.first <= to) {
                Some((at, h)) => {
                    best = Some((at, h));
                    low = at + h.len as u64;
                }
                None => high = mid,
            }
        }
        let first = best.or_else(|| self.find(input, self.from)).ok_or(Error::Damaged)?;
        self.at = first.0;
        self.skip = to.saturating_sub(first.1.first).min(first.1.block as u64) as usize;
        Ok(first.1.first + self.skip as u64)
    }
}

/// The samples of a frame, from after its header, in `out`: a channel after
/// the other. `None` if it is damaged, or not all of it is there.
fn decode(r: &mut Bits, h: &Head, channels: usize, out: &mut [i64]) -> Option<()> {
    for (k, out) in out.chunks_exact_mut(h.block).take(channels).enumerate() {
        // The difference between two channels takes a bit more.
        let side = matches!((h.layout, k), (8, 1) | (9, 0) | (10, 1));
        subframe(r, h.bits + side as u32, out)?;
        if r.over() {
            return None;
        }
    }
    if h.layout >= 8 {
        let (a, b) = out.split_at_mut(h.block);
        for (a, b) in a.iter_mut().zip(b) {
            match h.layout {
                8 => *b = *a - *b,
                9 => *a += *b,
                _ => {
                    let mid = *a << 1 | (*b & 1);
                    (*a, *b) = ((mid + *b) >> 1, (mid - *b) >> 1);
                }
            }
        }
    }
    Some(())
}

fn subframe(r: &mut Bits, bits: u32, out: &mut [i64]) -> Option<()> {
    if r.bit() {
        return None;
    }
    let kind = r.get(6) as usize;
    let wasted = if r.bit() { r.unary()? + 1 } else { 0 };
    let bits = bits.checked_sub(wasted).filter(|b| *b > 0)?;
    match kind {
        0 => out.fill(r.signed(bits)),
        1 => {
            for v in out.iter_mut() {
                *v = r.signed(bits);
            }
        }
        8..=12 | 32..=63 => {
            let order = if kind < 32 { kind - 8 } else { kind - 31 };
            for v in out.get_mut(..order)? {
                *v = r.signed(bits);
            }
            let (mut by, mut down) = ([0i64; 32], 0);
            if kind >= 32 {
                let precision = r.get(4) + 1;
                down = r.signed(5);
                if precision == 16 || down < 0 {
                    return None;
                }
                // The first is for the sample just before.
                for c in &mut by[..order] {
                    *c = r.signed(precision);
                }
            } else {
                let fixed: [i64; 4] = [[0; 4], [1, 0, 0, 0], [2, -1, 0, 0], [3, -3, 1, 0], [4, -6, 4, -1]][order];
                by[..4].copy_from_slice(&fixed);
            }
            residual(r, order, out)?;
            for i in order..out.len() {
                let sum = out[i - order..i].iter().rev().zip(&by).fold(0i64, |s, (v, c)| s.wrapping_add(v.wrapping_mul(*c)));
                // What a good file holds fits in 33 bits.
                out[i] = (out[i].wrapping_add(sum >> down) << 28) >> 28;
            }
        }
        _ => return None,
    }
    if wasted > 0 {
        out.iter_mut().for_each(|v| *v <<= wasted);
    }
    Some(())
}

fn residual(r: &mut Bits, order: usize, out: &mut [i64]) -> Option<()> {
    let wide = match r.get(2) {
        0 => 4,
        1 => 5,
        _ => return None,
    };
    let parts = 1usize << r.get(4);
    let each = out.len() / parts;
    if out.len() % parts != 0 || each < order {
        return None;
    }
    for p in 0..parts {
        let part = &mut out[if p == 0 { order } else { p * each }..(p + 1) * each];
        let k = r.get(wide);
        if k == (1 << wide) - 1 {
            let bits = r.get(5);
            for v in part {
                *v = r.signed(bits);
            }
        } else {
            for v in part {
                let high = r.unary()? as u64;
                let n = high << k | r.get(k) as u64;
                *v = (n >> 1) as i64 ^ -((n & 1) as i64);
            }
        }
        if r.over() {
            return None;
        }
    }
    Some(())
}

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0, |c, b| (0..8).fold(c ^ b, |c, _| c << 1 ^ if c & 0x80 != 0 { 7 } else { 0 }))
}

const CRC16: [u16; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            c = c << 1 ^ if c & 0x8000 != 0 { 0x8005 } else { 0 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0, |c, b| c << 8 ^ CRC16[(c >> 8) as usize ^ *b as usize])
}
