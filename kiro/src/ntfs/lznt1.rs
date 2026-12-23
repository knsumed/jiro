//! LZNT1, what NTFS' compressed files are packed with: chunks that each
//! give 4096 bytes, stored or made of bytes and of copies of earlier ones.

use super::*;

const CHUNK: usize = 4096;

/// Unpacks `src` into `out`; what it says nothing of is zeros.
pub fn unpack(mut src: &[u8], out: &mut [u8]) -> Result<(), Error> {
    out.fill(0);
    for out in out.chunks_mut(CHUNK) {
        // The end: a header of zeros, or no room for one.
        if src.len() < 2 || src[..2] == [0, 0] {
            break;
        }
        let head = u16_at(src, 0);
        let len = (head & 0xFFF) as usize + 1;
        if head >> 12 & 7 != 3 || src.len() < 2 + len {
            return Err(Error::Broken);
        }
        let (body, rest) = src[2..].split_at(len);
        src = rest;
        if head & 0x8000 != 0 {
            chunk(body, out)?;
        } else {
            let n = len.min(out.len());
            out[..n].copy_from_slice(&body[..n]);
        }
    }
    Ok(())
}

fn chunk(src: &[u8], out: &mut [u8]) -> Result<(), Error> {
    let (mut i, mut o) = (0, 0);
    while i < src.len() {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if i >= src.len() {
                break;
            }
            if flags >> bit & 1 == 0 {
                *out.get_mut(o).ok_or(Error::Broken)? = src[i];
                (i, o) = (i + 1, o + 1);
                continue;
            }
            if i + 2 > src.len() || o == 0 {
                return Err(Error::Broken);
            }
            // The more there is to copy from, the more of the 16 bits say
            // how far back, 4 at least; the others say how much.
            let far = (usize::BITS - (o - 1).leading_zeros()).max(4);
            let t = u16_at(src, i) as usize;
            let (back, len) = ((t >> (16 - far)) + 1, (t & ((1 << (16 - far)) - 1)) + 3);
            i += 2;
            if back > o || len > out.len() - o {
                return Err(Error::Broken);
            }
            // One by one: a copy may use what it makes.
            for k in o..o + len {
                out[k] = out[k - back];
            }
            o += len;
        }
    }
    Ok(())
}
