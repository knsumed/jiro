//! The TLS 1.3 key schedule (RFC 8446 section 7) with SHA-256, and the keys
//! of one direction of records: AEAD key, IV and sequence number.

use crate::crypto::aes_gcm::Aes128Gcm;
use crate::crypto::{chacha20poly1305, hkdf};

pub const AES_128_GCM: u16 = 0x1301;
pub const CHACHA20_POLY1305: u16 = 0x1303;

/// The longest label we use ("c hs traffic", "traffic upd") is 12 bytes.
const MAX_LABEL: usize = 12;

/// HKDF-Expand-Label(secret, label, context, out.len()): `label` without
/// its "tls13 " prefix, `context` at most 32 bytes.
pub fn expand_label(secret: &[u8; 32], label: &[u8], context: &[u8], out: &mut [u8]) {
    let label = &label[..label.len().min(MAX_LABEL)];
    let context = &context[..context.len().min(32)];
    let mut info = [0u8; 2 + 1 + 6 + MAX_LABEL + 1 + 32];
    info[..2].copy_from_slice(&(out.len() as u16).to_be_bytes());
    info[2] = 6 + label.len() as u8;
    info[3..9].copy_from_slice(b"tls13 ");
    let mut n = 9;
    info[n..n + label.len()].copy_from_slice(label);
    n += label.len();
    info[n] = context.len() as u8;
    n += 1;
    info[n..n + context.len()].copy_from_slice(context);
    n += context.len();
    hkdf::expand(secret, &info[..n], out);
}

/// Derive-Secret(secret, label, messages) given the messages' hash.
pub fn derive_secret(secret: &[u8; 32], label: &[u8], hash: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    expand_label(secret, label, hash, &mut out);
    out
}

/// SHA-256 of nothing: the context of the "derived" secrets.
pub fn empty_hash() -> [u8; 32] {
    crate::sha256::digest(&[])
}

/// The handshake secret from the X25519 shared secret.
pub fn handshake_secret(shared: &[u8; 32]) -> [u8; 32] {
    let early = hkdf::extract(&[], &[0; 32]);
    let salt = derive_secret(&early, b"derived", &empty_hash());
    hkdf::extract(&salt, shared)
}

/// The master secret from the handshake secret.
pub fn master_secret(hs: &[u8; 32]) -> [u8; 32] {
    let salt = derive_secret(hs, b"derived", &empty_hash());
    hkdf::extract(&salt, &[0; 32])
}

/// The verify_data of a Finished message: HMAC of the transcript hash with
/// the key made from the sender's handshake traffic secret.
pub fn finished(traffic: &[u8; 32], hash: &[u8; 32]) -> [u8; 32] {
    let mut key = [0u8; 32];
    expand_label(traffic, b"finished", &[], &mut key);
    let mac = crate::sha256::hmac(&key, hash);
    key.fill(0);
    mac
}

/// The keys of one direction. `suite` 0: records are not protected yet.
/// All-zero bytes are a valid `Keys` (inactive).
pub struct Keys {
    pub(super) suite: u16,
    pub(super) secret: [u8; 32],
    pub(super) key: [u8; 32],
    pub(super) iv: [u8; 12],
    aes: Aes128Gcm,
    pub(super) seq: u64,
}

impl Keys {
    pub fn active(&self) -> bool {
        self.suite != 0
    }

    /// Takes the keys of the traffic secret `secret`; the sequence number
    /// starts again at zero.
    pub fn set(&mut self, suite: u16, secret: &[u8; 32]) {
        self.suite = suite;
        self.secret = *secret;
        let len = if suite == AES_128_GCM { 16 } else { 32 };
        self.key = [0; 32];
        expand_label(secret, b"key", &[], &mut self.key[..len]);
        expand_label(secret, b"iv", &[], &mut self.iv);
        if suite == AES_128_GCM {
            let mut k = [0u8; 16];
            k.copy_from_slice(&self.key[..16]);
            self.aes = Aes128Gcm::new(&k);
            k.fill(0);
        }
        self.seq = 0;
    }

    /// The next generation of keys (KeyUpdate).
    pub fn update(&mut self) {
        let mut s = [0u8; 32];
        expand_label(&self.secret, b"traffic upd", &[], &mut s);
        self.set(self.suite, &s);
        s.fill(0);
    }

    /// Forgets the keys.
    pub fn clear(&mut self) {
        // SAFETY: all-zero bytes are a valid Keys (integers and arrays).
        unsafe { (self as *mut Keys).write_bytes(0, 1) };
    }

    /// The nonce of the next record, or None when the sequence numbers ran
    /// out (the last one, 2^64 - 1, is never used).
    fn nonce(&mut self) -> Option<[u8; 12]> {
        let seq = self.seq;
        self.seq = seq.checked_add(1)?;
        let mut n = self.iv;
        for (x, s) in n[4..].iter_mut().zip(seq.to_be_bytes()) {
            *x ^= s;
        }
        Some(n)
    }

    /// Encrypts `buf` in place; the tag, or None when no more records may
    /// be sent with these keys.
    pub fn seal(&mut self, aad: &[u8], buf: &mut [u8]) -> Option<[u8; 16]> {
        let nonce = self.nonce()?;
        Some(if self.suite == AES_128_GCM {
            self.aes.seal(&nonce, aad, buf)
        } else {
            chacha20poly1305::seal(&self.key, &nonce, aad, buf)
        })
    }

    /// Checks and decrypts `buf` in place.
    pub fn open(&mut self, aad: &[u8], buf: &mut [u8], tag: &[u8; 16]) -> bool {
        let Some(nonce) = self.nonce() else { return false };
        if self.suite == AES_128_GCM {
            self.aes.open(&nonce, aad, buf, tag)
        } else {
            chacha20poly1305::open(&self.key, &nonce, aad, buf, tag)
        }
    }
}
