//! TIFF 6.0, its baseline: the first picture of the file, in strips; black
//! and white, grey, palette or RGB, 1 to 16 bits a sample, as it is or
//! packed (PackBits, LZW, deflate).

use super::{argb, check_size, inflate, lzw, Error, Format, Info};
use crate::gfx::Color;

struct File<'a> {
    b: &'a [u8],
    big: bool,
}

impl File<'_> {
    fn number(&self, at: usize, size: usize) -> Result<usize, Error> {
        let d = at.checked_add(size).and_then(|end| self.b.get(at..end)).ok_or(Error::Damaged)?;
        let add = |v: usize, &b: &u8| v << 8 | b as usize;
        Ok(if self.big { d.iter().fold(0, add) } else { d.iter().rev().fold(0, add) })
    }

    /// A list of numbers in the directory: value `i` of tag `tag`, if there.
    fn tag(&self, tag: usize, i: usize) -> Result<Option<usize>, Error> {
        let dir = self.number(4, 4)?;
        // Real ones have some dozens; each strip looks through them again.
        for e in 0..self.number(dir, 2)?.min(512) {
            let at = dir + 2 + 12 * e;
            if self.number(at, 2)? != tag {
                continue;
            }
            let size = match self.number(at + 2, 2)? {
                1 => 1,
                3 => 2,
                4 => 4,
                _ => return Ok(None),
            };
            let count = self.number(at + 4, 4)?;
            if i >= count {
                return Ok(None);
            }
            // Up to four bytes are in the entry itself.
            let from = if count * size <= 4 { at + 8 } else { self.number(at + 8, 4)? };
            return self.number(from + i * size, size).map(Some);
        }
        Ok(None)
    }
}

struct Header<'a> {
    file: File<'a>,
    w: usize,
    h: usize,
    /// Bits in a sample, samples in a pixel and bytes in a row.
    bits: usize,
    samples: usize,
    row: usize,
    /// Rows in a strip.
    rows: usize,
    packing: usize,
    /// What the samples are: 0 grey from white, 1 grey, 2 RGB, 3 palette.
    kind: usize,
}

fn header(b: &[u8]) -> Result<Header<'_>, Error> {
    let file = File { b, big: b[0] == b'M' };
    let or = |tag, other| file.tag(tag, 0).map(|v| v.unwrap_or(other));
    let (w, h) = (or(256, 0)?, or(257, 0)?);
    check_size(w.min(u32::MAX as usize) as u32, h.min(u32::MAX as usize) as u32)?;
    let (bits, samples, kind, packing) = (or(258, 1)?, or(277, 1)?, or(262, 1)?, or(259, 1)?);
    let good = match kind {
        0 | 1 => matches!(bits, 1 | 2 | 4 | 8 | 16),
        2 => matches!(bits, 8 | 16) && samples >= 3,
        3 => matches!(bits, 1 | 2 | 4 | 8),
        _ => false,
    };
    let planes = or(284, 1)? != 1 && samples > 1;
    if !good || !(1..=8).contains(&samples) || planes || !matches!(packing, 1 | 5 | 8 | 32773 | 32946) || file.tag(273, 0)?.is_none() {
        return Err(Error::Unsupported("this kind of TIFF is not supported"));
    }
    let rows = or(278, h)?.clamp(1, h);
    Ok(Header { w, h, bits, samples, row: (w * bits * samples).div_ceil(8), rows, packing, kind, file })
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let hd = header(b)?;
    let scratch = hd.row * hd.rows + if hd.packing == 5 { lzw::SCRATCH } else { 0 };
    Ok(Info { format: Format::Tiff, w: hd.w as u32, h: hd.h as u32, scratch, moving: false })
}

pub fn decode(b: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let hd = header(b)?;
    let f = &hd.file;
    // 2: each sample is what it adds to the pixel's before it. 2 in tag
    // 338: the sample after the colours is an alpha.
    let adds = f.tag(317, 0)? == Some(2) && hd.bits >= 8;
    let alpha = matches!(f.tag(338, 0)?, Some(1 | 2));
    let mut palette = [[0u8; 3]; 256];
    if hd.kind == 3 {
        for i in 0..3 << hd.bits {
            palette[i & (1 << hd.bits) - 1][i >> hd.bits] = (f.tag(320, i)?.ok_or(Error::Damaged)? >> 8) as u8;
        }
    }
    let (strip, table) = scratch.split_at_mut_checked(hd.row * hd.rows).ok_or(Error::NoRoom)?;
    // Packed bytes may be many for nothing: strips that share them all would
    // take for ever. Some room, as not all writers count well.
    let mut left = b.len() * 2;
    for (n, lines) in out.chunks_mut(hd.w * hd.rows).enumerate() {
        let (at, len) = (f.tag(273, n)?.ok_or(Error::Damaged)?, f.tag(279, n)?);
        let src = b.get(at..).ok_or(Error::Damaged)?;
        // Without a length it ends where the next one starts.
        let len = match len {
            Some(len) => len,
            None => f.tag(273, n + 1)?.and_then(|next| next.checked_sub(at)).unwrap_or(src.len()),
        };
        let src = &src[..len.min(src.len())];
        if hd.packing != 1 {
            left = left.checked_sub(src.len()).ok_or(Error::Damaged)?;
        }
        let strip = &mut strip[..lines.len() / hd.w * hd.row];
        let got = match hd.packing {
            1 => {
                let n = src.len().min(strip.len());
                strip[..n].copy_from_slice(&src[..n]);
                n
            }
            32773 => pack_bits(src, strip),
            5 => {
                let mut bit = 0;
                let code = |width: u32| {
                    let v = (bit / 8..bit / 8 + 3).fold(0, |v, i| v << 8 | src.get(i).copied().unwrap_or(0) as u32);
                    let c = v >> (24 - width - bit as u32 % 8) & ((1 << width) - 1);
                    bit += width as usize;
                    (bit <= src.len() * 8).then_some(c)
                };
                lzw::unpack(code, 8, true, table, strip)?
            }
            _ => inflate::zlib(src.iter().copied(), strip)?,
        };
        if got != strip.len() {
            return Err(Error::Damaged);
        }
        for (row, line) in strip.chunks_exact_mut(hd.row).zip(lines.chunks_exact_mut(hd.w)) {
            if adds {
                let step = hd.samples * hd.bits / 8;
                for i in step..row.len() {
                    // The low byte of 16 bits comes first in the sum.
                    let (i, carry) = match (hd.bits, f.big, i % 2) {
                        (8, ..) => (i, 0),
                        (_, _, 0) => {
                            let low = i + f.big as usize;
                            let sum = row[low] as u16 + row[low - step] as u16;
                            row[low] = sum as u8;
                            (i + !f.big as usize, (sum >> 8) as u8)
                        }
                        _ => continue,
                    };
                    row[i] = row[i].wrapping_add(row[i - step]).wrapping_add(carry);
                }
            }
            for (x, px) in line.iter_mut().enumerate() {
                let s = |c: usize| {
                    let i = x * hd.samples + c;
                    match hd.bits {
                        16 => row[2 * i + !f.big as usize],
                        8 => row[i],
                        n => row[i * n / 8] >> (8 - n - i * n % 8) & ((1 << n) - 1),
                    }
                };
                let grey = |v: u8| if hd.bits < 8 { (v as u32 * 255 / ((1 << hd.bits) - 1)) as u8 } else { v };
                let c = match hd.kind {
                    0 => [255 - grey(s(0)); 3],
                    1 => [grey(s(0)); 3],
                    2 => [s(0), s(1), s(2)],
                    _ => palette[s(0) as usize],
                };
                let own = if hd.kind == 2 { 3 } else { 1 };
                let a = if alpha && hd.samples > own { grey(s(own)) } else { 255 };
                *px = argb(a, c[0], c[1], c[2]);
            }
        }
    }
    Ok(())
}

/// Bytes as they are, or one repeated, after a byte saying how many.
fn pack_bits(src: &[u8], out: &mut [u8]) -> usize {
    let (mut from, mut at) = (0, 0);
    while let (Some(&n), true) = (src.get(from), at < out.len()) {
        from += 1;
        let n = n as i8 as isize;
        let len = (n.unsigned_abs() + 1).min(out.len() - at);
        if n >= 0 {
            let Some(d) = src.get(from..from + len) else { break };
            out[at..at + len].copy_from_slice(d);
            from += n as usize + 1;
        } else if n != -128 {
            let Some(&b) = src.get(from) else { break };
            out[at..at + len].fill(b);
            from += 1;
        } else {
            continue;
        }
        at += len;
    }
    at
}
