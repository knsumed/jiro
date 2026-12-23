//! Pictures from files: PNG, BMP and JPEG, for wallpapers.
//!
//! Files come from the user, so nothing in them is trusted: a damaged or
//! hostile file gives an error, never a panic, an endless loop or a read
//! out of bounds. Nothing is allocated: the caller gives the pixels and the
//! scratch space, sized from `info`.

pub mod bmp;
pub mod inflate;
mod jpeg;
mod png;

#[cfg(test)]
mod tests;

use crate::gfx::Color;

/// Pictures wider or taller than this are refused.
pub const MAX_SIDE: u32 = 8192;
/// Pictures with more pixels than this are refused.
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Bmp,
    Jpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub format: Format,
    pub w: u32,
    pub h: u32,
    /// bytes of scratch `decode` needs
    pub scratch: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotAnImage,
    Unsupported(&'static str),
    Damaged,
    TooBig,
    NoRoom,
}

impl Error {
    /// A short sentence for the user.
    pub fn message(&self) -> &'static str {
        match self {
            Error::NotAnImage => "not a PNG, BMP or JPEG file",
            Error::Unsupported(what) => what,
            Error::Damaged => "the picture file is damaged",
            Error::TooBig => "the picture is too big",
            Error::NoRoom => "not enough memory for the picture",
        }
    }
}

/// The format, size and scratch need of a picture, from its headers.
pub fn info(bytes: &[u8]) -> Result<Info, Error> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png::info(bytes)
    } else if bytes.starts_with(b"BM") {
        bmp::info(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        jpeg::info(bytes)
    } else {
        Err(Error::NotAnImage)
    }
}

/// Decodes into `out` (row after row, w*h pixels); `scratch` must be at least info.scratch bytes.
pub fn decode(bytes: &[u8], scratch: &mut [u8], out: &mut [Color]) -> Result<Info, Error> {
    let info = decode_alpha(bytes, scratch, out)?;
    out[..info.w as usize * info.h as usize].iter_mut().for_each(|p| *p &= 0xFF_FFFF);
    Ok(info)
}

/// The same, with each pixel's opacity in its top byte (premultiplied).
pub fn decode_alpha(bytes: &[u8], scratch: &mut [u8], out: &mut [u32]) -> Result<Info, Error> {
    let info = info(bytes)?;
    let out = out.get_mut(..info.w as usize * info.h as usize).ok_or(Error::NoRoom)?;
    let scratch = scratch.get_mut(..info.scratch).ok_or(Error::NoRoom)?;
    match info.format {
        Format::Png => png::decode(bytes, scratch, out)?,
        Format::Bmp => bmp::decode(bytes, out)?,
        Format::Jpeg => jpeg::decode(bytes, scratch, out)?,
    }
    if info.format != Format::Png {
        out.iter_mut().for_each(|p| *p |= 0xFF << 24);
    }
    Ok(info)
}

/// Scales `src` (sw x sh) to fill dw x dh, cropping the centre of the
/// longer side. Each pixel is the average of the source box it covers, so
/// shrinking smooths and growing repeats pixels.
pub fn cover(src: &[Color], sw: u32, sh: u32, dst: &mut [Color], dw: u32, dh: u32) {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    if dw == 0 || dh == 0 {
        return;
    }
    if sw == 0 || sh == 0 || src.len() / sw < sh {
        dst.iter_mut().take(dw * dh).for_each(|p| *p = 0);
        return;
    }
    let (cw, ch) = if sw * dh > sh * dw { ((sh * dw / dh).max(1), sh) } else { (sw, (sw * dh / dw).max(1)) };
    let (cx, cy) = ((sw - cw) / 2, (sh - ch) / 2);
    for (y, row) in dst.chunks_mut(dw).take(dh).enumerate() {
        let (y0, y1) = span(y, dh, ch, cy);
        for (x, px) in row.iter_mut().enumerate() {
            let (x0, x1) = span(x, dw, cw, cx);
            *px = average(src, sw, x0, x1, y0, y1);
        }
    }
}

/// The source range that destination cell `i` of `n` covers in `len`
/// source cells starting at `start`; never empty.
pub fn span(i: usize, n: usize, len: usize, start: usize) -> (usize, usize) {
    let a = i * len / n;
    let b = ((i + 1) * len / n).max(a + 1);
    (start + a, start + b)
}

/// The average colour (and opacity) of a box of `src`.
pub fn average(src: &[Color], sw: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> Color {
    if x1 == x0 + 1 && y1 == y0 + 1 {
        return src.get(y0 * sw + x0).copied().unwrap_or(0);
    }
    let mut sum = [0u64; 4];
    for y in y0..y1 {
        for &p in src.get(y * sw + x0..y * sw + x1).unwrap_or(&[]) {
            sum[0] += (p >> 16 & 0xFF) as u64;
            sum[1] += (p >> 8 & 0xFF) as u64;
            sum[2] += (p & 0xFF) as u64;
            sum[3] += (p >> 24) as u64;
        }
    }
    let n = ((x1 - x0) * (y1 - y0)) as u64;
    let c = |s: u64| ((s + n / 2) / n) as u32;
    c(sum[3]) << 24 | c(sum[0]) << 16 | c(sum[1]) << 8 | c(sum[2])
}

/// The most memory one picture may take while it is decoded: the file,
/// the scratch and the full-size pixels.
pub const MAX_MEMORY: u64 = 64 * 1024 * 1024;

/// Whether decoding the picture of `info`, from a file of `file` bytes,
/// fits: `MAX_MEMORY` at most, and half of the `free` bytes at most.
pub fn memory(info: &Info, file: u64, free: u64) -> Result<(), Error> {
    let need = file + info.scratch as u64 + info.w as u64 * info.h as u64 * 4;
    if need > MAX_MEMORY {
        Err(Error::TooBig)
    } else if need > free / 2 {
        Err(Error::NoRoom)
    } else {
        Ok(())
    }
}

/// Refuses empty pictures and ones larger than the limits.
fn check_size(w: u32, h: u32) -> Result<(), Error> {
    if w == 0 || h == 0 {
        Err(Error::Damaged)
    } else if w > MAX_SIDE || h > MAX_SIDE || w as u64 * h as u64 > MAX_PIXELS {
        Err(Error::TooBig)
    } else {
        Ok(())
    }
}

/// `N` bytes at `at`, or `Damaged` past the end.
fn take<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], Error> {
    let end = at.checked_add(N).ok_or(Error::Damaged)?;
    b.get(at..end).and_then(|s| s.try_into().ok()).ok_or(Error::Damaged)
}

fn be16(b: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_be_bytes(take(b, at)?))
}

fn be32(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(take(b, at)?))
}

fn le16(b: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(take(b, at)?))
}

fn le32(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(take(b, at)?))
}
