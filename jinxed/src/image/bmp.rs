//! BMP: Windows bitmaps with a BITMAPINFOHEADER or later, uncompressed at
//! 8 bits (palette), 24 or 32 bits, or 32 bits with colour masks. Rows go
//! bottom up, or top down when the height is negative.

use super::{check_size, le16, le32, Error, Format, Info};
use crate::gfx::{rgb, Color};

struct Header<'a> {
    w: usize,
    h: usize,
    top_down: bool,
    bits: usize,
    /// Where the pixels start.
    offset: usize,
    /// Red, green and blue masks for 32-bit pixels.
    masks: [u32; 3],
    /// Blue, green, red and a spare byte per colour.
    palette: &'a [u8],
}

fn header(b: &[u8]) -> Result<Header<'_>, Error> {
    let size = le32(b, 14)? as usize;
    if size < 40 {
        return Err(Error::Unsupported(lang::key!("old OS/2 BMP is not supported")));
    }
    let (w, h) = (le32(b, 18)? as i32, le32(b, 22)? as i32);
    if w < 0 {
        return Err(Error::Damaged);
    }
    check_size(w as u32, h.unsigned_abs())?;
    let bits = le16(b, 28)? as usize;
    let masks = match (le32(b, 30)?, bits) {
        (0, 8 | 24 | 32) => [0xFF0000, 0xFF00, 0xFF],
        (3, 32) => [le32(b, 54)?, le32(b, 58)?, le32(b, 62)?],
        (0 | 3, _) => return Err(Error::Unsupported(lang::key!("this kind of BMP is not supported"))),
        _ => return Err(Error::Unsupported(lang::key!("compressed BMP is not supported"))),
    };
    let colors = match le32(b, 46)? as usize {
        0 => 256,
        n => n.min(256),
    };
    let start = (14 + size).min(b.len());
    let palette = &b[start..b.len().min(start + colors * 4)];
    let offset = le32(b, 10)? as usize;
    Ok(Header { w: w as usize, h: h.unsigned_abs() as usize, top_down: h < 0, bits, offset, masks, palette })
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let hd = header(b)?;
    Ok(Info { format: Format::Bmp, w: hd.w as u32, h: hd.h as u32, scratch: 0 })
}

/// Decodes into `out`, exactly w*h pixels.
pub fn decode(b: &[u8], out: &mut [Color]) -> Result<(), Error> {
    let hd = header(b)?;
    let stride = (hd.w * hd.bits).div_ceil(32) * 4;
    let bytes = hd.bits / 8;
    for (y, px) in out.chunks_exact_mut(hd.w).enumerate() {
        let src_y = if hd.top_down { y } else { hd.h - 1 - y };
        let start = hd.offset.checked_add(src_y * stride).ok_or(Error::Damaged)?;
        let row = b.get(start..).and_then(|r| r.get(..hd.w * bytes)).ok_or(Error::Damaged)?;
        for (p, s) in px.iter_mut().zip(row.chunks_exact(bytes)) {
            *p = match *s {
                [i] => hd.palette.get(i as usize * 4..i as usize * 4 + 3).map_or(0, |c| rgb(c[2], c[1], c[0])),
                [b, g, r] => rgb(r, g, b),
                [b0, b1, b2, b3] => {
                    let v = u32::from_le_bytes([b0, b1, b2, b3]);
                    rgb(channel(v, hd.masks[0]), channel(v, hd.masks[1]), channel(v, hd.masks[2]))
                }
                _ => 0,
            };
        }
    }
    Ok(())
}

/// The part of `v` under `mask`, scaled to 8 bits.
fn channel(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let low = mask.trailing_zeros();
    let width = 32 - (mask >> low).leading_zeros();
    let v = (v & mask) >> low;
    if width >= 8 {
        (v >> (width - 8)) as u8
    } else {
        (v * 255 / ((1 << width) - 1)) as u8
    }
}

fn stride24(w: usize) -> usize {
    (w * 3).div_ceil(4) * 4
}

/// The bytes `write` makes for a `w` x `h` picture.
pub fn size(w: usize, h: usize) -> usize {
    54 + stride24(w) * h
}

/// `px` (`w` a row) as a 24-bit BMP file in `out`, exactly `size` bytes.
pub fn write(px: &[Color], w: usize, out: &mut [u8]) {
    let h = px.len() / w;
    let (head, rows) = out.split_at_mut(54);
    head.fill(0);
    head[..2].copy_from_slice(b"BM");
    for (at, v) in [(2, 54 + rows.len()), (10, 54), (14, 40), (18, w), (22, h), (26, 1 | 24 << 16), (34, rows.len())] {
        head[at..at + 4].copy_from_slice(&(v as u32).to_le_bytes());
    }
    for (row, line) in rows.chunks_exact_mut(stride24(w)).rev().zip(px.chunks_exact(w)) {
        let (bytes, pad) = row.split_at_mut(w * 3);
        for (b, p) in bytes.chunks_exact_mut(3).zip(line) {
            b.copy_from_slice(&p.to_le_bytes()[..3]);
        }
        pad.fill(0);
    }
}
