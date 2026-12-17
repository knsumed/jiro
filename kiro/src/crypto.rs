//! Cryptography for TLS, written for jiro (no crates): hashes, HKDF,
//! authenticated encryption, X25519 and signature checks. Everything that
//! touches a secret runs in constant time; signature checks only see public
//! data.

pub mod aes_gcm;
pub mod bigint;
pub mod chacha20poly1305;
pub mod ecdsa;
pub mod hkdf;
pub mod rsa;
pub mod sha512;
pub mod x25519;

/// A hash for signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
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
