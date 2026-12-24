//! ICO and CUR: icons and mouse pointers. Of the pictures in the file, the
//! biggest one with the most colours: a PNG file, or a bitmap of 1 to 32
//! bits with a mask of what is clear.

use super::{argb, check_size, le16, le32, png, Error, Format, Info};
use crate::gfx::Color;

/// The picture taken: all its bytes.
fn best(b: &[u8]) -> Result<&[u8], Error> {
    let mut best = ((0, 0), &[] as &[u8]);
    for i in 0..le16(b, 4)? as usize {
        let e = 6 + 16 * i;
        let Some(&[w, h, ..]) = b.get(e..e + 16) else { break };
        let side = |v: u8| if v == 0 { 256 } else { v as u32 };
        let (len, at) = (le32(b, e + 8)? as usize, le32(b, e + 12)? as usize);
        let good = (side(w) * side(h), le16(b, e + 6)?);
        if let Some(d) = at.checked_add(len).and_then(|end| b.get(at..end)).filter(|_| good > best.0) {
            best = (good, d);
        }
    }
    if best.1.is_empty() { Err(Error::Damaged) } else { Ok(best.1) }
}

struct Bitmap<'a> {
    w: usize,
    h: usize,
    bits: usize,
    palette: &'a [u8],
    pixels: &'a [u8],
}

fn bitmap(d: &[u8]) -> Result<Bitmap<'_>, Error> {
    let head = le32(d, 0)? as usize;
    // The height counts the mask's rows too.
    let (w, h, bits) = (le32(d, 4)?, le32(d, 8)? / 2, le16(d, 14)? as usize);
    check_size(w, h)?;
    if head < 40 || le32(d, 16)? != 0 || !matches!(bits, 1 | 4 | 8 | 24 | 32) {
        return Err(Error::Unsupported("this kind of icon is not supported"));
    }
    let colours = match (bits, le32(d, 32)? as usize) {
        (24 | 32, _) => 0,
        (_, 0) => 1 << bits,
        (_, n) => n.min(256),
    };
    let rest = d.get(head..).ok_or(Error::Damaged)?;
    let (palette, pixels) = rest.split_at_checked(colours * 4).ok_or(Error::Damaged)?;
    Ok(Bitmap { w: w as usize, h: h as usize, bits, palette, pixels })
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let d = best(b)?;
    if d.starts_with(b"\x89PNG") {
        return Ok(Info { format: Format::Ico, ..png::info(d)? });
    }
    let m = bitmap(d)?;
    Ok(Info { format: Format::Ico, w: m.w as u32, h: m.h as u32, scratch: 0, moving: false })
}

pub fn decode(b: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    let d = best(b)?;
    if d.starts_with(b"\x89PNG") {
        return png::decode(d, scratch, out);
    }
    let m = bitmap(d)?;
    let (row, mask_row) = ((m.w * m.bits).div_ceil(32) * 4, m.w.div_ceil(32) * 4);
    let (pixels, mask) = m.pixels.split_at_checked(row * m.h).ok_or(Error::Damaged)?;
    // With 32 bits each pixel has its alpha, unless all of them have none.
    let alpha = m.bits == 32 && pixels.chunks_exact(4).any(|p| p[3] != 0);
    for (y, line) in out.chunks_exact_mut(m.w).rev().enumerate() {
        let from = &pixels[y * row..(y + 1) * row];
        for (x, px) in line.iter_mut().enumerate() {
            let clear = mask.get(y * mask_row + x / 8).is_some_and(|v| v >> (7 - x % 8) & 1 == 1);
            let a = if clear { 0 } else { 255 };
            let at = x * m.bits / 8;
            *px = match m.bits {
                32 => argb(if alpha { from[at + 3] } else { a }, from[at + 2], from[at + 1], from[at]),
                24 => argb(a, from[at + 2], from[at + 1], from[at]),
                n => {
                    let i = from[at] as usize >> (8 - n - x * n % 8) & ((1 << n) - 1);
                    m.palette.get(i * 4..i * 4 + 3).map_or(0, |c| argb(a, c[2], c[1], c[0]))
                }
            };
        }
    }
    Ok(())
}
