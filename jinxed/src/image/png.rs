//! PNG: every colour type at every depth, interlaced or not, with the
//! alpha of tRNS. Other chunks (colour profiles, text) are stepped over;
//! CRCs are not checked. Also written, in 8-bit RGB.

use super::{argb, be16, be32, check_size, deflate, inflate, take, Error, Format, Info};
use crate::gfx::Color;

struct Header {
    w: usize,
    h: usize,
    depth: usize,
    color: u8,
    channels: usize,
    interlaced: bool,
}

/// The pictures an interlaced file holds one after the other: the first
/// column and row, and the steps between them.
const ADAM7: [[usize; 4]; 7] =
    [[0, 0, 8, 8], [4, 0, 8, 8], [0, 4, 4, 8], [2, 0, 4, 4], [0, 2, 2, 4], [1, 0, 2, 2], [0, 1, 1, 2]];

impl Header {
    fn passes(&self) -> &'static [[usize; 4]] {
        if self.interlaced { &ADAM7 } else { &[[0, 0, 1, 1]] }
    }

    /// The width and height of a pass, and the bytes in its rows, without
    /// their filter byte.
    fn pass(&self, [x, y, dx, dy]: [usize; 4]) -> (usize, usize, usize) {
        let (w, h) = (self.w.saturating_sub(x).div_ceil(dx), self.h.saturating_sub(y).div_ceil(dy));
        // An empty pass has no rows, not even filter bytes.
        (w, if w == 0 { 0 } else { h }, (w * self.channels * self.depth).div_ceil(8))
    }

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
    Ok(Header { w: w as usize, h: h as usize, depth: depth as usize, color, channels, interlaced: d[12] == 1 })
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let hd = header(b)?;
    let scratch = hd.passes().iter().map(|&p| hd.pass(p)).map(|(_, h, row)| h * (row + 1)).sum();
    Ok(Info { format: Format::Png, w: hd.w as u32, h: hd.h as u32, scratch, moving: false })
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
    let mut rest = scratch;
    for &pass in hd.passes() {
        let (w, h, row) = hd.pass(pass);
        let (data, after) = rest.split_at_mut_checked(h * (row + 1)).ok_or(Error::NoRoom)?;
        rest = after;
        unfilter(data, row, hd.step())?;
        let [x0, y0, dx, dy] = pass;
        for (line, px) in data.chunks_exact(row + 1).zip(out.chunks_exact_mut(hd.w).skip(y0).step_by(dy)) {
            for (x, p) in px.iter_mut().skip(x0).step_by(dx).take(w).enumerate() {
                *p = pixel(&hd, &line[1..], x, palette, alpha);
            }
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

fn pixel(hd: &Header, row: &[u8], x: usize, palette: &[u8], alpha: &[u8]) -> Color {
    let s = |c: usize| sample(row, x * hd.channels + c, hd.depth) as u8;
    let grey = |v: u8| if hd.depth < 8 { (v as u32 * 255 / ((1 << hd.depth) - 1)) as u8 } else { v };
    // tRNS names the one colour that is clear, with all of its bits.
    let clear = || {
        !alpha.is_empty() && (0..hd.channels).all(|c| {
            let v = if hd.depth == 16 { be16(row, (x * hd.channels + c) * 2) } else { Ok(s(c) as u16) };
            v.is_ok() && v == be16(alpha, c * 2)
        })
    };
    let shown = || if clear() { 0 } else { 255 };
    match hd.color {
        0 => argb(shown(), grey(s(0)), grey(s(0)), grey(s(0))),
        2 => argb(shown(), s(0), s(1), s(2)),
        3 => {
            let i = s(0) as usize;
            match palette.get(i * 3..i * 3 + 3) {
                Some(p) => argb(alpha.get(i).copied().unwrap_or(255), p[0], p[1], p[2]),
                None => 0,
            }
        }
        4 => argb(s(1), s(0), s(0), s(0)),
        _ => argb(s(3), s(0), s(1), s(2)),
    }
}

/// The most bytes `write` makes for a `w` x `h` picture.
pub fn size_max(w: usize, h: usize) -> usize {
    8 + 25 + 12 + deflate::size_max(h * (w * 3 + 1)) + 12
}

/// The scratch `write` needs.
pub fn write_scratch(w: usize, h: usize) -> usize {
    h * (w * 3 + 1) + deflate::SCRATCH
}

/// `px` (`w` a row) as an RGB PNG file in `out`; gives its length.
pub fn write(px: &[Color], w: usize, scratch: &mut [u8], out: &mut [u8]) -> Result<usize, Error> {
    let (h, row) = (px.len() / w.max(1), w * 3 + 1);
    let (raw, work) = scratch.split_at_mut_checked(h * row).ok_or(Error::NoRoom)?;
    let bytes = |p: Color| p.to_be_bytes();
    for (y, line) in raw.chunks_exact_mut(row).enumerate() {
        let cur = &px[y * w..][..w];
        let up = if y > 0 { &px[(y - 1) * w..][..w] } else { &[] };
        // The bytes left when filter `f` guesses from the pixels around.
        let filtered = |f: u8, each: &mut dyn FnMut([u8; 3])| {
            let (mut a, mut c) = ([0; 4], [0; 4]);
            for (x, &p) in cur.iter().enumerate() {
                let (p, b) = (bytes(p), up.get(x).map_or([0; 4], |&p| bytes(p)));
                each([1, 2, 3].map(|i| p[i].wrapping_sub(match f {
                    0 => 0,
                    1 => a[i],
                    2 => b[i],
                    _ => paeth(a[i], b[i], c[i]),
                })));
                (a, c) = (p, b);
            }
        };
        // The one whose bytes are nearest to zero packs best, mostly.
        let cost = |f: &u8| {
            let mut sum = 0;
            filtered(*f, &mut |b| sum += b.iter().map(|&b| (b as i8).unsigned_abs() as u64).sum::<u64>());
            sum
        };
        let best = [0, 1, 2, 4].into_iter().min_by_key(cost).unwrap_or(0);
        line[0] = best;
        let mut to = line[1..].chunks_exact_mut(3);
        filtered(best, &mut |b| to.next().into_iter().for_each(|t| t.copy_from_slice(&b)));
    }
    let mut n = 0;
    let mut put = |b: &[u8]| {
        out.get_mut(n..n + b.len()).ok_or(Error::NoRoom)?.copy_from_slice(b);
        n += b.len();
        Ok(())
    };
    put(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")?;
    put(&(w as u32).to_be_bytes())?;
    put(&(h as u32).to_be_bytes())?;
    put(&[8, 2, 0, 0, 0])?;
    let head = n;
    let packed = deflate::zlib(raw, work, out.get_mut(head + 12..).ok_or(Error::NoRoom)?)?;
    end_chunk(out, 12, 13)?;
    out[head + 4..head + 8].copy_from_slice(&(packed as u32).to_be_bytes());
    out[head + 8..head + 12].copy_from_slice(b"IDAT");
    end_chunk(out, head + 8, packed)?;
    let end = head + 16 + packed;
    out.get_mut(end..end + 8).ok_or(Error::NoRoom)?.copy_from_slice(b"\0\0\0\0IEND");
    end_chunk(out, end + 4, 0)?;
    Ok(end + 12)
}

/// Writes the CRC of the chunk whose type is at `at`, after its `len` bytes.
fn end_chunk(out: &mut [u8], at: usize, len: usize) -> Result<(), Error> {
    let end = at + 4 + len;
    let sum = crc32(0, out.get(at..end).ok_or(Error::NoRoom)?);
    out.get_mut(end..end + 4).ok_or(Error::NoRoom)?.copy_from_slice(&sum.to_be_bytes());
    Ok(())
}

/// The CRC-32 of what `before` is the CRC of (0: nothing) and `b` after it.
pub fn crc32(before: u32, b: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let (mut c, mut k) = (i as u32, 0);
            while k < 8 {
                c = if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !b.iter().fold(!before, |c, &v| c >> 8 ^ TABLE[(c as u8 ^ v) as usize])
}
