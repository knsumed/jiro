//! WebP's container (RFC 9649, section 2): RIFF chunks holding a picture,
//! lossy (VP8, its alpha beside it) or lossless (VP8L), or frames of them
//! that are laid on a canvas.

use super::{blend, carve, check_size, clear, frame_time, le16, le32, room, vp8, vp8l, After, Error, Format, Info, Play, OPAQUE};
use crate::gfx::Color;

/// The name and content of the chunk at `at`, and where the next one is.
fn chunk(b: &[u8], at: usize) -> Option<(&[u8], &[u8], usize)> {
    let len = le32(b, at + 4).ok()? as usize;
    Some((&b[at..at + 4], b.get(at + 8..at + 8 + len)?, at + 8 + len + len % 2))
}

fn le24(b: &[u8], at: usize) -> Result<usize, Error> {
    Ok(le16(b, at)? as usize | (*b.get(at + 2).ok_or(Error::Damaged)? as usize) << 16)
}

/// One picture: its alpha if that is by itself, its data, and what its
/// width and height are.
struct Picture<'a> {
    alpha: Option<&'a [u8]>,
    data: &'a [u8],
    lossy: bool,
    w: usize,
    h: usize,
}

impl<'a> Picture<'a> {
    /// The first one among the chunks of `b` from `at` on.
    fn find(b: &'a [u8], mut at: usize) -> Result<Picture<'a>, Error> {
        let mut alpha = None;
        loop {
            let (name, data, next) = chunk(b, at).ok_or(Error::Damaged)?;
            let lossy = name == b"VP8 ";
            if lossy || name == b"VP8L" {
                let (w, h) = if lossy { vp8::size(data)? } else { vp8l::size(data)? };
                return Ok(Picture { alpha: alpha.filter(|_| lossy), data, lossy, w: w as usize, h: h as usize });
            }
            if name == b"ALPH" {
                alpha = Some(data);
            }
            at = next;
        }
    }

    fn scratch(&self) -> usize {
        let (w, h) = (self.w, self.h);
        if !self.lossy {
            return vp8l::scratch(w, h, self.data.len());
        }
        // The alpha is read before the colours are.
        let alpha = self.alpha.map_or(0, |a| vp8l::scratch(w, h, a.len()));
        w * h + vp8::scratch(w, h).max(alpha)
    }

    fn decode(&self, mut scratch: &mut [u8], out: &mut [Color]) -> Result<(), Error> {
        let (w, h) = (self.w, self.h);
        if !self.lossy {
            return vp8l::decode(self.data, w, h, false, scratch, out);
        }
        let alpha: &mut [u8] = carve(&mut scratch, w * h)?;
        if let Some((&how, data)) = self.alpha.and_then(|a| a.split_first()) {
            match how & 3 {
                0 => alpha.copy_from_slice(data.get(..w * h).ok_or(Error::Damaged)?),
                1 => {
                    vp8l::decode(data, w, h, true, scratch, out)?;
                    alpha.iter_mut().zip(&*out).for_each(|(a, p)| *a = (p >> 8) as u8);
                }
                _ => return Err(Error::Damaged),
            }
            unfilter(alpha, w, how >> 2 & 3);
        }
        vp8::decode(self.data, w, h, scratch, out)?;
        if self.alpha.is_some_and(|a| !a.is_empty()) {
            out.iter_mut().zip(&*alpha).for_each(|(p, &a)| *p = *p & !OPAQUE | (a as u32) << 24);
        }
        Ok(())
    }
}

/// Undoes the filter of an alpha plane: each value is what it adds to the
/// one on its left (1), above it (2) or a guess from both (3).
fn unfilter(a: &mut [u8], w: usize, how: u8) {
    if how == 0 {
        return;
    }
    for i in 1..a.len() {
        let guess = match (how, i % w, i / w) {
            (_, _, 0) => a[i - 1],
            (_, 0, _) | (2, ..) => a[i - w],
            (1, ..) => a[i - 1],
            _ => (a[i - 1] as i32 + a[i - w] as i32 - a[i - w - 1] as i32).clamp(0, 255) as u8,
        };
        a[i] = a[i].wrapping_add(guess);
    }
}

/// The next frame from `at` on: its content, and what comes after it.
fn frame(b: &[u8], mut at: usize) -> Option<(&[u8], usize)> {
    loop {
        let (name, data, next) = chunk(b, at)?;
        if name == b"ANMF" {
            return Some((data, next));
        }
        at = next;
    }
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (name, x, first) = chunk(b, 12).ok_or(Error::Damaged)?;
    let done = |w: usize, h: usize, scratch, moving| Ok(Info { format: Format::Webp, w: w as u32, h: h as u32, scratch, moving });
    let extended = name == b"VP8X";
    if !extended || x.first().is_some_and(|f| f & 2 == 0) {
        let p = Picture::find(b, 12)?;
        return done(p.w, p.h, p.scratch(), false);
    }
    let (w, h) = (le24(x, 4)? + 1, le24(x, 7)? + 1);
    check_size(w as u32, h as u32)?;
    let (mut at, mut scratch, mut frames) = (first, 0, 0);
    while let Some((f, next)) = frame(b, at) {
        let p = Picture::find(f, 16)?;
        scratch = scratch.max(room::<Color>(p.w * p.h) + p.scratch());
        frames += 1;
        at = next;
    }
    if frames == 0 { Err(Error::Damaged) } else { done(w, h, scratch, true) }
}

pub fn next(b: &[u8], info: &Info, play: &mut Play, mut scratch: &mut [u8], out: &mut [Color]) -> Result<Option<u32>, Error> {
    if !info.moving {
        if play.at > 0 {
            return Ok(None);
        }
        play.at = b.len();
        Picture::find(b, 12)?.decode(scratch, out)?;
        return Ok(Some(0));
    }
    let w = info.w as usize;
    if play.at == 0 {
        play.at = 12;
        let mut at = 12;
        while let Some((name, data, next)) = chunk(b, at) {
            if name == b"ANIM" {
                play.loops = le16(data, 4)? as u32;
                break;
            }
            at = next;
        }
    }
    if play.after == After::Clear {
        clear(out, w, play.part);
    }
    let (f, next) = match frame(b, play.at) {
        Some(f) => f,
        None => {
            play.turns += 1;
            if play.loops != 0 && play.turns >= play.loops {
                play.after = After::Keep;
                return Ok(None);
            }
            out.fill(0);
            frame(b, 12).ok_or(Error::Damaged)?
        }
    };
    play.at = next;
    let (x, y, flags) = (le24(f, 0)? * 2, le24(f, 3)? * 2, *f.get(15).ok_or(Error::Damaged)?);
    let p = Picture::find(f, 16)?;
    if x + p.w > w || y + p.h > info.h as usize {
        return Err(Error::Damaged);
    }
    let pixels: &mut [Color] = carve(&mut scratch, p.w * p.h)?;
    p.decode(scratch, pixels)?;
    for (to, from) in out.chunks_exact_mut(w).skip(y).zip(pixels.chunks_exact(p.w)) {
        for (to, &p) in to[x..x + p.w].iter_mut().zip(from) {
            *to = if flags & 2 == 0 { blend(p, *to) } else { p };
        }
    }
    play.part = [x, y, p.w, p.h];
    play.after = if flags & 1 == 1 { After::Clear } else { After::Keep };
    Ok(Some(frame_time(le24(f, 12)? as u32)))
}
