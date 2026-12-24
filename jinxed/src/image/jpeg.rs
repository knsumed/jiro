//! Baseline JPEG: Huffman-coded, 8-bit samples, one scan holding every
//! component; greyscale or YCbCr with sampling factors of 1 or 2. Scratch
//! holds one row of MCUs, a plane per component; chroma is stretched to
//! the full size by repeating samples.

use super::inflate::Huffman;
use super::{be16, check_size, Error, Format, Info};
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
}

struct Jpeg {
    w: usize,
    h: usize,
    n: usize,
    comps: [Comp; 3],
    hmax: usize,
    vmax: usize,
    /// Quantisation tables, in zigzag order.
    qt: [[u16; 64]; 4],
    dc: [Huffman; 4],
    ac: [Huffman; 4],
    /// MCUs between restart markers, 0 for none.
    restart: usize,
    /// Components in the order the scan gives them.
    scan: [usize; 3],
}

impl Jpeg {
    /// Reads the headers up to the scan; gives where its data starts.
    fn read(b: &[u8]) -> Result<(Jpeg, usize), Error> {
        let mut j = Jpeg {
            w: 0,
            h: 0,
            n: 0,
            comps: [Comp::default(); 3],
            hmax: 1,
            vmax: 1,
            qt: [[0; 64]; 4],
            dc: [Huffman::EMPTY; 4],
            ac: [Huffman::EMPTY; 4],
            restart: 0,
            scan: [0, 1, 2],
        };
        let mut at = 2;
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
            let len = be16(b, at)? as usize;
            let seg = b.get(at + 2..at + len.max(2)).ok_or(Error::Damaged)?;
            at += len.max(2);
            match marker {
                0xC0 | 0xC1 => j.frame(seg)?,
                0xC2 | 0xC6 => return Err(Error::Unsupported(lang::key!("progressive JPEG is not supported yet"))),
                0xC9..=0xCB | 0xCD..=0xCF => return Err(Error::Unsupported(lang::key!("arithmetic-coded JPEG is not supported"))),
                0xC3 | 0xC5 | 0xC7 => return Err(Error::Unsupported(lang::key!("lossless JPEG is not supported"))),
                0xC4 => j.huffman(seg)?,
                0xDB => j.quant(seg)?,
                0xDD => j.restart = be16(seg, 0)? as usize,
                0xDA => {
                    j.start(seg)?;
                    return Ok((j, at));
                }
                0xD9 => return Err(Error::Damaged),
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
        if n != 1 && n != 3 {
            return Err(Error::Unsupported(lang::key!("only greyscale and YCbCr JPEG are supported")));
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
            if !(1..=2).contains(&h) || !(1..=2).contains(&v) {
                return Err(Error::Unsupported(lang::key!("this JPEG sampling is not supported")));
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

    /// SOS: the scan's components and their Huffman tables.
    fn start(&mut self, s: &[u8]) -> Result<(), Error> {
        if self.n == 0 {
            return Err(Error::Damaged);
        }
        if s.first() != Some(&(self.n as u8)) {
            return Err(Error::Unsupported(lang::key!("JPEG with one scan per component is not supported yet")));
        }
        for i in 0..self.n {
            let d = s.get(1 + 2 * i..3 + 2 * i).ok_or(Error::Damaged)?;
            let k = self.comps[..self.n].iter().position(|c| c.id == d[0]).ok_or(Error::Damaged)?;
            if self.scan[..i].contains(&k) {
                return Err(Error::Damaged);
            }
            let c = &mut self.comps[k];
            (c.td, c.ta) = (d[1] as usize >> 4, d[1] as usize & 15);
            if c.td > 3 || c.ta > 3 {
                return Err(Error::Damaged);
            }
            self.scan[i] = k;
        }
        Ok(())
    }

    /// Lays the planes out in scratch; gives the bytes they take.
    fn layout(&mut self) -> usize {
        let mcus = self.w.div_ceil(8 * self.hmax);
        let mut total = 0;
        for c in &mut self.comps[..self.n] {
            c.off = total;
            c.pw = mcus * c.h * 8;
            total += c.pw * c.v * 8;
        }
        total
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
}

/// A coefficient times its quantiser, kept in a range no real file leaves.
fn dequant(v: i32, q: u16) -> i32 {
    (v as i64 * q as i64).clamp(-32768, 32767) as i32
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (mut j, _) = Jpeg::read(b)?;
    Ok(Info { format: Format::Jpeg, w: j.w as u32, h: j.h as u32, scratch: j.layout() })
}

/// Decodes into `out` (exactly w*h pixels) with `scratch` of info's size.
pub fn decode(b: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let (mut j, at) = Jpeg::read(b)?;
    j.layout();
    let mut bits = Bits { data: b, at, buf: 0, cnt: 0, padded: 0 };
    let (mw, mh) = (8 * j.hmax, 8 * j.vmax);
    let mut todo = j.restart;
    for rows in out.chunks_mut(j.w * mh) {
        for mx in 0..j.w.div_ceil(mw) {
            if j.restart > 0 {
                if todo == 0 {
                    bits.restart();
                    j.comps.iter_mut().for_each(|c| c.pred = 0);
                    todo = j.restart;
                }
                todo -= 1;
            }
            for s in 0..j.n {
                let k = j.scan[s];
                let c = j.comps[k];
                for by in 0..c.v {
                    for bx in 0..c.h {
                        let mut blk = [0; 64];
                        j.block(&mut bits, k, &mut blk)?;
                        let at = c.off + by * 8 * c.pw + (mx * c.h + bx) * 8;
                        idct(&blk, scratch.get_mut(at..).ok_or(Error::NoRoom)?, c.pw);
                    }
                }
            }
        }
        colour(&j, scratch, rows);
    }
    Ok(())
}

/// Turns the planes of a row of MCUs into pixels. Chroma at half size is
/// stretched between neighbouring samples, as libjpeg does, within the row.
fn colour(j: &Jpeg, planes: &[u8], rows: &mut [Color]) {
    for (y, line) in rows.chunks_exact_mut(j.w).enumerate() {
        for (x, px) in line.iter_mut().enumerate() {
            let s = |c: &Comp| {
                let (x0, x1) = near(x, c.h < j.hmax, c.pw);
                let (y0, y1) = near(y, c.v < j.vmax, c.v * 8);
                let at = |x, y| planes.get(c.off + y * c.pw + x).copied().unwrap_or(0) as i32;
                (9 * at(x0, y0) + 3 * (at(x1, y0) + at(x0, y1)) + at(x1, y1) + 8) >> 4
            };
            *px = if j.n == 1 {
                let g = s(&j.comps[0]) as u8;
                rgb(g, g, g)
            } else {
                ycc(s(&j.comps[0]), s(&j.comps[1]), s(&j.comps[2]))
            };
        }
    }
}

/// The sample nearest to full-size position `i` and the next nearest, of
/// `len` samples; both are `i` when the samples are not halved.
fn near(i: usize, half: bool, len: usize) -> (usize, usize) {
    let s = i / 2;
    match (half, i % 2) {
        (false, _) => (i, i),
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
