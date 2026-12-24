//! Big unsigned integers for the signature checks: little-endian arrays of
//! 64-bit limbs that the caller owns (at most `LIMBS`, 4096 bits), and
//! Montgomery arithmetic modulo an odd number. Only public data goes
//! through here, so nothing tries to run in constant time.

use core::cmp::Ordering;

/// The most limbs a number has here: 4096 bits.
pub const LIMBS: usize = 64;

/// Reads big-endian `bytes` into `out`. False if the number does not fit.
pub fn from_be(out: &mut [u64], bytes: &[u8]) -> bool {
    out.fill(0);
    for (i, &byte) in bytes.iter().rev().enumerate() {
        match out.get_mut(i / 8) {
            Some(limb) => *limb |= (byte as u64) << (8 * (i % 8)),
            None if byte != 0 => return false,
            None => {}
        }
    }
    true
}

/// Writes `a` big-endian into all of `out`. False if `a` does not fit.
pub fn to_be(a: &[u64], out: &mut [u8]) -> bool {
    let n = out.len();
    for (i, o) in out.iter_mut().enumerate() {
        let k = n - 1 - i;
        *o = a.get(k / 8).map_or(0, |limb| (limb >> (8 * (k % 8))) as u8);
    }
    // Every byte of `a` beyond `out` must be zero.
    (n..a.len() * 8).all(|k| (a[k / 8] >> (8 * (k % 8))) as u8 == 0)
}

/// Compares two numbers; a shorter one counts as having zero limbs on top.
pub fn cmp(a: &[u64], b: &[u64]) -> Ordering {
    for i in (0..a.len().max(b.len())).rev() {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x.cmp(&y);
        }
    }
    Ordering::Equal
}

pub fn is_zero(a: &[u64]) -> bool {
    a.iter().all(|&x| x == 0)
}

/// The number of bits up to the highest one.
pub fn bits(a: &[u64]) -> usize {
    match a.iter().rposition(|&x| x != 0) {
        Some(i) => 64 * i + 64 - a[i].leading_zeros() as usize,
        None => 0,
    }
}

/// True if bit `i` of `a` is set.
pub fn bit(a: &[u64], i: usize) -> bool {
    a.get(i / 64).is_some_and(|x| x >> (i % 64) & 1 == 1)
}

/// `a += b`, where `b` is no longer than `a`; returns the carry out.
pub fn add(a: &mut [u64], b: &[u64]) -> bool {
    let mut carry = false;
    for (i, x) in a.iter_mut().enumerate() {
        let y = b.get(i).copied().unwrap_or(0);
        let (s1, c1) = x.overflowing_add(y);
        let (s2, c2) = s1.overflowing_add(carry as u64);
        *x = s2;
        carry = c1 | c2;
    }
    carry
}

/// `a -= b`, where `b` is no longer than `a`; returns the borrow out.
pub fn sub(a: &mut [u64], b: &[u64]) -> bool {
    let mut borrow = false;
    for (i, x) in a.iter_mut().enumerate() {
        let y = b.get(i).copied().unwrap_or(0);
        let (d1, b1) = x.overflowing_sub(y);
        let (d2, b2) = d1.overflowing_sub(borrow as u64);
        *x = d2;
        borrow = b1 | b2;
    }
    borrow
}

/// An odd modulus `m` > 1 whose top limb is not zero, ready for Montgomery
/// multiplication with R = 2^(64 * limbs). Numbers given to its methods have
/// as many limbs as `m` and are below `m`.
pub struct Modulus<'a> {
    m: &'a [u64],
    /// -1/m mod 2^64.
    n0: u64,
}

impl<'a> Modulus<'a> {
    pub fn new(m: &'a [u64]) -> Option<Modulus<'a>> {
        let (&low, &top) = (m.first()?, m.last()?);
        if m.len() > LIMBS || low & 1 == 0 || top == 0 || (m.len() == 1 && low == 1) {
            return None;
        }
        // Newton's iteration doubles the correct low bits each time; an odd
        // number is its own inverse modulo 8, so five rounds give 96 bits.
        let mut inv = low;
        for _ in 0..5 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(low.wrapping_mul(inv)));
        }
        Some(Modulus { m, n0: inv.wrapping_neg() })
    }

    pub fn limbs(&self) -> usize {
        self.m.len()
    }

    /// `out = a * b / R mod m` (CIOS: multiply a limb, then reduce a limb).
    pub fn mul(&self, out: &mut [u64], a: &[u64], b: &[u64]) {
        let (m, l) = (self.m, self.m.len());
        let out = &mut out[..l];
        out.fill(0);
        // out[l] and out[l + 1], kept apart.
        let mut hi = 0u64;
        for &ai in &a[..l] {
            let ai = ai as u128;
            let mut c = 0u128;
            for (o, &bj) in out.iter_mut().zip(&b[..l]) {
                let x = *o as u128 + ai * bj as u128 + c;
                *o = x as u64;
                c = x >> 64;
            }
            let x = hi as u128 + c;
            hi = x as u64;
            let top = (x >> 64) as u64;
            // Add u * m, which clears the low limb, and shift down a limb.
            let u = out[0].wrapping_mul(self.n0) as u128;
            let mut c = (out[0] as u128 + u * m[0] as u128) >> 64;
            for j in 1..l {
                let x = out[j] as u128 + u * m[j] as u128 + c;
                out[j - 1] = x as u64;
                c = x >> 64;
            }
            let x = hi as u128 + c;
            out[l - 1] = x as u64;
            hi = top + (x >> 64) as u64;
        }
        // The result is below 2m.
        if hi != 0 || cmp(out, m) != Ordering::Less {
            sub(out, m);
        }
    }

    /// `a = a + b mod m`.
    pub fn add(&self, a: &mut [u64], b: &[u64]) {
        if add(a, b) || cmp(a, self.m) != Ordering::Less {
            sub(a, self.m);
        }
    }

    /// `a = a - b mod m`.
    pub fn sub(&self, a: &mut [u64], b: &[u64]) {
        if sub(a, b) {
            add(a, self.m);
        }
    }

    /// `out = R^2 mod m`: `mul(x, R^2)` puts `x` in Montgomery form.
    pub fn r2(&self, out: &mut [u64]) {
        let l = self.limbs();
        let out = &mut out[..l];
        // 2^(64(l-1)) is below m (its top limb is not zero, and m is odd);
        // doubling it 64 + l times gives 2^l R mod m.
        out.fill(0);
        out[l - 1] = 1;
        for _ in 0..64 + l {
            let mut carry = 0;
            for x in out.iter_mut() {
                let next = *x >> 63;
                *x = *x << 1 | carry;
                carry = next;
            }
            if carry != 0 || cmp(out, self.m) != Ordering::Less {
                sub(out, self.m);
            }
        }
        // Six Montgomery squarings turn 2^l R into 2^(64 l) R = R^2.
        let mut t = [0u64; LIMBS];
        for _ in 0..3 {
            self.mul(&mut t, out, out);
            self.mul(out, &t[..l], &t[..l]);
        }
    }

    /// `out = base^exp` with `base` and `out` in Montgomery form; `exp` is a
    /// plain number of any length.
    pub fn pow(&self, out: &mut [u64], base: &[u64], exp: &[u64]) {
        let l = self.limbs();
        let top = bits(exp);
        if top == 0 {
            // One in Montgomery form: R mod m = R^2 / R.
            let mut r2 = [0u64; LIMBS];
            let mut one = [0u64; LIMBS];
            self.r2(&mut r2);
            one[0] = 1;
            self.mul(out, &r2[..l], &one[..l]);
            return;
        }
        let mut a = [0u64; LIMBS];
        let mut b = [0u64; LIMBS];
        let (mut x, mut y) = (&mut a[..l], &mut b[..l]);
        x.copy_from_slice(&base[..l]);
        for i in (0..top - 1).rev() {
            self.mul(y, x, x);
            core::mem::swap(&mut x, &mut y);
            if bit(exp, i) {
                self.mul(y, x, base);
                core::mem::swap(&mut x, &mut y);
            }
        }
        out[..l].copy_from_slice(x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(hex: &str) -> [u64; LIMBS] {
        let hex = hex.trim_start_matches("0x");
        let hex = if hex.len() % 2 == 1 { format!("0{}", hex) } else { hex.to_string() };
        let bytes: Vec<u8> =
            (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let mut out = [0u64; LIMBS];
        assert!(from_be(&mut out, &bytes));
        out
    }

    /// `a^e mod m` through Montgomery form and back, for `l`-limb numbers.
    fn modpow(m: &[u64], a: &[u64], e: &[u64]) -> Vec<u64> {
        let l = m.len();
        let md = Modulus::new(m).unwrap();
        let mut r2 = vec![0; l];
        md.r2(&mut r2);
        let mut am = vec![0; l];
        md.mul(&mut am, a, &r2);
        let mut p = vec![0; l];
        md.pow(&mut p, &am, e);
        let mut one = vec![0; l];
        one[0] = 1;
        let mut out = vec![0; l];
        md.mul(&mut out, &p, &one);
        out
    }

    #[test]
    fn bytes_round_trip() {
        let b: Vec<u8> = (1..=20).collect();
        let mut a = [0u64; 3];
        assert!(from_be(&mut a, &b));
        assert_eq!(a, [0x0d0e0f1011121314, 0x05060708090a0b0c, 0x01020304]);
        let mut back = [0u8; 20];
        assert!(to_be(&a, &mut back));
        assert_eq!(back[..], b[..]);
        let mut wide = [0xffu8; 30];
        assert!(to_be(&a, &mut wide));
        assert_eq!(wide[..10], [0; 10]);
        assert_eq!(wide[10..], b[..]);
        let mut narrow = [0u8; 19];
        assert!(!to_be(&a, &mut narrow));
        // Leading zeros are fine, a number too big is not.
        let mut z = vec![0u8; 40];
        z.extend_from_slice(&b);
        assert!(from_be(&mut a, &z));
        assert_eq!(a, [0x0d0e0f1011121314, 0x05060708090a0b0c, 0x01020304]);
        assert!(!from_be(&mut a, &[1u8; 25]));
        assert!(from_be(&mut a, &[]));
        assert!(is_zero(&a));
    }

    #[test]
    fn compare_add_sub_bits() {
        assert_eq!(cmp(&[1, 2], &[2, 1]), Ordering::Greater);
        assert_eq!(cmp(&[5], &[5, 0, 0]), Ordering::Equal);
        assert_eq!(cmp(&[5], &[5, 1]), Ordering::Less);
        let mut a = [u64::MAX, u64::MAX, 0];
        assert!(!add(&mut a, &[1]));
        assert_eq!(a, [0, 0, 1]);
        assert!(!sub(&mut a, &[1]));
        assert_eq!(a, [u64::MAX, u64::MAX, 0]);
        let mut b = [0u64, 0];
        assert!(sub(&mut b, &[1]));
        assert_eq!(b, [u64::MAX, u64::MAX]);
        assert!(add(&mut b, &[1]));
        assert_eq!(b, [0, 0]);
        assert_eq!(bits(&[0, 0]), 0);
        assert_eq!(bits(&[1, 0]), 1);
        assert_eq!(bits(&[0, 0x80]), 72);
        assert!(bit(&[0, 0x80], 71) && !bit(&[0, 0x80], 70) && !bit(&[0, 0x80], 500));
    }

    #[test]
    fn modulus_must_be_odd_and_full() {
        assert!(Modulus::new(&[]).is_none());
        assert!(Modulus::new(&[1]).is_none());
        assert!(Modulus::new(&[4]).is_none());
        assert!(Modulus::new(&[7, 0]).is_none());
        assert!(Modulus::new(&[7]).is_some());
        assert!(Modulus::new(&[0, 1]).is_none());
        assert!(Modulus::new(&[1, 1]).is_some());
    }

    #[test]
    fn one_limb_against_u128() {
        let mut x = 0x2545f4914f6cdd1du64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..200 {
            let m = next() | 1 | (next() & 1) << 63;
            if m == 1 {
                continue;
            }
            let (a, b, e) = (next() % m, next() % m, next() % 1000);
            let want_mul = (a as u128 * b as u128 % m as u128) as u64;
            let md = Modulus::new(core::slice::from_ref(&m)).unwrap();
            let mut r2 = [0u64];
            md.r2(&mut r2);
            assert_eq!(r2[0] as u128, (1u128 << 64) % m as u128 * ((1u128 << 64) % m as u128) % m as u128);
            let (mut am, mut bm, mut pm, mut out) = ([0u64], [0u64], [0u64], [0u64]);
            md.mul(&mut am, &[a], &r2);
            md.mul(&mut bm, &[b], &r2);
            md.mul(&mut pm, &am, &bm);
            md.mul(&mut out, &pm, &[1]);
            assert_eq!(out[0], want_mul, "{} * {} mod {}", a, b, m);
            let mut s = [a];
            md.add(&mut s, &[b]);
            assert_eq!(s[0] as u128, (a as u128 + b as u128) % m as u128);
            md.sub(&mut s, &[b]);
            assert_eq!(s[0], a);
            let mut want_pow = 1u128;
            for _ in 0..e {
                want_pow = want_pow * a as u128 % m as u128;
            }
            assert_eq!(modpow(&[m], &[a], &[e])[0] as u128, want_pow);
        }
    }

    #[test]
    fn modpow_against_python() {
        // pow(a, e, m) in Python, a 190-bit and a 1000-bit modulus.
        let cases = [
            (
                "0x23171ff4a6a3a4506513270e269e0d37f2a74de452e6b439",
                "0x2354622b6fa25a7b305c103629182f3df97ba3fbfa47afa",
                "0x58028d6099950d836f675cc81e74ef5e8e25d940ed90475",
                "0x860a1fa788930c0ff4cd06ece3482d481038033bbad4d39",
            ),
            (
                "0x8a24ede6a46b4cb2424a23d5962217beaddbc496cb8e81973e0becd7b03898d190f9ebdacc0cb1e29c658cda1495e60af\
                 593bd04cf0fd630f1f29d0da9953f48f1a09f76b5a170b33839263059f28c105d1fb17c2390c192cfd3ac94af0f21ddb66cad\
                 4a268d116ece1738f7d93d9c172411e20b8f6b0d549b6f03675b",
                "0x5c7403e430ec66a78795e761d17731af10506bf2efc6f877186d76b07e881ed162ae2eb1547f15052434b9b5df9e7769b1\
                 0f4205b4907a70c31012f037b64ce4228c38fb2918f135d25f557203301850c5a38fd547923a736994e3bf911a61dbe22e44\
                 158bae97ba94d0eda82f8f6d05584ef8aa38922766581e27a1c0",
                "0xf60a097c976bf46c697d2caf82eeeacbe226e875555790f82ec1d3fcff2a3af4d46b0a18e8830e07bc1e398f1012bd4ace\
                 faecbd389be4bcfc49b64a0872e6cc3ababced2057ee05cde00902c77ebff206867347214cdd2055930d6eaf14f4733f3e7d\
                 1bfbc7a2ea20b2f14c942e05319acb5c74273f98e2774cbd87ad",
                "0x4b8dfb030b69c36e60bb0471247830f82d9acfdc93ba38c569253102c00c8801a74366c9c647c9d45531496ce5551d5a19\
                 efc77bb87170fac5be8e927bd36f6926054d8ce36fa5747e0070a5b4b25656dbd39cac9a1a9dc33b5cdbba117b89a388e008\
                 144cd6cb104c2165f3fbdf85ea3fc45ed6f9beaab6172a22e835",
            ),
        ];
        for (m, a, e, want) in cases {
            let strip = |s: &str| s.split_whitespace().collect::<String>();
            let (m, a, e, want) = (num(&strip(m)), num(&strip(a)), num(&strip(e)), num(&strip(want)));
            let l = bits(&m).div_ceil(64);
            assert_eq!(modpow(&m[..l], &a[..l], &e[..l]), want[..l].to_vec());
            // A zero exponent gives one.
            let mut one = vec![0u64; l];
            one[0] = 1;
            assert_eq!(modpow(&m[..l], &a[..l], &[0]), one);
        }
    }

    #[test]
    fn fermat_on_the_p256_prime() {
        let p = num("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let mut pm1 = p;
        sub(&mut pm1, &[1]);
        let a = num("123456789abcdef0fedcba9876543210deadbeef");
        assert_eq!(modpow(&p[..4], &a[..4], &pm1[..4]), vec![1, 0, 0, 0]);
    }
}
