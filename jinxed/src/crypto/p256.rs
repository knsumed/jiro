//! Diffie-Hellman on P-256 (NIST SP 800-186), for Bluetooth's pairing.
//!
//! Constant time: a Montgomery ladder over all 256 bits with a masked swap,
//! the complete addition formulas of Renes, Costello and Batina (2015,
//! algorithm 4: no special case for any two points), and field arithmetic
//! in Montgomery form on four 64-bit limbs with no branch on the values.

type Fe = [u64; 4];

const P: Fe = [u64::MAX, 0xFFFF_FFFF, 0, 0xFFFF_FFFF_0000_0001];
/// The order of the group.
const N: Fe = [0xF3B9_CAC2_FC63_2551, 0xBCE6_FAAD_A717_9E84, u64::MAX, 0xFFFF_FFFF_0000_0000];
/// 2^256 and 2^512 modulo p.
const ONE: Fe = [1, 0xFFFF_FFFF_0000_0000, u64::MAX, 0xFFFF_FFFE];
const R2: Fe = [3, 0xFFFF_FFFB_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFE, 0x4_FFFF_FFFD];
const B: Fe = [0x3BCE_3C3E_27D2_604B, 0x651D_06B0_CC53_B0F6, 0xB3EB_BD55_7698_86BC, 0x5AC6_35D8_AA3A_93E7];
const G: (Fe, Fe) = (
    [0xF4A1_3945_D898_C296, 0x7703_7D81_2DEB_33A0, 0xF8BC_E6E5_63A4_40F2, 0x6B17_D1F2_E12C_4247],
    [0xCBB6_4068_37BF_51F5, 0x2BCE_3357_6B31_5ECE, 0x8EE7_EB4A_7C0F_9E16, 0x4FE3_42E2_FE1A_7F9B],
);

/// `a - b`, and whether it went below zero (1).
fn sub_raw(a: &Fe, b: &Fe) -> (Fe, u64) {
    let (mut out, mut borrow) = ([0; 4], 0);
    for i in 0..4 {
        let d = (a[i] as u128).wrapping_sub(b[i] as u128 + borrow as u128);
        out[i] = d as u64;
        borrow = (d >> 64) as u64 & 1;
    }
    (out, borrow)
}

/// `a` or, where `mask` is all ones, `b`.
fn pick(mask: u64, a: &Fe, b: &Fe) -> Fe {
    core::array::from_fn(|i| a[i] ^ mask & (a[i] ^ b[i]))
}

/// `a + top * 2^256`, below 2p, modulo p.
fn reduce(a: &Fe, top: u64) -> Fe {
    let (less, borrow) = sub_raw(a, &P);
    pick((top | (borrow ^ 1)).wrapping_neg(), a, &less)
}

fn add(a: &Fe, b: &Fe) -> Fe {
    let (mut out, mut carry) = ([0; 4], 0);
    for i in 0..4 {
        let s = a[i] as u128 + b[i] as u128 + carry as u128;
        out[i] = s as u64;
        carry = (s >> 64) as u64;
    }
    reduce(&out, carry)
}

fn sub(a: &Fe, b: &Fe) -> Fe {
    let (d, borrow) = sub_raw(a, b);
    let (mut out, mut carry) = ([0; 4], 0);
    for i in 0..4 {
        let s = d[i] as u128 + (P[i] & borrow.wrapping_neg()) as u128 + carry as u128;
        out[i] = s as u64;
        carry = (s >> 64) as u64;
    }
    out
}

/// `a * b / 2^256` modulo p.
fn mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0u64; 6];
    for &x in a {
        let mut carry = 0u128;
        for j in 0..4 {
            carry += t[j] as u128 + x as u128 * b[j] as u128;
            t[j] = carry as u64;
            carry >>= 64;
        }
        carry += t[4] as u128;
        t[4] = carry as u64;
        t[5] = (carry >> 64) as u64;
        // p is -1 modulo 2^64: the multiple of p to add is the low limb.
        let m = t[0];
        let mut carry = (t[0] as u128 + m as u128 * P[0] as u128) >> 64;
        for j in 1..4 {
            carry += t[j] as u128 + m as u128 * P[j] as u128;
            t[j - 1] = carry as u64;
            carry >>= 64;
        }
        carry += t[4] as u128;
        t[3] = carry as u64;
        t[4] = t[5] + (carry >> 64) as u64;
    }
    reduce(&[t[0], t[1], t[2], t[3]], t[4])
}

/// `a` to the power p - 2: its inverse.
fn invert(a: &Fe) -> Fe {
    let e = sub_raw(&P, &[2, 0, 0, 0]).0;
    let mut r = ONE;
    for i in (0..256).rev() {
        r = mul(&r, &r);
        // The exponent is no secret.
        if e[i / 64] >> (i % 64) & 1 == 1 {
            r = mul(&r, a);
        }
    }
    r
}

fn from_be(b: &[u8; 32]) -> Fe {
    core::array::from_fn(|i| b[24 - 8 * i..32 - 8 * i].iter().fold(0, |v, &x| v << 8 | x as u64))
}

fn to_be(a: &Fe) -> [u8; 32] {
    core::array::from_fn(|i| (a[3 - i / 8] >> (56 - 8 * (i % 8))) as u8)
}

/// A point on the curve, never the one at infinity: its coordinates,
/// big-endian.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Point {
    pub x: [u8; 32],
    pub y: [u8; 32],
}

impl Point {
    /// The point with these coordinates. None if it is not on the curve: with
    /// one that is not, a peer finds out the private key.
    pub fn new(x: &[u8; 32], y: &[u8; 32]) -> Option<Point> {
        let (fx, fy) = (from_be(x), from_be(y));
        if sub_raw(&fx, &P).1 == 0 || sub_raw(&fy, &P).1 == 0 {
            return None;
        }
        let (mx, my, b) = (mul(&fx, &R2), mul(&fy, &R2), mul(&B, &R2));
        let three_x = add(&add(&mx, &mx), &mx);
        let right = add(&sub(&mul(&mul(&mx, &mx), &mx), &three_x), &b);
        (mul(&my, &my) == right).then_some(Point { x: *x, y: *y })
    }
}

type Projective = [Fe; 3];

fn add_points([x1, y1, z1]: &Projective, [x2, y2, z2]: &Projective, b: &Fe) -> Projective {
    let (t0, t1, t2) = (mul(x1, x2), mul(y1, y2), mul(z1, z2));
    let t3 = sub(&mul(&add(x1, y1), &add(x2, y2)), &add(&t0, &t1));
    let t4 = sub(&mul(&add(y1, z1), &add(y2, z2)), &add(&t1, &t2));
    let y3 = sub(&mul(&add(x1, z1), &add(x2, z2)), &add(&t0, &t2));
    let x3 = sub(&y3, &mul(b, &t2));
    let x3 = add(&x3, &add(&x3, &x3));
    let (z3, x3) = (sub(&t1, &x3), add(&t1, &x3));
    let t2 = add(&add(&t2, &t2), &t2);
    let y3 = sub(&sub(&mul(b, &y3), &t2), &t0);
    let y3 = add(&add(&y3, &y3), &y3);
    let t0 = sub(&add(&add(&t0, &t0), &t0), &t2);
    [
        sub(&mul(&t3, &x3), &mul(&t4, &y3)),
        add(&mul(&x3, &z3), &mul(&t0, &y3)),
        add(&mul(&t4, &z3), &mul(&t3, &t0)),
    ]
}

fn swap(mask: u64, a: &mut Projective, b: &mut Projective) {
    for (a, b) in a.iter_mut().flatten().zip(b.iter_mut().flatten()) {
        let d = mask & (*a ^ *b);
        *a ^= d;
        *b ^= d;
    }
}

/// `scalar` times a point, some bits at a time: jinxed does it in its timer.
#[derive(Clone)]
pub struct Ladder {
    scalar: Fe,
    r: [Projective; 2],
    b: Fe,
    left: usize,
}

/// Whether `scalar` can be a private key: from 1 to the group's order less 1.
pub fn is_private_key(scalar: &[u8; 32]) -> bool {
    let k = from_be(scalar);
    k != [0; 4] && sub_raw(&k, &N).1 == 1
}

impl Ladder {
    pub fn new(scalar: &[u8; 32], p: &Point) -> Ladder {
        let start = [mul(&from_be(&p.x), &R2), mul(&from_be(&p.y), &R2), ONE];
        Ladder { scalar: from_be(scalar), r: [[[0; 4], ONE, [0; 4]], start], b: mul(&B, &R2), left: 256 }
    }

    /// The public key of the private key `scalar`.
    pub fn public(scalar: &[u8; 32]) -> Ladder {
        Ladder::new(scalar, &Point { x: to_be(&G.0), y: to_be(&G.1) })
    }

    /// Goes on for `bits` bits: true once all are done.
    pub fn step(&mut self, bits: usize) -> bool {
        for _ in 0..bits.min(self.left) {
            self.left -= 1;
            let mask = (self.scalar[self.left / 64] >> (self.left % 64) & 1).wrapping_neg();
            let [r0, r1] = &mut self.r;
            swap(mask, r0, r1);
            *r1 = add_points(r0, r1, &self.b);
            *r0 = add_points(r0, r0, &self.b);
            swap(mask, r0, r1);
        }
        self.left == 0
    }

    /// The point it came to. None if that is at infinity.
    pub fn end(mut self) -> Option<Point> {
        self.step(256);
        let [x, y, z] = &self.r[0];
        let i = invert(z);
        let plain = |v: &Fe| to_be(&mul(&mul(v, &i), &[1, 0, 0, 0]));
        (*z != [0; 4]).then(|| Point { x: plain(x), y: plain(y) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> [u8; 32] {
        let s: String = s.split_whitespace().collect();
        core::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    /// The sample keys of the Bluetooth Core specification, volume 3, part H,
    /// 2.3.5.6.1 and volume 2, part G, 7.1.2.1.
    #[test]
    fn core_specification_keys() {
        let (a, b) = (hex("3f49f6d4 a3c55f38 74c9b3e3 d2103f50 4aff607b eb40b799 5899b8a6 cd3c1abd"), hex("55188b3d 32f6bb9a 900afcfb eed4e72a 59cb9ac2 f19d7cfb 6b4fdd49 f47fc5fd"));
        let pa = Point::new(
            &hex("20b003d2 f297be2c 5e2c83a7 e9f9a5b9 eff49111 acf4fddb cc030148 0e359de6"),
            &hex("dc809c49 652aeb6d 63329abf 5a52155c 766345c2 8fed3024 741c8ed0 1589d28b"),
        );
        let pb = Point::new(
            &hex("1ea1f0f0 1faf1d96 09592284 f19e4c00 47b58afd 8615a69f 559077b2 2faaa190"),
            &hex("4c55f33e 429dad37 7356703a 9ab85160 472d1130 e28e3676 5f89aff9 15b1214a"),
        );
        let secret = hex("ec0234a3 57c8ad05 341010a6 0a397d9b 99796b13 b4f866f1 868d34f3 73bfa698");
        assert!(pa.is_some() && pb.is_some());
        assert_eq!((Ladder::public(&a).end(), Ladder::public(&b).end()), (pa, pb));
        assert_eq!(Ladder::new(&a, &pb.unwrap()).end().unwrap().x, secret);
        let mut slow = Ladder::new(&b, &pa.unwrap());
        while !slow.step(7) {}
        assert_eq!(slow.end().unwrap().x, secret);
    }

    #[test]
    fn small_and_large_scalars() {
        let k = |n: u8| -> [u8; 32] { core::array::from_fn(|i| if i == 31 { n } else { 0 }) };
        let g = Ladder::public(&k(1)).end().unwrap();
        assert_eq!((from_be(&g.x), from_be(&g.y)), G);
        let two = Ladder::public(&k(2)).end().unwrap();
        assert_eq!(two.x, hex("7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978"));
        assert_eq!(Ladder::new(&k(3), &two).end(), Ladder::public(&k(6)).end());
        // The order less 1 gives G's mirror; the order itself, nothing.
        let mut n = to_be(&N);
        assert!(!is_private_key(&n) && !is_private_key(&[0; 32]) && !is_private_key(&[0xFF; 32]) && is_private_key(&k(1)));
        assert_eq!(Ladder::public(&n).end(), None);
        n[31] -= 1;
        assert!(is_private_key(&n));
        let last = Ladder::public(&n).end().unwrap();
        assert!(last.x == g.x && last.y != g.y);
    }

    #[test]
    fn points_off_the_curve_are_refused() {
        let g = Ladder::public(&hex(&"11".repeat(32))).end().unwrap();
        assert_eq!(Point::new(&g.x, &g.y), Some(g));
        let mut bad = g;
        bad.y[31] ^= 1;
        assert_eq!(Point::new(&bad.x, &bad.y), None);
        assert_eq!(Point::new(&g.x, &[0; 32]), None);
        assert_eq!(Point::new(&[0; 32], &[0; 32]), None);
        assert_eq!(Point::new(&[0xFF; 32], &g.y), None);
        assert_eq!(Point::new(&to_be(&P), &g.y), None);
    }
}
