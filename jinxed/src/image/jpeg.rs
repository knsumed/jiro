//! JPEG: Huffman-coded, 8-bit samples, baseline or progressive; greyscale,
//! YCbCr or RGB, CMYK or YCCK, with any sampling factors. Scratch holds one
//! row of MCUs and the line before it, a plane per component. When one scan does not hold all of
//! the picture, it also holds every coefficient until the last scan.

use super::inflate::Huffman;
use super::{be16, carve, check_size, room, Error, Format, Info};
use crate::gfx::{rgb, Color};

/// Where each coefficient, in the order the file gives them, goes in the block.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

#[derive(Clone, Copy, Default)]
struct Comp {
    id: u8,
    h: usize,
    v: usize,
    /// Quantisation, DC and AC table numbers.
    tq: usize,
    td: usize,
    ta: usize,
    /// The last DC value.
    pred: i32,
    /// Where its plane starts in scratch, and how wide it is.
    off: usize,
    pw: usize,
    /// Its blocks: those its own pixels fill, across and down, then those
    /// of whole MCUs, across, and where they start among the coefficients.
    bw: usize,
    bh: usize,
    across: usize,
    first: usize,
}

/// A scan's part of the coefficients: the band `from..=to` in zigzag order,
/// their bits above `low`, or bit `low` alone when bits above it (`high`,
/// not 0) came before.
#[derive(Clone, Copy, Default)]
struct Band {
    from: usize,
    to: usize,
    high: u32,
    low: u32,
}

struct Jpeg {
    w: usize,
    h: usize,
    n: usize,
    comps: [Comp; 4],
    hmax: usize,
    vmax: usize,
    /// Quantisation tables, in zigzag order.
    qt: [[u16; 64]; 4],
    dc: [Huffman; 4],
    ac: [Huffman; 4],
    /// MCUs between restart markers, 0 for none.
    restart: usize,
    /// The components in the scan, in the order it gives them.
    scan: [usize; 4],
    ns: usize,
    band: Band,
    progressive: bool,
    /// Blocks after this one that the band has nothing for.
    empty: u32,
    /// The colours Adobe's marker names: 0 as they are, 1 YCbCr, 2 YCCK.
    adobe: Option<u8>,
}

/// Scans a file may have, and coefficients they may go through for each one
/// there is: more only make it slow. Real files have a dozen scans, which
/// go through each about three times.
const MAX_SCANS: usize = 256;
const MAX_VISITS: usize = 32;

/// The Huffman tables of the JPEG standard's annex K.3 (as a DHT holds them):
/// what a webcam's pictures are made with that have none in them.
#[rustfmt::skip]
const USUAL: [u8; 416] = [
    0, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 16, 0, 2,
    1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125, 1, 2, 3, 0, 4, 17, 5, 18, 33, 49, 65, 6, 19, 81, 97, 7, 34, 113,
    20, 50, 129, 145, 161, 8, 35, 66, 177, 193, 21, 82, 209, 240, 36, 51, 98, 114, 130, 9, 10, 22, 23, 24, 25, 26, 37, 38, 39, 40, 41, 42,
    52, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73, 74, 83, 84, 85, 86, 87, 88, 89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115,
    116, 117, 118, 119, 120, 121, 122, 131, 132, 133, 134, 135, 136, 137, 138, 146, 147, 148, 149, 150, 151, 152, 153, 154, 162, 163, 164, 165, 166, 167, 168, 169,
    170, 178, 179, 180, 181, 182, 183, 184, 185, 186, 194, 195, 196, 197, 198, 199, 200, 201, 202, 210, 211, 212, 213, 214, 215, 216, 217, 218, 225, 226, 227, 228,
    229, 230, 231, 232, 233, 234, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 1, 0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0,
    0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 17, 0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119, 0, 1,
    2, 3, 17, 4, 5, 33, 49, 6, 18, 65, 81, 7, 97, 113, 19, 34, 50, 129, 8, 20, 66, 145, 161, 177, 193, 9, 35, 51, 82, 240, 21, 98,
    114, 209, 10, 22, 36, 52, 225, 37, 241, 23, 24, 25, 26, 38, 39, 40, 41, 42, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73, 74,
    83, 84, 85, 86, 87, 88, 89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115, 116, 117, 118, 119, 120, 121, 122, 130, 131, 132, 133, 134, 135, 136, 137,
    138, 146, 147, 148, 149, 150, 151, 152, 153, 154, 162, 163, 164, 165, 166, 167, 168, 169, 170, 178, 179, 180, 181, 182, 183, 184, 185, 186, 194, 195, 196, 197,
    198, 199, 200, 201, 202, 210, 211, 212, 213, 214, 215, 216, 217, 218, 226, 227, 228, 229, 230, 231, 232, 233, 234, 242, 243, 244, 245, 246, 247, 248, 249, 250,
];

impl Jpeg {
    /// Reads the headers up to the first scan; gives where its data starts.
    fn read(b: &[u8]) -> Result<(Jpeg, usize), Error> {
        let mut j = Jpeg {
            w: 0,
            h: 0,
            n: 0,
            comps: [Comp::default(); 4],
            hmax: 1,
            vmax: 1,
            qt: [[0; 64]; 4],
            dc: [Huffman::EMPTY; 4],
            ac: [Huffman::EMPTY; 4],
            restart: 0,
            scan: [0; 4],
            ns: 0,
            band: Band::default(),
            progressive: false,
            empty: 0,
            adobe: None,
        };
        j.huffman(&USUAL)?;
        let at = j.headers(b, 2)?.ok_or(Error::Damaged)?;
        Ok((j, at))
    }

    /// Reads the markers from `at` on; gives where the next scan's data
    /// starts, None at the end of the picture.
    fn headers(&mut self, b: &[u8], mut at: usize) -> Result<Option<usize>, Error> {
        let j = self;
        loop {
            if b.get(at) != Some(&0xFF) {
                return Err(Error::Damaged);
            }
            while b.get(at) == Some(&0xFF) {
                at += 1;
            }
            let marker = *b.get(at).ok_or(Error::Damaged)?;
            at += 1;
            if matches!(marker, 0x01 | 0xD0..=0xD7) {
                continue;
            }
            if marker == 0xD9 {
                return Ok(None);
            }
            let len = be16(b, at)? as usize;
            let seg = b.get(at + 2..at + len.max(2)).ok_or(Error::Damaged)?;
            at += len.max(2);
            match marker {
                0xC0..=0xC2 => {
                    j.frame(seg)?;
                    j.progressive = marker == 0xC2;
                }
                0xC9..=0xCB | 0xCD..=0xCF => return Err(Error::Unsupported(lang::key!("arithmetic-coded JPEG is not supported"))),
                0xC3 | 0xC5..=0xC7 => return Err(Error::Unsupported(lang::key!("lossless JPEG is not supported"))),
                0xC4 => j.huffman(seg)?,
                0xDB => j.quant(seg)?,
                0xDD => j.restart = be16(seg, 0)? as usize,
                0xDA => {
                    j.start(seg)?;
                    return Ok(Some(at));
                }
                0xEE if seg.starts_with(b"Adobe") => j.adobe = seg.get(11).copied(),
                _ => {}
            }
        }
    }

    /// SOF: size, components and their sampling.
    fn frame(&mut self, s: &[u8]) -> Result<(), Error> {
        if s.first() != Some(&8) {
            return Err(Error::Unsupported(lang::key!("only 8-bit JPEG is supported")));
        }
        let (h, w, n) = (be16(s, 1)? as usize, be16(s, 3)? as usize, *s.get(5).ok_or(Error::Damaged)? as usize);
        if !matches!(n, 1 | 3 | 4) {
            return Err(Error::Unsupported(lang::key!("this kind of JPEG is not supported")));
        }
        if self.n != 0 {
            return Err(Error::Damaged);
        }
        check_size(w as u32, h as u32)?;
        for i in 0..n {
            let d = s.get(6 + 3 * i..9 + 3 * i).ok_or(Error::Damaged)?;
            if self.comps[..i].iter().any(|c| c.id == d[0]) {
                return Err(Error::Damaged);
            }
            let c = &mut self.comps[i];
            let (h, v) = (d[1] as usize >> 4, d[1] as usize & 15);
            if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
                return Err(Error::Damaged);
            }
            let one = n == 1;
            *c = Comp { id: d[0], h: if one { 1 } else { h }, v: if one { 1 } else { v }, tq: d[2] as usize & 3, ..*c };
            self.hmax = self.hmax.max(c.h);
            self.vmax = self.vmax.max(c.v);
        }
        (self.w, self.h, self.n) = (w, h, n);
        Ok(())
    }

    /// DHT: one or more Huffman tables.
    fn huffman(&mut self, mut s: &[u8]) -> Result<(), Error> {
        while let Some(&tc) = s.first() {
            let counts = s.get(1..17).ok_or(Error::Damaged)?;
            let total = 17 + counts.iter().map(|&c| c as usize).sum::<usize>();
            let table = Huffman::from_counts(counts, s.get(17..total).ok_or(Error::Damaged)?)?;
            match tc {
                0..=3 => self.dc[tc as usize] = table,
                0x10..=0x13 => self.ac[tc as usize & 3] = table,
                _ => return Err(Error::Damaged),
            }
            s = &s[total..];
        }
        Ok(())
    }

    /// DQT: one or more quantisation tables, of 8 or 16-bit values.
    fn quant(&mut self, mut s: &[u8]) -> Result<(), Error> {
        while let Some(&pt) = s.first() {
            let wide = pt >> 4 == 1;
            let size = if wide { 128 } else { 64 };
            let d = s.get(1..1 + size).ok_or(Error::Damaged)?;
            let t = self.qt.get_mut(pt as usize & 15).ok_or(Error::Damaged)?;
            for (k, q) in t.iter_mut().enumerate() {
                *q = if wide { u16::from_be_bytes([d[2 * k], d[2 * k + 1]]) } else { d[k] as u16 };
            }
            s = &s[1 + size..];
        }
        Ok(())
    }

    /// SOS: the scan's components, their Huffman tables and its band.
    fn start(&mut self, s: &[u8]) -> Result<(), Error> {
        let ns = *s.first().ok_or(Error::Damaged)? as usize;
        if !(1..=self.n).contains(&ns) {
            return Err(Error::Damaged);
        }
        for i in 0..ns {
            let d = s.get(1 + 2 * i..3 + 2 * i).ok_or(Error::Damaged)?;
            let k = self.comps[..self.n].iter().position(|c| c.id == d[0]).ok_or(Error::Damaged)?;
            if self.scan[..i].contains(&k) {
                return Err(Error::Damaged);
            }
            let c = &mut self.comps[k];
            (c.td, c.ta, c.pred) = (d[1] as usize >> 4, d[1] as usize & 15, 0);
            if c.td > 3 || c.ta > 3 {
                return Err(Error::Damaged);
            }
            self.scan[i] = k;
        }
        self.ns = ns;
        self.empty = 0;
        self.band = Band { from: 0, to: 63, high: 0, low: 0 };
        if self.progressive {
            let d = s.get(1 + 2 * ns..4 + 2 * ns).ok_or(Error::Damaged)?;
            self.band = Band { from: d[0] as usize, to: d[1] as usize, high: d[2] as u32 >> 4, low: d[2] as u32 & 15 };
            let b = self.band;
            // The DC values come by themselves, the others one component at a time.
            let good = if b.from == 0 { b.to == 0 } else { b.from <= b.to && b.to < 64 && ns == 1 };
            if !good || b.low > 13 || b.high != 0 && b.high != b.low + 1 {
                return Err(Error::Damaged);
            }
        }
        Ok(())
    }

    /// True when the first scan is all of the picture, a block at a time.
    fn at_once(&self) -> bool {
        !self.progressive && self.ns == self.n
    }

    fn mcus(&self) -> (usize, usize) {
        (self.w.div_ceil(8 * self.hmax), self.h.div_ceil(8 * self.vmax))
    }

    /// Lays out the planes, and the blocks of coefficients; gives the bytes
    /// the first take and how many the second are.
    fn layout(&mut self) -> (usize, usize) {
        let (across, down) = self.mcus();
        let (mut planes, mut blocks) = (0, 0);
        for c in &mut self.comps[..self.n] {
            (c.off, c.pw) = (planes, across * c.h * 8);
            planes += c.pw * (c.v * 8 + 1);
            c.bw = (self.w * c.h).div_ceil(8 * self.hmax);
            c.bh = (self.h * c.v).div_ceil(8 * self.vmax);
            (c.first, c.across) = (blocks, across * c.h);
            blocks += c.across * c.v * down;
        }
        (planes, if self.at_once() { 0 } else { blocks })
    }

    /// Decodes block `k`'s next 8x8 block, dequantised, in natural order.
    fn block(&mut self, bits: &mut Bits, k: usize, blk: &mut [i32; 64]) -> Result<(), Error> {
        let c = &mut self.comps[k];
        let q = &self.qt[c.tq];
        let t = self.dc[c.td].decode(|| bits.bit())?;
        c.pred = c.pred.wrapping_add(bits.receive(t as u32)?);
        blk[0] = dequant(c.pred, q[0]);
        let mut i = 1;
        while i < 64 {
            let rs = self.ac[c.ta].decode(|| bits.bit())?;
            let (run, size) = (rs as usize >> 4, rs as u32 & 15);
            if size == 0 {
                if run != 15 {
                    break;
                }
                i += 16;
                continue;
            }
            i += run;
            let z = *ZIGZAG.get(i).ok_or(Error::Damaged)? as usize;
            blk[z] = dequant(bits.receive(size)?, q[i]);
            i += 1;
        }
        Ok(())
    }

    /// Reads the scan's part of block `k`'s next block into `blk`, in
    /// zigzag order, not yet dequantised.
    fn part(&mut self, bits: &mut Bits, k: usize, blk: &mut [i16; 64]) -> Result<(), Error> {
        let (c, band) = (&mut self.comps[k], self.band);
        let bit = 1i32 << band.low;
        if band.from == 0 {
            if band.high != 0 {
                blk[0] |= (bits.bit()? as i16) << band.low;
                return Ok(());
            }
            let t = self.dc[c.td].decode(|| bits.bit())?;
            c.pred = c.pred.wrapping_add(bits.receive(t as u32)?);
            blk[0] = c.pred.wrapping_mul(bit) as i16;
            if self.progressive {
                return Ok(());
            }
        }
        let table = &self.ac[c.ta];
        let mut i = band.from.max(1);
        if self.empty == 0 {
            while i <= band.to {
                let rs = table.decode(|| bits.bit())?;
                let (mut run, size) = (rs as usize >> 4, rs as u32 & 15);
                let mut new = 0;
                if size != 0 {
                    // When only one more bit is coming, the size is always 1.
                    new = if band.high == 0 { bits.receive(size)? * bit } else if bits.bit()? == 1 { bit } else { -bit };
                } else if run != 15 {
                    self.empty = 1 << run;
                    for b in (0..run).rev() {
                        self.empty |= bits.bit()? << b;
                    }
                    break;
                }
                // Steps over `run` places that have nothing yet; the others
                // get their next bit on the way.
                loop {
                    let v = blk.get_mut(i).filter(|_| i <= band.to).ok_or(Error::Damaged)?;
                    i += 1;
                    if band.high != 0 && *v != 0 {
                        more(v, bit, bits)?;
                    } else if run > 0 {
                        run -= 1;
                    } else {
                        *v = new as i16;
                        break;
                    }
                    // Zeros at the very end are only for the bits.
                    if i > band.to && size == 0 {
                        break;
                    }
                }
            }
        }
        if self.empty > 0 {
            self.empty -= 1;
            if band.high != 0 {
                for v in blk[i..=band.to].iter_mut().filter(|v| **v != 0) {
                    more(v, bit, bits)?;
                }
            }
        }
        Ok(())
    }

    /// Reads a whole scan, whose data starts at `at`, into the coefficients;
    /// gives where it ends.
    fn scan(&mut self, b: &[u8], at: usize, blocks: &mut [i16]) -> Result<usize, Error> {
        let mut bits = Bits { data: b, at, buf: 0, cnt: 0, padded: 0 };
        let one = self.comps[self.scan[0]];
        // A scan of one component has only the blocks its pixels need.
        let (across, down) = if self.ns == 1 { (one.bw, one.bh) } else { self.mcus() };
        let mut todo = self.restart;
        for my in 0..down {
            for mx in 0..across {
                self.maybe_restart(&mut bits, &mut todo);
                for s in 0..self.ns {
                    let k = self.scan[s];
                    let c = self.comps[k];
                    let (h, v) = if self.ns == 1 { (1, 1) } else { (c.h, c.v) };
                    for n in 0..h * v {
                        let at = c.first + (my * v + n / h) * c.across + mx * h + n % h;
                        let blk = blocks.get_mut(at * 64..).and_then(|b| b.first_chunk_mut()).ok_or(Error::NoRoom)?;
                        self.part(&mut bits, k, blk)?;
                    }
                }
            }
        }
        // To the marker after the data.
        let mut at = bits.at;
        while b.get(at) != Some(&0xFF) || matches!(b.get(at + 1), Some(0 | 0xD0..=0xD7)) {
            if at >= b.len() {
                return Err(Error::Damaged);
            }
            at += 1;
        }
        Ok(at)
    }

    fn maybe_restart(&mut self, bits: &mut Bits, todo: &mut usize) {
        if self.restart > 0 {
            if *todo == 0 {
                bits.restart();
                self.comps.iter_mut().for_each(|c| c.pred = 0);
                self.empty = 0;
                *todo = self.restart;
            }
            *todo -= 1;
        }
    }
}

/// The next bit of a coefficient that has some already.
fn more(v: &mut i16, bit: i32, bits: &mut Bits) -> Result<(), Error> {
    if bits.bit()? == 1 && *v as i32 & bit == 0 {
        *v = v.wrapping_add(if *v > 0 { bit } else { -bit } as i16);
    }
    Ok(())
}

/// A coefficient times its quantiser, kept in a range no real file leaves.
fn dequant(v: i32, q: u16) -> i32 {
    (v as i64 * q as i64).clamp(-32768, 32767) as i32
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (mut j, _) = Jpeg::read(b)?;
    let (planes, blocks) = j.layout();
    let scratch = planes + if blocks > 0 { room::<i16>(blocks * 64) } else { 0 };
    Ok(Info { format: Format::Jpeg, w: j.w as u32, h: j.h as u32, scratch, moving: false })
}

/// Decodes into `out` (exactly w*h pixels) with `scratch` of info's size.
pub fn decode(b: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let (mut j, at) = Jpeg::read(b)?;
    let (planes, blocks) = j.layout();
    let (planes, mut rest) = scratch.split_at_mut_checked(planes).ok_or(Error::NoRoom)?;
    let once = j.at_once();
    let coefs: &mut [i16] = if once { &mut [] } else { carve(&mut rest, blocks * 64)? };
    if !once {
        coefs.fill(0);
        let (mut next, mut left) = (Some(at), blocks * 64 * MAX_VISITS);
        for n in 0.. {
            let Some(at) = next else { break };
            let c = j.comps[j.scan[0]];
            let visits = if j.ns == 1 { c.bw * c.bh } else { blocks } * (j.band.to - j.band.from + 8);
            left = left.checked_sub(visits).filter(|_| n < MAX_SCANS).ok_or(Error::Damaged)?;
            let end = j.scan(b, at, coefs)?;
            next = match j.headers(b, end) {
                // Cut short after whole scans: what came is shown.
                Err(Error::Damaged) if end + 2 > b.len() => None,
                n => n?,
            };
        }
    }
    let mut bits = Bits { data: b, at, buf: 0, cnt: 0, padded: 0 };
    let mut todo = j.restart;
    let down = j.mcus().1;
    for my in 0..down {
        for mx in 0..j.mcus().0 {
            if once {
                j.maybe_restart(&mut bits, &mut todo);
            }
            for s in 0..j.n {
                let k = if once { j.scan[s] } else { s };
                let c = j.comps[k];
                for by in 0..c.v {
                    for bx in 0..c.h {
                        let mut blk = [0; 64];
                        if once {
                            j.block(&mut bits, k, &mut blk)?;
                        } else {
                            let at = c.first + (my * c.v + by) * c.across + mx * c.h + bx;
                            for (i, &v) in coefs.get(at * 64..at * 64 + 64).ok_or(Error::NoRoom)?.iter().enumerate() {
                                blk[ZIGZAG[i] as usize] = dequant(v as i32, j.qt[c.tq][i]);
                            }
                        }
                        let at = c.off + (by * 8 + 1) * c.pw + (mx * c.h + bx) * 8;
                        idct(&blk, planes.get_mut(at..).ok_or(Error::NoRoom)?, c.pw);
                    }
                }
            }
        }
        // The last line waits for the next row, for the chroma it shares.
        let high = 8 * j.vmax;
        let top = (my * high).saturating_sub(1);
        let end = if my + 1 == down { j.h } else { (my + 1) * high - 1 };
        if my == 0 {
            for c in &j.comps[..j.n] {
                planes.copy_within(c.off + c.pw..c.off + 2 * c.pw, c.off);
            }
        }
        colour(&j, planes, out.get_mut(top * j.w..end * j.w).ok_or(Error::NoRoom)?, (my == 0) as usize);
        for c in &j.comps[..j.n] {
            let last = c.off + c.v * 8 * c.pw;
            planes.copy_within(last..last + c.pw, c.off);
        }
    }
    Ok(())
}

/// Turns the planes of a row of MCUs into pixels, from line `top` of them on
/// (0 is the one before the row). Chroma at half size is
/// stretched between neighbouring samples, as libjpeg does;
/// other sizes repeat theirs, both ways.
fn colour(j: &Jpeg, planes: &[u8], rows: &mut [Color], top: usize) {
    // Without Adobe's word, three components named R, G and B are that.
    let rgb_already = j.n == 3 && j.adobe.map_or(j.comps[..3].iter().map(|c| c.id).eq(*b"RGB"), |a| a == 0);
    for (y, line) in rows.chunks_exact_mut(j.w).enumerate() {
        for (x, px) in line.iter_mut().enumerate() {
            let s = |k: usize| {
                let c = &j.comps[k];
                let smooth = c.h * 2 >= j.hmax && c.v * 2 >= j.vmax;
                let (x0, x1) = near(x, c.h, j.hmax, c.pw, smooth);
                // Counted from a whole MCU above, which has the line before.
                let (y0, y1) = near(y + top + 8 * j.vmax - 1, c.v, j.vmax, c.v * 16, smooth);
                let above = c.v * 8 - 1;
                let (y0, y1) = (y0 - above, y1 - above);
                let at = |x, y| planes.get(c.off + y * c.pw + x).copied().unwrap_or(0) as i32;
                (9 * at(x0, y0) + 3 * (at(x1, y0) + at(x0, y1)) + at(x1, y1) + 8) >> 4
            };
            *px = match j.n {
                1 => {
                    let g = s(0) as u8;
                    rgb(g, g, g)
                }
                3 if rgb_already => rgb(s(0) as u8, s(1) as u8, s(2) as u8),
                3 => ycc(s(0), s(1), s(2)),
                // Four inks, which Adobe writes the other way round: how
                // much light is left.
                _ => {
                    let light = |v: i32| if j.adobe.is_some() { v } else { 255 - v } as u32;
                    let [_, r, g, b] = if j.adobe == Some(2) {
                        ycc(s(0), s(1), s(2)).to_be_bytes().map(|v| v as u32)
                    } else {
                        [0, light(s(0)), light(s(1)), light(s(2))]
                    };
                    let on = |v: u32| ((v * light(s(3)) + 127) / 255) as u8;
                    rgb(on(r), on(g), on(b))
                }
            };
        }
    }
}

/// The sample nearest to full-size position `i` and the next nearest, of
/// `len` samples, when there are `f` for every `max` pixels; the same one
/// twice unless they are halved and `smooth`.
fn near(i: usize, f: usize, max: usize, len: usize, smooth: bool) -> (usize, usize) {
    let s = i * f / max;
    match (smooth && f * 2 == max, i % 2) {
        (false, _) => (s, s),
        (true, 0) => (s, s.saturating_sub(1)),
        _ => (s, (s + 1).min(len - 1)),
    }
}

/// YCbCr (JFIF) to RGB.
fn ycc(y: i32, cb: i32, cr: i32) -> Color {
    let (y, cb, cr) = ((y << 16) + 32768, cb - 128, cr - 128);
    let c = |v: i32| (v >> 16).clamp(0, 255) as u8;
    rgb(c(y + 91881 * cr), c(y - 22553 * cb - 46802 * cr), c(y + 116130 * cb))
}

/// The bits of the scan, top bit first, with stuffed zero bytes dropped.
/// A marker reads as a few zero bits, then as damage; so does the end of
/// the file.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buf: u32,
    cnt: u32,
    /// zero bytes made up at markers so far
    padded: u32,
}

/// Zero bytes a scan may read past its end before it is damaged.
const MAX_PADDING: u32 = 4;

impl Bits<'_> {
    fn bit(&mut self) -> Result<u32, Error> {
        if self.cnt == 0 {
            let b = *self.data.get(self.at).ok_or(Error::Damaged)?;
            self.buf = if b != 0xFF {
                self.at += 1;
                b as u32
            } else if self.data.get(self.at + 1) == Some(&0) {
                self.at += 2;
                0xFF
            } else if self.padded < MAX_PADDING {
                self.padded += 1;
                0
            } else {
                return Err(Error::Damaged);
            };
            self.cnt = 8;
        }
        self.cnt -= 1;
        Ok(self.buf >> self.cnt & 1)
    }

    /// An `n`-bit signed value: small codes are negative.
    fn receive(&mut self, n: u32) -> Result<i32, Error> {
        if n > 16 {
            return Err(Error::Damaged);
        }
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | self.bit()? as i32;
        }
        Ok(if n > 0 && v < 1 << (n - 1) { v - (1 << n) + 1 } else { v })
    }

    /// Drops the bits left and steps over a restart marker.
    fn restart(&mut self) {
        self.cnt = 0;
        if self.data.get(self.at) == Some(&0xFF) && matches!(self.data.get(self.at + 1), Some(0xD0..=0xD7)) {
            self.at += 2;
        }
    }
}

/// One dimension of the inverse DCT, in fixed point with 12 fraction bits
/// (as in stb_image, after libjpeg's jidctint).
fn idct_1d(s: [i64; 8]) -> [i64; 8] {
    let p1 = (s[2] + s[6]) * 2217;
    let (t2, t3) = (p1 + s[6] * -7568, p1 + s[2] * 3135);
    let (t0, t1) = ((s[0] + s[4]) * 4096, (s[0] - s[4]) * 4096);
    let (x0, x1, x2, x3) = (t0 + t3, t1 + t2, t1 - t2, t0 - t3);
    let (a0, a1, a2, a3) = (s[7], s[5], s[3], s[1]);
    let p5 = (a0 + a1 + a2 + a3) * 4816;
    let p1 = p5 + (a0 + a3) * -3686;
    let p2 = p5 + (a1 + a2) * -10498;
    let p3 = (a0 + a2) * -8035;
    let p4 = (a1 + a3) * -1598;
    let (b0, b1, b2, b3) = (a0 * 1223 + p1 + p3, a1 * 8410 + p2 + p4, a2 * 12586 + p2 + p3, a3 * 6149 + p1 + p4);
    [x0 + b3, x1 + b2, x2 + b1, x3 + b0, x3 - b0, x2 - b1, x1 - b2, x0 - b3]
}

/// The inverse DCT of `blk` into 8 rows of `out`, `stride` apart.
fn idct(blk: &[i32; 64], out: &mut [u8], stride: usize) {
    let mut tmp = [0i64; 64];
    for c in 0..8 {
        let col = idct_1d(core::array::from_fn(|r| blk[r * 8 + c] as i64));
        for r in 0..8 {
            tmp[r * 8 + c] = (col[r] + 512) >> 10;
        }
    }
    for (r, line) in out.chunks_mut(stride).take(8).enumerate() {
        let row = idct_1d(core::array::from_fn(|i| tmp[r * 8 + i]));
        for (d, v) in line.iter_mut().zip(row) {
            *d = ((v + (1 << 16) + (128 << 17)) >> 17).clamp(0, 255) as u8;
        }
    }
}
