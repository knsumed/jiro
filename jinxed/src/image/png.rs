//! PNG: every colour type at every depth, not interlaced. Alpha is laid
//! over black; a palette's alpha comes from tRNS. CRCs are not checked.

use super::{be32, check_size, inflate, take, Error, Format, Info};
use crate::gfx::{rgb, Color};

struct Header {
    w: usize,
    h: usize,
    depth: usize,
    color: u8,
    channels: usize,
    /// Bytes in a row of samples, without its filter byte.
    row: usize,
}

impl Header {
    /// Bytes a row has from its start to the same sample of the next pixel.
    fn step(&self) -> usize {
        (self.channels * self.depth / 8).max(1)
    }
}

/// The chunk at `at`: its type, its data and where the next one starts.
fn chunk(b: &[u8], at: usize) -> Result<([u8; 4], &[u8], usize), Error> {
    let len = be32(b, at)? as usize;
    let kind = take(b, at + 4)?;
    let start = at + 8;
    let end = start.checked_add(len).ok_or(Error::Damaged)?;
    Ok((kind, b.get(start..end).ok_or(Error::Damaged)?, end + 4))
}

fn header(b: &[u8]) -> Result<Header, Error> {
    let (kind, d, _) = chunk(b, 8)?;
    if &kind != b"IHDR" || d.len() < 13 {
        return Err(Error::Damaged);
    }
    let (w, h) = (be32(d, 0)?, be32(d, 4)?);
    check_size(w, h)?;
    let (depth, color) = (d[8], d[9]);
    let channels = match (color, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return Err(Error::Damaged),
    };
    if d[10] != 0 || d[11] != 0 || d[12] > 1 {
        return Err(Error::Damaged);
    }
    if d[12] == 1 {
        return Err(Error::Unsupported(lang::key!("interlaced PNG is not supported yet")));
    }
    let row = (w as usize * channels * depth as usize).div_ceil(8);
    Ok(Header { w: w as usize, h: h as usize, depth: depth as usize, color, channels, row })
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let hd = header(b)?;
    Ok(Info { format: Format::Png, w: hd.w as u32, h: hd.h as u32, scratch: hd.h * (hd.row + 1) })
}

/// The bytes of the IDAT chunks from the one at `next` on, as one stream.
struct Idat<'a> {
    file: &'a [u8],
    data: core::slice::Iter<'a, u8>,
    next: usize,
}

impl Iterator for Idat<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        loop {
            if let Some(&b) = self.data.next() {
                return Some(b);
            }
            let (kind, data, next) = chunk(self.file, self.next).ok()?;
            if &kind != b"IDAT" {
                return None;
            }
            self.data = data.iter();
            self.next = next;
        }
    }
}

/// Decodes into `out` (exactly w*h pixels) with `scratch` of info's size.
pub fn decode(b: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let hd = header(b)?;
    let (mut palette, mut alpha): (&[u8], &[u8]) = (&[], &[]);
    let mut at = 8;
    loop {
        let (kind, data, next) = chunk(b, at)?;
        match &kind {
            b"PLTE" => palette = data,
            b"tRNS" => alpha = data,
            b"IDAT" => break,
            b"IEND" => return Err(Error::Damaged),
            _ => {}
        }
        at = next;
    }
    if hd.color == 3 && palette.is_empty() {
        return Err(Error::Damaged);
    }
    if inflate::zlib(Idat { file: b, data: [].iter(), next: at }, scratch)? != scratch.len() {
        return Err(Error::Damaged);
    }
    unfilter(scratch, hd.row, hd.step())?;
    for (line, px) in scratch.chunks_exact(hd.row + 1).zip(out.chunks_exact_mut(hd.w)) {
        for (x, p) in px.iter_mut().enumerate() {
            *p = pixel(&hd, &line[1..], x, palette, alpha);
        }
    }
    Ok(())
}

/// Undoes each row's filter in place; rows are a filter byte then `row` bytes.
fn unfilter(data: &mut [u8], row: usize, step: usize) -> Result<(), Error> {
    for at in (0..data.len()).step_by(row + 1) {
        let (done, rest) = data.split_at_mut(at);
        let prev: &[u8] = if at == 0 { &[] } else { &done[at - row..] };
        let (filter, cur) = rest.get_mut(..row + 1).ok_or(Error::Damaged)?.split_first_mut().ok_or(Error::Damaged)?;
        for i in 0..row {
            let a = if i >= step { cur[i - step] } else { 0 };
            let b = prev.get(i).copied().unwrap_or(0);
            let c = if i >= step { prev.get(i - step).copied().unwrap_or(0) } else { 0 };
            cur[i] = cur[i].wrapping_add(match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => paeth(a, b, c),
                _ => return Err(Error::Damaged),
            });
        }
    }
    Ok(())
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Sample `i` of a row: the top byte of 16-bit samples, the bits of small ones.
fn sample(row: &[u8], i: usize, depth: usize) -> u32 {
    let bit = i * depth;
    let byte = row.get(bit / 8).copied().unwrap_or(0) as u32;
    match depth {
        8 | 16 => byte,
        _ => byte >> (8 - depth - bit % 8) & ((1 << depth) - 1),
    }
}

/// `c` at alpha `a`, over black.
fn over(c: u32, a: u32) -> u8 {
    ((c * a + 127) / 255) as u8
}

fn pixel(hd: &Header, row: &[u8], x: usize, palette: &[u8], alpha: &[u8]) -> Color {
    let s = |c: usize| sample(row, x * hd.channels + c, hd.depth);
    let grey = |v: u32| if hd.depth < 8 { (v * 255 / ((1 << hd.depth) - 1)) as u8 } else { v as u8 };
    match hd.color {
        0 => {
            let g = grey(s(0));
            rgb(g, g, g)
        }
        2 => rgb(s(0) as u8, s(1) as u8, s(2) as u8),
        3 => {
            let i = s(0) as usize;
            let a = alpha.get(i).copied().unwrap_or(255) as u32;
            match palette.get(i * 3..i * 3 + 3) {
                Some(p) => rgb(over(p[0] as u32, a), over(p[1] as u32, a), over(p[2] as u32, a)),
                None => 0,
            }
        }
        4 => {
            let g = over(s(0), s(1));
            rgb(g, g, g)
        }
        _ => {
            let a = s(3);
            rgb(over(s(0), a), over(s(1), a), over(s(2), a))
        }
    }
}
