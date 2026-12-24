//! GIF: every frame, laid on the canvas as the file says. Frames may be
//! smaller than the canvas, clear in places, interlaced.

use super::{clear, argb, carve, check_size, frame_time, le16, lzw, room, After, Error, Format, Info, Play};
use crate::gfx::Color;

/// Where the blocks start, after the header and its palette.
fn start(b: &[u8]) -> Result<(usize, &[u8]), Error> {
    palette(b, 10, 13)
}

/// The palette at `at` if the flags at `flags` say there is one, and what
/// comes after it.
fn palette(b: &[u8], flags: usize, at: usize) -> Result<(usize, &[u8]), Error> {
    let f = *b.get(flags).ok_or(Error::Damaged)?;
    let end = at + if f & 0x80 != 0 { 3 << (1 + (f & 7)) } else { 0 };
    Ok((end, b.get(at..end).ok_or(Error::Damaged)?))
}

enum Block<'a> {
    /// The label of an extension, and its first bytes.
    Extension(u8, &'a [u8]),
    /// Where a frame's descriptor is.
    Frame(usize),
}

/// The block at `at` and where the next one starts; None at the end, also
/// of a file cut short.
fn block(b: &[u8], at: usize) -> Option<(Block<'_>, usize)> {
    let (block, mut at) = match b.get(at)? {
        0x21 => {
            let n = *b.get(at + 2)? as usize;
            (Block::Extension(b[at + 1], b.get(at + 3..at + 3 + n)?), at + 2)
        }
        0x2C => (Block::Frame(at + 1), palette(b, at + 9, at + 10).ok()?.0 + 1),
        _ => return None,
    };
    while let Some(&n) = b.get(at).filter(|&&n| n > 0) {
        at += 1 + n as usize;
    }
    Some((block, at + 1))
}

pub fn info(b: &[u8]) -> Result<Info, Error> {
    let (w, h) = (le16(b, 6)? as u32, le16(b, 8)? as u32);
    check_size(w, h)?;
    let (mut at, mut frames, mut biggest) = (start(b)?.0, 0, 0);
    while let Some((block, next)) = block(b, at) {
        if let Block::Frame(f) = block {
            let (fw, fh) = (le16(b, f + 4)? as u32, le16(b, f + 6)? as u32);
            check_size(fw, fh)?;
            frames += 1;
            biggest = biggest.max(fw as usize * fh as usize);
        }
        at = next;
    }
    if frames == 0 {
        return Err(Error::Damaged);
    }
    let before = if frames > 1 { room::<Color>(w as usize * h as usize) } else { 0 };
    Ok(Info { format: Format::Gif, w, h, scratch: before + biggest + lzw::SCRATCH, moving: frames > 1 })
}

pub fn next(b: &[u8], info: &Info, play: &mut Play, mut scratch: &mut [u8], out: &mut [Color]) -> Result<Option<u32>, Error> {
    let w = info.w as usize;
    // What was there before a frame that is taken away again.
    let before: &mut [Color] = if info.moving { carve(&mut scratch, out.len())? } else { &mut [] };
    let (first, all) = start(b)?;
    if play.at == 0 {
        (play.at, play.loops) = (first, 1);
    }
    match play.after {
        After::Keep => {}
        After::Clear => clear(out, w, play.part),
        After::Restore => {
            let [x, y, pw, ph] = play.part;
            for (to, from) in out.chunks_exact_mut(w).zip(before.chunks_exact(w)).skip(y).take(ph) {
                to[x..x + pw].copy_from_slice(&from[x..x + pw]);
            }
        }
    }
    play.after = After::Keep;
    let (mut ms, mut after, mut see_through, mut ended) = (0, After::Keep, None, false);
    loop {
        let Some((block, next)) = block(b, play.at) else {
            play.turns += 1;
            if play.loops != 0 && play.turns >= play.loops || ended || !info.moving {
                return Ok(None);
            }
            // Once more from the start; if it has no frame now, it has none.
            ended = true;
            play.at = first;
            out.fill(0);
            continue;
        };
        play.at = next;
        match block {
            Block::Extension(0xF9, &[flags, a, b, clear, ..]) => {
                ms = u16::from_le_bytes([a, b]) as u32 * 10;
                see_through = Some(clear).filter(|_| flags & 1 == 1);
                after = match flags >> 2 & 7 {
                    2 => After::Clear,
                    3 => After::Restore,
                    _ => After::Keep,
                };
            }
            Block::Extension(0xFF, b"NETSCAPE2.0") => {
                // Its next part: 1 and how many times it is shown again.
                let at = next.saturating_sub(5);
                if b.get(at..at + 2) == Some(&[3, 1]) {
                    play.loops = le16(b, at + 2).map_or(0, |n| if n == 0 { 0 } else { n as u32 + 1 });
                }
            }
            Block::Extension(..) => {}
            Block::Frame(at) => {
                if after == After::Restore && info.moving {
                    before.copy_from_slice(out);
                }
                play.part = frame(b, at, all, see_through, scratch, out, w)?;
                play.after = after;
                return Ok(Some(frame_time(ms)));
            }
        }
    }
}

/// Lays the frame whose descriptor is at `at` on the canvas; gives the part
/// it fills.
fn frame(b: &[u8], at: usize, all: &[u8], see_through: Option<u8>, scratch: &mut [u8], out: &mut [Color], w: usize) -> Result<[usize; 4], Error> {
    let get = |k: usize| le16(b, at + 2 * k).map(|v| v as usize);
    let (x, y, fw, fh) = (get(0)?, get(1)?, get(2)?, get(3)?);
    let (mut from, own) = palette(b, at + 8, at + 9)?;
    let colours = if own.is_empty() { all } else { own };
    let bits = *b.get(from).filter(|&&n| (1..=8).contains(&n)).ok_or(Error::Damaged)? as u32;
    from += 1;
    let (packed, table) = scratch.split_at_mut_checked(fw * fh).ok_or(Error::NoRoom)?;
    let (mut left, mut buf, mut cnt) = (0, 0u32, 0);
    let code = |width: u32| {
        while cnt < width {
            if left == 0 {
                left = *b.get(from)?;
                from += 1;
                if left == 0 {
                    return None;
                }
            }
            buf |= (*b.get(from)? as u32) << cnt;
            (from, left, cnt) = (from + 1, left - 1, cnt + 8);
        }
        let v = buf & ((1 << width) - 1);
        (buf, cnt) = (buf >> width, cnt - width);
        Some(v)
    };
    // A frame cut short shows what came, as in browsers.
    let n = lzw::unpack(code, bits, false, table, packed)?;
    if n == 0 {
        return Err(Error::Damaged);
    }
    let interlaced = b[at + 8] & 0x40 != 0;
    let h = out.len() / w;
    let shown = fw.min(w.saturating_sub(x));
    let mut row = |line: &[u8], fy: usize| {
        if y + fy < h && shown > 0 {
            let to = &mut out[(y + fy) * w + x..][..shown];
            for (p, &i) in to.iter_mut().zip(line).filter(|(_, &i)| Some(i) != see_through) {
                let c = colours.get(i as usize * 3..i as usize * 3 + 3).unwrap_or(&[0; 3]);
                *p = argb(255, c[0], c[1], c[2]);
            }
        }
    };
    let mut lines = packed[..n].chunks(fw);
    if interlaced {
        for (from, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
            for (fy, line) in (from..fh).step_by(step).zip(&mut lines) {
                row(line, fy);
            }
        }
    } else {
        lines.enumerate().for_each(|(fy, line)| row(line, fy));
    }
    Ok([x.min(w), y.min(h), shown, fh.min(h.saturating_sub(y))])
}
