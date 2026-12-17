//! HKDF with SHA-256 (RFC 5869): turns a shared secret into keys.

use crate::sha256::{hmac, Sha256};

/// The pseudorandom key made from `salt` and the input keying material.
/// An empty salt means 32 zero bytes, which HMAC treats the same way.
pub fn extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    hmac(salt, ikm)
}

/// Fills `out` with keying material from `prk` and `info`: T(1) T(2) ...
/// with T(i) = HMAC(prk, T(i-1) | info | i). RFC 5869 allows at most
/// 255 * 32 bytes; anything past that is set to zero.
pub fn expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) {
    let (inner, outer) = pads(prk);
    let mut t = [0u8; 32];
    for (i, chunk) in out.chunks_mut(32).enumerate() {
        if i >= 255 {
            chunk.fill(0);
            continue;
        }
        let mut h = inner.clone();
        if i > 0 {
            h.update(&t);
        }
        h.update(info);
        h.update(&[i as u8 + 1]);
        let mut o = outer.clone();
        o.update(&h.finish());
        t = o.finish();
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
}

/// HMAC's inner and outer hashes with the 32-byte key already in, so that
/// each block of output costs only what it adds.
fn pads(key: &[u8; 32]) -> (Sha256, Sha256) {
    let mut k = [0u8; 64];
    k[..32].copy_from_slice(key);
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    inner.update(&k.map(|b| b ^ 0x36));
    outer.update(&k.map(|b| b ^ 0x5c));
    (inner, outer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
        s.chunks(2)
            .map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }

    fn case(ikm: &[u8], salt: &[u8], info: &[u8], prk: &str, okm: &str) {
        let p = extract(salt, ikm);
        assert_eq!(p.to_vec(), hex(prk));
        let want = hex(okm);
        let mut out = vec![0u8; want.len()];
        expand(&p, info, &mut out);
        assert_eq!(out, want);
    }

    #[test]
    fn rfc5869_a1() {
        case(
            &[0x0b; 22],
            &hex("000102030405060708090a0b0c"),
            &hex("f0f1f2f3f4f5f6f7f8f9"),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5",
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf\
             34007208d5b887185865",
        );
    }

    #[test]
    fn rfc5869_a2() {
        let ikm: Vec<u8> = (0x00..0x50).collect();
        let salt: Vec<u8> = (0x60..0xb0).collect();
        let info: Vec<u8> = (0xb0..=0xff).collect();
        case(
            &ikm,
            &salt,
            &info,
            "06a6b88c5853361a06104c9ceb35b45cef760014904671014a193f40c15fc244",
            "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c\
             59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71\
             cc30c58179ec3e87c14c01d5c1f3434f1d87",
        );
    }

    #[test]
    fn rfc5869_a3() {
        case(
            &[0x0b; 22],
            &[],
            &[],
            "19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04",
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d\
             9d201395faa4b61a96c8",
        );
    }

    #[test]
    fn expand_lengths() {
        let prk = extract(b"salt", b"ikm");
        // Nothing asked: nothing written, no panic.
        expand(&prk, b"x", &mut []);
        // The longest output RFC 5869 allows, and a prefix of it.
        let mut long = vec![0u8; 255 * 32];
        expand(&prk, b"x", &mut long);
        let mut short = [0u8; 33];
        expand(&prk, b"x", &mut short);
        assert!(long[..33] == short[..]);
        // Longer than allowed: no panic; the extra bytes are zeros.
        let mut over = vec![0xaau8; 255 * 32 + 5];
        expand(&prk, b"x", &mut over);
        assert!(over[..255 * 32] == long[..]);
        assert_eq!(&over[255 * 32..], &[0; 5]);
    }
}
