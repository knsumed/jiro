//! The keys of a connection: how both sides make them from what they share
//! (IEEE 802.11-2020, 12.7), with the station's side of the 4-way and of the
//! group handshake.
//!
//! KRACK (CVE-2017-13077 and the others) replayed messages to make stations
//! put the same key in again, with its counters at 0. Here a key goes in once
//! (`ccmp::Keys`), and no signed message is taken whose counter is not above
//! all those before.

use crate::crypto::aes_gcm::Aes128;
use crate::crypto::aes_modes::{cmac, unwrap};
use crate::crypto::{ct_eq, sha1, wipe};

use super::ccmp::Keys;
use super::frame::{elements, Kept, E_RSN, E_RSNX, E_VENDOR, PSK, PSK_SHA256};
use super::{kdf, Mac};

/// The 802.1X header, and what is before the key data.
const HEAD: usize = 4;
const FIXED: usize = HEAD + 95;
/// The longest answer: with the station's RSN and RSNX elements.
pub const ANSWER: usize = FIXED + 40;
/// The longest key data taken.
const DATA: usize = 512;

/// Bits of the key information.
const PAIRWISE: u16 = 1 << 3;
const INSTALL: u16 = 1 << 6;
const ACK: u16 = 1 << 7;
const MIC: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ERROR: u16 = 1 << 10;
const REQUEST: u16 = 1 << 11;
const ENCRYPTED: u16 = 1 << 12;

/// 384 bits of the old PRF (12.7.1.2), which SHA-1 makes.
fn prf(key: &[u8; 32], label: &[u8], context: &[&[u8]], out: &mut [u8; 48]) {
    let mac = sha1::Hmac::new(key);
    for (i, part) in out.chunks_mut(20).enumerate() {
        let mut m: [&[u8]; 8] = [&[]; 8];
        m[0] = label;
        m[1] = &[0];
        m[2..2 + context.len()].copy_from_slice(context);
        let i = [i as u8];
        m[7] = &i;
        part.copy_from_slice(&mac.mac(&m)[..part.len()]);
    }
}

/// The keys between the station and the access point: to sign handshakes, to
/// wrap keys in them, and for frames.
#[derive(Clone)]
struct Pair {
    kck: [u8; 16],
    kek: [u8; 16],
    tk: [u8; 16],
}

impl Drop for Pair {
    fn drop(&mut self) {
        wipe(&mut self.kck);
        wipe(&mut self.kek);
        wipe(&mut self.tk);
    }
}

/// The group's keys, as message 3 or a group message brings them.
#[derive(Clone, Copy, Default)]
struct Group {
    key: Option<(u8, [u8; 16], u64)>,
    integrity: Option<(u16, [u8; 16], u64)>,
    /// The network says WPA2 is over for it.
    only_wpa3: bool,
}

/// What came of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// Not for this handshake: forged, old, cut.
    Nothing,
    /// The answer has this length; `Handshake::install` after it was sent.
    Answer(usize),
    /// The access point is not the one its beacons say: the RSN element
    /// signed in message 3 is another.
    Downgrade,
}

pub struct Handshake {
    akm: u8,
    pmk: [u8; 32],
    ap: Mac,
    own: Mac,
    /// The elements of the association request, for message 2.
    said: Kept,
    beacon: (Kept, Kept),
    pmf: bool,
    nonce: [u8; 32],
    /// The keys in use, and those of a message 3 just answered.
    now: Option<Pair>,
    next: Option<Pair>,
    group: Group,
    /// The highest counter of a signed message.
    replay: Option<u64>,
    /// Message 2 was sent: a wrong password shows from here on.
    pub answered: bool,
}

/// An EAPOL-Key message, whose lengths fit.
struct Message<'a> {
    whole: &'a [u8],
    info: u16,
    replay: u64,
    nonce: &'a [u8],
    came: &'a [u8],
    mic: &'a [u8],
    data: &'a [u8],
}

impl<'a> Message<'a> {
    fn parse(f: &'a [u8]) -> Option<Message<'a>> {
        let len = HEAD + u16::from_be_bytes([*f.get(2)?, *f.get(3)?]) as usize;
        let whole = f.get(..len).filter(|w| w.len() >= FIXED && w[1] == 3 && w[4] == 2)?;
        let n = u16::from_be_bytes([whole[97], whole[98]]) as usize;
        Some(Message {
            whole,
            info: u16::from_be_bytes([whole[5], whole[6]]),
            replay: u64::from_be_bytes(whole[9..17].try_into().ok()?),
            nonce: &whole[17..49],
            came: &whole[65..73],
            mic: &whole[81..97],
            data: whole.get(FIXED..FIXED + n)?,
        })
    }
}

/// The signature of a message whose own place for it is taken as zeros.
fn sign(akm: u8, kck: &[u8; 16], m: &[u8]) -> [u8; 16] {
    let parts = [&m[..81], &[0; 16][..], &m[97..]];
    match akm {
        PSK => core::array::from_fn({
            let s = sha1::Hmac::new(kck).mac(&parts);
            move |i| s[i]
        }),
        _ => cmac(&Aes128::new(kck), &parts),
    }
}

/// The number, least significant byte first, of the last frame under a key.
fn number(b: &[u8]) -> u64 {
    b.iter().take(6).rev().fold(0, |n, b| n << 8 | *b as u64)
}

impl Handshake {
    /// `said`: the RSN element of the association request, with its RSNX
    /// one; `beacon`: those of the access point; `nonce`: random.
    #[allow(clippy::too_many_arguments)]
    pub fn new(akm: u8, pmf: bool, pmk: [u8; 32], ap: Mac, own: Mac, said: Kept, beacon: (Kept, Kept), nonce: [u8; 32]) -> Handshake {
        let group = Group::default();
        Handshake { akm, pmk, ap, own, said, beacon, pmf, nonce, now: None, next: None, group, replay: None, answered: false }
    }

    /// The version of the messages' signature: what the kind of key makes it.
    fn version(&self) -> u16 {
        match self.akm {
            PSK => 2,
            PSK_SHA256 => 3,
            _ => 0,
        }
    }

    fn pair(&self, anonce: &[u8]) -> Pair {
        let (a, b) = if self.ap < self.own { (&self.ap, &self.own) } else { (&self.own, &self.ap) };
        let (c, d) = if *anonce < self.nonce[..] { (anonce, &self.nonce[..]) } else { (&self.nonce[..], anonce) };
        let mut k = [0; 48];
        let context = [&a[..], b, c, d];
        match self.akm {
            PSK => prf(&self.pmk, b"Pairwise key expansion", &context, &mut k),
            _ => kdf(&self.pmk, b"Pairwise key expansion", &context, &mut k),
        }
        let part = |i: usize| core::array::from_fn(|j| k[i + j]);
        let p = Pair { kck: part(0), kek: part(16), tk: part(32) };
        wipe(&mut k);
        p
    }

    /// An answer to `m`, with `data`.
    fn answer(&self, m: &Message, pair: &Pair, kind: u16, nonce: &[u8], data: &[u8], out: &mut [u8; ANSWER]) -> usize {
        let len = FIXED + data.len();
        out.fill(0);
        out[..5].copy_from_slice(&[1, 3, 0, (len - HEAD) as u8, 2]);
        out[5..7].copy_from_slice(&(self.version() | kind | MIC).to_be_bytes());
        out[9..17].copy_from_slice(&m.replay.to_be_bytes());
        out[17..17 + nonce.len()].copy_from_slice(nonce);
        out[98] = data.len() as u8;
        out[FIXED..len].copy_from_slice(data);
        let mic = sign(self.akm, &pair.kck, &out[..len]);
        out[81..97].copy_from_slice(&mic);
        len
    }

    /// Message `f` of the access point (from its 802.1X header on).
    pub fn receive(&mut self, f: &[u8], out: &mut [u8; ANSWER]) -> Said {
        let Some(m) = Message::parse(f) else { return Said::Nothing };
        let new = self.replay.is_none_or(|r| m.replay > r);
        if !new || m.info & 7 != self.version() || m.info & (ERROR | REQUEST) != 0 || m.info & ACK == 0 {
            return Said::Nothing;
        }
        match (m.info & PAIRWISE != 0, m.info & MIC != 0) {
            (true, false) => {
                // Message 1: anybody can have sent it, so nothing is kept
                // but that it was answered.
                let pair = self.pair(m.nonce);
                self.answered = true;
                Said::Answer(self.answer(&m, &pair, PAIRWISE, &self.nonce, self.said.get(), out))
            }
            (true, true) => self.third(&m, out).unwrap_or(Said::Nothing),
            (false, true) => self.regroup(&m, out).unwrap_or(Said::Nothing),
            _ => Said::Nothing,
        }
    }

    fn signed(&self, m: &Message, pair: &Pair) -> bool {
        ct_eq(&sign(self.akm, &pair.kck, m.whole), m.mic)
    }

    fn open(&self, m: &Message, pair: &Pair, data: &mut [u8; DATA]) -> Option<usize> {
        (m.info & (SECURE | ENCRYPTED) == SECURE | ENCRYPTED).then_some(())?;
        unwrap(&Aes128::new(&pair.kek), m.data, data)
    }

    /// Message 3.
    fn third(&mut self, m: &Message, out: &mut [u8; ANSWER]) -> Option<Said> {
        if m.info & INSTALL == 0 {
            return None;
        }
        // Sent again after its answer was lost, it is under the keys already
        // in use; or it ends a new handshake.
        let old = self.now.clone().filter(|p| self.signed(m, p));
        let again = old.is_some();
        let pair = match old {
            Some(p) => p,
            None => Some(self.pair(m.nonce)).filter(|p| self.signed(m, p))?,
        };
        self.replay = Some(m.replay);
        let mut data = [0; DATA];
        let n = self.open(m, &pair, &mut data)?;
        let group = self.keys_in(&data[..n], number(m.came))?;
        // What the beacons said has to be what is signed here.
        let said = |id| elements(&data[..n]).find(|e| e.0 == id).map_or(&[][..], |e| e.1);
        if *said(E_RSN) != *self.beacon.0.get() || *said(E_RSNX) != *self.beacon.1.get() {
            return Some(Said::Downgrade);
        }
        group.key?;
        if self.pmf {
            group.integrity?;
        }
        wipe(&mut data);
        self.group = group;
        if !again {
            self.next = Some(pair.clone());
        }
        Some(Said::Answer(self.answer(m, &pair, PAIRWISE | SECURE, &[], &[], out)))
    }

    /// The first message of a group handshake.
    fn regroup(&mut self, m: &Message, out: &mut [u8; ANSWER]) -> Option<Said> {
        let pair = self.now.clone().filter(|p| self.signed(m, p))?;
        self.replay = Some(m.replay);
        let mut data = [0; DATA];
        let n = self.open(m, &pair, &mut data)?;
        self.group = self.keys_in(&data[..n], number(m.came))?;
        wipe(&mut data);
        self.group.key?;
        Some(Said::Answer(self.answer(m, &pair, SECURE, &[], &[], out)))
    }

    /// The group's keys in opened key data; None if one is not as it should
    /// be.
    fn keys_in(&self, data: &[u8], came: u64) -> Option<Group> {
        let mut g = Group::default();
        for (_, b) in elements(data).filter(|e| e.0 == E_VENDOR) {
            match b {
                [0x00, 0x0F, 0xAC, 1, id, _, key @ ..] => g.key = Some((id & 3, key.try_into().ok()?, came)),
                [0x00, 0x0F, 0xAC, 9, rest @ ..] if self.pmf => {
                    let id = u16::from_le_bytes([*rest.first()?, *rest.get(1)?]);
                    g.integrity = Some((id, rest.get(8..)?.try_into().ok()?, number(&rest[2..8])));
                }
                [0x50, 0x6F, 0x9A, 0x20, bits, ..] => g.only_wpa3 = bits & 1 != 0,
                _ => {}
            }
        }
        Some(g)
    }

    /// Puts in the keys of the message just answered. None: one was all
    /// zeros, and the connection has to end.
    pub fn install(&mut self, keys: &mut Keys, random: [u8; 32]) -> Option<()> {
        if let Some(p) = self.next.take() {
            keys.pair(&p.tk).ok()?;
            self.now = Some(p);
            // Another handshake makes other keys.
            self.nonce = random;
        }
        if self.now.is_some() {
            if let Some((id, key, came)) = self.group.key.take() {
                keys.group(id, &key, came).ok()?;
            }
            if let Some((id, key, came)) = self.group.integrity.take() {
                keys.integrity(id, &key, came).ok()?;
            }
        }
        Some(())
    }

    /// Whether the network said, signed, that all its access points have
    /// WPA3.
    pub fn only_wpa3(&self) -> bool {
        self.group.only_wpa3
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        wipe(&mut self.pmk);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::frame::{Rsn, RSN_LEN, SAE};
    use super::super::tests::hex;
    use super::*;

    /// IEEE 802.11-2020, annex J.3: the start of these is its PRF-192 and
    /// PRF-256.
    #[test]
    fn known_prf() {
        let mac = |key: &[u8], label: &[u8], data: &[u8]| {
            let mut k = [0; 32];
            k[..key.len()].copy_from_slice(key);
            let mut out = [0; 48];
            prf(&k, label, &[data], &mut out);
            out
        };
        // Zeros after a short key are the same key to HMAC.
        assert_eq!(mac(&[0x0B; 20], b"prefix", b"Hi There")[..24], hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606"));
        assert_eq!(mac(b"Jefe", b"prefix", b"what do ya want for nothing?")[..32], hex("51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009"));
    }

    impl Handshake {
        /// The three keys, for the access point of the station's tests.
        pub fn parts(&self, anonce: &[u8; 32]) -> ([u8; 16], [u8; 16], [u8; 16]) {
            let p = self.pair(anonce);
            (p.kck, p.kek, p.tk)
        }
    }

    const AP: Mac = [2, 0, 0, 0, 0, 1];
    const OWN: Mac = [2, 0, 0, 0, 0, 2];

    fn kept(b: &[u8]) -> Kept {
        let mut k = Kept::NONE;
        k.len = b.len() as u8;
        k.b[..b.len()].copy_from_slice(b);
        k
    }

    /// RFC 3394's wrapping, for the access point of the tests.
    pub fn wrap(kek: &[u8; 16], text: &[u8]) -> Vec<u8> {
        let aes = Aes128::new(kek);
        let mut text = text.to_vec();
        if text.len() % 8 != 0 {
            text.push(0xDD);
            text.resize(text.len().next_multiple_of(8), 0);
        }
        let n = text.len() / 8;
        let mut a = [0xA6; 8];
        for j in 0..6 {
            for i in 0..n {
                let mut b = [0; 16];
                b[..8].copy_from_slice(&a);
                b[8..].copy_from_slice(&text[8 * i..8 * i + 8]);
                let b = aes.encrypt(&b);
                a = (u64::from_be_bytes(b[..8].try_into().unwrap()) ^ (n * j + i + 1) as u64).to_be_bytes();
                text[8 * i..8 * i + 8].copy_from_slice(&b[8..]);
            }
        }
        [&a[..], &text].concat()
    }

    pub fn message(akm: u8, info: u16, replay: u64, nonce: u8, data: &[u8], kck: Option<&[u8; 16]>) -> Vec<u8> {
        let mut m = vec![2, 3, 0, 0, 2];
        m.extend((info | match akm { PSK => 2, PSK_SHA256 => 3, _ => 0u16 }).to_be_bytes());
        m.extend([0, 16]);
        m.extend(replay.to_be_bytes());
        m.extend([nonce; 32]);
        m.extend([0; 48]);
        m.extend((data.len() as u16).to_be_bytes());
        m.extend(data);
        let n = (m.len() - 4) as u16;
        m[2..4].copy_from_slice(&n.to_be_bytes());
        if let Some(k) = kck {
            let s = sign(akm, k, &m);
            m[81..97].copy_from_slice(&s);
        }
        m
    }

    pub const FIRST: u16 = PAIRWISE | ACK;
    pub const THIRD: u16 = PAIRWISE | ACK | MIC | SECURE | INSTALL | ENCRYPTED;
    pub const REGROUP: u16 = ACK | MIC | SECURE | ENCRYPTED;

    pub fn gtk(id: u8, key: u8) -> Vec<u8> {
        let mut k = vec![0xDD, 22, 0, 0xF, 0xAC, 1, id, 0];
        k.extend([key; 16]);
        k
    }

    pub fn igtk(key: u8) -> Vec<u8> {
        let mut k = vec![0xDD, 28, 0, 0xF, 0xAC, 9, 4, 0, 1, 0, 0, 0, 0, 0];
        k.extend([key; 16]);
        k
    }

    fn start(akm: u8) -> (Handshake, Vec<u8>) {
        let mut rsn = [0; RSN_LEN];
        let n = Rsn::choose(akm, akm != PSK, &mut rsn);
        let rsn = rsn[..n].to_vec();
        let said = kept(&rsn);
        (Handshake::new(akm, akm != PSK, [5; 32], AP, OWN, said, (kept(&rsn[2..]), Kept::NONE), [9; 32]), rsn)
    }

    fn whole(akm: u8) {
        let (mut h, rsn) = start(akm);
        let mut keys = Keys::default();
        let mut out = [0; ANSWER];
        let Said::Answer(n) = h.receive(&message(akm, FIRST, 1, 7, &[], None), &mut out) else { panic!() };
        let pair = h.pair(&[7; 32]);
        assert_eq!(out[81..97], sign(akm, &pair.kck, &out[..n]));
        assert_eq!(out[FIXED..n], rsn);
        assert!(h.install(&mut keys, [1; 32]).is_some() && !keys.ready(), "nothing to put in yet");
        let data = [&rsn[..], &gtk(1, 3), &igtk(4)].concat();
        let third = message(akm, THIRD, 2, 7, &wrap(&pair.kek, &data), Some(&pair.kck));
        // Forged, or cut.
        let mut bad = third.clone();
        bad[30] ^= 1;
        assert_eq!(h.receive(&bad, &mut out), Said::Nothing);
        for n in 0..third.len() {
            assert_eq!(h.receive(&third[..n], &mut out), Said::Nothing);
        }
        let Said::Answer(n) = h.receive(&third, &mut out) else { panic!() };
        assert_eq!((n, out[6] as u16 & INSTALL), (FIXED, 0));
        h.install(&mut keys, [1; 32]).unwrap();
        assert!(keys.ready());
        // KRACK: the same message; then with a higher counter, as when its
        // answer is lost: answered, and the keys keep their counters
        // (`ccmp`'s tests).
        assert_eq!(h.receive(&third, &mut out), Said::Nothing);
        let again = message(akm, THIRD, 3, 7, &wrap(&pair.kek, &data), Some(&pair.kck));
        assert!(matches!(h.receive(&again, &mut out), Said::Answer(_)));
        assert!(h.next.is_none());
        h.install(&mut keys, [1; 32]).unwrap();
        // A group handshake, once.
        let g = message(akm, REGROUP, 4, 0, &wrap(&pair.kek, &gtk(2, 8)), Some(&pair.kck));
        assert!(matches!(h.receive(&g, &mut out), Said::Answer(FIXED)));
        assert_eq!(h.receive(&g, &mut out), Said::Nothing);
        assert_eq!(h.receive(&message(akm, THIRD, 4, 7, &wrap(&pair.kek, &data), Some(&pair.kck)), &mut out), Said::Nothing);
        // A key of zeros ends it.
        let g = message(akm, REGROUP, 5, 0, &wrap(&pair.kek, &gtk(2, 0)), Some(&pair.kck));
        assert!(matches!(h.receive(&g, &mut out), Said::Answer(_)));
        assert!(h.install(&mut keys, [1; 32]).is_none());
    }

    #[test]
    fn handshakes() {
        whole(PSK);
        whole(PSK_SHA256);
        whole(SAE);
    }

    #[test]
    fn an_access_point_that_is_not_what_its_beacons_say() {
        let (mut h, mut rsn) = start(SAE);
        let pair = h.pair(&[7; 32]);
        let mut out = [0; ANSWER];
        // No key for management frames.
        let data = [&rsn[..], &gtk(1, 3)].concat();
        assert_eq!(h.receive(&message(SAE, THIRD, 1, 7, &wrap(&pair.kek, &data), Some(&pair.kck)), &mut out), Said::Nothing);
        rsn[19] = 2;
        let data = [&rsn[..], &gtk(1, 3), &igtk(4)].concat();
        assert_eq!(h.receive(&message(SAE, THIRD, 2, 7, &wrap(&pair.kek, &data), Some(&pair.kck)), &mut out), Said::Downgrade);
        // A key too short; keys not wrapped.
        let mut short = gtk(1, 3);
        short[1] -= 1;
        short.pop();
        assert_eq!(h.receive(&message(SAE, THIRD, 3, 7, &wrap(&pair.kek, &short), Some(&pair.kck)), &mut out), Said::Nothing);
        assert_eq!(h.receive(&message(SAE, THIRD & !ENCRYPTED, 4, 7, &data, Some(&pair.kck)), &mut out), Said::Nothing);
        // Another kind of signature than the one chosen.
        assert_eq!(h.receive(&message(PSK, FIRST, 5, 7, &[], None), &mut out), Said::Nothing);
    }
}
