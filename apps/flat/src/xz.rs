//! xz files with one LZMA2 block: what OSTree compresses its deltas with.
//! No checksum is looked at: flat checks the hash of all it takes out.

use alloc::vec::Vec;

/// Unpacks `src`; None if it is damaged or gives more than `max` bytes.
/// `room` is how much to expect.
pub fn unxz(src: &[u8], room: usize, max: usize) -> Option<Vec<u8>> {
    if !src.starts_with(b"\xFD7zXZ\0") {
        return None;
    }
    // The file's header is 12 bytes, the block's says how long it is: one
    // filter, LZMA2 (0x21) with one byte of settings, after the sizes the
    // flags promise.
    let head = src.get(12..)?;
    let len = (*head.first()? as usize + 1) * 4;
    let flags = *head.get(1)?;
    let mut at = 2;
    for bit in [0x40, 0x80] {
        if flags & bit != 0 {
            at += head.get(at..)?.iter().position(|b| b & 0x80 == 0)? + 1;
        }
    }
    if flags & 0x3F != 0 || head.get(at..at + 2)? != [0x21, 1] {
        return None;
    }
    lzma2(head.get(len..)?, Vec::with_capacity(room.min(max)), max)
}

fn lzma2(mut src: &[u8], mut out: Vec<u8>, max: usize) -> Option<Vec<u8>> {
    let mut lzma: Option<Lzma> = None;
    let mut start = 0;
    let mut take = |n: usize| {
        let (a, b) = (src.get(..n)?, src.get(n..)?);
        src = b;
        Some(a)
    };
    loop {
        let control = take(1)?[0];
        if control == 0 {
            return Some(out);
        }
        if control == 1 || control >= 0xE0 {
            start = out.len();
        }
        let size = take(2)?;
        let size = (size[0] as usize) << 8 | size[1] as usize;
        if control < 0x80 {
            if control > 2 || out.len() + size + 1 > max {
                return None;
            }
            out.extend_from_slice(take(size + 1)?);
            continue;
        }
        let size = ((control as usize & 0x1F) << 16) + size + 1;
        if out.len() + size > max {
            return None;
        }
        let packed = take(2)?;
        let packed = ((packed[0] as usize) << 8 | packed[1] as usize) + 1;
        if control >= 0xC0 {
            lzma = Some(Lzma::new(take(1)?[0])?);
        } else if control >= 0xA0 {
            lzma = Some(Lzma::new(lzma?.props)?);
        }
        lzma.as_mut()?.chunk(take(packed)?, &mut out, start, size)?;
    }
}

/// The range coder's input.
struct Bits<'a> {
    src: &'a [u8],
    at: usize,
    range: u32,
    code: u32,
}

impl Bits<'_> {
    fn more(&mut self) {
        if self.range < 1 << 24 {
            self.range <<= 8;
            // Past the end: zeros, and `chunk` refuses.
            self.code = self.code << 8 | self.src.get(self.at).copied().unwrap_or(0) as u32;
            self.at += 1;
        }
    }

    fn bit(&mut self, p: &mut u16) -> usize {
        self.more();
        let bound = (self.range >> 11) * *p as u32;
        if self.code < bound {
            self.range = bound;
            *p += (2048 - *p) >> 5;
            0
        } else {
            self.range -= bound;
            self.code -= bound;
            *p -= *p >> 5;
            1
        }
    }

    /// `n` bits that are as likely 0 as 1.
    fn direct(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| {
            self.more();
            self.range >>= 1;
            let one = self.code >= self.range;
            if one {
                self.code -= self.range;
            }
            v << 1 | one as u32
        })
    }

    /// A number of as many bits as `p` has room for, highest bit first.
    fn tree(&mut self, p: &mut [u16]) -> usize {
        let mut m = 1;
        while m < p.len() {
            m = m << 1 | self.bit(&mut p[m]);
        }
        m - p.len()
    }

    /// `n` bits, lowest first; `p[1]` is the first one's.
    fn reverse(&mut self, p: &mut [u16], n: u32) -> u32 {
        let (mut m, mut v) = (1, 0);
        for i in 0..n {
            let b = self.bit(&mut p[m]);
            m = m << 1 | b;
            v |= (b as u32) << i;
        }
        v
    }
}

const EVEN: u16 = 1024;

struct Length {
    choice: [u16; 2],
    low: [[u16; 8]; 16],
    mid: [[u16; 8]; 16],
    high: [u16; 256],
}

impl Length {
    const NEW: Length = Length { choice: [EVEN; 2], low: [[EVEN; 8]; 16], mid: [[EVEN; 8]; 16], high: [EVEN; 256] };

    fn read(&mut self, b: &mut Bits, near: usize) -> usize {
        if b.bit(&mut self.choice[0]) == 0 {
            2 + b.tree(&mut self.low[near])
        } else if b.bit(&mut self.choice[1]) == 0 {
            10 + b.tree(&mut self.mid[near])
        } else {
            18 + b.tree(&mut self.high)
        }
    }
}

struct Lzma {
    props: u8,
    lc: u32,
    lp: u32,
    pb: u32,
    state: usize,
    reps: [u32; 4],
    literal: Vec<[u16; 0x300]>,
    is_match: [[u16; 16]; 12],
    is_rep: [u16; 12],
    is_rep0: [u16; 12],
    is_rep1: [u16; 12],
    is_rep2: [u16; 12],
    is_long: [[u16; 16]; 12],
    slot: [[u16; 64]; 4],
    middle: [u16; 128],
    low: [u16; 16],
    len: Length,
    rep_len: Length,
}

impl Lzma {
    fn new(props: u8) -> Option<Lzma> {
        let p = props as u32;
        let (lc, lp, pb) = (p % 9, p / 9 % 5, p / 45);
        if pb > 4 || lc + lp > 4 {
            return None;
        }
        Some(Lzma {
            props,
            lc,
            lp,
            pb,
            state: 0,
            reps: [0; 4],
            literal: alloc::vec![[EVEN; 0x300]; 1 << (lc + lp)],
            is_match: [[EVEN; 16]; 12],
            is_rep: [EVEN; 12],
            is_rep0: [EVEN; 12],
            is_rep1: [EVEN; 12],
            is_rep2: [EVEN; 12],
            is_long: [[EVEN; 16]; 12],
            slot: [[EVEN; 64]; 4],
            middle: [EVEN; 128],
            low: [EVEN; 16],
            len: Length::NEW,
            rep_len: Length::NEW,
        })
    }

    /// Unpacks a chunk, `size` bytes more in `out`, whose dictionary
    /// starts at `start`.
    fn chunk(&mut self, src: &[u8], out: &mut Vec<u8>, start: usize, size: usize) -> Option<()> {
        let code = u32::from_be_bytes(src.get(1..5)?.try_into().ok()?);
        let mut b = Bits { src, at: 5, range: !0, code };
        let end = out.len() + size;
        while out.len() < end {
            let pos = out.len() - start;
            let near = pos & ((1 << self.pb) - 1);
            let s = self.state;
            if b.bit(&mut self.is_match[s][near]) == 0 {
                self.literal(&mut b, out, pos)?;
                continue;
            }
            let len;
            if b.bit(&mut self.is_rep[s]) == 0 {
                len = self.len.read(&mut b, near);
                self.state = if s < 7 { 7 } else { 10 };
                self.reps.rotate_right(1);
                self.reps[0] = self.distance(&mut b, len);
            } else {
                if b.bit(&mut self.is_rep0[s]) == 0 {
                    if b.bit(&mut self.is_long[s][near]) == 0 {
                        self.state = if s < 7 { 9 } else { 11 };
                        out.push(self.back(out, pos)?);
                        continue;
                    }
                } else {
                    let k = if b.bit(&mut self.is_rep1[s]) == 0 { 1 } else { 2 + b.bit(&mut self.is_rep2[s]) };
                    self.reps[..=k].rotate_right(1);
                }
                len = self.rep_len.read(&mut b, near);
                self.state = if s < 7 { 8 } else { 11 };
            }
            self.back(out, pos)?;
            if len > end - out.len() {
                return None;
            }
            let from = out.len() - self.reps[0] as usize - 1;
            for k in from..from + len {
                out.push(out[k]);
            }
        }
        (b.at <= src.len()).then_some(())
    }

    /// The byte at the last distance; None if it is before the start.
    fn back(&self, out: &[u8], pos: usize) -> Option<u8> {
        let d = self.reps[0] as usize;
        (d < pos).then(|| out[out.len() - d - 1])
    }

    fn literal(&mut self, b: &mut Bits, out: &mut Vec<u8>, pos: usize) -> Option<()> {
        let last = if pos > 0 { out[out.len() - 1] as usize } else { 0 };
        let which = (pos & ((1 << self.lp) - 1)) << self.lc | last >> (8 - self.lc);
        let mut m = 1;
        if self.state >= 7 {
            // After a match, the byte it would have gone on with is a hint.
            let mut hint = self.back(out, pos)? as usize;
            while m < 0x100 {
                let h = hint >> 7 & 1;
                hint <<= 1;
                let bit = b.bit(&mut self.literal[which][(1 + h) << 8 | m]);
                m = m << 1 | bit;
                if h != bit {
                    break;
                }
            }
        }
        while m < 0x100 {
            m = m << 1 | b.bit(&mut self.literal[which][m]);
        }
        out.push(m as u8);
        self.state = match self.state {
            0..=3 => 0,
            s @ 4..=9 => s - 3,
            s => s - 6,
        };
        Some(())
    }

    fn distance(&mut self, b: &mut Bits, len: usize) -> u32 {
        let slot = b.tree(&mut self.slot[(len - 2).min(3)]) as u32;
        if slot < 4 {
            return slot;
        }
        let n = (slot >> 1) - 1;
        let base = (2 | slot & 1) << n;
        if slot < 14 {
            base + b.reverse(&mut self.middle[(base - slot) as usize..], n)
        } else {
            base.wrapping_add(b.direct(n - 4) << 4).wrapping_add(b.reverse(&mut self.low, 4))
        }
    }
}
