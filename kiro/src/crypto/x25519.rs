//! X25519 (RFC 7748): Diffie-Hellman on Curve25519, for TLS key exchange.
//!
//! Constant time: a Montgomery ladder over all 255 bits with a masked
//! swap, and field arithmetic mod p = 2^255 - 19 on five 51-bit limbs with
//! no branch on the values.

/// The u-coordinate of `scalar` times the point with u-coordinate `point`.
/// The scalar is clamped and the top bit of `point` ignored, as RFC 7748
/// says.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = load(point);
    let mut x2 = ONE;
    let mut z2 = ZERO;
    let mut x3 = x1;
    let mut z3 = ONE;
    let mut swap = 0u64;
    for t in (0..255).rev() {
        let bit = ((k[t / 8] >> (t % 8)) & 1) as u64;
        swap ^= bit;
        cswap(swap, &mut x2, &mut x3);
        cswap(swap, &mut z2, &mut z3);
        swap = bit;
        let a = add(&x2, &z2);
        let aa = square(&a);
        let b = sub(&x2, &z2);
        let bb = square(&b);
        let e = sub(&aa, &bb);
        let c = add(&x3, &z3);
        let d = sub(&x3, &z3);
        let da = mul(&d, &a);
        let cb = mul(&c, &b);
        x3 = square(&add(&da, &cb));
        z3 = mul(&x1, &square(&sub(&da, &cb)));
        x2 = mul(&aa, &bb);
        z2 = mul(&e, &add(&aa, &mul_small(&e, 121_665)));
    }
    cswap(swap, &mut x2, &mut x3);
    cswap(swap, &mut z2, &mut z3);
    store(&mul(&x2, &invert(&z2)))
}

/// The public key for the private key `scalar`: scalar times the base
/// point (u = 9).
pub fn public(scalar: &[u8; 32]) -> [u8; 32] {
    let mut nine = [0u8; 32];
    nine[0] = 9;
    x25519(scalar, &nine)
}

/// A field element: limbs of 51 bits, least significant first. Between
/// operations each limb is below 2^52.
type Fe = [u64; 5];

const MASK: u64 = (1 << 51) - 1;
const ZERO: Fe = [0; 5];
const ONE: Fe = [1, 0, 0, 0, 0];

fn le64(b: &[u8; 32], i: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&b[8 * i..8 * i + 8]);
    u64::from_le_bytes(w)
}

/// Reads 255 bits, little-endian; the top bit is dropped.
fn load(b: &[u8; 32]) -> Fe {
    let w = [le64(b, 0), le64(b, 1), le64(b, 2), le64(b, 3)];
    [
        w[0] & MASK,
        (w[0] >> 51 | w[1] << 13) & MASK,
        (w[1] >> 38 | w[2] << 26) & MASK,
        (w[2] >> 25 | w[3] << 39) & MASK,
        (w[3] >> 12) & MASK,
    ]
}

/// Writes the fully reduced value (0 to p - 1), little-endian.
fn store(f: &Fe) -> [u8; 32] {
    let mut h = carry(&carry(f));
    // h < 2p now. q = 1 when h >= p, that is when h + 19 reaches 2^255.
    let mut q = (h[0] + 19) >> 51;
    for limb in &h[1..] {
        q = (limb + q) >> 51;
    }
    h[0] += 19 * q;
    for i in 0..4 {
        h[i + 1] += h[i] >> 51;
        h[i] &= MASK;
    }
    h[4] &= MASK;
    let w = [
        h[0] | h[1] << 51,
        h[1] >> 13 | h[2] << 38,
        h[2] >> 26 | h[3] << 25,
        h[3] >> 39 | h[4] << 12,
    ];
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[8 * i..8 * i + 8].copy_from_slice(&w[i].to_le_bytes());
    }
    out
}

/// Brings every limb back under 2^51 (limb 0 a little over), folding the
/// carry out of the top limb back in as times 19 (2^255 = 19 mod p).
fn carry(f: &Fe) -> Fe {
    let mut h = *f;
    for i in 0..4 {
        h[i + 1] += h[i] >> 51;
        h[i] &= MASK;
    }
    h[0] += 19 * (h[4] >> 51);
    h[4] &= MASK;
    h
}

fn add(a: &Fe, b: &Fe) -> Fe {
    carry(&core::array::from_fn(|i| a[i] + b[i]))
}

/// a - b, with 2p added first so that no limb goes below zero.
fn sub(a: &Fe, b: &Fe) -> Fe {
    const TWO_P: Fe = [
        0xf_ffff_ffff_ffda,
        0xf_ffff_ffff_fffe,
        0xf_ffff_ffff_fffe,
        0xf_ffff_ffff_fffe,
        0xf_ffff_ffff_fffe,
    ];
    carry(&core::array::from_fn(|i| a[i] + TWO_P[i] - b[i]))
}

/// Carries five 128-bit column sums down to limbs.
fn reduce(mut r: [u128; 5]) -> Fe {
    for i in 0..4 {
        r[i + 1] += r[i] >> 51;
        r[i] &= MASK as u128;
    }
    r[0] += 19 * (r[4] >> 51);
    r[4] &= MASK as u128;
    r[1] += r[0] >> 51;
    r[0] &= MASK as u128;
    r.map(|x| x as u64)
}

fn mul(a: &Fe, b: &Fe) -> Fe {
    let m = |x: u64, y: u64| x as u128 * y as u128;
    let b19: Fe = core::array::from_fn(|i| b[i] * 19);
    reduce([
        m(a[0], b[0]) + m(a[1], b19[4]) + m(a[2], b19[3]) + m(a[3], b19[2]) + m(a[4], b19[1]),
        m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], b19[4]) + m(a[3], b19[3]) + m(a[4], b19[2]),
        m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], b19[4]) + m(a[4], b19[3]),
        m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], b19[4]),
        m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]),
    ])
}

fn square(a: &Fe) -> Fe {
    mul(a, a)
}

/// `a` squared `n` times.
fn square_n(a: &Fe, n: usize) -> Fe {
    let mut r = *a;
    for _ in 0..n {
        r = square(&r);
    }
    r
}

fn mul_small(a: &Fe, k: u64) -> Fe {
    reduce(core::array::from_fn(|i| a[i] as u128 * k as u128))
}

/// a^(p - 2) = 1/a (0 for 0), by the usual chain for 2^255 - 21.
fn invert(z: &Fe) -> Fe {
    let z2 = square(z);
    let z9 = mul(&square_n(&z2, 2), z);
    let z11 = mul(&z9, &z2);
    let z_5_0 = mul(&square(&z11), &z9);
    let z_10_0 = mul(&square_n(&z_5_0, 5), &z_5_0);
    let z_20_0 = mul(&square_n(&z_10_0, 10), &z_10_0);
    let z_40_0 = mul(&square_n(&z_20_0, 20), &z_20_0);
    let z_50_0 = mul(&square_n(&z_40_0, 10), &z_10_0);
    let z_100_0 = mul(&square_n(&z_50_0, 50), &z_50_0);
    let z_200_0 = mul(&square_n(&z_100_0, 100), &z_100_0);
    let z_250_0 = mul(&square_n(&z_200_0, 50), &z_50_0);
    mul(&square_n(&z_250_0, 5), &z11)
}

/// Swaps `a` and `b` when `swap` is 1, with a mask instead of a branch.
fn cswap(swap: u64, a: &mut Fe, b: &mut Fe) {
    let mask = 0u64.wrapping_sub(swap);
    for i in 0..5 {
        let t = mask & (a[i] ^ b[i]);
        a[i] ^= t;
        b[i] ^= t;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arr(s: &str) -> [u8; 32] {
        let v: Vec<u8> = (0..32)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        v.try_into().unwrap()
    }

    #[test]
    fn rfc7748_5_2() {
        let out = x25519(
            &arr("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
            &arr("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
        );
        assert_eq!(
            out,
            arr("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552")
        );
        // This u has its top bit set: it must be ignored.
        let out = x25519(
            &arr("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"),
            &arr("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"),
        );
        assert_eq!(
            out,
            arr("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957")
        );
    }

    #[test]
    fn rfc7748_5_2_iterations() {
        let mut k = [0u8; 32];
        k[0] = 9;
        let mut u = k;
        let t = std::time::Instant::now();
        for i in 1..=1000 {
            let r = x25519(&k, &u);
            u = k;
            k = r;
            if i == 1 {
                assert_eq!(
                    k,
                    arr("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079")
                );
            }
        }
        println!("x25519: {:.3} ms each", t.elapsed().as_secs_f64());
        assert_eq!(
            k,
            arr("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51")
        );
    }

    #[test]
    fn rfc7748_6_1() {
        let a = arr("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let b = arr("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let ka = public(&a);
        let kb = public(&b);
        assert_eq!(
            ka,
            arr("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        );
        assert_eq!(
            kb,
            arr("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
        );
        let k = arr("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(x25519(&a, &kb), k);
        assert_eq!(x25519(&b, &ka), k);
    }

    #[test]
    fn non_canonical_and_small_order() {
        // u = p + 1 is read as 1 (non-canonical input), u = 0 gives 0.
        let s = [0x55u8; 32];
        let mut p1 = [0xffu8; 32];
        p1[0] = 0xee;
        p1[31] = 0x7f;
        let mut one = [0u8; 32];
        one[0] = 1;
        assert_eq!(x25519(&s, &p1), x25519(&s, &one));
        assert_eq!(x25519(&s, &[0; 32]), [0; 32]);
    }
}
