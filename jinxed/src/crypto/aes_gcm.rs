//! AES-128-GCM (FIPS 197, NIST SP 800-38D), the AEAD of
//! TLS_AES_128_GCM_SHA256.
//!
//! Constant time, with no tables: the AES S-box is computed (inversion in
//! GF(2^8) then the affine map) on all 16 bytes of the state at once, each
//! byte a lane of a u128; GHASH multiplies bit by bit with masks.
//!
//! The AES state is a u128 holding the 16 bytes in little-endian order:
//! byte `4c + r` (column c, row r) is bits `8(4c + r)` to `8(4c + r) + 7`.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::crypto::ct_eq;

/// Whether the processor's own AES instructions are used.
static FAST: AtomicBool = AtomicBool::new(false);

/// Uses them if there are. To be called once SSE works (CR0 and CR4).
pub fn use_cpu() {
    FAST.store(core::arch::x86_64::__cpuid(1).ecx & 1 << 25 != 0, Ordering::Relaxed);
}

/// The round keys of an AES-128 key.
#[derive(Clone)]
pub struct Aes128 {
    rk: [u128; 11],
}

impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Aes128 {
        Aes128 { rk: expand(key) }
    }

    /// AES-128 on one block.
    pub fn encrypt(&self, block: &[u8; 16]) -> [u8; 16] {
        if FAST.load(Ordering::Relaxed) {
            return self.encrypt_fast(block);
        }
        let mut s = u128::from_le_bytes(*block) ^ self.rk[0];
        for rk in &self.rk[1..10] {
            s = mix_columns(shift_rows(sub_bytes(s))) ^ rk;
        }
        (shift_rows(sub_bytes(s)) ^ self.rk[10]).to_le_bytes()
    }

    /// The same with the processor's instructions. jinxed is built without
    /// SSE, whose registers are the program's: the one used is put back.
    fn encrypt_fast(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut out = [0u8; 16];
        let mut kept = [0u8; 16];
        // SAFETY: only with the instructions (`use_cpu`); the memory is the
        // arrays'.
        unsafe {
            core::arch::asm!(
                "movups [{kept}], xmm0",
                "movups xmm0, [{block}]",
                "pxor xmm0, [{rk}]",
                "aesenc xmm0, [{rk} + 16]",
                "aesenc xmm0, [{rk} + 32]",
                "aesenc xmm0, [{rk} + 48]",
                "aesenc xmm0, [{rk} + 64]",
                "aesenc xmm0, [{rk} + 80]",
                "aesenc xmm0, [{rk} + 96]",
                "aesenc xmm0, [{rk} + 112]",
                "aesenc xmm0, [{rk} + 128]",
                "aesenc xmm0, [{rk} + 144]",
                "aesenclast xmm0, [{rk} + 160]",
                "movups [{out}], xmm0",
                "movups xmm0, [{kept}]",
                kept = in(reg) kept.as_mut_ptr(),
                block = in(reg) block.as_ptr(),
                rk = in(reg) self.rk.as_ptr(),
                out = in(reg) out.as_mut_ptr(),
                options(nostack, preserves_flags),
            );
        }
        out
    }

    /// The way back, for key wrapping.
    pub fn decrypt(&self, block: &[u8; 16]) -> [u8; 16] {
        let mut s = u128::from_le_bytes(*block) ^ self.rk[10];
        for rk in self.rk[1..10].iter().rev() {
            let t = inv_sub_bytes(inv_shift_rows(s)) ^ rk;
            // MixColumns three times over undoes it: its fourth power is 1.
            s = mix_columns(mix_columns(mix_columns(t)));
        }
        (inv_sub_bytes(inv_shift_rows(s)) ^ self.rk[0]).to_le_bytes()
    }
}

impl Drop for Aes128 {
    fn drop(&mut self) {
        for rk in &mut self.rk {
            // SAFETY: a valid, aligned &mut u128.
            unsafe { core::ptr::write_volatile(rk, 0) };
        }
    }
}

/// AES-128 and the GHASH key for one AES-128-GCM key.
pub struct Aes128Gcm {
    aes: Aes128,
    /// E(K, 0^128) as a big-endian number: bit 127 is GCM's bit 0.
    h: u128,
}

impl Aes128Gcm {
    pub fn new(key: &[u8; 16]) -> Aes128Gcm {
        let mut g = Aes128Gcm {
            aes: Aes128::new(key),
            h: 0,
        };
        g.h = u128::from_be_bytes(g.aes.encrypt(&[0; 16]));
        g
    }

    /// Encrypts `buf` in place and returns the tag over `aad` and the
    /// ciphertext.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut [u8]) -> [u8; 16] {
        self.ctr(nonce, buf);
        self.tag(nonce, aad, buf)
    }

    /// Checks `tag` and, only if it is right, decrypts `buf` in place. When
    /// it is wrong `buf` is left as it was.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut [u8], tag: &[u8; 16]) -> bool {
        if !ct_eq(&self.tag(nonce, aad, buf), tag) {
            return false;
        }
        self.ctr(nonce, buf);
        true
    }

    /// GHASH of aad and ciphertext, masked with E(K, J0).
    fn tag(&self, nonce: &[u8; 12], aad: &[u8], cipher: &[u8]) -> [u8; 16] {
        let mut y = 0u128;
        for data in [aad, cipher] {
            for chunk in data.chunks(16) {
                let mut b = [0u8; 16];
                b[..chunk.len()].copy_from_slice(chunk);
                y = gf_mul(y ^ u128::from_be_bytes(b), self.h);
            }
        }
        let bits = |n: usize| (n as u64).wrapping_mul(8) as u128;
        y = gf_mul(y ^ (bits(aad.len()) << 64) ^ bits(cipher.len()), self.h);
        let mask = u128::from_be_bytes(self.aes.encrypt(&counter(nonce, 1)));
        (y ^ mask).to_be_bytes()
    }

    /// Xors `buf` with E(K, J0 + 1), E(K, J0 + 2), ...
    fn ctr(&self, nonce: &[u8; 12], buf: &mut [u8]) {
        let mut n = 2u32;
        for chunk in buf.chunks_mut(16) {
            let ks = self.aes.encrypt(&counter(nonce, n));
            for (b, k) in chunk.iter_mut().zip(ks.iter()) {
                *b ^= k;
            }
            n = n.wrapping_add(1);
        }
    }
}

/// The counter block: the nonce then `n` big-endian.
fn counter(nonce: &[u8; 12], n: u32) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..12].copy_from_slice(nonce);
    b[12..].copy_from_slice(&n.to_be_bytes());
    b
}

/// The AES-128 key schedule (FIPS 197 5.2), one u128 per round key.
fn expand(key: &[u8; 16]) -> [u128; 11] {
    const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];
    let mut rk = [0u128; 11];
    rk[0] = u128::from_le_bytes(*key);
    for i in 1..11 {
        let p = rk[i - 1];
        let w = |j: u32| (p >> (32 * j)) as u32;
        // RotWord then SubWord on the last word; its first byte is the
        // low one.
        let rot = w(3).rotate_right(8);
        let t = sub_bytes(rot as u128) as u32 ^ RCON[i - 1] as u32;
        let w0 = w(0) ^ t;
        let w1 = w(1) ^ w0;
        let w2 = w(2) ^ w1;
        let w3 = w(3) ^ w2;
        rk[i] = w0 as u128 | (w1 as u128) << 32 | (w2 as u128) << 64 | (w3 as u128) << 96;
    }
    rk
}

/// 0x01 in every byte.
const LO: u128 = 0x0101_0101_0101_0101_0101_0101_0101_0101;

/// 0xff in each byte whose low bit is set in `bits` (bits only in bit 0
/// of each byte).
fn spread(bits: u128) -> u128 {
    (bits << 8).wrapping_sub(bits)
}

/// Each byte times x in GF(2^8).
fn xtime(a: u128) -> u128 {
    let hi = (a >> 7) & LO;
    ((a & (LO * 0x7f)) << 1) ^ hi ^ (hi << 1) ^ (hi << 3) ^ (hi << 4)
}

/// Bytewise product in GF(2^8), with no branch and no table.
fn gmul(mut a: u128, b: u128) -> u128 {
    let mut r = 0;
    for i in 0..8 {
        r ^= a & spread((b >> i) & LO);
        a = xtime(a);
    }
    r
}

/// Bytewise square in GF(2^8). Squaring is linear: bit i of a goes to
/// x^(2i), which for i >= 4 is reduced to the constant below.
fn square(a: u128) -> u128 {
    const HIGH: [u128; 4] = [0x1b, 0x6c, 0xab, 0x9a]; // x^8, x^10, x^12, x^14
    let mut r = 0;
    for (i, high) in HIGH.iter().enumerate() {
        r ^= ((a >> i) & LO) << (2 * i);
        r ^= spread((a >> (i + 4)) & LO) & (LO * high);
    }
    r
}

/// Bytewise x^254: the inverse in GF(2^8), with 0 going to 0.
fn invert(x: u128) -> u128 {
    let x2 = square(x);
    let x3 = gmul(x2, x);
    let x6 = square(x3);
    let x12 = square(x6);
    let x15 = gmul(x12, x3);
    let x30 = square(x15);
    let x60 = square(x30);
    let x120 = square(x60);
    let x240 = square(x120);
    let x252 = gmul(x240, x12);
    gmul(x252, x2)
}

/// Each byte rotated left by `n` bits.
fn rotl(b: u128, n: u32) -> u128 {
    let hi = LO * ((0xff << n) & 0xff);
    ((b << n) & hi) | ((b >> (8 - n)) & !hi)
}

/// The AES S-box on every byte.
fn sub_bytes(x: u128) -> u128 {
    let b = invert(x);
    b ^ rotl(b, 1) ^ rotl(b, 2) ^ rotl(b, 3) ^ rotl(b, 4) ^ (LO * 0x63)
}

/// The S-box backwards: the affine map undone, then the inverse.
fn inv_sub_bytes(x: u128) -> u128 {
    invert(rotl(x, 1) ^ rotl(x, 3) ^ rotl(x, 6) ^ (LO * 0x05))
}

/// Row r moves r columns to the right: three times to the left.
fn inv_shift_rows(s: u128) -> u128 {
    shift_rows(shift_rows(shift_rows(s)))
}

/// Row r moves r columns to the left.
fn shift_rows(s: u128) -> u128 {
    let a = s.to_le_bytes();
    let mut o = [0u8; 16];
    for c in 0..4 {
        for r in 0..4 {
            o[4 * c + r] = a[4 * ((c + r) % 4) + r];
        }
    }
    u128::from_le_bytes(o)
}

/// Every column rotated up by `n` bytes (row r gets row r + n).
fn rot_col(s: u128, n: u32) -> u128 {
    let keep = 0x0000_0000_ffff_ffffu128 >> (8 * n);
    let low = (keep << 32 | keep) << 64 | (keep << 32 | keep);
    ((s >> (8 * n)) & low) | ((s << (32 - 8 * n)) & !low)
}

/// MixColumns: b_r = a_r ^ t ^ 2(a_r ^ a_{r+1}), t the xor of the column.
fn mix_columns(s: u128) -> u128 {
    let s1 = rot_col(s, 1);
    let t = s ^ s1 ^ rot_col(s, 2) ^ rot_col(s, 3);
    s ^ t ^ xtime(s ^ s1)
}

/// x times y in GCM's GF(2^128), one bit of x at a time, with masks.
fn gf_mul(x: u128, y: u128) -> u128 {
    const R: u128 = 0xe1 << 120;
    let mut z = 0u128;
    let mut v = y;
    for i in (0..128).rev() {
        z ^= v & 0u128.wrapping_sub((x >> i) & 1);
        v = (v >> 1) ^ (R & 0u128.wrapping_sub(v & 1));
    }
    z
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

    #[test]
    fn square_is_gmul() {
        for a in 0..=255u8 {
            let x = u128::from_le_bytes([a; 16]);
            assert_eq!(square(x), gmul(x, x), "{:#x}", a);
        }
    }

    #[test]
    fn sbox() {
        // A few S-box entries from FIPS 197 figure 7, all 16 lanes at once.
        for (i, o) in [
            (0x00, 0x63),
            (0x01, 0x7c),
            (0x53, 0xed),
            (0x10, 0xca),
            (0xff, 0x16),
        ] {
            let x = u128::from_le_bytes([i; 16]);
            assert_eq!(sub_bytes(x), u128::from_le_bytes([o; 16]), "S({:#x})", i);
        }
        // Different lanes do not mix.
        let x = u128::from_le_bytes(core::array::from_fn(|i| i as u8 * 17));
        let y = sub_bytes(x).to_le_bytes();
        for (i, &yi) in y.iter().enumerate() {
            assert_eq!(yi, sub_bytes(u128::from(i as u8 * 17)) as u8);
        }
    }

    #[test]
    fn the_cpu_and_the_way_back_agree() {
        for i in 0..50u8 {
            let aes = Aes128::new(&core::array::from_fn(|j| i.wrapping_mul(37).wrapping_add(j as u8 * 11)));
            let b = core::array::from_fn(|j| (i ^ j as u8).wrapping_mul(91));
            let c = aes.encrypt(&b);
            assert_eq!(aes.decrypt(&c), b);
            if std::arch::is_x86_feature_detected!("aes") {
                assert_eq!(aes.encrypt_fast(&b), c);
            }
        }
    }

    #[test]
    fn fips197_c1() {
        let aes = Aes128Gcm::new(&arr("000102030405060708090a0b0c0d0e0f"));
        let out = aes.aes.encrypt(&arr("00112233445566778899aabbccddeeff"));
        assert_eq!(out, arr::<16>("69c4e0d86a7b0430d8cdb78070b4c55a"));
    }

    fn case(key: &str, iv: &str, plain: &str, aad: &str, cipher: &str, tag: &str) {
        let g = Aes128Gcm::new(&arr(key));
        let nonce = arr(iv);
        let aad = hex(aad);
        let mut buf = hex(plain);
        let t = g.seal(&nonce, &aad, &mut buf);
        assert_eq!(buf, hex(cipher));
        assert_eq!(t, arr::<16>(tag));
        assert!(g.open(&nonce, &aad, &mut buf, &t));
        assert_eq!(buf, hex(plain));
    }

    const K3: &str = "feffe9928665731c6d6a8f9467308308";
    const IV3: &str = "cafebabefacedbaddecaf888";
    const P3: &str = "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
        1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255";
    const C3: &str = "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e\
        21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985";
    const A4: &str = "feedfacedeadbeeffeedfacedeadbeefabaddad2";
    const T4: &str = "5bc94fbc3221a5db94fae95ae7121a47";

    #[test]
    fn gcm_test_case_1() {
        let z = "00000000000000000000000000000000";
        case(z, &z[..24], "", "", "", "58e2fccefa7e3061367f1d57a4e7455a");
    }

    #[test]
    fn gcm_test_case_2() {
        let z = "00000000000000000000000000000000";
        case(
            z,
            &z[..24],
            z,
            "",
            "0388dace60b6a392f328c2b971b2fe78",
            "ab6e47d42cec13bdf53a67b21257bddf",
        );
    }

    #[test]
    fn gcm_test_case_3() {
        case(K3, IV3, P3, "", C3, "4d5c2af327cd64a62cf35abd2ba6fab4");
    }

    #[test]
    fn gcm_test_case_4() {
        // The plain and cipher texts of case 3 without their last 4 bytes.
        let p4 = &hex(P3)[..60];
        let c4 = &hex(C3)[..60];
        let h = |b: &[u8]| b.iter().map(|x| format!("{:02x}", x)).collect::<String>();
        case(K3, IV3, &h(p4), A4, &h(c4), T4);
    }

    #[test]
    fn round_trip_1000() {
        let g = Aes128Gcm::new(&[0x42; 16]);
        let nonce = [0x24; 12];
        let plain: Vec<u8> = (0..1000u32).map(|i| (i * 31 + 7) as u8).collect();
        let mut buf = plain.clone();
        let tag = g.seal(&nonce, b"header", &mut buf);
        assert!(buf != plain);
        assert!(g.open(&nonce, b"header", &mut buf, &tag));
        assert!(buf == plain);
    }

    #[test]
    fn lengths_round_trip() {
        let g = Aes128Gcm::new(&[3; 16]);
        let nonce = [4u8; 12];
        for n in [0, 1, 15, 16, 17, 31, 32, 33, 100] {
            for a in [0, 1, 15, 16, 17] {
                let plain: Vec<u8> = (0..n).map(|i| i as u8).collect();
                let aad = vec![0xa5; a];
                let mut buf = plain.clone();
                let tag = g.seal(&nonce, &aad, &mut buf);
                assert!(n == 0 || buf != plain);
                assert!(g.open(&nonce, &aad, &mut buf, &tag));
                assert_eq!(buf, plain);
            }
        }
    }

    #[test]
    fn flipped_bits_fail() {
        let g = Aes128Gcm::new(&arr(K3));
        let nonce = arr(IV3);
        let aad = hex(A4);
        let cipher = hex(C3)[..60].to_vec();
        let tag: [u8; 16] = arr(T4);
        let mut ok = cipher.clone();
        assert!(g.open(&nonce, &aad, &mut ok, &tag));
        for bit in 0..cipher.len() * 8 {
            let mut buf = cipher.clone();
            buf[bit / 8] ^= 1 << (bit % 8);
            let before = buf.clone();
            assert!(!g.open(&nonce, &aad, &mut buf, &tag));
            assert_eq!(buf, before);
        }
        for bit in 0..aad.len() * 8 {
            let mut a = aad.clone();
            a[bit / 8] ^= 1 << (bit % 8);
            let mut buf = cipher.clone();
            assert!(!g.open(&nonce, &a, &mut buf, &tag));
            assert_eq!(buf, cipher);
        }
        for bit in 0..128 {
            let mut t = tag;
            t[bit / 8] ^= 1 << (bit % 8);
            let mut buf = cipher.clone();
            assert!(!g.open(&nonce, &aad, &mut buf, &t));
            assert_eq!(buf, cipher);
        }
    }

    #[test]
    fn speed() {
        let g = Aes128Gcm::new(&[1; 16]);
        let nonce = [2u8; 12];
        let mut buf = vec![0u8; 1 << 18];
        let t = std::time::Instant::now();
        let tag = g.seal(&nonce, &[], &mut buf);
        let dt = t.elapsed().as_secs_f64();
        assert!(g.open(&nonce, &[], &mut buf, &tag));
        println!("aes-128-gcm seal: {:.2} MB/s", 0.25 / dt);
    }
}
