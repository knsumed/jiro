//! AES-CMAC (NIST SP 800-38B, RFC 4493), for Bluetooth's pairing.

use super::aes_gcm::Aes128Gcm;

/// The tag of `parts`, one after the other.
pub fn cmac(key: &[u8; 16], parts: &[&[u8]]) -> [u8; 16] {
    let aes = Aes128Gcm::new(key);
    // Twice a number in GF(2^128), with no branch on it.
    let double = |x: u128| x << 1 ^ (0x87 & (x >> 127).wrapping_neg());
    let k1 = double(u128::from_be_bytes(aes.encrypt(&[0; 16])));
    let (mut state, mut block, mut n) = (0u128, [0u8; 16], 0);
    for &b in parts.iter().copied().flatten() {
        // A full block waits for a byte after it: the last is not like the
        // others.
        if n == 16 {
            state = u128::from_be_bytes(aes.encrypt(&(state ^ u128::from_be_bytes(block)).to_be_bytes()));
            (block, n) = ([0; 16], 0);
        }
        block[n] = b;
        n += 1;
    }
    let mask = if n == 16 {
        k1
    } else {
        block[n] = 0x80;
        double(k1)
    };
    aes.encrypt(&(state ^ u128::from_be_bytes(block) ^ mask).to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4493, section 4 (and the Bluetooth Core specification, volume 3,
    /// part H, D.1).
    #[test]
    fn rfc4493() {
        let hex = |s: &str| -> Vec<u8> { (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect() };
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let m = hex("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
        for (n, tag) in [
            (0, "bb1d6929e95937287fa37d129b756746"),
            (16, "070a16b46b4d4144f79bdd9dd04a287c"),
            (40, "dfa66747de9ae63030ca32611497c827"),
            (64, "51f0bebf7e3b9d92fc49741779363cfe"),
        ] {
            assert_eq!(cmac(&key, &[&m[..n]])[..], hex(tag)[..], "{n}");
            assert_eq!(cmac(&key, &[&m[..n / 3], &[], &m[n / 3..n]])[..], hex(tag)[..], "in parts, {n}");
        }
    }
}
