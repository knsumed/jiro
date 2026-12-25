//! What Wi-Fi does with AES-128: CCM as CCMP has it (RFC 3610: a tag of 8
//! bytes, a nonce of 13), CMAC (RFC 4493) and key wrapping (RFC 3394).

use super::aes_gcm::Aes128;
use super::ct_eq;

/// CCM's tag.
pub const TAG: usize = 8;

/// The CBC-MAC of `aad` (1 to 0xFEFF bytes) and `data`, not yet masked.
fn cbc_mac(aes: &Aes128, nonce: &[u8; 13], aad: &[u8], data: &[u8]) -> [u8; 16] {
    let mut x = [0u8; 16];
    // There is associated data, a tag of 8 bytes, a length of 2.
    x[0] = 0x59;
    x[1..14].copy_from_slice(nonce);
    x[14..].copy_from_slice(&(data.len() as u16).to_be_bytes());
    x = aes.encrypt(&x);
    let len = (aad.len() as u16).to_be_bytes();
    let mut at = 0;
    for b in len.iter().chain(aad) {
        x[at] ^= b;
        at += 1;
        if at == 16 {
            x = aes.encrypt(&x);
            at = 0;
        }
    }
    if at > 0 {
        x = aes.encrypt(&x);
    }
    for part in data.chunks(16) {
        x.iter_mut().zip(part).for_each(|(x, b)| *x ^= b);
        x = aes.encrypt(&x);
    }
    x
}

/// Masks `mac` into the tag and `data`, or the other way round.
fn ctr(aes: &Aes128, nonce: &[u8; 13], mac: [u8; 16], data: &mut [u8]) -> [u8; TAG] {
    let mut c = [0u8; 16];
    c[0] = 1;
    c[1..14].copy_from_slice(nonce);
    let s0 = aes.encrypt(&c);
    for (i, part) in data.chunks_mut(16).enumerate() {
        c[14..].copy_from_slice(&(i as u16 + 1).to_be_bytes());
        part.iter_mut().zip(aes.encrypt(&c)).for_each(|(b, k)| *b ^= k);
    }
    core::array::from_fn(|i| mac[i] ^ s0[i])
}

/// Encrypts `data` (at most 65535 bytes) in place; its tag.
pub fn ccm_seal(aes: &Aes128, nonce: &[u8; 13], aad: &[u8], data: &mut [u8]) -> [u8; TAG] {
    let mac = cbc_mac(aes, nonce, aad, data);
    ctr(aes, nonce, mac, data)
}

/// Decrypts `data` in place. False if the tag is wrong: `data` is then of no
/// use.
#[must_use]
pub fn ccm_open(aes: &Aes128, nonce: &[u8; 13], aad: &[u8], data: &mut [u8], tag: &[u8; TAG]) -> bool {
    if data.len() > 0xFFFF {
        return false;
    }
    let mask = ctr(aes, nonce, [0; 16], data);
    let mac = cbc_mac(aes, nonce, aad, data);
    ct_eq(&core::array::from_fn::<u8, TAG, _>(|i| mac[i] ^ mask[i]), tag)
}

/// AES-CMAC of `parts`, one after the other.
pub fn cmac(aes: &Aes128, parts: &[&[u8]]) -> [u8; 16] {
    let double = |x: u128| x << 1 ^ (x >> 127).wrapping_neg() & 0x87;
    let k1 = double(u128::from_be_bytes(aes.encrypt(&[0; 16])));
    let mut x = [0u8; 16];
    let mut at = 0;
    for b in parts.iter().copied().flatten() {
        // The last block is not known until there is more.
        if at == 16 {
            x = aes.encrypt(&x);
            at = 0;
        }
        x[at] ^= b;
        at += 1;
    }
    let mut last = k1;
    if at < 16 {
        x[at] ^= 0x80;
        last = double(k1);
    }
    x.iter_mut().zip(last.to_be_bytes()).for_each(|(x, k)| *x ^= k);
    aes.encrypt(&x)
}

/// Unwraps `wrapped` into `out`: the length of what was in it, or None if the
/// key is not the one it was wrapped with.
pub fn unwrap(aes: &Aes128, wrapped: &[u8], out: &mut [u8]) -> Option<usize> {
    let n = (wrapped.len() / 8).checked_sub(1)?;
    if n < 2 || wrapped.len() % 8 != 0 || out.len() < 8 * n {
        return None;
    }
    let mut a: [u8; 8] = wrapped[..8].try_into().ok()?;
    out[..8 * n].copy_from_slice(&wrapped[8..]);
    for j in (0..6).rev() {
        for i in (0..n).rev() {
            let t = (n * j + i + 1) as u64;
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&(u64::from_be_bytes(a) ^ t).to_be_bytes());
            b[8..].copy_from_slice(&out[8 * i..8 * i + 8]);
            let b = aes.decrypt(&b);
            a.copy_from_slice(&b[..8]);
            out[8 * i..8 * i + 8].copy_from_slice(&b[8..]);
        }
    }
    ct_eq(&a, &[0xA6; 8]).then_some(8 * n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|c| c.is_ascii_hexdigit()).collect();
        s.chunks(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
    }

    fn aes(s: &str) -> Aes128 {
        Aes128::new(&hex(s).try_into().unwrap())
    }

    /// RFC 3610, packet vector 1.
    #[test]
    fn known_ccm() {
        let aes = aes("C0C1C2C3C4C5C6C7C8C9CACBCCCDCECF");
        let nonce: [u8; 13] = hex("00000003020100A0A1A2A3A4A5").try_into().unwrap();
        let aad = hex("0001020304050607");
        let clear = hex("08090A0B0C0D0E0F101112131415161718191A1B1C1D1E");
        let mut data = clear.clone();
        let tag = ccm_seal(&aes, &nonce, &aad, &mut data);
        assert_eq!(data, hex("588C979A61C663D2F066D0C2C0F989806D5F6B61DAC384"));
        assert_eq!(tag[..], hex("17E8D12CFDF926E0"));
        assert!(ccm_open(&aes, &nonce, &aad, &mut data, &tag));
        assert_eq!(data, clear);
        ccm_seal(&aes, &nonce, &aad, &mut data);
        data[3] ^= 1;
        assert!(!ccm_open(&aes, &nonce, &aad, &mut data, &tag));
    }

    /// RFC 4493, section 4.
    #[test]
    fn known_cmac() {
        let aes = aes("2b7e151628aed2a6abf7158809cf4f3c");
        let m = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411");
        assert_eq!(cmac(&aes, &[])[..], hex("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(cmac(&aes, &[&m[..16]])[..], hex("070a16b46b4d4144f79bdd9dd04a287c"));
        assert_eq!(cmac(&aes, &[&m[..7], &m[7..]])[..], hex("dfa66747de9ae63030ca32611497c827"));
    }

    /// RFC 3394, 4.1.
    #[test]
    fn known_unwrap() {
        let kek = aes("000102030405060708090A0B0C0D0E0F");
        let mut w = hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5");
        let mut out = [0; 64];
        assert_eq!(unwrap(&kek, &w, &mut out), Some(16));
        assert_eq!(out[..16], hex("00112233445566778899AABBCCDDEEFF"));
        w[9] ^= 1;
        assert_eq!(unwrap(&kek, &w, &mut out), None);
        assert_eq!(unwrap(&kek, &w[..23], &mut out), None);
        assert_eq!(unwrap(&kek, &w[..16], &mut out), None);
        assert_eq!(unwrap(&kek, &[], &mut out), None);
    }
}
