//! Pairing over LE (the Security Manager, Core specification, volume 3,
//! part H), as the one who asks: arcane never answers a pairing it did not
//! start. Secure connections (P-256) when the device knows them, else the
//! legacy way.
//!
//! arcane says it has a screen and yes and no, whatever the device has: then
//! it is arcane that shows six digits to a keyboard, and nobody has to type a
//! number on the PC. A device with no keys and no screen (a mouse) is paired
//! with nothing compared, which the caller is told.

use super::toolbox::{c1, f4, f5, f6, g2, resolves, s1, Key};
use super::{bytes, turned, Addr, Kind, Packet};
use crate::crypto::p256::{is_private_key, Ladder, Affine};
use crate::crypto::{ct_eq, wipe};

const REQUEST: u8 = 1;
const RESPONSE: u8 = 2;
const CONFIRM: u8 = 3;
const RANDOM: u8 = 4;
pub const FAILED: u8 = 5;
const LONG_TERM_KEY: u8 = 6;
const DIVERSIFIER: u8 = 7;
const IDENTITY_KEY: u8 = 8;
const IDENTITY_ADDRESS: u8 = 9;
const PUBLIC_KEY: u8 = 12;
const CHECK: u8 = 13;
const KEYPRESS: u8 = 14;

/// The packets of the channel are no longer than this.
pub const LONGEST: usize = 65;
type Pdu = Packet<LONGEST>;

/// Bits of the ladder done at each step: a public key takes 8 of them.
const BITS: usize = 32;
/// A device that says nothing for so long is given up (3.4).
const PATIENCE_MS: u64 = 30_000;

// What each side can do.
const DISPLAY_YES_NO: u8 = 1;
const KEYBOARD_ONLY: u8 = 2;
const KEYBOARD_DISPLAY: u8 = 4;
/// Bonding, protection from someone in the middle, secure connections.
const AUTH: u8 = 0x01 | 0x04 | SECURE;
const SECURE: u8 = 0x08;
/// The keys wanted from the device: its long term key (legacy) and identity.
const WANT_LTK: u8 = 1;
const WANT_IDENTITY: u8 = 2;

/// Why a pairing did not work: the code sent, or 0 when the device or the
/// link ended it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The digits were not the right ones, or someone is in between.
    WrongCode,
    /// It does something no honest device does.
    Unsafe,
    /// Its keys are shorter than 16 bytes.
    ShortKey,
    /// The user said no.
    Refused,
    /// The device ended it.
    Theirs,
    TooSlow,
}

impl Fault {
    fn code(self) -> u8 {
        match self {
            Fault::Refused => 0x0C,
            Fault::WrongCode => 0x04,
            Fault::ShortKey => 0x06,
            Fault::Unsafe | Fault::Theirs => 0x0A,
            Fault::TooSlow => 0x08,
        }
    }
}

/// What the caller has to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Nothing,
    /// Show these six digits: they are typed on the device.
    Show(u32),
    /// Ask whether the device shows them too (then `answer`).
    Compare(u32),
    /// Nothing can be compared: ask whether to go on (then `answer`).
    NoCode,
    /// Encrypt the link with this key (then `encrypted`).
    Encrypt(Key),
    Done(Keys),
    Failed(Fault),
}

/// What pairing gives, high byte first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Keys {
    pub ltk: Key,
    /// Which key it is, for a legacy device.
    pub ediv: u16,
    pub rand: [u8; 8],
    pub secure: bool,
    /// Six digits were typed or compared.
    pub authenticated: bool,
    /// Its identity key, all zeros if it has none.
    pub irk: Key,
    pub identity: Addr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// Our public key is being made.
    OwnKey,
    Features,
    PeerKey,
    Confirm,
    Random,
    /// The secret both share is being made.
    Secret,
    Asking,
    Check,
    Encrypting,
    Keys,
    Over,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    NoCode,
    Compare,
    Passkey,
}

pub struct Pairing {
    at: At,
    us: Addr,
    them: Addr,
    method: Method,
    secure: bool,
    request: [u8; 7],
    response: [u8; 7],
    private: [u8; 32],
    ladder: Option<Ladder>,
    own: Option<Affine>,
    peer: Option<Affine>,
    secret: [u8; 32],
    /// The random numbers of this round, ours and theirs, and their confirm.
    na: Key,
    nb: Key,
    cb: Key,
    passkey: u32,
    round: u32,
    /// The check value the device must send.
    expected: Key,
    keys: Keys,
    /// The keys it still has to send.
    wanted: u8,
    /// `WANT_...` parts that came: a second packet completes each.
    half: u8,
    heard: u64,
}

/// A packet to send, and random bytes.
pub trait Port {
    fn send(&mut self, pdu: &[u8]);
    fn random(&mut self, out: &mut [u8]);
}

impl Drop for Pairing {
    fn drop(&mut self) {
        for secret in [&mut self.private[..], &mut self.secret, &mut self.na, &mut self.expected, &mut self.keys.ltk, &mut self.keys.irk] {
            wipe(secret);
        }
    }
}

impl Pairing {
    /// Starts to pair `us` with `them`: `step` goes on with it. `method`,
    /// `response` and the rest come with the device's answers.
    pub fn new(us: Addr, them: Addr, now: u64, port: &mut dyn Port) -> Pairing {
        let mut private = [0; 32];
        // All but 1 of 2^32 numbers do.
        while !is_private_key(&private) {
            port.random(&mut private);
        }
        Pairing {
            at: At::OwnKey,
            us,
            them,
            method: Method::NoCode,
            secure: false,
            request: [REQUEST, DISPLAY_YES_NO, 0, AUTH, 16, 0, WANT_LTK | WANT_IDENTITY],
            response: [0; 7],
            private,
            ladder: Some(Ladder::public(&private)),
            own: None,
            peer: None,
            secret: [0; 32],
            na: [0; 16],
            nb: [0; 16],
            cb: [0; 16],
            passkey: 0,
            round: 0,
            expected: [0; 16],
            keys: Keys { identity: them, ..Keys::default() },
            wanted: 0,
            half: 0,
            heard: now,
        }
    }

    /// The user is being asked something, or types the digits.
    pub fn waits_for_user(&self) -> bool {
        self.at == At::Asking
    }

    /// The link is about to be encrypted, or is and nobody said it yet.
    pub fn encrypting(&self) -> bool {
        self.at == At::Encrypting
    }

    /// From the timer: some more of the long sums, and the time out.
    pub fn step(&mut self, now: u64, port: &mut dyn Port) -> Act {
        if self.at == At::Over {
            return Act::Nothing;
        }
        // The user may take their time; `host` bounds that.
        if self.waits_for_user() {
            self.heard = now;
        }
        if now.saturating_sub(self.heard) > PATIENCE_MS {
            return self.fail(Fault::TooSlow, port);
        }
        if !self.ladder.as_mut().is_some_and(|l| l.step(BITS)) {
            return Act::Nothing;
        }
        let Some(p) = self.ladder.take().and_then(|l| l.end()) else { return self.fail(Fault::Unsafe, port) };
        if self.at == At::OwnKey {
            self.own = Some(p);
            self.at = At::Features;
            port.send(&self.request);
            return Act::Nothing;
        }
        self.secret = p.x;
        self.have_secret(port)
    }

    pub fn fail(&mut self, why: Fault, port: &mut dyn Port) -> Act {
        self.at = At::Over;
        if why != Fault::Theirs {
            port.send(&[FAILED, why.code()]);
        }
        Act::Failed(why)
    }

    /// The device sent `pdu`. `encrypted`: the link was when it came.
    pub fn receive(&mut self, pdu: &[u8], encrypted: bool, now: u64, port: &mut dyn Port) -> Act {
        self.heard = now;
        let Some(&code) = pdu.first() else { return self.fail(Fault::Unsafe, port) };
        match (self.at, code) {
            (At::Over, _) => Act::Nothing,
            (_, FAILED) => self.fail(Fault::Theirs, port),
            // The user presses a key on the device: nothing to do.
            (_, KEYPRESS) => Act::Nothing,
            (At::Features, RESPONSE) => match bytes(pdu, 0).filter(|_| pdu.len() == 7) {
                Some(r) => self.features(r, port),
                None => self.fail(Fault::Unsafe, port),
            },
            (At::PeerKey, PUBLIC_KEY) => match (bytes(pdu, 1), bytes(pdu, 33)) {
                (Some(x), Some(y)) if pdu.len() == 65 => self.peer_key(&turned(x), &turned(y), port),
                _ => self.fail(Fault::Unsafe, port),
            },
            (At::Confirm, CONFIRM) => self.with_key(pdu, port, Self::confirmed),
            (At::Random, RANDOM) => self.with_key(pdu, port, Self::revealed),
            (At::Check, CHECK) => self.with_key(pdu, port, Self::checked),
            (At::Keys, LONG_TERM_KEY..=IDENTITY_ADDRESS) if encrypted => self.key(code, pdu, port),
            _ => self.fail(Fault::Unsafe, port),
        }
    }

    /// Calls `f` with the 16 bytes after the code of `pdu`, high byte first.
    fn with_key(&mut self, pdu: &[u8], port: &mut dyn Port, f: fn(&mut Self, Key, &mut dyn Port) -> Act) -> Act {
        match bytes(pdu, 1) {
            Some(k) if pdu.len() == 17 => f(self, turned(k), port),
            _ => self.fail(Fault::Unsafe, port),
        }
    }

    fn features(&mut self, r: [u8; 7], port: &mut dyn Port) -> Act {
        let [_, io, oob, auth, size, ours, theirs] = r;
        self.response = r;
        // Nothing was given to it another way, no key is asked of us, and
        // none sent that was not asked for.
        if io > KEYBOARD_DISPLAY || oob != 0 || ours != 0 || theirs & !self.request[6] != 0 {
            return self.fail(Fault::Unsafe, port);
        }
        if size != 16 {
            return self.fail(Fault::ShortKey, port);
        }
        self.secure = auth & SECURE != 0;
        self.method = match io {
            KEYBOARD_ONLY => Method::Passkey,
            KEYBOARD_DISPLAY if !self.secure => Method::Passkey,
            DISPLAY_YES_NO | KEYBOARD_DISPLAY if self.secure => Method::Compare,
            _ => Method::NoCode,
        };
        self.keys.secure = self.secure;
        self.keys.authenticated = self.method != Method::NoCode;
        self.wanted = theirs & if self.secure { WANT_IDENTITY } else { WANT_LTK | WANT_IDENTITY };
        if !self.secure && self.wanted & WANT_LTK == 0 {
            // It would be paired until the link ends only.
            return self.fail(Fault::Unsafe, port);
        }
        if self.method == Method::Passkey {
            // Each of the million numbers as likely as any other.
            const EVEN: u32 = u32::MAX - u32::MAX % 1_000_000;
            loop {
                let mut b = [0; 4];
                port.random(&mut b);
                let n = u32::from_le_bytes(b);
                if n < EVEN {
                    self.passkey = n % 1_000_000;
                    break;
                }
            }
        }
        if self.secure {
            let Some(own) = self.own else { return self.fail(Fault::Unsafe, port) };
            self.at = At::PeerKey;
            port.send(&Pdu::of(&[&[PUBLIC_KEY], &turned(own.x), &turned(own.y)]));
            return Act::Nothing;
        }
        self.next_round(port);
        if self.method == Method::Passkey { Act::Show(self.passkey) } else { Act::Nothing }
    }

    fn peer_key(&mut self, x: &[u8; 32], y: &[u8; 32], port: &mut dyn Port) -> Act {
        /// The private keys of these are in the specification.
        const DEBUG: [[u8; 32]; 2] = [
            [
                0x20, 0xB0, 0x03, 0xD2, 0xF2, 0x97, 0xBE, 0x2C, 0x5E, 0x2C, 0x83, 0xA7, 0xE9, 0xF9, 0xA5, 0xB9, 0xEF, 0xF4, 0x91, 0x11, 0xAC, 0xF4, 0xFD,
                0xDB, 0xCC, 0x03, 0x01, 0x48, 0x0E, 0x35, 0x9D, 0xE6,
            ],
            [
                0x1E, 0xA1, 0xF0, 0xF0, 0x1F, 0xAF, 0x1D, 0x96, 0x09, 0x59, 0x22, 0x84, 0xF1, 0x9E, 0x4C, 0x00, 0x47, 0xB5, 0x8A, 0xFD, 0x86, 0x15, 0xA6,
                0x9F, 0x55, 0x90, 0x77, 0xB2, 0x2F, 0xAA, 0xA1, 0x90,
            ],
        ];
        let Some(peer) = Affine::new(x, y) else { return self.fail(Fault::Unsafe, port) };
        // Ours sent back, or its mirror, would let it answer with our words.
        if DEBUG.contains(x) || self.own.is_none_or(|own| own.x == *x) {
            return self.fail(Fault::Unsafe, port);
        }
        self.peer = Some(peer);
        if self.method == Method::Passkey {
            self.next_round(port);
            return Act::Show(self.passkey);
        }
        self.at = At::Confirm;
        Act::Nothing
    }

    /// Our random number and its confirm value: once, or for each bit of the
    /// digits over secure connections.
    fn next_round(&mut self, port: &mut dyn Port) {
        port.random(&mut self.na);
        let c = self.confirm_of(true);
        self.at = At::Confirm;
        port.send(&Pdu::of(&[&[CONFIRM], &turned(c)]));
    }

    /// The confirm value of this round: ours, or what theirs must be.
    fn confirm_of(&self, ours: bool) -> Key {
        let n = if ours { &self.na } else { &self.nb };
        if self.secure {
            let (a, b) = self.xs();
            let bit = if self.method == Method::Passkey { 0x80 | (self.passkey >> self.round & 1) as u8 } else { 0 };
            return if ours { f4(&a, &b, n, bit) } else { f4(&b, &a, n, bit) };
        }
        let (preq, pres) = (turned(self.request), turned(self.response));
        c1(&self.temporary(), n, &pres, &preq, &self.us.whole(), &self.them.whole())
    }

    /// The digits as a key: zero when there are none.
    fn temporary(&self) -> Key {
        (self.passkey as u128).to_be_bytes()
    }

    /// Both public keys' x: ours, theirs.
    fn xs(&self) -> ([u8; 32], [u8; 32]) {
        let x = |p: Option<Affine>| p.map_or([0; 32], |p| p.x);
        (x(self.own), x(self.peer))
    }

    fn confirmed(&mut self, c: Key, port: &mut dyn Port) -> Act {
        self.cb = c;
        if self.secure && self.method != Method::Passkey {
            port.random(&mut self.na);
        } else if ct_eq(&c, &self.confirm_of(true)) {
            // Our own sent back: it does not know the digits.
            return self.fail(Fault::Unsafe, port);
        }
        self.at = At::Random;
        port.send(&Pdu::of(&[&[RANDOM], &turned(self.na)]));
        Act::Nothing
    }

    fn revealed(&mut self, n: Key, port: &mut dyn Port) -> Act {
        self.nb = n;
        if !ct_eq(&self.confirm_of(false), &self.cb) || ct_eq(&self.na, &self.nb) {
            return self.fail(Fault::WrongCode, port);
        }
        if !self.secure {
            // The link's key is made of both numbers.
            self.keys.ltk = s1(&self.temporary(), &self.nb, &self.na);
            return if self.method == Method::NoCode { self.ask(Act::NoCode) } else { self.encrypt() };
        }
        if self.method == Method::Passkey {
            self.round += 1;
            if self.round < 20 {
                self.next_round(port);
                return Act::Nothing;
            }
        }
        let Some(peer) = self.peer else { return self.fail(Fault::Unsafe, port) };
        self.ladder = Some(Ladder::new(&self.private, &peer));
        self.at = At::Secret;
        Act::Nothing
    }

    fn ask(&mut self, what: Act) -> Act {
        self.at = At::Asking;
        what
    }

    fn encrypt(&mut self) -> Act {
        self.at = At::Encrypting;
        Act::Encrypt(self.keys.ltk)
    }

    fn have_secret(&mut self, port: &mut dyn Port) -> Act {
        wipe(&mut self.private);
        let (a, b) = self.xs();
        match self.method {
            Method::Compare => self.ask(Act::Compare(g2(&a, &b, &self.na, &self.nb))),
            Method::NoCode => self.ask(Act::NoCode),
            Method::Passkey => self.send_check(port),
        }
    }

    /// The user's answer to `Compare` or `NoCode`.
    pub fn answer(&mut self, yes: bool, port: &mut dyn Port) -> Act {
        match (self.at == At::Asking, yes) {
            (false, _) => Act::Nothing,
            (_, false) => self.fail(Fault::Refused, port),
            _ if self.secure => self.send_check(port),
            _ => self.encrypt(),
        }
    }

    fn send_check(&mut self, port: &mut dyn Port) -> Act {
        let (a, b) = (self.us.whole(), self.them.whole());
        let (mac, ltk) = f5(&self.secret, &self.na, &self.nb, &a, &b);
        wipe(&mut self.secret);
        self.keys.ltk = ltk;
        let r = self.temporary();
        let io = |features: &[u8; 7]| [features[3], features[2], features[1]];
        let ours = f6(&mac, &self.na, &self.nb, &r, &io(&self.request), &a, &b);
        self.expected = f6(&mac, &self.nb, &self.na, &r, &io(&self.response), &b, &a);
        self.at = At::Check;
        port.send(&Pdu::of(&[&[CHECK], &turned(ours)]));
        Act::Nothing
    }

    fn checked(&mut self, e: Key, port: &mut dyn Port) -> Act {
        if !ct_eq(&e, &self.expected) {
            return self.fail(Fault::WrongCode, port);
        }
        self.encrypt()
    }

    /// The link is encrypted with the key of `Act::Encrypt`, or it did not
    /// work.
    pub fn encrypted(&mut self, on: bool, port: &mut dyn Port) -> Act {
        if self.at != At::Encrypting {
            return Act::Nothing;
        }
        if !on {
            return self.fail(Fault::WrongCode, port);
        }
        self.at = At::Keys;
        if !self.secure {
            // That key was for now: the lasting one comes from the device.
            self.keys.ltk = [0; 16];
        }
        self.maybe_done(port)
    }

    /// One of the keys the device was asked for: each comes in two packets.
    fn key(&mut self, code: u8, pdu: &[u8], port: &mut dyn Port) -> Act {
        let part = 1 << (code - LONG_TERM_KEY);
        let want = if code <= DIVERSIFIER { WANT_LTK } else { WANT_IDENTITY };
        if self.wanted & want == 0 || self.half & part != 0 {
            return self.fail(Fault::Unsafe, port);
        }
        let good = match code {
            LONG_TERM_KEY => bytes(pdu, 1).map(|k| self.keys.ltk = turned(k)).is_some() && pdu.len() == 17,
            IDENTITY_KEY => bytes(pdu, 1).map(|k| self.keys.irk = turned(k)).is_some() && pdu.len() == 17,
            DIVERSIFIER => match (super::le16(pdu, 1), bytes(pdu, 3)) {
                (Some(d), Some(r)) => {
                    (self.keys.ediv, self.keys.rand) = (d, r);
                    pdu.len() == 11
                }
                _ => false,
            },
            _ => match (pdu.get(1), bytes(pdu, 2)) {
                (Some(kind @ 0..=1), Some(b)) => {
                    self.keys.identity = Addr { kind: if *kind == 0 { Kind::Public } else { Kind::Random }, bytes: b };
                    pdu.len() == 8
                }
                _ => false,
            },
        };
        if !good {
            return self.fail(Fault::Unsafe, port);
        }
        self.half |= part;
        for (want, parts) in [(WANT_LTK, 0b0011), (WANT_IDENTITY, 0b1100)] {
            if self.half & parts == parts {
                self.wanted &= !want;
            }
        }
        self.maybe_done(port)
    }

    fn maybe_done(&mut self, port: &mut dyn Port) -> Act {
        if self.wanted != 0 {
            return Act::Nothing;
        }
        let k = &self.keys;
        // It is who it says it is: the address it keeps is the one it was
        // reached at, or the key it gave made that one.
        let honest = if self.them.is_resolvable() {
            k.identity == self.them || k.identity.is_identity() && k.irk != [0; 16] && resolves(&k.irk, &self.them.bytes)
        } else {
            k.identity == self.them
        };
        if !honest || k.ltk == [0; 16] {
            return self.fail(Fault::Unsafe, port);
        }
        self.at = At::Over;
        Act::Done(self.keys)
    }
}

#[cfg(test)]
mod tests;
