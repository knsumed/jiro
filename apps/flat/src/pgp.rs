//! OpenPGP (RFC 9580), the little a signed repository needs: RSA keys and
//! RSA signatures, version 4.

use alloc::vec::Vec;
use jinxed::crypto::{rsa, Hash};

pub struct Key {
    n: Vec<u8>,
    e: Vec<u8>,
}

/// The first `n` bytes of `b`, taken off it.
fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, rest) = (b.get(..n)?, b.get(n..)?);
    *b = rest;
    Some(a)
}

fn number(b: &mut &[u8], n: usize) -> Option<usize> {
    Some(take(b, n)?.iter().fold(0, |v, &x| v << 8 | x as usize))
}

/// A big number: its length in bits, then its bytes.
fn big<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let bits = number(b, 2)?;
    take(b, bits.div_ceil(8))
}

/// The next packet: its kind and what it holds.
fn packet<'a>(b: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
    let head = number(b, 1)? as u8;
    let (kind, n) = match head >> 6 {
        2 => (head >> 2 & 15, number(b, *[1, 2, 4].get(head as usize & 3)?)?),
        3 => {
            let n = match number(b, 1)? {
                n @ 0..=191 => n,
                n @ 192..=223 => (n - 192) * 256 + number(b, 1)? + 192,
                255 => number(b, 4)?,
                _ => return None,
            };
            (head & 63, n)
        }
        _ => return None,
    };
    Some((kind, take(b, n)?))
}

/// The RSA keys of a public key block, subkeys too. The block came with
/// arcane: who signed the subkeys, and when they end, is not looked at.
pub fn keys(mut block: &[u8]) -> Vec<Key> {
    let mut keys = Vec::new();
    while let Some((kind, mut b)) = packet(&mut block) {
        // Version 4, a date, RSA.
        if matches!(kind, 6 | 14) && b.len() > 6 && b[0] == 4 && b[5] == 1 {
            b = &b[6..];
            if let (Some(n), Some(e)) = (big(&mut b), big(&mut b)) {
                keys.push(Key { n: n.to_vec(), e: e.to_vec() });
            }
        }
    }
    keys
}

/// True if the signature packet `sig` is one of `data` by one of `keys`.
pub fn signed(data: &[u8], mut sig: &[u8], keys: &[Key]) -> bool {
    let Some((2, sig)) = packet(&mut sig) else { return false };
    check(data, sig, keys).unwrap_or(false)
}

fn check(data: &[u8], sig: &[u8], keys: &[Key]) -> Option<bool> {
    // Version 4, of a document as it is, RSA.
    if sig.get(..3)? != [4, 0, 1] {
        return None;
    }
    let hash = match sig.get(3)? {
        8 => Hash::Sha256,
        9 => Hash::Sha384,
        10 => Hash::Sha512,
        _ => return None,
    };
    let mut rest = &sig[4..];
    let more = number(&mut rest, 2)?;
    take(&mut rest, more)?;
    let head = &sig[..6 + more];
    let more = number(&mut rest, 2)?;
    take(&mut rest, more)?;
    let start = take(&mut rest, 2)?;
    let s = big(&mut rest)?;
    let mut all = Vec::with_capacity(data.len() + head.len() + 6);
    for b in [data, head, &[4, 0xFF], &(head.len() as u32).to_be_bytes()] {
        all.extend_from_slice(b);
    }
    let mut digest = [0; 64];
    let n = hash.digest(&all, &mut digest);
    Some(
        digest[..2] == *start
            && keys.iter().any(|k| {
                let mut full = alloc::vec![0; k.n.len().saturating_sub(s.len())];
                full.extend_from_slice(s);
                rsa::verify_pkcs1(&k.n, &k.e, hash, &digest[..n], &full)
            }),
    )
}
