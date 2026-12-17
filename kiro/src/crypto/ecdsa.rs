//! ECDSA signature checks (FIPS 186-4) on P-256 and P-384.

use super::bigint::{self, Modulus};
use core::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
}

/// True if `sig_der` (a DER SEQUENCE of the INTEGERs r and s) signs
/// `digest` under the public key `point` (04 || X || Y) on `curve`.
pub fn verify(curve: Curve, point: &[u8], digest: &[u8], sig_der: &[u8]) -> bool {
    check(curve, point, digest, sig_der).is_some()
}

/// A field element or a scalar: six limbs, of which P-256 uses four.
type Num = [u64; 6];

/// A point in Jacobian coordinates (x/z^2, y/z^3), each in Montgomery
/// form; z = 0 is the point at infinity.
#[derive(Clone, Copy)]
struct Point {
    x: Num,
    y: Num,
    z: Num,
}

const INFINITY: Point = Point { x: [0; 6], y: [0; 6], z: [0; 6] };

/// A curve y^2 = x^3 - 3x + b over the integers modulo p, with the base
/// point G of prime order n. Numbers are big-endian hex.
struct Params {
    p: &'static str,
    n: &'static str,
    b: &'static str,
    gx: &'static str,
    gy: &'static str,
}

const P256: Params = Params {
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    gx: "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    gy: "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
};

const P384: Params = Params {
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    gx: "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    gy: "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
};

/// A hex constant as limbs.
fn num(hex: &str) -> Num {
    let mut out = [0u64; 6];
    for (i, c) in hex.bytes().rev().enumerate() {
        let v = match c {
            b'0'..=b'9' => c - b'0',
            _ => c - b'a' + 10,
        };
        out[i / 16] |= (v as u64) << (4 * (i % 16));
    }
    out
}

/// Arithmetic modulo p or n, in Montgomery form.
struct Field<'a> {
    m: Modulus<'a>,
    l: usize,
    r2: Num,
}

impl<'a> Field<'a> {
    fn new(m: &'a Num, l: usize) -> Option<Field<'a>> {
        let m = Modulus::new(&m[..l])?;
        let mut r2 = [0u64; 6];
        m.r2(&mut r2[..l]);
        Some(Field { m, l, r2 })
    }

    fn mul(&self, a: &Num, b: &Num) -> Num {
        let mut out = [0u64; 6];
        self.m.mul(&mut out[..self.l], &a[..self.l], &b[..self.l]);
        out
    }

    fn sqr(&self, a: &Num) -> Num {
        self.mul(a, a)
    }

    fn add(&self, a: &Num, b: &Num) -> Num {
        let mut out = *a;
        self.m.add(&mut out[..self.l], &b[..self.l]);
        out
    }

    fn sub(&self, a: &Num, b: &Num) -> Num {
        let mut out = *a;
        self.m.sub(&mut out[..self.l], &b[..self.l]);
        out
    }

    fn mont(&self, a: &Num) -> Num {
        self.mul(a, &self.r2)
    }

    fn plain(&self, a: &Num) -> Num {
        let mut one = [0u64; 6];
        one[0] = 1;
        self.mul(a, &one)
    }

    /// 1/a for a not zero, by Fermat: a^(m-2).
    fn inv(&self, a: &Num, m: &Num) -> Num {
        let mut e = *m;
        bigint::sub(&mut e[..self.l], &[2]);
        let mut out = [0u64; 6];
        self.m.pow(&mut out[..self.l], &a[..self.l], &e[..self.l]);
        out
    }
}

/// Doubling with a = -3 (dbl-2001-b).
fn double(f: &Field, p: &Point) -> Point {
    let delta = f.sqr(&p.z);
    let gamma = f.sqr(&p.y);
    let beta = f.mul(&p.x, &gamma);
    let t = f.mul(&f.sub(&p.x, &delta), &f.add(&p.x, &delta));
    let alpha = f.add(&f.add(&t, &t), &t);
    let beta2 = f.add(&beta, &beta);
    let beta4 = f.add(&beta2, &beta2);
    let beta8 = f.add(&beta4, &beta4);
    let x = f.sub(&f.sqr(&alpha), &beta8);
    let z = f.sub(&f.sub(&f.sqr(&f.add(&p.y, &p.z)), &gamma), &delta);
    let g2 = f.sqr(&gamma);
    let g4 = f.add(&g2, &g2);
    let g8 = f.add(&f.add(&g4, &g4), &f.add(&g4, &g4));
    let y = f.sub(&f.mul(&alpha, &f.sub(&beta4, &x)), &g8);
    Point { x, y, z }
}

/// Addition (add-2007-bl), with the cases where it breaks down handled.
fn add(f: &Field, a: &Point, b: &Point) -> Point {
    if bigint::is_zero(&a.z) {
        return *b;
    }
    if bigint::is_zero(&b.z) {
        return *a;
    }
    let z1z1 = f.sqr(&a.z);
    let z2z2 = f.sqr(&b.z);
    let u1 = f.mul(&a.x, &z2z2);
    let u2 = f.mul(&b.x, &z1z1);
    let s1 = f.mul(&f.mul(&a.y, &b.z), &z2z2);
    let s2 = f.mul(&f.mul(&b.y, &a.z), &z1z1);
    let h = f.sub(&u2, &u1);
    let d = f.sub(&s2, &s1);
    if bigint::is_zero(&h) {
        // The same x: the same point, or opposite ones.
        return if bigint::is_zero(&d) { double(f, a) } else { INFINITY };
    }
    let r = f.add(&d, &d);
    let h2 = f.add(&h, &h);
    let i = f.sqr(&h2);
    let j = f.mul(&h, &i);
    let v = f.mul(&u1, &i);
    let x = f.sub(&f.sub(&f.sqr(&r), &j), &f.add(&v, &v));
    let s1j = f.mul(&s1, &j);
    let y = f.sub(&f.mul(&r, &f.sub(&v, &x)), &f.add(&s1j, &s1j));
    let zz = f.sub(&f.sub(&f.sqr(&f.add(&a.z, &b.z)), &z1z1), &z2z2);
    let z = f.mul(&zz, &h);
    Point { x, y, z }
}

/// u1 G + u2 Q, both at once (Shamir's trick).
fn twin_mul(f: &Field, g: &Point, q: &Point, u1: &Num, u2: &Num) -> Point {
    let gq = add(f, g, q);
    let mut acc = INFINITY;
    for i in (0..bigint::bits(u1).max(bigint::bits(u2))).rev() {
        acc = double(f, &acc);
        match (bigint::bit(u1, i), bigint::bit(u2, i)) {
            (true, false) => acc = add(f, &acc, g),
            (false, true) => acc = add(f, &acc, q),
            (true, true) => acc = add(f, &acc, &gq),
            (false, false) => {}
        }
    }
    acc
}

/// An affine point given as numbers below p: on the curve, in Jacobian
/// Montgomery form, or None.
fn on_curve(f: &Field, p: &Num, b: &Num, x: &Num, y: &Num) -> Option<Point> {
    let l = f.l;
    if bigint::cmp(&x[..l], &p[..l]) != Ordering::Less || bigint::cmp(&y[..l], &p[..l]) != Ordering::Less {
        return None;
    }
    let (x, y) = (f.mont(x), f.mont(y));
    let x3 = f.mul(&f.sqr(&x), &x);
    let x3m = f.sub(&x3, &f.add(&f.add(&x, &x), &x));
    let rhs = f.add(&x3m, &f.mont(b));
    if f.sqr(&y) != rhs {
        return None;
    }
    let mut one = [0u64; 6];
    one[0] = 1;
    Some(Point { x, y, z: f.mont(&one) })
}

fn check(curve: Curve, point: &[u8], digest: &[u8], sig_der: &[u8]) -> Option<()> {
    let (c, size) = match curve {
        Curve::P256 => (&P256, 32),
        Curve::P384 => (&P384, 48),
    };
    let l = size / 8;
    let (p, n, b) = (num(c.p), num(c.n), num(c.b));
    let (r, s) = parse_sig(sig_der, size)?;
    for v in [&r, &s] {
        if bigint::is_zero(v) || bigint::cmp(v, &n) != Ordering::Less {
            return None;
        }
    }
    let fp = Field::new(&p, l)?;
    let fnn = Field::new(&n, l)?;
    // The public key: 04 || X || Y.
    if point.len() != 1 + 2 * size || point[0] != 4 {
        return None;
    }
    let (mut qx, mut qy) = ([0u64; 6], [0u64; 6]);
    bigint::from_be(&mut qx, &point[1..1 + size]);
    bigint::from_be(&mut qy, &point[1 + size..]);
    let q = on_curve(&fp, &p, &b, &qx, &qy)?;
    let g = on_curve(&fp, &p, &b, &num(c.gx), &num(c.gy))?;
    // The digest's leftmost bits, as many as n has (a whole number of
    // bytes on both curves), reduced modulo n.
    let mut e = [0u64; 6];
    bigint::from_be(&mut e, &digest[..digest.len().min(size)]);
    if bigint::cmp(&e, &n) != Ordering::Less {
        bigint::sub(&mut e, &n);
    }
    // w = 1/s in Montgomery form, so e w and r w come out plain.
    let w = fnn.inv(&fnn.mont(&s), &n);
    let u1 = fnn.mul(&e, &w);
    let u2 = fnn.mul(&r, &w);
    let sum = twin_mul(&fp, &g, &q, &u1, &u2);
    if bigint::is_zero(&sum.z) {
        return None;
    }
    let zi = fp.inv(&sum.z, &p);
    let mut x = fp.plain(&fp.mul(&sum.x, &fp.sqr(&zi)));
    // x is below p, which is below 2n.
    if bigint::cmp(&x, &n) != Ordering::Less {
        bigint::sub(&mut x, &n);
    }
    (x == r).then_some(())
}

/// Strict DER: SEQUENCE { INTEGER r, INTEGER s } and nothing after, each
/// INTEGER positive, minimal and at most `size` bytes long.
fn parse_sig(der: &[u8], size: usize) -> Option<(Num, Num)> {
    let (body, rest) = tlv(der, 0x30)?;
    let (r, body) = tlv(body, 0x02)?;
    let (s, body) = tlv(body, 0x02)?;
    if !rest.is_empty() || !body.is_empty() {
        return None;
    }
    Some((uint(r, size)?, uint(s, size)?))
}

/// One element with tag `tag`: its contents and what follows it. Lengths
/// in the short form, or 0x81 for 128 to 255; nothing longer is needed.
fn tlv(d: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (&t, d) = d.split_first()?;
    let (&len, d) = d.split_first()?;
    if t != tag {
        return None;
    }
    let (len, d) = match len {
        0..=0x7f => (len as usize, d),
        0x81 => {
            let (&len, d) = d.split_first()?;
            if len < 0x80 {
                return None;
            }
            (len as usize, d)
        }
        _ => return None,
    };
    if d.len() < len {
        return None;
    }
    Some(d.split_at(len))
}

/// The contents of a non-negative minimal INTEGER of at most `size` bytes.
fn uint(v: &[u8], size: usize) -> Option<Num> {
    let (&first, rest) = v.split_first()?;
    if first & 0x80 != 0 {
        return None;
    }
    let v = match (first, rest.first()) {
        (0, Some(&next)) if next & 0x80 != 0 => rest,
        (0, Some(_)) => return None,
        _ => v,
    };
    if v.len() > size {
        return None;
    }
    let mut out = [0u64; 6];
    bigint::from_be(&mut out, v);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Hash;

    const MSG: &[u8] = include_bytes!("testdata/msg.txt");
    const P256: &[u8] = include_bytes!("testdata/p256.point");
    const P384: &[u8] = include_bytes!("testdata/p384.point");
    const N256: &str = "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551";

    /// (curve, point, hash, signature) for every good fixture.
    fn good() -> Vec<(Curve, &'static [u8], Hash, &'static [u8])> {
        vec![
            (Curve::P256, P256, Hash::Sha256, include_bytes!("testdata/p256-sha256.sig")),
            (Curve::P256, P256, Hash::Sha384, include_bytes!("testdata/p256-sha384.sig")),
            (Curve::P384, P384, Hash::Sha384, include_bytes!("testdata/p384-sha384.sig")),
            (Curve::P384, P384, Hash::Sha512, include_bytes!("testdata/p384-sha512.sig")),
        ]
    }

    fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
        let mut out = [0u8; 64];
        let n = hash.digest(data, &mut out);
        out[..n].to_vec()
    }

    fn unhex(h: &str) -> Vec<u8> {
        (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect()
    }

    fn flip(data: &[u8], bit: usize) -> Vec<u8> {
        let mut v = data.to_vec();
        v[bit / 8] ^= 1 << (bit % 8);
        v
    }

    /// The two INTEGERs of a fixture, as unsigned big-endian numbers.
    fn split(sig: &[u8]) -> (Vec<u8>, Vec<u8>) {
        assert_eq!(sig[0], 0x30);
        assert_eq!(sig[1] as usize, sig.len() - 2);
        let rl = sig[3] as usize;
        let r = sig[4..4 + rl].to_vec();
        let s = sig[6 + rl..].to_vec();
        let strip = |v: Vec<u8>| v.into_iter().skip_while(|&x| x == 0).collect::<Vec<u8>>();
        (strip(r), strip(s))
    }

    /// DER for unsigned big-endian r and s, minimal.
    fn der(r: &[u8], s: &[u8]) -> Vec<u8> {
        let int = |v: &[u8]| {
            let v: Vec<u8> = v.iter().copied().skip_while(|&x| x == 0).collect();
            let mut body = if v.is_empty() || v[0] & 0x80 != 0 { vec![0] } else { vec![] };
            body.extend_from_slice(&v);
            let mut out = vec![2, body.len() as u8];
            out.extend(body);
            out
        };
        let mut body = int(r);
        body.extend(int(s));
        let mut out = vec![0x30, body.len() as u8];
        out.extend(body);
        out
    }

    #[test]
    fn openssl_signatures_verify() {
        for (curve, point, hash, sig) in good() {
            let d = digest(hash, MSG);
            assert!(verify(curve, point, &d, sig), "{:?} {:?}", curve, hash);
            // Our own encoding of the same numbers is the same DER.
            let (r, s) = split(sig);
            assert_eq!(der(&r, &s), sig);
        }
    }

    #[test]
    fn flipped_bits_and_wrong_inputs_fail() {
        for (curve, point, hash, sig) in good() {
            let d = digest(hash, MSG);
            let size = if curve == Curve::P256 { 32 } else { 48 };
            for bit in [0, 9, d.len().min(size) * 8 - 1] {
                assert!(!verify(curve, point, &flip(&d, bit), sig), "digest bit {}", bit);
            }
            // Bits past the order's length are not used.
            if d.len() > size {
                assert!(verify(curve, point, &flip(&d, size * 8), sig));
                assert!(verify(curve, point, &d[..size], sig));
            }
            let (r, s) = split(sig);
            for bit in [0, 77, r.len() * 8 - 1] {
                assert!(!verify(curve, point, &d, &der(&flip(&r, bit), &s)), "r bit {}", bit);
                assert!(!verify(curve, point, &d, &der(&r, &flip(&s, bit))), "s bit {}", bit);
            }
            let other = if curve == Curve::P256 { Curve::P384 } else { Curve::P256 };
            assert!(!verify(other, point, &d, sig));
            assert!(!verify(curve, if curve == Curve::P256 { P384 } else { P256 }, &d, sig));
            // Another message.
            assert!(!verify(curve, point, &digest(hash, b"another message"), sig));
            // r and s swapped.
            assert!(!verify(curve, point, &d, &der(&s, &r)));
        }
    }

    #[test]
    fn points_off_the_curve_fail() {
        let d = digest(Hash::Sha256, MSG);
        let sig = include_bytes!("testdata/p256-sha256.sig");
        for bit in [0, 8, 300, 511] {
            assert!(!verify(Curve::P256, &flip(P256, 8 + bit), &d, sig), "bit {}", bit);
        }
        // Compressed, infinity, short, long, empty.
        let mut compressed = P256[..33].to_vec();
        compressed[0] = 2 + (P256[64] & 1);
        assert!(!verify(Curve::P256, &compressed, &d, sig));
        let mut tag = P256.to_vec();
        tag[0] = 6;
        assert!(!verify(Curve::P256, &tag, &d, sig));
        assert!(!verify(Curve::P256, &[0], &d, sig));
        assert!(!verify(Curve::P256, &P256[..64], &d, sig));
        let mut long = P256.to_vec();
        long.push(0);
        assert!(!verify(Curve::P256, &long, &d, sig));
        assert!(!verify(Curve::P256, &[], &d, sig));
        let mut zero = vec![4u8];
        zero.extend_from_slice(&[0; 64]);
        assert!(!verify(Curve::P256, &zero, &d, sig));
        // X or Y given as itself plus p (same point modulo p, out of range).
        let p = unhex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let mut big = vec![4u8];
        big.extend_from_slice(&p);
        big.extend_from_slice(&P256[33..]);
        assert!(!verify(Curve::P256, &big, &d, sig));
    }

    #[test]
    fn r_and_s_out_of_range_fail() {
        let d = digest(Hash::Sha256, MSG);
        let sig = include_bytes!("testdata/p256-sha256.sig");
        let (r, s) = split(sig);
        let n = unhex(N256);
        let mut n1 = n.clone();
        *n1.last_mut().unwrap() += 1;
        let mut nr = vec![1u8];
        nr.extend_from_slice(&r);
        for (r2, s2) in [
            (&[0u8][..], &s[..]),
            (&r[..], &[0u8][..]),
            (&n[..], &s[..]),
            (&r[..], &n[..]),
            (&n1[..], &s[..]),
            (&r[..], &n1[..]),
            (&[0xff; 32][..], &s[..]),
            (&nr[..], &s[..]),
            (&[][..], &s[..]),
        ] {
            assert!(!verify(Curve::P256, P256, &d, &der(r2, s2)), "r {:02x?} s {:02x?}", r2, s2);
        }
    }

    #[test]
    fn bad_der_fails() {
        let d = digest(Hash::Sha256, MSG);
        let sig = include_bytes!("testdata/p256-sha256.sig").to_vec();
        let (r, s) = split(&sig);
        assert!(verify(Curve::P256, P256, &d, &sig));
        let edit = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut v = sig.clone();
            f(&mut v);
            v
        };
        let rl = sig[3] as usize;
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("trailing byte", edit(&|v| v.push(0))),
            (
                "trailing byte counted",
                edit(&|v| {
                    v.push(0);
                    v[1] += 1
                }),
            ),
            ("outer length short", edit(&|v| v[1] -= 1)),
            ("outer length long", edit(&|v| v[1] += 1)),
            ("r length short", edit(&|v| v[3] -= 1)),
            ("r length long", edit(&|v| v[3] += 1)),
            ("s length long", edit(&|v| v[5 + rl] += 1)),
            ("s length short", edit(&|v| v[5 + rl] -= 1)),
            ("set tag", edit(&|v| v[0] = 0x31)),
            ("r tag", edit(&|v| v[2] = 3)),
            ("s tag", edit(&|v| v[4 + rl] = 3)),
            (
                "long-form length",
                edit(&|v| {
                    let len = v[1];
                    v[1] = 0x81;
                    v.insert(2, len)
                }),
            ),
            ("indefinite length", edit(&|v| v[1] = 0x80)),
            ("empty", vec![]),
            ("header only", vec![0x30, 0]),
            ("one integer", sig[..4 + rl].to_vec()),
            ("empty integer", [&[0x30, 2 + 2 + s.len() as u8 + (s[0] >> 7)][..], &[2, 0], &sig[4 + rl..]].concat()),
        ];
        for (what, v) in cases {
            assert!(!verify(Curve::P256, P256, &d, &v), "{}", what);
        }
        // Non-minimal: an extra leading zero on r and s.
        let pad = |v: &[u8]| {
            let mut out = vec![2, v.len() as u8 + 1 + (v[0] >> 7), 0];
            if v[0] & 0x80 != 0 {
                out.push(0);
            }
            out.extend_from_slice(v);
            out
        };
        let minimal = |v: &[u8]| der(v, &[1])[2..der(v, &[1]).len() - 3].to_vec();
        for (a, b) in [(pad(&r), minimal(&s)), (minimal(&r), pad(&s))] {
            let mut body = a;
            body.extend(b);
            let mut v = vec![0x30, body.len() as u8];
            v.extend(body);
            assert!(!verify(Curve::P256, P256, &d, &v), "non-minimal {:02x?}", v);
        }
        // Negative: the sign bit set without a zero in front.
        for v in [&r, &s] {
            if v[0] & 0x80 != 0 {
                let mut neg = sig.clone();
                let at = if v == &r { 4 } else { 6 + rl };
                neg.remove(at);
                neg[at - 1] -= 1;
                neg[1] -= 1;
                assert!(!verify(Curve::P256, P256, &d, &neg), "negative");
            }
        }
        let neg = der(&[0x7f], &s).iter().map(|&x| if x == 0x7f { 0x80 } else { x }).collect::<Vec<u8>>();
        assert!(!verify(Curve::P256, P256, &d, &neg), "negative r");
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
        let mut r = Rng(0x2545f4914f6cdd1d);
        let good = good();
        for i in 0..3000 {
            let (gc, gp, gh, gs) = good[r.next() as usize % good.len()];
            let curve = if r.next() % 8 == 0 { [Curve::P256, Curve::P384][r.next() as usize % 2] } else { gc };
            let (point, d, sig);
            match i % 4 {
                // Everything random.
                0 => {
                    let pl = [0, 1, 33, 64, 65, 66, 96, 97, 98][r.next() as usize % 9];
                    let mut p = r.bytes(pl);
                    if let Some(x) = p.first_mut() {
                        *x = 4;
                    }
                    point = p;
                    let dl = r.next() as usize % 80;
                    d = r.bytes(dl);
                    let sl = r.next() as usize % 120;
                    sig = r.bytes(sl);
                }
                // A real key, random numbers in good DER.
                1 => {
                    point = gp.to_vec();
                    d = digest(gh, MSG);
                    let (rl, sl) = (1 + r.next() as usize % 49, 1 + r.next() as usize % 49);
                    let (rr, ss) = (r.bytes(rl), r.bytes(sl));
                    sig = der(&rr, &ss);
                }
                // A real signature with a few random bytes changed.
                2 => {
                    point = gp.to_vec();
                    d = digest(gh, MSG);
                    let mut s = gs.to_vec();
                    for _ in 0..1 + r.next() % 3 {
                        let at = r.next() as usize % s.len();
                        s[at] ^= 1 + (r.next() % 255) as u8;
                    }
                    if s == gs {
                        s[0] ^= 1;
                    }
                    sig = s;
                }
                // A real signature, a random point.
                _ => {
                    let mut p = r.bytes(gp.len());
                    p[0] = 4;
                    point = p;
                    d = digest(gh, MSG);
                    sig = gs.to_vec();
                }
            }
            assert!(!verify(curve, &point, &d, &sig), "case {}", i);
        }
    }

    #[test]
    fn timing() {
        for (curve, point, hash, sig) in good() {
            let d = digest(hash, MSG);
            let t = std::time::Instant::now();
            let rounds = 20;
            for _ in 0..rounds {
                assert!(verify(curve, point, &d, sig));
            }
            println!("ecdsa: a {:?} verify takes {:?}", curve, t.elapsed() / rounds);
        }
    }
}
