//! The functions of LE pairing (Core specification, volume 3, part H, 2.2),
//! with numbers high byte first as they are written there.

use crate::crypto::aes_gcm::Aes128;
use crate::crypto::aes_modes;

pub type Key = [u8; 16];

fn e(k: &Key, block: u128) -> u128 {
    u128::from_be_bytes(Aes128::new(k).encrypt(&block.to_be_bytes()))
}

fn cmac(k: &Key, parts: &[&[u8]]) -> Key {
    aes_modes::cmac(&Aes128::new(k), parts)
}

/// Whether the resolvable address `addr` (low byte first) is made from the
/// identity key `irk`.
pub fn resolves(irk: &Key, addr: &[u8; 6]) -> bool {
    let random = u32::from_be_bytes([0, addr[5], addr[4], addr[3]]);
    let hash = u32::from_be_bytes([0, addr[2], addr[1], addr[0]]);
    e(irk, random as u128) as u32 & 0xFF_FFFF == hash
}

/// Legacy pairing's confirm value. `pres` and `preq`: the pairing response
/// and request; `ia` and `ra`: the addresses of who asks and who answers,
/// each with its type before it.
pub fn c1(k: &Key, r: &Key, pres: &[u8; 7], preq: &[u8; 7], ia: &[u8; 7], ra: &[u8; 7]) -> Key {
    let number = |parts: &[&[u8]]| parts.iter().copied().flatten().fold(0u128, |v, &b| v << 8 | b as u128);
    let p1 = number(&[pres, preq, &ra[..1], &ia[..1]]);
    let p2 = number(&[&ia[1..], &ra[1..]]);
    e(k, e(k, u128::from_be_bytes(*r) ^ p1) ^ p2).to_be_bytes()
}

/// Legacy pairing's first key, from both random numbers: the answerer's
/// first.
pub fn s1(k: &Key, r1: &Key, r2: &Key) -> Key {
    let low = |r: &Key| u128::from_be_bytes(*r) & u64::MAX as u128;
    e(k, low(r1) << 64 | low(r2)).to_be_bytes()
}

/// Secure connections' confirm value.
pub fn f4(u: &[u8; 32], v: &[u8; 32], x: &Key, z: u8) -> Key {
    cmac(x, &[u, v, &[z]])
}

/// The key of the check values, and the long term key.
pub fn f5(secret: &[u8; 32], n1: &Key, n2: &Key, a1: &[u8; 7], a2: &[u8; 7]) -> (Key, Key) {
    const SALT: Key = [0x6C, 0x88, 0x83, 0x91, 0xAA, 0xF5, 0xA5, 0x38, 0x60, 0x37, 0x0B, 0xDB, 0x5A, 0x60, 0x83, 0xBE];
    let t = cmac(&SALT, &[secret]);
    let part = |counter: u8| cmac(&t, &[&[counter], b"btle", n1, n2, a1, a2, &[1, 0]]);
    (part(0), part(1))
}

/// The check value. `io`: the features of who makes it.
pub fn f6(w: &Key, n1: &Key, n2: &Key, r: &Key, io: &[u8; 3], a1: &[u8; 7], a2: &[u8; 7]) -> Key {
    cmac(w, &[n1, n2, r, io, a1, a2])
}

/// The six digits both screens show.
pub fn g2(u: &[u8; 32], v: &[u8; 32], x: &Key, y: &Key) -> u32 {
    let m = cmac(x, &[u, v, y]);
    u32::from_be_bytes([m[12], m[13], m[14], m[15]]) % 1_000_000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(s: &str) -> [u8; N] {
        let s: String = s.split_whitespace().collect();
        assert_eq!(s.len(), 2 * N);
        core::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    const U: &str = "20b003d2 f297be2c 5e2c83a7 e9f9a5b9 eff49111 acf4fddb cc030148 0e359de6";
    const V: &str = "55188b3d 32f6bb9a 900afcfb eed4e72a 59cb9ac2 f19d7cfb 6b4fdd49 f47fc5fd";
    const N1: &str = "d5cb8454 d177733e ffffb2ec 712baeab";
    const N2: &str = "a6e8e7cc 25a75f6e 216583f7 ff3dc4cf";

    /// Volume 3, part H, 2.2.3 and 2.2.4.
    #[test]
    fn legacy_samples() {
        let r = hex("5783D521 56AD6F0E 6388274E C6702EE0");
        let c = c1(&[0; 16], &r, &hex("05000800000302"), &hex("07071000000101"), &hex("01A1A2A3A4A5A6"), &hex("00B1B2B3B4B5B6"));
        assert_eq!(c, hex("1e1e3fef 878988ea d2a74dc5 bef13b86"));
        let k = s1(&[0; 16], &hex("000F0E0D 0C0B0A09 11223344 55667788"), &hex("01020304 05060708 99AABBCC DDEEFF00"));
        assert_eq!(k, hex("9a1fe1f0 e8b0f49b 5b4216ae 796da062"));
    }

    /// Volume 3, part H, appendix D.
    #[test]
    fn secure_connections_samples() {
        assert_eq!(f4(&hex(U), &hex(V), &hex(N1), 0), hex("f2c916f1 07a9bd1c f1eda1be a974872d"));
        let (a1, a2) = (hex("00561237 37bfce"), hex("00a71370 2dcfc1"));
        let secret = hex("ec0234a3 57c8ad05 341010a6 0a397d9b 99796b13 b4f866f1 868d34f3 73bfa698");
        let (mac, ltk) = f5(&secret, &hex(N1), &hex(N2), &a1, &a2);
        assert_eq!(mac, hex("2965f176 a1084a02 fd3f6a20 ce636e20"));
        assert_eq!(ltk, hex("69867911 69d7cd23 980522b5 94750a38"));
        let check = f6(&mac, &hex(N1), &hex(N2), &hex("12a3343b b453bb54 08da42d2 0c2d0fc8"), &hex("010102"), &a1, &a2);
        assert_eq!(check, hex("e3c47398 9cd0e8c5 d26c0b09 da958f61"));
        assert_eq!(g2(&hex(U), &hex(V), &hex(N1), &hex(N2)), 0x2f9ed5ba % 1_000_000);
    }

    #[test]
    fn identity_samples() {
        let irk = hex("ec0234a3 57c8ad05 341010a6 0a397d9b");
        assert!(resolves(&irk, &[0xAA, 0xFB, 0x0D, 0x94, 0x81, 0x70]));
        assert!(!resolves(&irk, &[0xAB, 0xFB, 0x0D, 0x94, 0x81, 0x70]));
    }
}
