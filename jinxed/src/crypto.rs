//! Cryptography for TLS, Bluetooth and Wi-Fi, written for arcane (no crates): hashes, HKDF,
//! authenticated encryption, X25519 and signature checks. Everything that
//! touches a secret runs in constant time; signature checks only see public
//! data.

pub mod aes_gcm;
pub mod aes_modes;
pub mod bigint;
pub mod chacha20poly1305;
pub mod ecdsa;
pub mod hkdf;
pub mod p256;
pub mod rsa;
pub mod sha1;
pub mod sha512;
pub mod x25519;

/// A hash for signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

/// Zeroes a secret so that it does not stay in memory (volatile writes the
/// compiler cannot drop because nothing reads them later).
pub fn wipe(b: &mut [u8]) {
    for x in b.iter_mut() {
        // SAFETY: a valid, aligned &mut u8.
        unsafe { core::ptr::write_volatile(x, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// True if `a` and `b` are equal, in a time that depends only on their
/// lengths.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b) {
        d |= x ^ y;
    }
    // Keeps the compiler from stopping at the first difference.
    core::hint::black_box(d) == 0
}

impl Hash {
    /// Hashes `data` into the start of `out`; returns the digest length.
    pub fn digest(self, data: &[u8], out: &mut [u8; 64]) -> usize {
        match self {
            Hash::Sha256 => out[..32].copy_from_slice(&crate::sha256::digest(data)),
            Hash::Sha384 => {
                let mut h = sha512::Sha384::new();
                h.update(data);
                out[..48].copy_from_slice(&h.finish());
            }
            Hash::Sha512 => {
                let mut h = sha512::Sha512::new();
                h.update(data);
                *out = h.finish();
            }
        }
        self.len()
    }

    /// The digest length in bytes: 32, 48 or 64.
    pub fn len(self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }
}
