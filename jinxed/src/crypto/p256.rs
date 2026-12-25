//! Secrets on the curve P-256, for WPA3 (`wifi::sae`) and Bluetooth's pairing
//! (`bt::smp`): what `ecdsa` does with public numbers, here in a time that does
//! not depend on them. No branch and no index comes from a number; points are added with formulas that hold for
//! any two (Renes, Costello and Batina, "Complete addition formulas for prime
//! order elliptic curves", 2015, algorithm 4).

type Num = [u64; 4];

const P: Num = [0xFFFF_FFFF_FFFF_FFFF, 0x0000_0000_FFFF_FFFF, 0, 0xFFFF_FFFF_0000_0001];
/// The order of the curve.
const N: Num = [0xF3B9_CAC2_FC63_2551, 0xBCE6_FAAD_A717_9E84, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_0000_0000];
const B: Num = [0x3BCE_3C3E_27D2_604B, 0x651D_06B0_CC53_B0F6, 0xB3EB_BD55_7698_86BC, 0x5AC6_35D8_AA3A_93E7];
/// 2^512 mod p: a number times this is in Montgomery form.
const R2: Num = [3, 0xFFFF_FFFB_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFE, 0x0000_0004_FFFF_FFFD];

/// `a - b`, and all ones if that is below 0.
fn sub(a: &Num, b: &Num) -> (Num, u64) {
    let mut out = [0; 4];
    let mut borrow = 0;
    for i in 0..4 {
        let d = (a[i] as u128).wrapping_sub(b[i] as u128).wrapping_sub(borrow);
        out[i] = d as u64;
        borrow = d >> 127;
    }
    (out, (borrow as u64).wrapping_neg())
}

/// `a + (b where mask is all ones)`, and the carry.
fn add(a: &Num, b: &Num, mask: u64) -> (Num, u64) {
    let mut out = [0; 4];
    let mut carry = 0;
    for i in 0..4 {
        let s = a[i] as u128 + (b[i] & mask) as u128 + carry;
        out[i] = s as u64;
        carry = s >> 64;
    }
    (out, carry as u64)
}

/// `a` where `mask` is all ones, `b` where it is 0.
fn pick(mask: u64, a: &Num, b: &Num) -> Num {
    let mask = core::hint::black_box(mask);
    core::array::from_fn(|i| a[i] & mask | b[i] & !mask)
}

/// All ones if `a` is 0.
fn none(a: u64) -> u64 {
    ((a | a.wrapping_neg()) >> 63).wrapping_sub(1)
}

/// `carry * 2^256 + a`, below `2m`, modulo `m`.
fn once(a: &Num, carry: u64, m: &Num) -> Num {
    let (less, borrow) = sub(a, m);
    pick(borrow & none(carry), a, &less)
}

fn number(b: &[u8; 32]) -> Num {
    core::array::from_fn(|i| u64::from_be_bytes(core::array::from_fn(|j| b[24 - 8 * i + j])))
}

fn bytes(a: &Num) -> [u8; 32] {
    core::array::from_fn(|i| a[3 - i / 8].to_be_bytes()[i % 8])
}

/// A number modulo p, in Montgomery form.
#[derive(Clone, Copy)]
pub struct Fe(Num);

impl Fe {
    const ZERO: Fe = Fe([0; 4]);

    /// None if `b` is not below p.
    pub fn from_bytes(b: &[u8; 32]) -> Option<Fe> {
        let a = number(b);
        (sub(&a, &P).1 != 0).then(|| Fe(a).mul(&Fe(R2)))
    }

    /// 48 bytes modulo p.
    pub fn reduce(b: &[u8; 48]) -> Fe {
        let part = |i: usize| {
            let mut n = [0; 32];
            n[16..].copy_from_slice(&b[i..i + 16]);
            Fe(number(&n)).mul(&Fe(R2))
        };
        let shift = Fe([0, 0, 1, 0]).mul(&Fe(R2));
        part(0).mul(&shift).add(&part(16)).mul(&shift).add(&part(32))
    }

    fn small(n: u64) -> Fe {
        Fe([n, 0, 0, 0]).mul(&Fe(R2))
    }

    fn plain(&self) -> Num {
        self.mul(&Fe([1, 0, 0, 0])).0
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        bytes(&self.plain())
    }

    /// `self * b / 2^256`. (-1/p mod 2^64 is 1.)
    fn mul(&self, b: &Fe) -> Fe {
        let mut t = [0u64; 4];
        let mut high = 0u64;
        for a in self.0 {
            let mut c = 0u128;
            for (t, b) in t.iter_mut().zip(b.0) {
                let x = *t as u128 + a as u128 * b as u128 + c;
                *t = x as u64;
                c = x >> 64;
            }
            let x = high as u128 + c;
            let (h, top) = (x as u64, (x >> 64) as u64);
            let u = t[0] as u128;
            let mut c = (t[0] as u128 + u * P[0] as u128) >> 64;
            for j in 1..4 {
                let x = t[j] as u128 + u * P[j] as u128 + c;
                t[j - 1] = x as u64;
                c = x >> 64;
            }
            let x = h as u128 + c;
            t[3] = x as u64;
            high = top + (x >> 64) as u64;
        }
        Fe(once(&t, high, &P))
    }

    fn add(&self, b: &Fe) -> Fe {
        let (s, c) = add(&self.0, &b.0, !0);
        Fe(once(&s, c, &P))
    }

    fn sub(&self, b: &Fe) -> Fe {
        let (d, borrow) = sub(&self.0, &b.0);
        Fe(add(&d, &P, borrow).0)
    }

    fn neg(&self) -> Fe {
        Fe::ZERO.sub(self)
    }

    /// All ones if both are the same.
    fn same(&self, b: &Fe) -> u64 {
        none(self.0.iter().zip(b.0).fold(0, |d, (a, b)| d | (a ^ b)))
    }

    fn pick(mask: u64, a: &Fe, b: &Fe) -> Fe {
        Fe(pick(mask, &a.0, &b.0))
    }

    /// To the power of `e`, which is no secret.
    fn pow(&self, e: &Num) -> Fe {
        let mut out = Fe::small(1);
        for i in (0..256).rev() {
            out = out.mul(&out);
            if e[i / 64] >> (i % 64) & 1 == 1 {
                out = out.mul(self);
            }
        }
        out
    }

    /// 1/self, 0 for 0.
    fn invert(&self) -> Fe {
        self.pow(&sub(&P, &[2, 0, 0, 0]).0)
    }

    /// A root of self, if it has one: self^((p + 1) / 4).
    fn root(&self) -> Fe {
        self.pow(&[0, 0x4000_0000, 0x4000_0000_0000_0000, 0x3FFF_FFFF_C000_0000])
    }

    /// The other side of the curve's equation: x^3 - 3x + b.
    fn curve(&self) -> Fe {
        let three = self.add(self).add(self);
        self.mul(self).mul(self).sub(&three).add(&Fe(B).mul(&Fe(R2)))
    }

    /// The root whose last bit is that of `odd`.
    fn with_last_bit(&self, odd: u8) -> Fe {
        let other = (self.plain()[0] ^ odd as u64) & 1;
        Fe::pick(other.wrapping_neg(), &self.neg(), self)
    }
}

/// A point, (x/z, y/z); z is 0 for the one at infinity.
#[derive(Clone, Copy)]
pub struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
}

impl Point {
    fn infinity() -> Point {
        Point { x: Fe::ZERO, y: Fe::small(1), z: Fe::ZERO }
    }

    /// The point whose x and y are given, if it is on the curve.
    pub fn from_bytes(b: &[u8; 64]) -> Option<Point> {
        let half = |i: usize| Fe::from_bytes(&core::array::from_fn(|j| b[i + j]));
        let (x, y) = (half(0)?, half(32)?);
        (y.mul(&y).same(&x.curve()) != 0).then(|| Point { x, y, z: Fe::small(1) })
    }

    /// Its x and y; None at infinity.
    pub fn to_bytes(&self) -> Option<[u8; 64]> {
        let i = self.z.invert();
        let mut out = [0; 64];
        out[..32].copy_from_slice(&self.x.mul(&i).to_bytes());
        out[32..].copy_from_slice(&self.y.mul(&i).to_bytes());
        (self.z.same(&Fe::ZERO) == 0).then_some(out)
    }

    pub fn neg(&self) -> Point {
        Point { y: self.y.neg(), ..*self }
    }

    pub fn add(&self, q: &Point) -> Point {
        let b = Fe(B).mul(&Fe(R2));
        let xx = self.x.mul(&q.x);
        let yy = self.y.mul(&q.y);
        let zz = self.z.mul(&q.z);
        let xy = self.x.add(&self.y).mul(&q.x.add(&q.y)).sub(&xx.add(&yy));
        let yz = self.y.add(&self.z).mul(&q.y.add(&q.z)).sub(&yy.add(&zz));
        let xz = self.x.add(&self.z).mul(&q.x.add(&q.z)).sub(&xx.add(&zz));
        let u = xz.sub(&b.mul(&zz));
        let u = u.add(&u).add(&u);
        let (less, more) = (yy.sub(&u), yy.add(&u));
        let zz3 = zz.add(&zz).add(&zz);
        let v = b.mul(&xz).sub(&zz3).sub(&xx);
        let v = v.add(&v).add(&v);
        let w = xx.add(&xx).add(&xx).sub(&zz3);
        Point {
            x: xy.mul(&more).sub(&yz.mul(&v)),
            y: more.mul(&less).add(&w.mul(&v)),
            z: yz.mul(&less).add(&xy.mul(&w)),
        }
    }

    /// `k` times the point; `k` is big-endian.
    pub fn mul(&self, k: &[u8; 32]) -> Point {
        let mut out = Point::infinity();
        for i in 0..256 {
            out = out.next_bit(self, k, i);
        }
        out
    }

    /// `self` is what the bits of `k` before bit `i` (the first one is the
    /// highest) make of `p`: with that one too.
    fn next_bit(&self, p: &Point, k: &[u8; 32], i: usize) -> Point {
        let out = self.add(self);
        let with = out.add(p);
        let mask = (k[i / 8] as u64 >> (7 - i % 8) & 1).wrapping_neg();
        Point {
            x: Fe::pick(mask, &with.x, &out.x),
            y: Fe::pick(mask, &with.y, &out.y),
            z: Fe::pick(mask, &with.z, &out.z),
        }
    }
}

/// A point as Bluetooth's pairing sends it, on the curve and never the one at
/// infinity: its coordinates, big-endian.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Affine {
    pub x: [u8; 32],
    pub y: [u8; 32],
}

impl Affine {
    /// The point with these coordinates. None if it is not on the curve: with
    /// one that is not, a peer finds out the private key.
    pub fn new(x: &[u8; 32], y: &[u8; 32]) -> Option<Affine> {
        Point::from_bytes(&both(x, y)).map(|_| Affine { x: *x, y: *y })
    }
}

fn both(x: &[u8; 32], y: &[u8; 32]) -> [u8; 64] {
    core::array::from_fn(|i| if i < 32 { x[i] } else { y[i - 32] })
}

/// The group's base point.
const G: [u8; 64] = [
    0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb,
    0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96, 0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a,
    0x7c, 0x0f, 0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
];

/// `scalar` times a point, some bits at a time: jinxed does it in its timer.
#[derive(Clone)]
pub struct Ladder {
    scalar: [u8; 32],
    /// None: the coordinates were of no point.
    p: Option<Point>,
    so_far: Point,
    done: usize,
}

/// Whether `scalar` can be a private key: from 1 to the group's order less 1.
pub fn is_private_key(scalar: &[u8; 32]) -> bool {
    let k = number(scalar);
    k != [0; 4] && sub(&k, &N).1 != 0
}

impl Ladder {
    pub fn new(scalar: &[u8; 32], p: &Affine) -> Ladder {
        Ladder { scalar: *scalar, p: Point::from_bytes(&both(&p.x, &p.y)), so_far: Point::infinity(), done: 0 }
    }

    /// The public key of the private key `scalar`.
    pub fn public(scalar: &[u8; 32]) -> Ladder {
        Ladder { scalar: *scalar, p: Point::from_bytes(&G), so_far: Point::infinity(), done: 0 }
    }

    /// Goes on for `bits` bits: true once all are done.
    pub fn step(&mut self, bits: usize) -> bool {
        let Some(p) = &self.p else { return true };
        for i in self.done..256.min(self.done + bits) {
            self.so_far = self.so_far.next_bit(p, &self.scalar, i);
            self.done = i + 1;
        }
        self.done == 256
    }

    /// The point it came to. None if that is at infinity.
    pub fn end(mut self) -> Option<Affine> {
        self.step(256);
        self.p?;
        let b = self.so_far.to_bytes()?;
        Some(Affine { x: core::array::from_fn(|i| b[i]), y: core::array::from_fn(|i| b[32 + i]) })
    }
}

/// A point from `u` (RFC 9380's simplified SWU, z = -10), as WPA3 wants it.
pub fn swu(u: &Fe) -> Point {
    let a = Fe::small(3).neg();
    let b = Fe(B).mul(&Fe(R2));
    let z = Fe::small(10).neg();
    let zu = z.mul(&u.mul(u));
    let m = zu.mul(&zu).add(&zu);
    let t = m.invert();
    let zero = m.same(&Fe::ZERO);
    let x1 = Fe::pick(zero, &b.mul(&z.mul(&a).invert()), &b.neg().mul(&a.invert()).mul(&Fe::small(1).add(&t)));
    let x2 = zu.mul(&x1);
    let (g1, g2) = (x1.curve(), x2.curve());
    let (r1, r2) = (g1.root(), g2.root());
    let first = r1.mul(&r1).same(&g1);
    let x = Fe::pick(first, &x1, &x2);
    let y = Fe::pick(first, &r1, &r2).with_last_bit(u.plain()[0] as u8);
    Point { x, y, z: Fe::small(1) }
}

/// The search of a point with x given by one number after the other: all are
/// tried as if none had been good yet, and the first good one is kept.
pub struct Search {
    x: Num,
    odd: u64,
    found: u64,
}

impl Search {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Search {
        Search { x: [0; 4], odd: 0, found: 0 }
    }

    /// Tries `x`, whose y would have the last bit of `odd`.
    pub fn look(&mut self, x: &[u8; 32], odd: u8) {
        let n = number(x);
        let below = sub(&n, &P).1;
        let g = Fe(once(&n, 0, &P)).mul(&Fe(R2)).curve();
        let r = g.root();
        let new = below & r.mul(&r).same(&g) & !self.found;
        self.x = pick(new, &n, &self.x);
        self.odd |= odd as u64 & new;
        self.found |= new;
    }

    /// The point, if one was good.
    pub fn point(&self) -> Option<Point> {
        let x = Fe(self.x).mul(&Fe(R2));
        let y = x.curve().root().with_last_bit(self.odd as u8);
        (self.found != 0).then(|| Point { x, y, z: Fe::small(1) })
    }
}

/// `a + b` modulo the order of the curve; both are below it.
pub fn scalar_add(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    let (s, c) = add(&number(a), &number(b), !0);
    bytes(&once(&s, c, &N))
}

/// Whether `a` is above 1 and below the order.
pub fn scalar_ok(a: &[u8; 32]) -> bool {
    let a = number(a);
    sub(&a, &[2, 0, 0, 0]).1 == 0 && sub(&a, &N).1 != 0
}

/// `a` modulo the order less 1, plus 1: never 0.
pub fn scalar_from(a: &[u8; 32]) -> [u8; 32] {
    let m = sub(&N, &[1, 0, 0, 0]).0;
    bytes(&add(&once(&number(a), 0, &m), &[1, 0, 0, 0], !0).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex<const K: usize>(s: &str) -> [u8; K] {
        core::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    fn base() -> Point {
        Point::from_bytes(&unhex("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5")).unwrap()
    }

    fn times(k: &str) -> String {
        base().mul(&unhex(k)).to_bytes().map_or("none".into(), |b| b.iter().map(|b| format!("{b:02X}")).collect())
    }

    /// NIST's points for ECDH (SP 800-186's curve): 2G and a long one.
    #[test]
    fn known_products() {
        assert_eq!(
            times("0000000000000000000000000000000000000000000000000000000000000002"),
            "7CF27B188D034F7E8A52380304B51AC3C08969E277F21B35A60B48FC4766997807775510DB8ED040293D9AC69F7430DBBA7DADE63CE982299E04B79D227873D1"
        );
        // RFC 5903, 8.1.
        assert_eq!(
            times("C88F01F510D9AC3F70A292DAA2316DE544E9AAB8AFE84049C62A9C57862D1433"),
            "DAD0B65394221CF9B051E1FECA5787D098DFE637FC90B9EF945D0C37725811805271A0461CDB8252D61F1C456FA3E59AB1F45B33ACCF5F58389E0577B8990BB3"
        );
        assert_eq!(times("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551"), "none", "the order");
        assert_eq!(times("0000000000000000000000000000000000000000000000000000000000000000"), "none");
        // One less than the order is -G.
        assert_eq!(base().neg().to_bytes(), base().mul(&unhex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632550")).to_bytes());
        assert!(base().add(&base().neg()).to_bytes().is_none());
    }

    #[test]
    fn points_not_on_the_curve_are_refused() {
        let mut b = base().to_bytes().unwrap();
        b[63] ^= 1;
        assert!(Point::from_bytes(&b).is_none());
        assert!(Point::from_bytes(&[0; 64]).is_none());
        assert!(Point::from_bytes(&[0xFF; 64]).is_none());
        let p: [u8; 32] = bytes(&P);
        assert!(Fe::from_bytes(&p).is_none());
    }

    #[test]
    fn scalars() {
        let n = bytes(&N);
        let one: [u8; 32] = bytes(&[1, 0, 0, 0]);
        let last = bytes(&sub(&N, &[1, 0, 0, 0]).0);
        assert_eq!(scalar_add(&last, &one), [0; 32]);
        assert_eq!(scalar_add(&last, &last), bytes(&sub(&N, &[2, 0, 0, 0]).0));
        assert!(!scalar_ok(&[0; 32]) && !scalar_ok(&one) && !scalar_ok(&n) && scalar_ok(&last));
        assert_eq!(scalar_from(&last), one);
        assert_eq!(scalar_from(&[0; 32]), one);
        assert!(scalar_ok(&scalar_from(&[0xFF; 32])));
    }

    #[test]
    fn swu_gives_points_of_the_curve() {
        for i in 0..20u8 {
            let mut b = [i; 48];
            b[40] = 7 * i;
            let p = swu(&Fe::reduce(&b)).to_bytes().unwrap();
            assert!(Point::from_bytes(&p).is_some());
        }
        // u = 0 is the case with no inverse.
        assert!(Point::from_bytes(&swu(&Fe::reduce(&[0; 48])).to_bytes().unwrap()).is_some());
    }
}

#[cfg(test)]
mod ladder_tests {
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
        let pa = Affine::new(
            &hex("20b003d2 f297be2c 5e2c83a7 e9f9a5b9 eff49111 acf4fddb cc030148 0e359de6"),
            &hex("dc809c49 652aeb6d 63329abf 5a52155c 766345c2 8fed3024 741c8ed0 1589d28b"),
        );
        let pb = Affine::new(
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
        assert_eq!(both(&g.x, &g.y), G);
        let two = Ladder::public(&k(2)).end().unwrap();
        assert_eq!(two.x, hex("7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978"));
        assert_eq!(Ladder::new(&k(3), &two).end(), Ladder::public(&k(6)).end());
        // The order less 1 gives G's mirror; the order itself, nothing.
        let mut n = bytes(&N);
        assert!(!is_private_key(&n) && !is_private_key(&[0; 32]) && !is_private_key(&[0xFF; 32]) && is_private_key(&k(1)));
        assert_eq!(Ladder::public(&n).end(), None);
        n[31] -= 1;
        assert!(is_private_key(&n));
        let last = Ladder::public(&n).end().unwrap();
        assert!(last.x == g.x && last.y != g.y);
    }

    #[test]
    fn coordinates_of_no_point_are_refused() {
        let g = Ladder::public(&hex(&"11".repeat(32))).end().unwrap();
        assert_eq!(Affine::new(&g.x, &g.y), Some(g));
        let mut bad = g;
        bad.y[31] ^= 1;
        assert_eq!(Affine::new(&bad.x, &bad.y), None);
        assert_eq!(Affine::new(&g.x, &[0; 32]), None);
        assert_eq!(Affine::new(&[0; 32], &[0; 32]), None);
        assert_eq!(Affine::new(&[0xFF; 32], &g.y), None);
        assert_eq!(Affine::new(&bytes(&P), &g.y), None);
    }
}
