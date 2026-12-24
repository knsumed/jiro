//! LZW, as GIF and TIFF pack bytes: codes of up to 12 bits for strings, each
//! one a byte longer than one seen before.

use super::{carve, room, Error};

/// The scratch `unpack` needs.
pub const SCRATCH: usize = 2 * room::<u32>(4096);

/// Unpacks into `out` until it is full, the end code comes or nothing more
/// makes sense; gives the bytes written. `code` gives the next code of so
/// many bits; `bits` is how many a byte has. TIFF's codes get longer one
/// code `early`.
pub fn unpack(mut code: impl FnMut(u32) -> Option<u32>, bits: u32, early: bool, mut scratch: &mut [u8], out: &mut [u8]) -> Result<usize, Error> {
    // A string past the clear and end codes is one that was written before
    // and the byte after it: where it starts in `out`, and its length.
    let starts: &mut [u32] = carve(&mut scratch, 4096)?;
    let lens: &mut [u32] = carve(&mut scratch, 4096)?;
    let clear = 1usize << bits;
    let (mut n, mut width, mut at) = (clear + 2, bits + 1, 0);
    // The string before this one, which the next new one starts with.
    let mut last = None;
    while at < out.len() {
        let Some(c) = code(width) else { break };
        let c = c as usize;
        if c == clear {
            (n, width, last) = (clear + 2, bits + 1, None);
            continue;
        } else if c == clear + 1 {
            break;
        }
        if let (Some((start, len)), true) = (last, n < 4096) {
            (starts[n], lens[n]) = (start as u32, len as u32 + 1);
            n += 1;
        }
        let start = at;
        if c < clear {
            out[at] = c as u8;
            at += 1;
        } else if c < n {
            // The newest string ends with the byte that is written first here.
            for from in starts[c] as usize..(starts[c] + lens[c]) as usize {
                if at == out.len() {
                    break;
                }
                out[at] = out[from];
                at += 1;
            }
        } else {
            break;
        }
        last = Some((start, at - start));
        if n + early as usize >= 1 << width && width < 12 {
            width += 1;
        }
    }
    Ok(at)
}
