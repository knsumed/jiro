//! WPA3's exchange, SAE (IEEE 802.11-2020, 12.4), with the group every
//! network has (19, the curve P-256): a guess at the password can only be
//! tried against the access point itself, one at a time. The password's
//! point comes from it by hash-to-element, or by hunting and pecking for
//! access points that know no better, 40 rounds whatever the password.

use crate::crypto::p256::{scalar_add, scalar_from, scalar_ok, swu, Fe, Point, Search};
use crate::crypto::{ct_eq, hkdf, wipe};
use crate::sha256::hmac;

use super::{kdf, Mac};

pub const GROUP: u16 = 19;
/// Group, scalar and element.
pub const COMMIT: usize = 2 + 32 + 64;
pub const CONFIRM: usize = 2 + 32;
/// Rounds of hunting and pecking: that none is good has a chance of 2^-40.
const ROUNDS: u8 = 40;

/// The higher address, then the other.
fn both(a: &Mac, b: &Mac) -> [u8; 12] {
    let (high, low) = if a > b { (a, b) } else { (b, a) };
    core::array::from_fn(|i| if i < 6 { high[i] } else { low[i - 6] })
}

/// What hash-to-element makes of a network's name and password, once for all
/// its access points.
pub fn secret_point(ssid: &[u8], password: &[u8]) -> Point {
    let seed = hkdf::extract(ssid, password);
    let part = |label: &[u8]| {
        let mut v = [0; 48];
        hkdf::expand(&seed, label, &mut v);
        swu(&Fe::reduce(&v))
    };
    part(b"SAE Hash to Element u1 P1").add(&part(b"SAE Hash to Element u2 P2"))
}

/// The password's point between `a` and `b`, by hash-to-element.
pub fn by_hash(secret: &Point, a: &Mac, b: &Mac) -> Point {
    secret.mul(&scalar_from(&hmac(&[0; 32], &both(a, b))))
}

/// The same by hunting and pecking (the password has at most 63 bytes).
pub fn by_hunting(password: &[u8], a: &Mac, b: &Mac) -> Option<Point> {
    const P: [u8; 32] = [
        0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF,
    ];
    let mut text = [0u8; 65];
    let n = password.len().min(64);
    text[..n].copy_from_slice(&password[..n]);
    let mut search = Search::new();
    for i in 1..=ROUNDS {
        text[n] = i;
        let seed = hmac(&both(a, b), &text[..=n]);
        let mut x = [0; 32];
        kdf(&seed, b"SAE Hunting and Pecking", &[&P], &mut x);
        search.look(&x, seed[31]);
    }
    wipe(&mut text);
    search.point()
}

/// One exchange with an access point.
pub struct Sae {
    pwe: Point,
    rand: [u8; 32],
    /// What was sent: scalar and element; and what came.
    own: [u8; 96],
    peer: [u8; 96],
    kck: [u8; 32],
    pub pmk: [u8; 32],
}

impl Sae {
    /// `random`: 64 bytes nobody can guess.
    pub fn new(pwe: Point, random: &[u8; 64]) -> Sae {
        let half = |i: usize| scalar_from(&core::array::from_fn(|j| random[i + j]));
        Sae::with(pwe, half(0), half(32))
    }

    fn with(pwe: Point, rand: [u8; 32], mask: [u8; 32]) -> Sae {
        let mut own = [0; 96];
        own[..32].copy_from_slice(&scalar_add(&rand, &mask));
        // The element is at infinity for a mask of 0 only.
        own[32..].copy_from_slice(&pwe.mul(&mask).neg().to_bytes().unwrap_or([0; 64]));
        Sae { pwe, rand, own, peer: [0; 96], kck: [0; 32], pmk: [0; 32] }
    }

    /// The commit message: with the token the access point asked for, if it
    /// did. Its length; `out` has room for `COMMIT` + 3 + the token.
    pub fn commit(&self, token: &[u8], hashed: bool, out: &mut [u8]) -> usize {
        out[..2].copy_from_slice(&GROUP.to_le_bytes());
        // Before the scalar, or since hash-to-element in an element of its own.
        let at = if hashed { 2 } else { 2 + token.len() };
        out[2..at].copy_from_slice(&token[..at - 2]);
        out[at..at + 96].copy_from_slice(&self.own);
        let end = at + 96;
        if !hashed || token.is_empty() {
            return end;
        }
        out[end..end + 3].copy_from_slice(&[255, token.len() as u8 + 1, 93]);
        out[end + 3..end + 3 + token.len()].copy_from_slice(token);
        end + 3 + token.len()
    }

    /// The access point's commit: false if it is not one, or gives away
    /// that it does not follow the rules.
    #[must_use]
    pub fn committed(&mut self, body: &[u8]) -> bool {
        self.answer(body).is_some()
    }

    fn answer(&mut self, body: &[u8]) -> Option<()> {
        if body.get(..2)? != GROUP.to_le_bytes() {
            return None;
        }
        self.peer = body.get(2..2 + 96)?.try_into().ok()?;
        // Its own scalar or element back is an echo, not an answer.
        if ct_eq(&self.peer[..32], &self.own[..32]) || ct_eq(&self.peer[32..], &self.own[32..]) {
            return None;
        }
        let scalar: [u8; 32] = self.peer[..32].try_into().ok()?;
        let element: [u8; 64] = self.peer[32..].try_into().ok()?;
        if !scalar_ok(&scalar) {
            return None;
        }
        let k = self.pwe.mul(&scalar).add(&Point::from_bytes(&element)?).mul(&self.rand).to_bytes()?;
        let seed = hmac(&[0; 32], &k[..32]);
        let own: [u8; 32] = self.own[..32].try_into().ok()?;
        let mut keys = [0; 64];
        kdf(&seed, b"SAE KCK and PMK", &[&scalar_add(&own, &scalar)], &mut keys);
        self.kck.copy_from_slice(&keys[..32]);
        self.pmk.copy_from_slice(&keys[32..]);
        wipe(&mut keys);
        Some(())
    }

    fn check(&self, count: [u8; 2], first: &[u8; 96], second: &[u8; 96]) -> [u8; 32] {
        let mut m = [0; 2 + 2 * 96];
        m[..2].copy_from_slice(&count);
        m[2..98].copy_from_slice(first);
        m[98..].copy_from_slice(second);
        hmac(&self.kck, &m)
    }

    /// The confirm message, sent for the `count`th time.
    pub fn confirm(&self, count: u16) -> [u8; CONFIRM] {
        let count = count.to_le_bytes();
        let mut out = [0; CONFIRM];
        out[..2].copy_from_slice(&count);
        out[2..].copy_from_slice(&self.check(count, &self.own, &self.peer));
        out
    }

    /// Whether the access point's confirm shows that it has the password.
    #[must_use]
    pub fn confirmed(&self, body: &[u8]) -> bool {
        body.len() >= CONFIRM && ct_eq(&body[2..CONFIRM], &self.check([body[0], body[1]], &self.peer, &self.own))
    }
}

impl Drop for Sae {
    fn drop(&mut self) {
        wipe(&mut self.rand);
        wipe(&mut self.kck);
        wipe(&mut self.pmk);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::hex;
    use super::*;

    const A: Mac = [0x4d, 0x3f, 0x2f, 0xff, 0xe3, 0x87];
    const B: Mac = [0xa5, 0xd8, 0xaa, 0x95, 0x8e, 0x3c];

    /// IEEE 802.11-2020, annex J.10.
    #[test]
    fn the_exchange_of_the_standard() {
        let pwe = by_hunting(b"mekmitasdigoat", &A, &B).unwrap();
        let rand = hex("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94");
        let mask = hex("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322");
        let mut s = Sae::with(pwe, rand.try_into().unwrap(), mask.try_into().unwrap());
        let mut out = [0; 200];
        let n = s.commit(&[], false, &mut out);
        assert_eq!(
            out[..n],
            hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c2575c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325dbe1")
        );
        let peer = hex("1300591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b5223e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909be03e83ae208f60f8ef5537858074db06687032399862999b511e0a1552a5fea317c2");
        assert!(s.committed(&peer));
        assert_eq!(s.kck[..], hex("1e733f6d9bd532562873043388 31b09a39406d121017073a5c30db36f36cb81a"));
        assert_eq!(s.pmk[..], hex("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59"));
        let mut echo = out[..n].to_vec();
        assert!(!s.committed(&echo), "one's own message");
        echo[2..34].copy_from_slice(&[0; 32]);
        assert!(!s.committed(&echo));
        assert!(!s.committed(&peer[..97]));
        let mut off = peer.clone();
        off[97] ^= 1;
        assert!(!s.committed(&off), "not on the curve");
        off = peer;
        off[0] = 20;
        assert!(!s.committed(&off), "another group");
    }

    #[test]
    fn hash_to_element_of_the_standard() {
        let secret = secret_point(b"byteme", b"mekmitasdigoatpsk4internet");
        let p = by_hash(&secret, &[0, 0x09, 0x5b, 0x66, 0xec, 0x1e], &[0, 0x0b, 0x6b, 0xd9, 0x02, 0x46]);
        assert_eq!(
            p.to_bytes().unwrap()[..],
            hex("c93049b9e64000f848201649e999f2b5c22dea69b5632c9df4d633b8aa1f6c1e73634e94b53d82e7383a8d258199d9dc1a5ee8269d060382ccbf33e614ff59a0")
        );
    }

    #[test]
    fn two_that_know_the_password_agree() {
        let secret = secret_point(b"home", b"password1");
        let mut a = Sae::new(by_hash(&secret, &A, &B), &[7; 64]);
        let mut b = Sae::new(by_hash(&secret, &B, &A), &[9; 64]);
        let (mut x, mut y) = ([0; 200], [0; 200]);
        let n = a.commit(b"token", true, &mut x);
        assert_eq!(n, COMMIT + 8);
        assert_eq!(x[COMMIT..n], *b"\xFF\x06\x5Dtoken");
        b.commit(&[], true, &mut y);
        assert!(a.committed(&y) && b.committed(&x[..n]));
        assert!(a.confirmed(&b.confirm(1)) && b.confirmed(&a.confirm(3)));
        assert_eq!(a.pmk, b.pmk);
        let mut bad = b.confirm(1);
        bad[0] = 2;
        assert!(!a.confirmed(&bad) && !a.confirmed(&bad[..33]) && !a.confirmed(&a.confirm(1)));
        let mut c = Sae::new(by_hash(&secret_point(b"home", b"password2"), &B, &A), &[9; 64]);
        assert!(c.committed(&x));
        assert!(!a.confirmed(&c.confirm(1)), "another password");
    }
}
