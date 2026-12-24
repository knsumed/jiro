//! PEM: CERTIFICATE blocks in base64, to DER. Text around the blocks and
//! other kinds of blocks are skipped. Inside a block, whitespace is ignored
//! and anything else that is not base64 makes the whole block be skipped.

use super::der;

const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
const END: &[u8] = b"-----END CERTIFICATE-----";

/// The next good CERTIFICATE block of `pem`, decoded into `out`: how many
/// bytes of `pem` it took (up to the end of its END line) and how long the
/// DER is. Blocks that are bad, are not a DER SEQUENCE or do not fit in
/// `out` are skipped. None when there are no more.
pub fn next(pem: &[u8], out: &mut [u8]) -> Option<(usize, usize)> {
    let mut at = 0;
    loop {
        let begin = at + find(pem.get(at..)?, BEGIN)? + BEGIN.len();
        let end = begin + find(&pem[begin..], END)?;
        at = end + END.len();
        if let Some(n) = decode(&pem[begin..end], out) {
            if der::one(&out[..n], 0x30).is_some() {
                return Some((at, n));
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Decodes padded base64, skipping whitespace; None for any other
/// character, misplaced padding, nonzero leftover bits, or no room.
pub fn decode(text: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut quad = 0u32;
    let mut have = 0;
    let mut pad = 0;
    let mut done = false;
    for &c in text {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        if done || (pad > 0 && v != 64) {
            return None;
        }
        if v == 64 {
            pad += 1;
        }
        quad = quad << 6 | (v as u32 & 63);
        have += 1;
        if have == 4 {
            // "=" only as the last one or two of a group.
            if pad > 2 {
                return None;
            }
            let bytes = quad.to_be_bytes();
            let keep = 3 - pad;
            // The bits the padding drops must be zero.
            if quad & ((1 << (8 * pad)) - 1) != 0 {
                return None;
            }
            out.get_mut(n..n + keep)?.copy_from_slice(&bytes[1..1 + keep]);
            n += keep;
            have = 0;
            quad = 0;
            done = pad > 0;
        }
    }
    (have == 0 && n > 0).then_some(n)
}
