//! ChaCha20-Poly1305 (RFC 8439), the AEAD of TLS_CHACHA20_POLY1305_SHA256.
//! Only additions, xors and rotations on secret data (ChaCha20) and
//! fixed-size limb arithmetic (Poly1305): constant time.

use crate::crypto::ct_eq;

/// Encrypts `buf` in place and returns the tag over `aad` and the
/// ciphertext.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], buf: &mut [u8]) -> [u8; 16] {
    xor_stream(key, nonce, buf);
    tag(key, nonce, aad, buf)
}

/// Checks `tag` and, only if it is right, decrypts `buf` in place. When it
/// is wrong `buf` is left as it was.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], buf: &mut [u8], tag: &[u8; 16]) -> bool {
    let want = self::tag(key, nonce, aad, buf);
    if !ct_eq(&want, tag) {
        return false;
    }
    xor_stream(key, nonce, buf);
    true
}

/// The Poly1305 tag of the AEAD: the one-time key is the first half of
/// block 0; the message is aad, ciphertext (each padded to 16 bytes) and
/// both lengths.
fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], cipher: &[u8]) -> [u8; 16] {
    let b0 = block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&b0[..32]);
    let mut mac = Poly1305::new(&otk);
    mac.padded(aad);
    mac.padded(cipher);
    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lens[8..].copy_from_slice(&(cipher.len() as u64).to_le_bytes());
    mac.block(&lens, 1);
    mac.finish()
}

/// Xors `buf` with the key stream, starting at block 1.
fn xor_stream(key: &[u8; 32], nonce: &[u8; 12], buf: &mut [u8]) {
    let mut counter = 1u32;
    for chunk in buf.chunks_mut(64) {
        let ks = block(key, counter, nonce);
        for (b, k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
        counter = counter.wrapping_add(1);
    }
}

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn le64(b: &[u8], i: usize) -> u64 {
    le32(b, i) as u64 | (le32(b, i + 4) as u64) << 32
}

/// The ChaCha20 block function: 64 bytes of key stream.
fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut init = [0u32; 16];
    init[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    for i in 0..8 {
        init[4 + i] = le32(key, 4 * i);
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = le32(nonce, 4 * i);
    }
    let mut s = init;
    for _ in 0..10 {
        quarter(&mut s, 0, 4, 8, 12);
        quarter(&mut s, 1, 5, 9, 13);
        quarter(&mut s, 2, 6, 10, 14);
        quarter(&mut s, 3, 7, 11, 15);
        quarter(&mut s, 0, 5, 10, 15);
        quarter(&mut s, 1, 6, 11, 12);
        quarter(&mut s, 2, 7, 8, 13);
        quarter(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        let w = s[i].wrapping_add(init[i]);
        out[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    out
}

const M44: u64 = (1 << 44) - 1;
const M42: u64 = (1 << 42) - 1;

/// Poly1305 with the accumulator in limbs of 44, 44 and 42 bits.
struct Poly1305 {
    r: [u64; 3],
    /// r1 and r2 times 20: what they become after wrapping past 2^130.
    s: [u64; 2],
    h: [u64; 3],
    pad: [u64; 2],
}

impl Poly1305 {
    fn new(key: &[u8; 32]) -> Poly1305 {
        let t0 = le64(key, 0);
        let t1 = le64(key, 8);
        let r0 = t0 & 0xffc_0fff_ffff;
        let r1 = ((t0 >> 44) | (t1 << 20)) & 0xfff_ffc0_ffff;
        let r2 = (t1 >> 24) & 0x00f_ffff_fc0f;
        Poly1305 {
            r: [r0, r1, r2],
            s: [r1 * 20, r2 * 20],
            h: [0; 3],
            pad: [le64(key, 16), le64(key, 24)],
        }
    }

    /// Adds one 16-byte block (plus 2^128 when `hibit` is 1) and
    /// multiplies by r.
    fn block(&mut self, m: &[u8; 16], hibit: u64) {
        let t0 = le64(m, 0);
        let t1 = le64(m, 8);
        let [r0, r1, r2] = self.r;
        let [s1, s2] = self.s;
        let h0 = (self.h[0] + (t0 & M44)) as u128;
        let h1 = (self.h[1] + (((t0 >> 44) | (t1 << 20)) & M44)) as u128;
        let h2 = (self.h[2] + ((t1 >> 24) | (hibit << 40))) as u128;
        let d0 = h0 * r0 as u128 + h1 * s2 as u128 + h2 * s1 as u128;
        let mut d1 = h0 * r1 as u128 + h1 * r0 as u128 + h2 * s2 as u128;
        let mut d2 = h0 * r2 as u128 + h1 * r1 as u128 + h2 * r0 as u128;
        d1 += d0 >> 44;
        d2 += d1 >> 44;
        let c = (d2 >> 42) as u64;
        let mut h0 = (d0 as u64 & M44) + c * 5;
        let h1 = (d1 as u64 & M44) + (h0 >> 44);
        h0 &= M44;
        self.h = [h0, h1, d2 as u64 & M42];
    }

    /// Adds `data` as whole blocks, the last one padded with zeros (the
    /// AEAD's padding).
    fn padded(&mut self, data: &[u8]) {
        for chunk in data.chunks(16) {
            let mut m = [0u8; 16];
            m[..chunk.len()].copy_from_slice(chunk);
            self.block(&m, 1);
        }
    }

    /// h mod 2^130 - 5, plus s, mod 2^128.
    fn finish(self) -> [u8; 16] {
        let [mut h0, mut h1, mut h2] = self.h;
        // Fully carry h.
        for _ in 0..2 {
            h1 += h0 >> 44;
            h0 &= M44;
            h2 += h1 >> 44;
            h1 &= M44;
            h0 += (h2 >> 42) * 5;
            h2 &= M42;
        }
        h1 += h0 >> 44;
        h0 &= M44;
        // g = h + 5 - 2^130: when it does not go negative, h >= p and g is
        // the reduced value.
        let mut g0 = h0 + 5;
        let mut g1 = h1 + (g0 >> 44);
        g0 &= M44;
        let mut g2 = (h2 + (g1 >> 44)).wrapping_sub(1 << 42);
        g1 &= M44;
        let keep_g = (g2 >> 63).wrapping_sub(1);
        g0 &= keep_g;
        g1 &= keep_g;
        g2 &= keep_g;
        h0 = (h0 & !keep_g) | g0;
        h1 = (h1 & !keep_g) | g1;
        h2 = (h2 & !keep_g) | g2;
        // Add s.
        let [t0, t1] = self.pad;
        h0 += t0 & M44;
        h1 += (((t0 >> 44) | (t1 << 20)) & M44) + (h0 >> 44);
        h0 &= M44;
        h2 += ((t1 >> 24) & M42) + (h1 >> 44);
        h1 &= M44;
        h2 &= M42;
        let lo = h0 | (h1 << 44);
        let hi = (h1 >> 20) | (h2 << 24);
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&lo.to_le_bytes());
        out[8..].copy_from_slice(&hi.to_le_bytes());
        out
    }
}

/// Plain Poly1305 (RFC 8439 2.5), for the tests: the last partial block
/// gets a 1 byte after it instead of the 2^128 bit.
#[cfg(test)]
fn poly1305(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let mut mac = Poly1305::new(key);
    for chunk in msg.chunks(16) {
        let mut m = [0u8; 16];
        m[..chunk.len()].copy_from_slice(chunk);
        if chunk.len() == 16 {
            mac.block(&m, 1);
        } else {
            m[chunk.len()] = 1;
            mac.block(&m, 0);
        }
    }
    mac.finish()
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

    fn arr<const N: usize>(s: &str) -> [u8; N] {
        hex(s).try_into().unwrap()
    }

    // RFC 8439 2.8.2.
    const KEY: &str = "808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f";
    const NONCE: &str = "070000004041424344454647";
    const AAD: &str = "50515253c0c1c2c3c4c5c6c7";
    const PLAIN: &[u8] = b"Ladies and Gentlemen of the class of '99: If I could offer you \
only one tip for the future, sunscreen would be it.";
    const CIPHER: &str = "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
        3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
        92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
        3ff4def08e4b7a9de576d26586cec64b6116";
    const TAG: &str = "1ae10b594f09e26a7e902ecbd0600691";

    #[test]
    fn rfc8439_2_3_2_block() {
        let key: [u8; 32] = core::array::from_fn(|i| i as u8);
        let out = block(&key, 1, &arr("000000090000004a00000000"));
        assert_eq!(
            out.to_vec(),
            hex(
                "10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4e\
                 d2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e"
            )
        );
    }

    #[test]
    fn rfc8439_2_5_2_poly1305() {
        let key = arr("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b");
        let tag = poly1305(&key, b"Cryptographic Forum Research Group");
        assert_eq!(tag.to_vec(), hex("a8061dc1305136c6c22b8baf0c0127a9"));
    }

    #[test]
    fn poly1305_edges() {
        // An empty message gives s.
        let key: [u8; 32] = core::array::from_fn(|i| (i * 7 + 1) as u8);
        assert_eq!(poly1305(&key, &[]).to_vec(), key[16..].to_vec());
        // RFC 8439 A.3 vectors 5 to 9: the final reductions.
        let mut r2 = [0u8; 32];
        r2[0] = 2;
        assert_eq!(
            poly1305(&r2, &[0xff; 16]),
            arr("03000000000000000000000000000000")
        );
        let mut r2s = [0xffu8; 32];
        r2s[..16].copy_from_slice(&r2[..16]);
        let mut two = [0u8; 16];
        two[0] = 2;
        assert_eq!(
            poly1305(&r2s, &two),
            arr("03000000000000000000000000000000")
        );
        let mut r1 = [0u8; 32];
        r1[0] = 1;
        let m7 = hex("ffffffffffffffffffffffffffffffff\
                      f0ffffffffffffffffffffffffffffff\
                      11000000000000000000000000000000");
        assert_eq!(poly1305(&r1, &m7), arr("05000000000000000000000000000000"));
        let m8 = hex("ffffffffffffffffffffffffffffffff\
                      fbfefefefefefefefefefefefefefefe\
                      01010101010101010101010101010101");
        assert_eq!(poly1305(&r1, &m8), [0; 16]);
        let m9 = hex("fdffffffffffffffffffffffffffffff");
        assert_eq!(poly1305(&r2, &m9), arr("faffffffffffffffffffffffffffffff"));
    }

    #[test]
    fn rfc8439_2_8_2_seal_open() {
        let (key, nonce, aad) = (arr(KEY), arr(NONCE), hex(AAD));
        let mut buf = PLAIN.to_vec();
        let tag = seal(&key, &nonce, &aad, &mut buf);
        assert_eq!(buf, hex(CIPHER));
        assert_eq!(tag.to_vec(), hex(TAG));
        assert!(open(&key, &nonce, &aad, &mut buf, &tag));
        assert_eq!(buf, PLAIN);
    }

    #[test]
    fn rfc8439_a5_open() {
        let key = arr("1c9240a5eb55d38af333888604f6b5f0473917c1402b80099dca5cbc207075c0");
        let nonce = arr("000000000102030405060708");
        let aad = hex("f33388860000000000004e91");
        let tag = arr("eead9d67890cbb22392336fea1851f38");
        let mut buf = hex(
            "64a0861575861af460f062c79be643bd5e805cfd345cf389f108670ac76c8cb2\
             4c6cfc18755d43eea09ee94e382d26b0bdb7b73c321b0100d4f03b7f355894cf\
             332f830e710b97ce98c8a84abd0b948114ad176e008d33bd60f982b1ff37c855\
             9797a06ef4f0ef61c186324e2b3506383606907b6a7c02b0f9f6157b53c867e4\
             b9166c767b804d46a59b5216cde7a4e99040c5a40433225ee282a1b0a06c523e\
             af4534d7f83fa1155b0047718cbc546a0d072b04b3564eea1b422273f548271a\
             0bb2316053fa76991955ebd63159434ecebb4e466dae5a1073a6727627097a10\
             49e617d91d361094fa68f0ff77987130305beaba2eda04df997b714d6c6f2c29\
             a6ad5cb4022b02709b",
        );
        assert!(open(&key, &nonce, &aad, &mut buf, &tag));
        let want = hex(
            "496e7465726e65742d4472616674732061726520647261667420646f63756d65\
             6e74732076616c696420666f722061206d6178696d756d206f6620736978206d\
             6f6e74687320616e64206d617920626520757064617465642c207265706c6163\
             65642c206f72206f62736f6c65746564206279206f7468657220646f63756d65\
             6e747320617420616e792074696d652e20497420697320696e617070726f7072\
             6961746520746f2075736520496e7465726e65742d4472616674732061732072\
             65666572656e6365206d6174657269616c206f7220746f206369746520746865\
             6d206f74686572207468616e206173202fe2809c776f726b20696e2070726f67\
             726573732e2fe2809d",
        );
        assert_eq!(buf, want);
    }

    #[test]
    fn flipped_bits_fail() {
        let (key, nonce, aad) = (arr(KEY), arr(NONCE), hex(AAD));
        let cipher = hex(CIPHER);
        let tag: [u8; 16] = arr(TAG);
        for bit in 0..cipher.len() * 8 {
            let mut buf = cipher.clone();
            buf[bit / 8] ^= 1 << (bit % 8);
            let before = buf.clone();
            assert!(!open(&key, &nonce, &aad, &mut buf, &tag));
            assert_eq!(buf, before);
        }
        for bit in 0..aad.len() * 8 {
            let mut a = aad.clone();
            a[bit / 8] ^= 1 << (bit % 8);
            let mut buf = cipher.clone();
            assert!(!open(&key, &nonce, &a, &mut buf, &tag));
            assert_eq!(buf, cipher);
        }
        for bit in 0..128 {
            let mut t = tag;
            t[bit / 8] ^= 1 << (bit % 8);
            let mut buf = cipher.clone();
            assert!(!open(&key, &nonce, &aad, &mut buf, &t));
            assert_eq!(buf, cipher);
        }
    }

    #[test]
    fn lengths_round_trip() {
        // Every length around the block sizes, empty AAD and buffer included.
        let key = [7u8; 32];
        let nonce = [9u8; 12];
        for n in [0, 1, 15, 16, 17, 63, 64, 65, 127, 128, 129, 1000] {
            for a in [0, 1, 16, 17] {
                let plain: Vec<u8> = (0..n).map(|i| i as u8).collect();
                let aad = vec![0x5a; a];
                let mut buf = plain.clone();
                let tag = seal(&key, &nonce, &aad, &mut buf);
                assert!(n == 0 || buf != plain);
                assert!(open(&key, &nonce, &aad, &mut buf, &tag));
                assert_eq!(buf, plain);
            }
        }
    }

    #[test]
    fn speed() {
        let key = [1u8; 32];
        let nonce = [2u8; 12];
        let mut buf = vec![0u8; 1 << 20];
        let t = std::time::Instant::now();
        let tag = seal(&key, &nonce, &[], &mut buf);
        let dt = t.elapsed().as_secs_f64();
        assert!(open(&key, &nonce, &[], &mut buf, &tag));
        println!("chacha20-poly1305 seal: {:.1} MB/s", 1.0 / dt);
    }
}
