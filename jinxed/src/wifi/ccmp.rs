//! CCMP-128 (IEEE 802.11-2020, 12.5.3): each frame under a key of its own
//! numbers, which only go up. A key keeps the last number that came for each
//! priority, and never forgets it: a key is never installed twice
//! (`Keys::pair`, `Keys::group`), which is what KRACK made stations do. And
//! BIP (12.5.4), which only signs the management frames sent to all.

use crate::crypto::aes_gcm::Aes128;
use crate::crypto::aes_modes::{ccm_open, ccm_seal, cmac, TAG};
use crate::crypto::ct_eq;

use super::frame::{is_group, Head, MORE, PROTECTED};

/// What it puts before the text, and after.
pub const BEFORE: usize = 8;
pub const AFTER: usize = TAG;
/// Priorities with a count of their own: 16, and management frames.
const COUNTS: usize = 17;
const MANAGEMENT: usize = 16;
const LAST: u64 = (1 << 48) - 1;

pub struct Key {
    aes: Aes128,
    raw: [u8; 16],
    /// The number of the last frame sent, and of the last that came. None:
    /// none yet.
    sent: u64,
    came: [Option<u64>; COUNTS],
}

/// A frame that was opened: the number it had, and which key it was under
/// (each one installed has its own).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub number: u64,
    pub key: u32,
}

/// Bits of the frame control that are signed: not those that change when it
/// is sent again. Data frames' subtype neither.
fn signed(f: &[u8], h: &Head) -> [u8; 24] {
    let mut a = [0; 24];
    a[0] = if h.is_data() { f[0] & 0x8F } else { f[0] };
    a[1] = f[1] & !0x38 | PROTECTED;
    if h.qos.is_some() {
        a[1] &= !0x80;
    }
    a[2..20].copy_from_slice(&f[4..22]);
    a[20] = h.fragment;
    a[22] = h.qos.map_or(0, |q| q as u8 & 0x0F);
    a
}

fn signed_len(h: &Head) -> usize {
    if h.qos.is_some() { 24 } else { 22 }
}

fn nonce(h: &Head, number: u64) -> [u8; 13] {
    let mut n = [0; 13];
    n[0] = if h.is_data() { h.qos.map_or(0, |q| q as u8 & 0x0F) } else { 0x10 };
    n[1..7].copy_from_slice(&h.from);
    n[7..].copy_from_slice(&number.to_be_bytes()[2..]);
    n
}

impl Key {
    fn new(raw: &[u8; 16], came: Option<u64>) -> Key {
        Key { aes: Aes128::new(raw), raw: *raw, sent: 0, came: [came; COUNTS] }
    }

    /// Protects the frame in `f`, whose text is `text` bytes after its head
    /// and 8 free ones; 8 more follow it. False once the numbers are used up.
    fn seal(&mut self, f: &mut [u8], h: &Head, text: usize, id: u8) -> bool {
        if self.sent >= LAST {
            return false;
        }
        self.sent += 1;
        let n = self.sent.to_le_bytes();
        f[1] |= PROTECTED;
        f[h.len..h.len + BEFORE].copy_from_slice(&[n[0], n[1], 0, 0x20 | id << 6, n[2], n[3], n[4], n[5]]);
        let (aad, at) = (signed(f, h), h.len + BEFORE);
        let tag = ccm_seal(&self.aes, &nonce(h, self.sent), &aad[..signed_len(h)], &mut f[at..at + text]);
        f[at + text..at + text + AFTER].copy_from_slice(&tag);
        true
    }

    fn last(&mut self, h: &Head) -> &mut Option<u64> {
        &mut self.came[if h.is_data() { h.qos.map_or(0, |q| q as usize & 0x0F) } else { MANAGEMENT }]
    }

    /// Opens the frame in `f` in place: its number, if it is new. It does not
    /// count as come yet.
    fn open(&mut self, f: &mut [u8], h: &Head) -> Option<u64> {
        let b: [u8; 8] = f.get(h.len..h.len + BEFORE)?.try_into().ok()?;
        let end = f.len().checked_sub(AFTER)?;
        let number = u64::from_le_bytes([b[0], b[1], b[4], b[5], b[6], b[7], 0, 0]);
        if b[3] & 0x20 == 0 || self.last(h).is_some_and(|l| number <= l) || end < h.len + BEFORE {
            return None;
        }
        let aad = signed(f, h);
        let (text, tag) = f.split_at_mut(end);
        let tag = (&*tag).try_into().ok()?;
        ccm_open(&self.aes, &nonce(h, number), &aad[..signed_len(h)], &mut text[h.len + BEFORE..], tag).then_some(number)
    }

    /// The frame with this number is taken now: false if a later one was.
    fn count(&mut self, h: &Head, number: u64) -> bool {
        let last = self.last(h);
        let new = last.is_none_or(|l| number > l);
        if new {
            *last = Some(number);
        }
        new
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        crate::crypto::wipe(&mut self.raw);
    }
}

/// The keys of a connection.
#[derive(Default)]
pub struct Keys {
    pair: Option<(u32, Key)>,
    /// By their number, 0 to 3; one is in use, one is the next.
    group: [Option<(u32, Key)>; 4],
    /// For management frames to all: number 4 or 5, and the last frame's.
    integrity: [Option<(Aes128, [u8; 16], u64)>; 2],
    installed: u32,
}

/// Why a frame with a key is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// All zeros: no key.
    Zero,
}

impl Keys {
    fn next(&mut self) -> u32 {
        self.installed = self.installed.wrapping_add(1);
        self.installed
    }

    /// Installs the key between the two; again, it changes nothing.
    pub fn pair(&mut self, raw: &[u8; 16]) -> Result<(), Bad> {
        if ct_eq(raw, &[0; 16]) {
            return Err(Bad::Zero);
        }
        if !self.pair.as_ref().is_some_and(|k| ct_eq(&k.1.raw, raw)) {
            self.pair = Some((self.next(), Key::new(raw, None)));
        }
        Ok(())
    }

    /// Installs the group's key number `id`, whose last frame was number
    /// `came`; one that is there under any number changes nothing.
    pub fn group(&mut self, id: u8, raw: &[u8; 16], came: u64) -> Result<(), Bad> {
        if ct_eq(raw, &[0; 16]) {
            return Err(Bad::Zero);
        }
        if !self.group.iter().flatten().any(|k| ct_eq(&k.1.raw, raw)) {
            self.group[id as usize & 3] = Some((self.next(), Key::new(raw, Some(came).filter(|&n| n > 0))));
        }
        Ok(())
    }

    /// The same for the key that signs management frames.
    pub fn integrity(&mut self, id: u16, raw: &[u8; 16], came: u64) -> Result<(), Bad> {
        if ct_eq(raw, &[0; 16]) {
            return Err(Bad::Zero);
        }
        if matches!(id, 4 | 5) && !self.integrity.iter().flatten().any(|k| ct_eq(&k.1, raw)) {
            self.integrity[id as usize - 4] = Some((Aes128::new(raw), *raw, came));
        }
        Ok(())
    }

    pub fn ready(&self) -> bool {
        self.pair.is_some()
    }

    /// As `Key::seal`, with the key between the two.
    pub fn seal(&mut self, f: &mut [u8], h: &Head, text: usize) -> bool {
        self.pair.as_mut().is_some_and(|k| k.1.seal(f, h, text, 0))
    }

    /// Opens a protected frame in place, and counts it as come.
    pub fn open(&mut self, f: &mut [u8], h: &Head) -> Option<Opened> {
        self.uncover(f, h).filter(|o| self.count(h, o))
    }

    /// Whether a frame `uncover` opened is still new, and under a key in use.
    /// From here on it is not: a forged frame does not get this far.
    pub fn count(&mut self, h: &Head, o: &Opened) -> bool {
        let k = if is_group(&h.to) { self.group.iter_mut().flatten().find(|k| k.0 == o.key) } else { self.pair.as_mut().filter(|k| k.0 == o.key) };
        k.is_some_and(|k| k.1.count(h, o.number))
    }

    /// Opens a protected frame in place, with the group's key only if it was
    /// sent to a group. Those of a block come in any order: each is to be
    /// counted (`count`) when its turn comes, before it is used.
    pub fn uncover(&mut self, f: &mut [u8], h: &Head) -> Option<Opened> {
        let id = *f.get(h.len + 3)? >> 6;
        let (key, k) = if is_group(&h.to) { self.group[id as usize].as_mut()? } else { self.pair.as_mut().filter(|_| id == 0)? };
        // Frames for all are never in pieces.
        if is_group(&h.to) && (h.flags & MORE != 0 || h.fragment != 0) {
            return None;
        }
        k.open(f, h).map(|number| Opened { number, key: *key })
    }

    /// Whether the management frame `f` to all is signed by the access
    /// point, and new: the length without the signature.
    pub fn verify(&mut self, f: &[u8], h: &Head) -> Option<usize> {
        let at = f.len().checked_sub(18).filter(|&at| at >= h.len)?;
        let m = &f[at..];
        if m[..2] != [76, 16] {
            return None;
        }
        let id = u16::from_le_bytes([m[2], m[3]]);
        let k = self.integrity.get_mut((id as usize).checked_sub(4)?)?.as_mut()?;
        let number = u64::from_le_bytes([m[4], m[5], m[6], m[7], m[8], m[9], 0, 0]);
        let mut head = [0; 20];
        head[0] = f[0];
        head[1] = f[1] & !0x38;
        head[2..].copy_from_slice(&f[4..22]);
        let sign = cmac(&k.0, &[&head, &f[h.len..at + 10], &[0; 8]]);
        if number <= k.2 || !ct_eq(&sign[..8], &m[10..]) {
            return None;
        }
        k.2 = number;
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::hex;
    use super::*;

    /// IEEE 802.11-2020, annex J.6.4: the CCMP test vector.
    #[test]
    fn the_frame_of_the_standard() {
        let tk: [u8; 16] = hex("c97c1f67ce371185514a8a19f2bdd52f").try_into().unwrap();
        let head = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033");
        let text = hex("f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050");
        let sealed = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba80330ce70020769703b5f3d0a2fe9a3dbf2342a643e43246e80c3c04d0197845ce0b16f97623");
        let mut f = sealed.clone();
        let h = Head::parse(&f).unwrap();
        // (Its receiver has a group's address, so not through `Keys`.)
        let mut k = Key::new(&tk, None);
        assert_eq!(k.open(&mut f, &h), Some(0xB5039776E70C));
        assert_eq!(f[32..52], text);
        assert!(k.count(&h, 0xB5039776E70C) && !k.count(&h, 0xB5039776E70C));
        // The same frame again.
        assert_eq!(k.open(&mut sealed.clone(), &h), None);
        let mut own = head;
        own.extend([0; 8]);
        own.extend(&text);
        own.extend([0; 8]);
        k.sent = 0xB5039776E70C - 1;
        assert!(k.seal(&mut own, &h, text.len(), 0));
        assert_eq!(own, sealed);
        k.sent = LAST;
        assert!(!k.seal(&mut own, &h, text.len(), 0));
    }

    /// The heart of KRACK: a key put in again keeps its counters.
    #[test]
    fn a_key_goes_in_once() {
        let mut f = vec![8, 2, 0, 0];
        f.extend([6; 6]);
        f.extend([4; 12]);
        f.extend([0; 2 + 8 + 5 + 8]);
        let h = Head::parse(&f).unwrap();
        let mut ap = Key::new(&[1; 16], None);
        assert!(ap.seal(&mut f, &h, 5, 0));
        let mut keys = Keys::default();
        keys.pair(&[1; 16]).unwrap();
        assert!(keys.open(&mut f.clone(), &h).is_some());
        keys.pair(&[1; 16]).unwrap();
        assert_eq!(keys.open(&mut f, &h), None);
        let (mut a, mut b) = (vec![0; 45], vec![0; 45]);
        assert!(keys.seal(&mut a, &h, 5));
        keys.pair(&[1; 16]).unwrap();
        assert!(keys.seal(&mut b, &h, 5));
        assert_ne!(a[24..32], b[24..32], "no number is used twice");
    }

    #[test]
    fn what_is_not_right_is_refused() {
        let mut keys = Keys::default();
        assert_eq!(keys.pair(&[0; 16]), Err(Bad::Zero));
        assert_eq!(keys.group(1, &[0; 16], 0), Err(Bad::Zero));
        keys.pair(&[1; 16]).unwrap();
        keys.group(1, &[2; 16], 0).unwrap();
        let build = |to: u8, len: usize| {
            let mut f = vec![0x88, 2, 0, 0];
            f.extend([to; 6]);
            f.extend([4; 12]);
            f.extend([0, 0, 0, 0]);
            f.extend(vec![0; 16 + len]);
            f
        };
        let mut f = build(6, 10);
        let h = Head::parse(&f).unwrap();
        assert!(keys.seal(&mut f, &h, 10));
        for i in [0, 4, 24, 30, 40, f.len() - 1] {
            let mut g = f.clone();
            g[i] ^= if i == 0 { 0x80 } else { 1 };
            let Some(h) = Head::parse(&g) else { continue };
            assert_eq!(keys.open(&mut g, &h), None, "byte {i}");
        }
        for n in h.len..h.len + 16 {
            assert_eq!(keys.open(&mut f.clone()[..n], &h), None);
        }
        assert!(keys.open(&mut f, &h).is_some());
        // The group's key does not open a frame for one, nor a piece.
        let mut k = Key::new(&[2; 16], None);
        let mut one = build(6, 10);
        assert!(k.seal(&mut one, &h, 10, 1));
        assert_eq!(keys.open(&mut one, &h), None);
        let mut all = build(0xFF, 10);
        let h = Head::parse(&all).unwrap();
        assert!(k.seal(&mut all, &h, 10, 1));
        assert!(keys.open(&mut all.clone(), &h).is_some());
        keys.group(2, &[2; 16], 0).unwrap();
        assert_eq!(keys.open(&mut all, &h), None, "again, after the key was sent again under another number");
        let mut part = build(0xFF, 10);
        part[1] |= MORE;
        let h = Head::parse(&part).unwrap();
        assert!(k.seal(&mut part, &h, 10, 1));
        assert_eq!(keys.open(&mut part, &h), None);
    }

    /// The key and frame of IEEE 802.11-2012, annex M.9.1; the signature is
    /// what OpenSSL's CMAC gives for them.
    #[test]
    fn the_signed_frame_of_the_standard() {
        let mut keys = Keys::default();
        keys.integrity(4, &hex("4ea9543e09cf2b1eca66ffc58bdecbcf").try_into().unwrap(), 3).unwrap();
        let f = hex("c0000000ffffffffffff020000000000020000000000090002004c1004000400000000 0048dfbfa7b8278872");
        let h = Head::parse(&f).unwrap();
        assert_eq!(keys.verify(&f, &h), Some(26));
        assert_eq!(keys.verify(&f, &h), None, "again");
        for n in 0..f.len() {
            if let Some(h) = Head::parse(&f[..n]) {
                assert_eq!(keys.verify(&f[..n], &h), None);
            }
        }
    }
}
