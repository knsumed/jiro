//! SHA-1 (FIPS 180-4), HMAC-SHA-1 and PBKDF2 with it (RFC 8018): what WPA2
//! is made of. Nothing else in arcane may use it.

/// The hash of what was given so far, its length, and what waits for a
/// whole block.
#[derive(Clone)]
struct Sha1 {
    h: [u32; 5],
    len: u64,
    buf: [u8; 64],
}

impl Sha1 {
    fn new() -> Sha1 {
        Sha1 { h: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0], len: 0, buf: [0; 64] }
    }

    fn block(&mut self) {
        let mut w = [0u32; 80];
        for (w, b) in w.iter_mut().zip(self.buf.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.h;
        for (i, w) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => (b & c | !b & d, 0x5A827999),
                1 => (b ^ c ^ d, 0x6ED9EBA1),
                2 => (b & c | b & d | c & d, 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*w);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (h, v) in self.h.iter_mut().zip([a, b, c, d, e]) {
            *h = h.wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let at = (self.len % 64) as usize;
            let n = data.len().min(64 - at);
            self.buf[at..at + n].copy_from_slice(&data[..n]);
            self.len += n as u64;
            data = &data[n..];
            if at + n == 64 {
                self.block();
            }
        }
    }

    fn finish(mut self) -> [u8; 20] {
        let bits = self.len * 8;
        let pad = 64 - (self.len + 8) as usize % 64;
        let mut end = [0u8; 72];
        end[0] = 0x80;
        end[pad..pad + 8].copy_from_slice(&bits.to_be_bytes());
        self.update(&end[..pad + 8]);
        let mut out = [0; 20];
        for (o, h) in out.chunks_exact_mut(4).zip(self.h) {
            o.copy_from_slice(&h.to_be_bytes());
        }
        out
    }
}

/// HMAC with its two padded keys already hashed in.
#[derive(Clone)]
pub struct Hmac {
    inner: Sha1,
    outer: Sha1,
}

impl Hmac {
    pub fn new(key: &[u8]) -> Hmac {
        let mut k = [0u8; 64];
        if key.len() > 64 {
            let mut h = Sha1::new();
            h.update(key);
            k[..20].copy_from_slice(&h.finish());
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let mut h = Hmac { inner: Sha1::new(), outer: Sha1::new() };
        h.inner.update(&k.map(|b| b ^ 0x36));
        h.outer.update(&k.map(|b| b ^ 0x5C));
        h
    }

    pub fn mac(&self, parts: &[&[u8]]) -> [u8; 20] {
        let mut i = self.inner.clone();
        for p in parts {
            i.update(p);
        }
        let mut o = self.outer.clone();
        o.update(&i.finish());
        o.finish()
    }
}

/// 32 bytes of PBKDF2-HMAC-SHA-1, a few rounds at a time.
#[derive(Clone)]
pub struct Pbkdf2 {
    prf: Hmac,
    u: [[u8; 20]; 2],
    t: [[u8; 20]; 2],
    left: u32,
}

impl Pbkdf2 {
    /// `rounds` is 1 or more.
    pub fn new(password: &[u8], salt: &[u8], rounds: u32) -> Pbkdf2 {
        let prf = Hmac::new(password);
        let u = [1u32, 2].map(|i| prf.mac(&[salt, &i.to_be_bytes()]));
        Pbkdf2 { prf, u, t: u, left: rounds - 1 }
    }

    /// At most `rounds` more; the key once all are done.
    pub fn step(&mut self, rounds: u32) -> Option<[u8; 32]> {
        for _ in 0..rounds.min(self.left) {
            self.left -= 1;
            for (u, t) in self.u.iter_mut().zip(&mut self.t) {
                *u = self.prf.mac(&[&*u]);
                t.iter_mut().zip(u).for_each(|(t, u)| *t ^= *u);
            }
        }
        (self.left == 0).then(|| {
            let mut key = [0; 32];
            key[..20].copy_from_slice(&self.t[0]);
            key[20..].copy_from_slice(&self.t[1][..12]);
            key
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn known_hashes() {
        let h = |d: &[u8]| {
            let mut s = Sha1::new();
            s.update(d);
            hex(&s.finish())
        };
        // FIPS 180.
        assert_eq!(h(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(h(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(h(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(h(&[b'a'; 1_000_000]), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
        // RFC 2202, cases 1, 2 and 6.
        assert_eq!(hex(&Hmac::new(&[0x0B; 20]).mac(&[b"Hi There"])), "b617318655057264e28bc0b6fb378c8ef146be00");
        assert_eq!(hex(&Hmac::new(b"Jefe").mac(&[b"what do ya want ", b"for nothing?"])), "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79");
        assert_eq!(hex(&Hmac::new(&[0xAA; 80]).mac(&[b"Test Using Larger Than Block-Size Key - Hash Key First"])), "aa4ae5e15272d00e95705637ce8a3b55ed402112");
    }

    /// IEEE 802.11, annex J.4.
    #[test]
    fn known_keys_of_networks() {
        let mut k = Pbkdf2::new(b"password", b"IEEE", 4096);
        let mut steps = 0;
        let key = loop {
            steps += 1;
            if let Some(key) = k.step(100) {
                break key;
            }
        };
        assert_eq!(steps, 41);
        assert_eq!(hex(&key), "f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e");
        let key = Pbkdf2::new(b"ThisIsAPassword", b"ThisIsASSID", 4096).step(4096).unwrap();
        assert_eq!(hex(&key), "0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af");
    }
}
