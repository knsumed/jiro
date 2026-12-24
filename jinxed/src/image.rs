//! Pictures from files (`ENDINGS`), for wallpapers, view and tabi, and
//! PNG files from pixels.
//!
//! Files come from the user or the web, so nothing in them is trusted: a
//! damaged or hostile file gives an error, never a panic, an endless loop
//! or a read out of bounds. Nothing is allocated: the caller gives the
//! pixels and the scratch space, sized from `info`.

pub mod bmp;
pub mod deflate;
mod gif;
mod ico;
pub mod inflate;
mod jpeg;
mod lzw;
pub mod png;
mod qoi;
mod svg;
mod tiff;
mod vp8;
mod vp8_tables;
mod vp8l;
mod webp;

#[cfg(test)]
mod tests;

use crate::gfx::Color;

/// What the names of picture files end with.
pub const ENDINGS: [&str; 12] =
    ["png", "jpg", "jpeg", "bmp", "gif", "webp", "svg", "ico", "cur", "qoi", "tif", "tiff"];

/// True if a file named `name` should be a picture.
pub fn is_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, end)| ENDINGS.iter().any(|e| end.eq_ignore_ascii_case(e)))
}

/// Pictures wider or taller than this are refused.
pub const MAX_SIDE: u32 = 8192;
/// Pictures with more pixels than this are refused.
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Bmp,
    Jpeg,
    Gif,
    Webp,
    Svg,
    Ico,
    Qoi,
    Tiff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info {
    pub format: Format,
    pub w: u32,
    pub h: u32,
    /// bytes of scratch `decode` needs
    pub scratch: usize,
    /// It has several pictures to show one after the other: see `next`.
    pub moving: bool,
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
            Error::NotAnImage => lang::key!("not a picture arcane knows"),
            Error::Unsupported(what) => what,
            Error::Damaged => lang::key!("the picture file is damaged"),
            Error::TooBig => lang::key!("the picture is too big"),
            Error::NoRoom => lang::key!("not enough memory for the picture"),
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
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        gif::info(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        webp::info(bytes)
    } else if bytes.starts_with(b"qoif") {
        qoi::info(bytes)
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        tiff::info(bytes)
    } else if bytes.starts_with(&[0, 0, 1, 0]) || bytes.starts_with(&[0, 0, 2, 0]) {
        ico::info(bytes)
    } else if svg::is_svg(bytes) {
        svg::info(bytes)
    } else {
        Err(Error::NotAnImage)
    }
}

/// `info` to fill `w` x `h` pixels with it: a drawing (SVG) has no pixels
/// of its own, so it is made as big as that, in its own shape.
pub fn info_filling(bytes: &[u8], w: u32, h: u32) -> Result<Info, Error> {
    let i = info(bytes)?;
    if i.format != Format::Svg {
        return Ok(i);
    }
    let (iw, ih) = (i.w as u64, i.h as u64);
    let (nw, nh) = if iw * h as u64 > ih * w as u64 {
        ((iw * h as u64).div_ceil(ih), h as u64)
    } else {
        (w as u64, (ih * w as u64).div_ceil(iw))
    };
    svg::info_at(nw.min(u32::MAX as u64) as u32, nh.min(u32::MAX as u64) as u32)
}

/// Decodes into `out`, row after row, w*h pixels of alpha, red, green and
/// blue (`over` lays them on a colour); of a moving picture, the first one.
/// `info` is `bytes`' own; `scratch` must be at least info.scratch bytes.
pub fn decode(bytes: &[u8], info: &Info, scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
    if info.w == 0 || info.h == 0 {
        return Err(Error::Damaged);
    }
    let out = out.get_mut(..info.w as usize * info.h as usize).ok_or(Error::NoRoom)?;
    let scratch = scratch.get_mut(..info.scratch).ok_or(Error::NoRoom)?;
    match info.format {
        Format::Png => return png::decode(bytes, scratch, out),
        Format::Ico => return ico::decode(bytes, scratch, out),
        Format::Qoi => return qoi::decode(bytes, out),
        Format::Tiff => return tiff::decode(bytes, scratch, out),
        Format::Svg => return svg::decode(bytes, info, scratch, out),
        Format::Gif | Format::Webp => return next(bytes, info, &mut Play::default(), scratch, out).map(|_| ()),
        Format::Bmp => bmp::decode(bytes, out)?,
        Format::Jpeg => jpeg::decode(bytes, scratch, out)?,
    }
    out.iter_mut().for_each(|p| *p |= OPAQUE);
    Ok(())
}

const OPAQUE: Color = 0xFF << 24;

fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    u32::from_be_bytes([a, r, g, b])
}

/// What a moving picture has shown so far.
#[derive(Clone, Copy, Debug, Default)]
pub struct Play {
    /// Where in the file the next frame is looked for; 0 to begin.
    at: usize,
    /// Times all of it was shown, and is to be (0: for ever).
    turns: u32,
    loops: u32,
    /// The part of the canvas the last frame filled (x, y, w, h) and what
    /// happens to it before the next one.
    part: [usize; 4],
    after: After,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum After {
    #[default]
    Keep,
    /// Its part becomes clear.
    Clear,
    /// Its part is again what it was before the frame.
    Restore,
}

/// Makes the next frame of a moving picture in `out` and gives how long to
/// show it, in milliseconds; `out` and `scratch` must be as the frame before
/// left them. None when it has ended: `out` stays as it is, for good.
pub fn next(bytes: &[u8], info: &Info, play: &mut Play, scratch: &mut [u8], out: &mut [Color]) -> Result<Option<u32>, Error> {
    let out = out.get_mut(..info.w as usize * info.h as usize).ok_or(Error::NoRoom)?;
    let scratch = scratch.get_mut(..info.scratch).ok_or(Error::NoRoom)?;
    if play.at == 0 {
        out.fill(0);
        play.after = After::Keep;
    }
    match info.format {
        Format::Gif => gif::next(bytes, info, play, scratch, out),
        Format::Webp => webp::next(bytes, info, play, scratch, out),
        _ => Ok(None),
    }
}

/// How long a frame is shown: those that ask for next to nothing get what
/// browsers give them.
fn frame_time(ms: u32) -> u32 {
    if ms <= 10 { 100 } else { ms }
}

/// Makes the rows of `part` in a canvas `w` wide clear.
fn clear(out: &mut [Color], w: usize, part: [usize; 4]) {
    let [x, y, pw, ph] = part;
    for row in out.chunks_exact_mut(w).skip(y).take(ph) {
        row[x..x + pw].fill(0);
    }
}

/// The colour `p` (with its alpha) laid over the opaque `back`.
pub fn over(p: Color, back: Color) -> Color {
    let a = p >> 24;
    if a == 255 {
        return p & !OPAQUE;
    }
    let c = |s: u32| ((p >> s & 0xFF) * a + (back >> s & 0xFF) * (255 - a) + 127) / 255 << s;
    c(16) | c(8) | c(0)
}

/// `p` over `back`, which may be see-through too.
fn blend(p: Color, back: Color) -> Color {
    let (a, b) = (p >> 24, back >> 24);
    if a == 255 || b == 0 {
        return p;
    } else if a == 0 {
        return back;
    }
    // Both alphas in 1/255 of 1/255.
    let under = b * (255 - a);
    let all = a * 255 + under;
    let c = |s: u32| ((p >> s & 0xFF) * a * 255 + (back >> s & 0xFF) * under + all / 2) / all << s;
    (all + 127) / 255 << 24 | c(16) | c(8) | c(0)
}

/// Values of any bits, to lay in scratch.
trait Plain: Copy {}
impl Plain for u8 {}
impl Plain for u16 {}
impl Plain for i16 {}
impl Plain for u32 {}
impl Plain for i32 {}
impl Plain for [i32; 2] {}
impl Plain for [f64; 2] {}

/// Takes `n` values from the front of `scratch`, holding whatever was
/// there. Costs at most `room::<T>(n)` bytes.
fn carve<'a, T: Plain>(scratch: &mut &'a mut [u8], n: usize) -> Result<&'a mut [T], Error> {
    let all = core::mem::take(scratch);
    let pad = all.as_ptr().align_offset(align_of::<T>());
    let end = n.checked_mul(size_of::<T>()).and_then(|b| b.checked_add(pad)).ok_or(Error::NoRoom)?;
    let (mine, rest) = all.split_at_mut_checked(end).ok_or(Error::NoRoom)?;
    *scratch = rest;
    // SAFETY: aligned by `pad`, `n` values long, borrowed as `mine` was, and
    // every bit pattern is a value of a `Plain` type.
    Ok(unsafe { core::slice::from_raw_parts_mut(mine[pad..].as_mut_ptr() as *mut T, n) })
}

/// The scratch `carve` may take for `n` values.
const fn room<T>(n: usize) -> usize {
    n * size_of::<T>() + align_of::<T>()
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

/// The average colour of a box of `src`, with no regard to alpha.
pub fn average(src: &[Color], sw: usize, x0: usize, x1: usize, y0: usize, y1: usize) -> Color {
    average_of(src, sw, (x0, x1), (y0, y1), |p| p)
}

/// The average colour of a box of `src` laid over the opaque `back`.
pub fn average_over(src: &[Color], sw: usize, x: (usize, usize), y: (usize, usize), back: Color) -> Color {
    average_of(src, sw, x, y, |p| over(p, back))
}

fn average_of(src: &[Color], sw: usize, (x0, x1): (usize, usize), (y0, y1): (usize, usize), f: impl Fn(Color) -> Color) -> Color {
    if x1 == x0 + 1 && y1 == y0 + 1 {
        return src.get(y0 * sw + x0).map_or(0, |&p| f(p));
    }
    let mut sum = [0u64; 4];
    for y in y0..y1 {
        for &p in src.get(y * sw + x0..y * sw + x1).unwrap_or(&[]) {
            let p = f(p);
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
pub const MAX_MEMORY: u64 = 96 * 1024 * 1024;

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
