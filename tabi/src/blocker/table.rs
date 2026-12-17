//! A small open-addressing hash table (linear probing, power-of-two size,
//! at most 1/2 full) and the FNV-1a hashes the blocker keys it with.
//!
//! Keys are hashes, not strings: two different tokens with the same 32-bit
//! hash only share a bucket, and every rule in a bucket is still checked
//! against the whole address, so a collision costs time, never a wrong answer.
//! Domains and selectors use 64-bit hashes, where a collision is not expected
//! in practice.

use alloc::vec;
use alloc::vec::Vec;

/// FNV-1a, 32 bits.
pub fn hash32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// FNV-1a, 64 bits.
pub fn hash64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A key the table can hold: an integer where 0 means "empty slot".
pub trait Key: Copy + Eq {
    const EMPTY: Self;
    /// Spreads the bits so the low ones (the slot index) are well mixed.
    fn mix(self) -> usize;
}

impl Key for u32 {
    const EMPTY: u32 = 0;
    fn mix(self) -> usize {
        (self.wrapping_mul(0x9e37_79b1) >> 7 ^ self) as usize
    }
}

impl Key for u64 {
    const EMPTY: u64 = 0;
    fn mix(self) -> usize {
        let x = self.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (x >> 29 ^ x) as usize
    }
}

/// Maps a key to a `u32` value (in the blocker: the head of a chain of
/// rules, or a count). Key 0 is stored as 1: callers never see the
/// difference because keys are hashes.
pub struct Table<K: Key> {
    keys: Vec<K>,
    vals: Vec<u32>,
    len: usize,
}

impl<K: Key + From<u8>> Table<K> {
    pub fn new() -> Table<K> {
        Table { keys: Vec::new(), vals: Vec::new(), len: 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Bytes this table holds on the heap.
    pub fn bytes(&self) -> usize {
        self.keys.capacity() * core::mem::size_of::<K>() + self.vals.capacity() * 4
    }

    fn fix(key: K) -> K {
        if key == K::EMPTY {
            K::from(1)
        } else {
            key
        }
    }

    pub fn get(&self, key: K) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        let key = Self::fix(key);
        let mask = self.keys.len() - 1;
        let mut i = key.mix() & mask;
        loop {
            let k = self.keys[i];
            if k == key {
                return Some(self.vals[i]);
            }
            if k == K::EMPTY {
                return None;
            }
            i = (i + 1) & mask;
        }
    }

    /// The value for `key`, inserting `default` first if it is missing.
    pub fn entry(&mut self, key: K, default: u32) -> &mut u32 {
        if (self.len + 1) * 2 > self.keys.len() {
            self.grow();
        }
        let key = Self::fix(key);
        let mask = self.keys.len() - 1;
        let mut i = key.mix() & mask;
        loop {
            let k = self.keys[i];
            if k == key {
                return &mut self.vals[i];
            }
            if k == K::EMPTY {
                self.keys[i] = key;
                self.vals[i] = default;
                self.len += 1;
                return &mut self.vals[i];
            }
            i = (i + 1) & mask;
        }
    }

    pub fn insert(&mut self, key: K, val: u32) {
        *self.entry(key, val) = val;
    }

    fn grow(&mut self) {
        let size = (self.keys.len() * 2).max(16);
        let old_keys = core::mem::replace(&mut self.keys, vec![K::EMPTY; size]);
        let old_vals = core::mem::replace(&mut self.vals, vec![0; size]);
        let mask = size - 1;
        for (k, v) in old_keys.into_iter().zip(old_vals) {
            if k == K::EMPTY {
                continue;
            }
            let mut i = k.mix() & mask;
            while self.keys[i] != K::EMPTY {
                i = (i + 1) & mask;
            }
            self.keys[i] = k;
            self.vals[i] = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_get_grow() {
        let mut t: Table<u32> = Table::new();
        for i in 0..10_000u32 {
            t.insert(hash32(&i.to_le_bytes()), i);
        }
        assert_eq!(t.len(), 10_000);
        for i in 0..10_000u32 {
            assert_eq!(t.get(hash32(&i.to_le_bytes())), Some(i));
        }
        assert_eq!(t.get(hash32(b"missing")), None);
        *t.entry(0, 5) += 1;
        assert_eq!(t.get(0), Some(6));
    }

    #[test]
    fn fnv_known_values() {
        assert_eq!(hash32(b""), 0x811c_9dc5);
        assert_eq!(hash32(b"a"), 0xe40c_292c);
        assert_eq!(hash64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
