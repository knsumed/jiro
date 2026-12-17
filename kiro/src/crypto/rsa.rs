//! RSA signature checks (RFC 8017): RSASSA-PKCS1-v1_5 and RSASSA-PSS, for
//! moduli of 2048 to 4096 bits.

use super::bigint::{self, Modulus, LIMBS};
use super::Hash;
use core::cmp::Ordering;

/// The largest modulus, in bytes.
const MAX: usize = 512;

/// RSASSA-PKCS1-v1_5: true if `sig` is a signature of `digest` (made with
/// `hash`) under the key `n`, `e`.
pub fn verify_pkcs1(n: &[u8], e: &[u8], hash: Hash, digest: &[u8], sig: &[u8]) -> bool {
    let mut em = [0u8; MAX];
    let Some((k, _)) = public(n, e, sig, &mut em) else {
        return false;
    };
    let prefix = digest_info(hash);
    let t = prefix.len() + hash.len();
    if digest.len() != hash.len() || k < t + 11 {
        return false;
    }
    // 00 01 FF..FF 00 DigestInfo, all compared.
    let mut want = [0xffu8; MAX];
    want[0] = 0;
    want[1] = 1;
    want[k - t - 1] = 0;
    want[k - t..k - digest.len()].copy_from_slice(prefix);
    want[k - digest.len()..k].copy_from_slice(digest);
    em[..k] == want[..k]
}

/// RSASSA-PSS with MGF1 on the same hash and a salt as long as the digest.
pub fn verify_pss(n: &[u8], e: &[u8], hash: Hash, digest: &[u8], sig: &[u8]) -> bool {
    let mut buf = [0u8; MAX];
    let Some((k, bits)) = public(n, e, sig, &mut buf) else {
        return false;
    };
    let (h_len, s_len) = (hash.len(), hash.len());
    // The encoding has one bit less than the modulus; when that makes it a
    // byte shorter, the first byte must be zero.
    let em_bits = bits - 1;
    let em_len = em_bits.div_ceil(8);
    let em = if em_len < k {
        if buf[0] != 0 {
            return false;
        }
        &mut buf[1..k]
    } else {
        &mut buf[..k]
    };
    if digest.len() != h_len || em_len < h_len + s_len + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let db_len = em_len - h_len - 1;
    let (db, rest) = em.split_at_mut(db_len);
    let h = &rest[..h_len];
    let spare = 8 * em_len - em_bits;
    if spare > 0 && db[0] >> (8 - spare) != 0 {
        return false;
    }
    mgf1_xor(hash, h, db);
    if spare > 0 {
        db[0] &= 0xff >> spare;
    }
    // DB = 00..00 01 salt.
    let ps = db_len - s_len - 1;
    if db[..ps].iter().any(|&x| x != 0) || db[ps] != 1 {
        return false;
    }
    let salt = &db[ps + 1..];
    // H = Hash(00 * 8 || mHash || salt).
    let mut m = [0u8; 8 + 64 + 64];
    m[8..8 + h_len].copy_from_slice(digest);
    m[8 + h_len..8 + h_len + s_len].copy_from_slice(salt);
    let mut out = [0u8; 64];
    hash.digest(&m[..8 + h_len + s_len], &mut out);
    out[..h_len] == *h
}

/// The DER DigestInfo before the digest, for each hash.
fn digest_info(hash: Hash) -> &'static [u8] {
    match hash {
        Hash::Sha256 => &[
            0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04,
            0x20,
        ],
        Hash::Sha384 => &[
            0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04,
            0x30,
        ],
        Hash::Sha512 => &[
            0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04,
            0x40,
        ],
    }
}

/// `db ^= MGF1(seed)`, as long as `db`.
fn mgf1_xor(hash: Hash, seed: &[u8], db: &mut [u8]) {
    let mut input = [0u8; 64 + 4];
    input[..seed.len()].copy_from_slice(seed);
    let mut out = [0u8; 64];
    for (counter, chunk) in db.chunks_mut(hash.len()).enumerate() {
        input[seed.len()..seed.len() + 4].copy_from_slice(&(counter as u32).to_be_bytes());
        hash.digest(&input[..seed.len() + 4], &mut out);
        for (d, m) in chunk.iter_mut().zip(&out) {
            *d ^= m;
        }
    }
}

/// Drops leading zero bytes.
fn strip(mut b: &[u8]) -> &[u8] {
    while let [0, rest @ ..] = b {
        b = rest;
    }
    b
}

/// The public operation `sig^e mod n` into `em` (big-endian, as long as the
/// modulus). Returns the modulus length in bytes and in bits, or None for a
/// key or signature out of bounds.
fn public(n: &[u8], e: &[u8], sig: &[u8], em: &mut [u8; MAX]) -> Option<(usize, usize)> {
    let n = strip(n);
    let k = n.len();
    let bits = 8 * k - n.first()?.leading_zeros() as usize;
    if !(2048..=4096).contains(&bits) || sig.len() != k {
        return None;
    }
    let e = strip(e);
    if e.is_empty() || e.len() > 4 {
        return None;
    }
    let e = e.iter().fold(0u64, |acc, &x| acc << 8 | x as u64);
    // 65537 is what every root and nearly every server uses; a larger one
    // would only let a hostile chain make each check slower.
    if !(3..=65537).contains(&e) || e & 1 == 0 {
        return None;
    }
    let l = k.div_ceil(8);
    let mut m = [0u64; LIMBS];
    let mut s = [0u64; LIMBS];
    bigint::from_be(&mut m[..l], n);
    bigint::from_be(&mut s[..l], sig);
    let md = Modulus::new(&m[..l])?;
    if bigint::cmp(&s[..l], &m[..l]) != Ordering::Less {
        return None;
    }
    // Into Montgomery form, raise, and back out (multiplying by one).
    let mut a = [0u64; LIMBS];
    let mut b = [0u64; LIMBS];
    md.r2(&mut a[..l]);
    md.mul(&mut b[..l], &s[..l], &a[..l]);
    md.pow(&mut a[..l], &b[..l], &[e]);
    b.fill(0);
    b[0] = 1;
    md.mul(&mut s[..l], &a[..l], &b[..l]);
    bigint::to_be(&s[..l], &mut em[..k]);
    Some((k, bits))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSG: &[u8] = include_bytes!("testdata/msg.txt");
    const E: &[u8] = &[1, 0, 1];
    const N1024: &[u8] = include_bytes!("testdata/rsa1024.n");
    const N2048: &[u8] = include_bytes!("testdata/rsa2048.n");
    const N2057: &[u8] = include_bytes!("testdata/rsa2057.n");
    const N4096: &[u8] = include_bytes!("testdata/rsa4096.n");

    type Verify = fn(&[u8], &[u8], Hash, &[u8], &[u8]) -> bool;

    /// (modulus, PKCS#1 or PSS, hash, signature) for every good fixture.
    fn good() -> Vec<(&'static [u8], bool, Hash, &'static [u8])> {
        use Hash::*;
        vec![
            (N2048, true, Sha256, include_bytes!("testdata/rsa2048-pkcs1-sha256.sig")),
            (N2048, true, Sha384, include_bytes!("testdata/rsa2048-pkcs1-sha384.sig")),
            (N2048, true, Sha512, include_bytes!("testdata/rsa2048-pkcs1-sha512.sig")),
            (N2048, false, Sha256, include_bytes!("testdata/rsa2048-pss-sha256.sig")),
            (N2048, false, Sha384, include_bytes!("testdata/rsa2048-pss-sha384.sig")),
            (N2048, false, Sha512, include_bytes!("testdata/rsa2048-pss-sha512.sig")),
            (N2057, true, Sha256, include_bytes!("testdata/rsa2057-pkcs1-sha256.sig")),
            (N2057, false, Sha256, include_bytes!("testdata/rsa2057-pss-sha256.sig")),
            (N4096, true, Sha256, include_bytes!("testdata/rsa4096-pkcs1-sha256.sig")),
            (N4096, true, Sha384, include_bytes!("testdata/rsa4096-pkcs1-sha384.sig")),
            (N4096, true, Sha512, include_bytes!("testdata/rsa4096-pkcs1-sha512.sig")),
            (N4096, false, Sha256, include_bytes!("testdata/rsa4096-pss-sha256.sig")),
            (N4096, false, Sha384, include_bytes!("testdata/rsa4096-pss-sha384.sig")),
            (N4096, false, Sha512, include_bytes!("testdata/rsa4096-pss-sha512.sig")),
        ]
    }

    fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
        let mut out = [0u8; 64];
        let n = hash.digest(data, &mut out);
        out[..n].to_vec()
    }

    fn verifier(pkcs1: bool) -> Verify {
        if pkcs1 {
            verify_pkcs1
        } else {
            verify_pss
        }
    }

    fn flip(data: &[u8], bit: usize) -> Vec<u8> {
        let mut v = data.to_vec();
        v[bit / 8] ^= 1 << (bit % 8);
        v
    }

    #[test]
    fn openssl_signatures_verify() {
        for (n, pkcs1, hash, sig) in good() {
            let d = digest(hash, MSG);
            assert!(verifier(pkcs1)(n, E, hash, &d, sig), "{} bits pkcs1 {} {:?}", n.len() * 8, pkcs1, hash);
            // Leading zeros on n and e change nothing.
            let mut n0 = vec![0, 0];
            n0.extend_from_slice(n);
            assert!(verifier(pkcs1)(&n0, &[0, 0, 1, 0, 1], hash, &d, sig));
        }
    }

    #[test]
    fn one_flipped_bit_fails() {
        for (n, pkcs1, hash, sig) in good() {
            let d = digest(hash, MSG);
            let v = verifier(pkcs1);
            for bit in [0, 7, 100, sig.len() * 4, sig.len() * 8 - 1] {
                assert!(!v(n, E, hash, &d, &flip(sig, bit)), "signature bit {}", bit);
            }
            for bit in [0, 9, d.len() * 8 - 1] {
                assert!(!v(n, E, hash, &flip(&d, bit), sig), "digest bit {}", bit);
            }
            for bit in [0, 1, 300, n.len() * 8 - 2] {
                assert!(!v(&flip(n, bit), E, hash, &d, sig), "modulus bit {}", bit);
            }
            assert!(!v(n, &[1, 0, 3], hash, &d, sig), "exponent");
        }
    }

    #[test]
    fn wrong_hash_or_padding_fails() {
        for (n, pkcs1, hash, sig) in good() {
            for other in [Hash::Sha256, Hash::Sha384, Hash::Sha512] {
                if other != hash {
                    let d = digest(other, MSG);
                    assert!(!verifier(pkcs1)(n, E, other, &d, sig));
                    // The right digest bytes, said to be another hash.
                    let mut d = digest(hash, MSG);
                    d.resize(other.len(), 0);
                    assert!(!verifier(pkcs1)(n, E, other, &d, sig));
                }
            }
            let d = digest(hash, MSG);
            assert!(!verifier(!pkcs1)(n, E, hash, &d, sig), "other padding");
            assert!(!verifier(pkcs1)(n, E, hash, &d[..d.len() - 1], sig), "short digest");
            let mut long = d.clone();
            long.push(0);
            assert!(!verifier(pkcs1)(n, E, hash, &long, sig), "long digest");
        }
    }

    #[test]
    fn bad_keys_and_lengths_fail() {
        let sig = include_bytes!("testdata/rsa2048-pkcs1-sha256.sig");
        let d = digest(Hash::Sha256, MSG);
        // A 1024-bit key, even with a good signature.
        let small = include_bytes!("testdata/rsa1024-pkcs1-sha256.sig");
        assert!(!verify_pkcs1(N1024, E, Hash::Sha256, &d, small));
        assert!(!verify_pss(N1024, E, Hash::Sha256, &d, include_bytes!("testdata/rsa1024-pss-sha256.sig")));
        // Exponents: even, one, too long, empty.
        for e in [&[1, 0, 0][..], &[1], &[0], &[], &[1, 0, 0, 0, 1], &[0xff, 0xff, 0xff, 0xff, 0xff]] {
            assert!(!verify_pkcs1(N2048, e, Hash::Sha256, &d, sig), "e {:?}", e);
        }
        // The signature must be exactly as long as the modulus.
        let mut longer = vec![0];
        longer.extend_from_slice(sig);
        assert!(!verify_pkcs1(N2048, E, Hash::Sha256, &d, &longer));
        assert!(!verify_pkcs1(N2048, E, Hash::Sha256, &d, &sig[1..]));
        // A signature not below the modulus.
        assert!(!verify_pkcs1(N2048, E, Hash::Sha256, &d, N2048));
        assert!(!verify_pkcs1(N2048, E, Hash::Sha256, &d, &[0xff; 256]));
        // An even modulus, empty inputs, a modulus over 4096 bits.
        let mut even = N2048.to_vec();
        *even.last_mut().unwrap() &= 0xfe;
        assert!(!verify_pkcs1(&even, E, Hash::Sha256, &d, sig));
        assert!(!verify_pkcs1(&[], E, Hash::Sha256, &d, &[]));
        assert!(!verify_pss(&[], &[], Hash::Sha256, &[], &[]));
        let mut huge = vec![1];
        huge.extend_from_slice(N4096);
        let mut s = vec![0];
        s.extend_from_slice(include_bytes!("testdata/rsa4096-pkcs1-sha256.sig"));
        assert!(!verify_pkcs1(&huge, E, Hash::Sha256, &d, &s));
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    #[test]
    fn fuzz_never_panics_never_verifies() {
        let mut r = Rng(0x9e3779b97f4a7c15);
        let good = good();
        for i in 0..3000 {
            let hash = [Hash::Sha256, Hash::Sha384, Hash::Sha512][r.next() as usize % 3];
            let (n, sig, d, e);
            match i % 3 {
                // Everything random, with lengths near the interesting ones.
                0 => {
                    let k = [0, 1, 128, 255, 256, 257, 384, 512, 513, 600][r.next() as usize % 10];
                    let mut nn = r.bytes(k);
                    if let Some(x) = nn.first_mut() {
                        *x |= 0x80;
                    }
                    if let Some(x) = nn.last_mut() {
                        *x |= 1;
                    }
                    n = nn;
                    let sl = if r.next() % 4 == 0 { r.next() as usize % 600 } else { k };
                    sig = r.bytes(sl);
                    let dl = if r.next() % 4 == 0 { r.next() as usize % 70 } else { hash.len() };
                    d = r.bytes(dl);
                    let el = r.next() as usize % 6;
                    e = r.bytes(el);
                }
                // A real key with a random signature.
                1 => {
                    let (gn, _, _, gs) = good[r.next() as usize % good.len()];
                    n = gn.to_vec();
                    let sl = gs.len();
                    sig = r.bytes(sl);
                    d = digest(hash, MSG);
                    e = E.to_vec();
                }
                // A real signature with a few random bytes changed.
                _ => {
                    let (gn, _, gh, gs) = good[r.next() as usize % good.len()];
                    n = gn.to_vec();
                    let mut s = gs.to_vec();
                    for _ in 0..1 + r.next() % 3 {
                        let at = r.next() as usize % s.len();
                        s[at] ^= 1 + (r.next() % 255) as u8;
                    }
                    if s == gs {
                        // Two changes undid each other.
                        s[0] ^= 1;
                    }
                    sig = s;
                    d = digest(gh, MSG);
                    e = E.to_vec();
                }
            }
            assert!(!verify_pkcs1(&n, &e, hash, &d, &sig), "pkcs1 case {}", i);
            assert!(!verify_pss(&n, &e, hash, &d, &sig), "pss case {}", i);
        }
    }

    #[test]
    fn timing() {
        let (n, _, hash, sig) = good()[13];
        assert_eq!(n.len(), 512);
        let d = digest(hash, MSG);
        let t = std::time::Instant::now();
        let rounds = 20;
        for _ in 0..rounds {
            assert!(verify_pss(n, E, hash, &d, sig));
        }
        println!("rsa: a 4096-bit PSS verify takes {:?}", t.elapsed() / rounds);
    }
}
