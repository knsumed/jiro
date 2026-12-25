use super::*;
use crate::bt::toolbox::Key;

const US: Addr = Addr { kind: Kind::Public, bytes: [1, 2, 3, 4, 5, 6] };
const THEM: Addr = Addr { kind: Kind::Random, bytes: [9, 8, 7, 6, 5, 0xC4] };

/// The device: it answers as one should, but for what a test changes.
struct Device {
    io: u8,
    auth: u8,
    size: u8,
    keys: u8,
    addr: Addr,
    irk: Key,
    /// What the user types or sees on it; None: it shows nothing.
    passkey: u32,
    private: [u8; 32],
    preq: [u8; 7],
    pres: [u8; 7],
    ours: Option<Affine>,
    theirs: Option<Affine>,
    ca: Key,
    na: Key,
    nb: Key,
    round: u32,
    ltk: Key,
    /// A change to each packet it sends.
    lie: fn(&mut Vec<u8>),
    /// What the PC sent last.
    last: Vec<u8>,
    seed: u8,
}

struct Wire {
    out: Vec<Vec<u8>>,
    seed: u32,
}

impl Port for Wire {
    fn send(&mut self, pdu: &[u8]) {
        self.out.push(pdu.to_vec());
    }
    fn random(&mut self, out: &mut [u8]) {
        for b in out {
            self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *b = (self.seed >> 16) as u8;
        }
    }
}

fn whole(mut l: Ladder) -> Affine {
    while !l.step(64) {}
    l.end().unwrap()
}

const SECURE_KEYBOARD: (u8, u8) = (KEYBOARD_ONLY, 0x0D);
const SECURE_MOUSE: (u8, u8) = (3, 0x09);
const SECURE_SCREEN: (u8, u8) = (DISPLAY_YES_NO, 0x0D);
const OLD_KEYBOARD: (u8, u8) = (KEYBOARD_ONLY, 0x05);
const OLD_MOUSE: (u8, u8) = (3, 0x01);

impl Device {
    fn new((io, auth): (u8, u8)) -> Device {
        Device {
            io,
            auth,
            size: 16,
            keys: if auth & 8 != 0 { 2 } else { 3 },
            addr: THEM,
            irk: [0x55; 16],
            passkey: 0,
            private: [0x37; 32],
            preq: [0; 7],
            pres: [0; 7],
            ours: None,
            theirs: None,
            ca: [0; 16],
            na: [0; 16],
            nb: [0; 16],
            round: 0,
            ltk: [0; 16],
            lie: |_| {},
            last: vec![],
            seed: 1,
        }
    }

    fn confirm(&mut self) -> Vec<u8> {
        self.seed += 1;
        self.nb = [self.seed; 16];
        let c = self.confirm_of(&self.nb.clone(), false);
        [&[CONFIRM][..], &turned(c)].concat()
    }

    fn confirm_of(&self, n: &Key, pc: bool) -> Key {
        if self.auth & 8 == 0 {
            let k = (self.passkey as u128).to_be_bytes();
            return c1(&k, n, &turned(self.pres), &turned(self.preq), &US.whole(), &self.addr.whole());
        }
        let bit = if self.io == KEYBOARD_ONLY { 0x80 | (self.passkey >> self.round & 1) as u8 } else { 0 };
        let (us, them) = (self.ours.unwrap().x, self.theirs.unwrap().x);
        if pc { f4(&them, &us, n, bit) } else { f4(&us, &them, n, bit) }
    }

    fn answer(&mut self, p: &[u8]) -> Vec<Vec<u8>> {
        self.last = p.to_vec();
        let secure = self.auth & 8 != 0;
        let mut out = match p[0] {
            REQUEST => {
                self.preq = p.try_into().unwrap();
                self.pres = [RESPONSE, self.io, 0, self.auth, self.size, 0, self.keys];
                vec![self.pres.to_vec()]
            }
            PUBLIC_KEY => {
                self.theirs = Affine::new(&turned(bytes(p, 1).unwrap()), &turned(bytes(p, 33).unwrap()));
                assert!(self.theirs.is_some());
                let own = whole(Ladder::public(&self.private));
                self.ours = Some(own);
                let mut out = vec![[&[PUBLIC_KEY][..], &turned(own.x), &turned(own.y)].concat()];
                if self.io != KEYBOARD_ONLY {
                    out.push(self.confirm());
                }
                out
            }
            CONFIRM => {
                self.ca = turned(bytes(p, 1).unwrap());
                vec![self.confirm()]
            }
            RANDOM => {
                self.na = turned(bytes(p, 1).unwrap());
                if (!secure || self.io == KEYBOARD_ONLY) && self.confirm_of(&self.na, true) != self.ca {
                    return vec![vec![FAILED, 4]];
                }
                self.round += 1;
                vec![[&[RANDOM][..], &turned(self.nb)].concat()]
            }
            CHECK => {
                let secret = whole(Ladder::new(&self.private, &self.theirs.unwrap())).x;
                let (a, b) = (US.whole(), self.addr.whole());
                let (mac, ltk) = f5(&secret, &self.na, &self.nb, &a, &b);
                self.ltk = ltk;
                let r = (if self.io == KEYBOARD_ONLY { self.passkey as u128 } else { 0 }).to_be_bytes();
                assert_eq!(p[1..], turned(f6(&mac, &self.na, &self.nb, &r, &[self.preq[3], 0, 1], &a, &b)));
                let e = f6(&mac, &self.nb, &self.na, &r, &[self.pres[3], 0, self.io], &b, &a);
                vec![[&[CHECK][..], &turned(e)].concat()]
            }
            FAILED => vec![],
            _ => panic!("{p:?}"),
        };
        out.iter_mut().for_each(self.lie);
        out
    }

    /// The keys it gives once the link is encrypted.
    fn give(&self) -> Vec<Vec<u8>> {
        let mut out = vec![];
        if self.keys & 1 != 0 {
            out.push([&[LONG_TERM_KEY][..], &[0x77; 16]].concat());
            out.push([&[DIVERSIFIER, 0x34, 0x12][..], &[6; 8]].concat());
        }
        if self.keys & 2 != 0 {
            out.push([&[IDENTITY_KEY][..], &turned(self.irk)].concat());
            out.push([&[IDENTITY_ADDRESS, 1][..], &THEM.bytes].concat());
        }
        out.iter_mut().for_each(self.lie);
        out
    }
}

/// Pairs, `user` answering what is asked; how it ends, and what was asked.
fn pair(d: &mut Device, user: bool) -> (Act, Vec<Act>) {
    let mut w = Wire { out: vec![], seed: 7 };
    let mut p = Pairing::new(US, d.addr, 0, &mut w);
    let (mut now, mut asked) = (0, vec![]);
    let mut acts = vec![];
    loop {
        now += 10;
        assert!(now < 40_000, "for ever");
        acts.push(p.step(now, &mut w));
        for q in std::mem::take(&mut w.out) {
            for a in d.answer(&q) {
                acts.push(p.receive(&a, false, now, &mut w));
            }
        }
        while !acts.is_empty() {
            match acts.remove(0) {
                Act::Nothing => {}
                Act::Show(n) => {
                    asked.push(Act::Show(n));
                    // The user types them, or the hostile test's own.
                    if d.passkey == 0 {
                        d.passkey = n;
                    }
                }
                a @ (Act::Compare(_) | Act::NoCode) => {
                    asked.push(a);
                    assert!(p.waits_for_user());
                    if let Act::Compare(n) = a {
                        assert_eq!(n, g2(&d.theirs.unwrap().x, &d.ours.unwrap().x, &d.na, &d.nb));
                    }
                    acts.push(p.answer(user, &mut w));
                }
                Act::Encrypt(k) => {
                    if d.auth & 8 != 0 {
                        assert_eq!(k, d.ltk);
                    } else {
                        assert_eq!(k, s1(&(d.passkey as u128).to_be_bytes(), &d.nb, &d.na));
                    }
                    acts.push(p.encrypted(true, &mut w));
                    acts.extend(d.give().iter().map(|k| p.receive(k, true, now, &mut w)));
                }
                over => {
                    w.out.iter().for_each(|q| d.last = q.clone());
                    assert_eq!((p.step(now, &mut w), p.answer(true, &mut w)), (Act::Nothing, Act::Nothing));
                    return (over, asked);
                }
            }
        }
    }
}

#[test]
fn every_kind_of_device_pairs() {
    for (what, code, secure) in [(SECURE_KEYBOARD, true, true), (SECURE_MOUSE, false, true), (SECURE_SCREEN, true, true), (OLD_KEYBOARD, true, false), (OLD_MOUSE, false, false)] {
        let mut d = Device::new(what);
        let (end, asked) = pair(&mut d, true);
        let Act::Done(k) = end else { panic!("{what:?} {end:?}") };
        assert_eq!(asked.len(), 1, "{what:?}");
        assert_eq!((k.authenticated, k.secure, k.identity, k.irk), (code, secure, THEM, [0x55; 16]), "{what:?}");
        assert_eq!(asked[0] == Act::NoCode, !code);
        if secure {
            assert_eq!((k.ltk, k.ediv), (d.ltk, 0));
        } else {
            assert_eq!((k.ltk, k.ediv, k.rand), ([0x77; 16], 0x1234, [6; 8]));
        }
    }
}

#[test]
fn the_user_says_no() {
    for what in [SECURE_MOUSE, SECURE_SCREEN, OLD_MOUSE] {
        let mut d = Device::new(what);
        assert_eq!(pair(&mut d, false).0, Act::Failed(Fault::Refused));
        assert_eq!(d.last, [FAILED, 0x0C]);
    }
}

#[test]
fn an_address_that_changes() {
    // The device in between has an address its identity key made, or not.
    let irk = [0x55; 16];
    let mut addr = Addr { kind: Kind::Random, bytes: [0, 0, 0, 1, 2, 0x43] };
    let n = (0..=0xFF_FFFFu32).find(|n| {
        addr.bytes[..3].copy_from_slice(&n.to_le_bytes()[..3]);
        resolves(&irk, &addr.bytes)
    });
    assert!(n.is_some() && addr.is_resolvable());
    let mut d = Device { addr, ..Device::new(SECURE_KEYBOARD) };
    assert!(matches!(pair(&mut d, true).0, Act::Done(k) if k.identity == THEM));
    let mut d = Device { addr, irk: [0x56; 16], ..Device::new(SECURE_KEYBOARD) };
    assert_eq!(pair(&mut d, true).0, Act::Failed(Fault::Unsafe));
}

/// What a hostile device does, and what comes of it.
#[test]
fn hostile_devices_are_refused() {
    let ends = |d: Device, why| {
        let mut d = d;
        let (end, asked) = pair(&mut d, true);
        assert_eq!(end, Act::Failed(why));
        asked.len()
    };
    let with = |what, lie| Device { lie, ..Device::new(what) };
    // Keys that are too short, that are given to it, that it lacks.
    ends(Device { size: 15, ..Device::new(SECURE_KEYBOARD) }, Fault::ShortKey);
    ends(Device { size: 7, ..Device::new(OLD_KEYBOARD) }, Fault::ShortKey);
    ends(Device { size: 17, ..Device::new(OLD_KEYBOARD) }, Fault::ShortKey);
    ends(Device { keys: 7, ..Device::new(SECURE_KEYBOARD) }, Fault::Unsafe);
    ends(Device { keys: 0, ..Device::new(OLD_KEYBOARD) }, Fault::Unsafe);
    // The debug key.
    let debug = [
        0x3f, 0x49, 0xf6, 0xd4, 0xa3, 0xc5, 0x5f, 0x38, 0x74, 0xc9, 0xb3, 0xe3, 0xd2, 0x10, 0x3f, 0x50, 0x4a, 0xff, 0x60, 0x7b, 0xeb, 0x40, 0xb7, 0x99, 0x58, 0x99, 0xb8,
        0xa6, 0xcd, 0x3c, 0x1a, 0xbd,
    ];
    assert_eq!(ends(Device { private: debug, ..Device::new(SECURE_MOUSE) }, Fault::Unsafe), 0);
    // A point off the curve; one of zeros (CVE-2018-5383).
    assert_eq!(ends(with(SECURE_MOUSE, |p| if p[0] == PUBLIC_KEY { p[40] ^= 1 }), Fault::Unsafe), 0);
    assert_eq!(ends(with(SECURE_MOUSE, |p| if p[0] == PUBLIC_KEY { p[33..].fill(0) }), Fault::Unsafe), 0);
    // Another number than it had promised.
    ends(with(SECURE_SCREEN, |p| if p[0] == RANDOM { p[1] ^= 1 }), Fault::WrongCode);
    ends(with(SECURE_SCREEN, |p| if p[0] == CHECK { p[1] ^= 1 }), Fault::WrongCode);
    ends(with(OLD_MOUSE, |p| if p[0] == RANDOM { p[1] ^= 1 }), Fault::WrongCode);
    // It says no; it says what does not come now; it is cut short.
    ends(with(OLD_MOUSE, |p| if p[0] == CONFIRM { *p = vec![FAILED, 5] }), Fault::Theirs);
    ends(with(OLD_MOUSE, |p| if p[0] == CONFIRM { p[0] = CHECK }), Fault::Unsafe);
    ends(with(OLD_MOUSE, |p| if p[0] == CONFIRM { p.pop().unwrap(); }), Fault::Unsafe);
    // Another's address, a key twice.
    ends(with(OLD_MOUSE, |p| if p[0] == IDENTITY_ADDRESS { p[2] ^= 1 }), Fault::Unsafe);
    ends(with(OLD_MOUSE, |p| if p[0] == DIVERSIFIER { *p = [&[LONG_TERM_KEY][..], &[0x77; 16]].concat() }), Fault::Unsafe);
    ends(with(OLD_MOUSE, |p| if p[0] == LONG_TERM_KEY { p[1..].fill(0) }), Fault::Unsafe);
    // Digits that are not the ones shown.
    for what in [SECURE_KEYBOARD, OLD_KEYBOARD] {
        let mut d = Device { passkey: 999_999, ..Device::new(what) };
        assert!(matches!(pair(&mut d, true).0, Act::Failed(Fault::WrongCode | Fault::Theirs)));
    }
}

#[test]
fn our_own_words_sent_back() {
    // All that is asked comes back: our public key is one we refuse.
    let mut w = Wire { out: vec![], seed: 7 };
    let mut p = Pairing::new(US, THEM, 0, &mut w);
    while w.out.is_empty() {
        p.step(0, &mut w);
    }
    let r = [RESPONSE, 3, 0, 9, 16, 0, 0];
    p.receive(&r, false, 0, &mut w);
    let own = w.out[1].clone();
    assert_eq!(p.receive(&own, false, 0, &mut w), Act::Failed(Fault::Unsafe));
    // Our own confirm value, to one that does not know the digits.
    let mut p = Pairing::new(US, THEM, 0, &mut w);
    w.out.clear();
    while w.out.is_empty() {
        p.step(0, &mut w);
    }
    assert!(matches!(p.receive(&[RESPONSE, 2, 0, 5, 16, 0, 3], false, 0, &mut w), Act::Show(_)));
    let own = w.out[1].clone();
    assert_eq!(p.receive(&own, false, 0, &mut w), Act::Failed(Fault::Unsafe));
}

#[test]
fn keys_only_over_an_encrypted_link_and_in_time() {
    let mut w = Wire { out: vec![], seed: 7 };
    let mut p = Pairing::new(US, THEM, 0, &mut w);
    p.at = At::Encrypting;
    p.wanted = 1;
    assert_eq!(p.encrypted(true, &mut w), Act::Nothing);
    assert_eq!(p.receive(&[&[LONG_TERM_KEY][..], &[1; 16]].concat(), false, 0, &mut w), Act::Failed(Fault::Unsafe));
    let mut p = Pairing::new(US, THEM, 0, &mut w);
    assert_eq!(p.step(PATIENCE_MS + 1, &mut w), Act::Failed(Fault::TooSlow));
    assert_eq!(p.step(PATIENCE_MS * 9, &mut w), Act::Nothing);
}

#[test]
fn nonsense_never_panics() {
    let mut w = Wire { out: vec![], seed: 99 };
    for at in [At::OwnKey, At::Features, At::PeerKey, At::Confirm, At::Random, At::Secret, At::Asking, At::Check, At::Encrypting, At::Keys] {
        for code in 0..=16 {
            for n in [0, 1, 6, 7, 8, 11, 16, 17, 64, 65, 66] {
                for secure in [false, true] {
                    let mut p = Pairing::new(US, THEM, 0, &mut w);
                    (p.at, p.secure, p.wanted) = (at, secure, 3);
                    let mut b = vec![0; n + 1];
                    w.random(&mut b);
                    b[0] = code;
                    p.receive(&b[..n], true, 0, &mut w);
                }
            }
        }
        w.out.clear();
    }
}
