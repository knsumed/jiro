use super::super::frame::tests::{beacon, RSN_WPA2, RSN_WPA3};
use super::super::keys::tests::{gtk, igtk, message, wrap, FIRST, THIRD};
use super::*;

pub const OWN: Mac = [2, 0, 0, 0, 0, 2];
pub const AP: Mac = [2, 0, 0, 0, 0, 1];

/// A driver and a model of its card, in place of the air.
pub trait Via: Radio {
    /// A frame on this channel.
    fn hear(&mut self, f: &[u8], channel: u8);
    /// What the driver heard until now: frame, signal and channel.
    fn tick(&mut self, now: u64) -> Vec<(Vec<u8>, i8, u8)>;
    /// What the card sent since.
    fn sent(&mut self) -> Vec<Vec<u8>>;
}

#[derive(Default)]
pub struct Air {
    channel: u8,
    pub peer: Option<Peer>,
    pub sent: Vec<Vec<u8>>,
    pub via: Option<Box<dyn Via>>,
    /// Without a driver: whether there are blocks of frames, and each lane.
    pub ready: Option<bool>,
    pub blocks: [Option<Block>; LANES],
}

impl Radio for Air {
    fn tune(&mut self, channel: u8, peer: Option<Peer>) {
        (self.channel, self.peer) = (channel, peer);
        if let Some(v) = &mut self.via {
            v.tune(channel, peer);
        }
    }

    fn ready(&self) -> bool {
        self.via.as_ref().is_none_or(|v| v.ready())
    }

    fn send(&mut self, frame: &[u8], data: bool) -> bool {
        if let Some(v) = &mut self.via {
            let sent = v.send(frame, data);
            self.sent.extend(v.sent());
            return sent;
        }
        self.sent.push(frame.to_vec());
        true
    }

    fn after(&self, channel: u8) -> Option<u8> {
        self.via.as_ref().map_or((channel < CHANNELS).then_some(channel + 1), |v| v.after(channel))
    }

    fn asks(&self, channel: u8) -> bool {
        self.via.as_ref().map_or(channel <= ASK_UP_TO, |v| v.asks(channel))
    }

    fn leave(&mut self) {
        if let Some(v) = &mut self.via {
            v.leave();
        }
    }

    fn widest(&self, channel: u8, bssid: &Mac) -> u8 {
        self.via.as_ref().map_or(20, |v| v.widest(channel, bssid))
    }

    fn n(&self, channel: u8) -> bool {
        self.via.as_ref().is_none_or(|v| v.n(channel))
    }

    fn streams(&self) -> usize {
        self.via.as_ref().map_or(1, |v| v.streams())
    }

    fn block(&mut self, lane: usize, what: Option<Block>) -> bool {
        if let Some(v) = &mut self.via {
            return v.block(lane, what);
        }
        self.blocks[lane] = what;
        self.ready.is_some()
    }

    fn blocks(&self, lane: usize) -> Option<bool> {
        self.via.as_ref().map_or(self.ready.filter(|r| *r), |v| v.blocks(lane))
    }

    fn has_room(&self) -> bool {
        true
    }

    fn strong(&self) -> bool {
        true
    }

    fn random(&mut self, out: &mut [u8]) {
        out.iter_mut().enumerate().for_each(|(i, b)| *b = (7 * i + 3) as u8);
    }
}

/// A station, the air, an access point and the time.
pub struct World {
    pub on: u8,
    pub st: Box<Station>,
    pub air: Air,
    pub known: Known,
    pub now: u64,
    beacon: Vec<u8>,
    pub got: Vec<Vec<u8>>,
    pub keys: Keys,
    counter: u64,
}

pub fn net(secret: &str) -> Network {
    Network { name: Name::new(b"home").unwrap(), secret: Secret::new(secret.as_bytes()).unwrap(), only_wpa3: false, hidden: false }
}

/// 802.1X keys' text, as the last frame of the station has it.
const EAPOL: usize = 34;

impl World {
    pub fn new(rsn: &[u8]) -> World {
        World::with(rsn, 6, None)
    }

    pub fn with(rsn: &[u8], on: u8, via: Option<Box<dyn Via>>) -> World {
        let on = [on];
        let rates: (u8, &[u8]) = (frame::E_RATES, &[0x82, 0x84, 0x8B, 0x96, 12, 18, 24, 36]);
        let wmm: (u8, &[u8]) = (frame::E_VENDOR, &[0, 0x50, 0xF2, 2, 1, 1, 0]);
        let mut list = vec![(frame::E_SSID, &b"home"[..]), rates, (3, &on), wmm];
        if !rsn.is_empty() {
            list.push((frame::E_RSN, rsn));
        }
        let caps = if rsn.is_empty() { 1 } else { 0x11 };
        let mut st = Box::new(Station::new(OWN));
        st.room = Some(blocks::tests::room());
        World { on: on[0], st, air: Air { via, ..Air::default() }, known: Known::NONE, now: 0, beacon: beacon(caps, &list), got: vec![], keys: Keys::default(), counter: 0 }
    }

    /// Its access point has 802.11n, in two streams.
    pub fn n(mut self) -> World {
        self.beacon.extend([frame::E_HT, 26, 0x2C, 0, 0x17, 0xFF, 0xFF]);
        self.beacon.extend([0; 21]);
        self
    }

    /// And 802.11ac, on 80 MHz of which its channel (36) is the first part.
    pub fn ac(mut self) -> World {
        self = self.n();
        let ht = self.beacon.len() - 26;
        self.beacon[ht] |= 2;
        self.beacon.extend([61, 22, 36, 5]);
        self.beacon.extend([0; 20]);
        self.beacon.extend([frame::E_VHT, 12, 0x20, 0, 0, 0, 0xFA, 0xFF, 0, 0, 0xFA, 0xFF, 0, 0]);
        self.beacon.extend([192, 5, 1, 42, 0, 0, 0]);
        self
    }

    pub fn hear(&mut self, f: &[u8]) {
        if let Some(v) = &mut self.air.via {
            v.hear(f, self.on);
            return self.tick();
        }
        let (mut f, got) = (f.to_vec(), &mut self.got);
        self.st.receive(&mut f, 6, -50, self.now, &mut self.air, &mut |f| got.push(f.to_vec()));
    }

    /// What the driver heard goes to the station.
    fn tick(&mut self) {
        let Some(v) = &mut self.air.via else { return };
        let (heard, got) = (v.tick(self.now), &mut self.got);
        self.air.sent.extend(self.air.via.as_mut().unwrap().sent());
        for (mut f, signal, channel) in heard {
            self.st.receive(&mut f, channel, signal, self.now, &mut self.air, &mut |f| got.push(f.to_vec()));
        }
    }

    /// Ticks, the access point's beacons heard on its channel.
    pub fn run(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.now += 10;
            if self.now % 100 == 0 && (self.air.channel == self.on || self.air.via.is_some()) {
                self.hear(&self.beacon.clone());
            }
            self.tick();
            self.st.step(&mut self.known, self.now, &mut self.air);
            let got = &mut self.got;
            self.st.late(self.now, &mut self.air, &mut |f| got.push(f.to_vec()));
        }
    }

    pub fn until(&mut self, kind: u8) -> Vec<u8> {
        for _ in 0..1000 {
            if let Some(i) = self.air.sent.iter().position(|f| f[0] == kind) {
                let f = self.air.sent[i].clone();
                self.air.sent.clear();
                return f;
            }
            self.run(10);
        }
        panic!("no {kind:x}: {:?}", self.st.error);
    }

    pub fn manage(&mut self, kind: u8, to: &Mac, body: &[u8]) {
        let mut b = [0; 600];
        let mut w = Writer::new(&mut b, kind, 0, to, &AP, &AP, 1);
        w.put(body);
        let n = w.len;
        self.hear(&b[..n]);
    }

    /// A data frame with these flags and text.
    pub fn frame(&self, flags: u8, seq: u16, piece: u8, qos: u8, to: &Mac, text: &[u8]) -> Vec<u8> {
        let mut b = [0; 3000];
        let mut w = Writer::new(&mut b, frame::QOS_DATA, frame::FROM_DS | flags, to, &AP, &[9; 6], seq);
        w.buf[22] |= piece;
        w.put(&[qos, 0]).put(text);
        let n = w.len;
        b[..n].to_vec()
    }

    pub fn sealed(&mut self, flags: u8, seq: u16, piece: u8, qos: u8, to: &Mac, text: &[u8]) -> Vec<u8> {
        let room = [&[0; 8][..], text, &[0; 8]].concat();
        let mut f = self.frame(flags, seq, piece, qos, to, &room);
        let h = Head::parse(&f).unwrap();
        assert!(self.keys.seal(&mut f, &h, text.len()));
        f
    }

    fn eapol(&mut self, m: &[u8]) -> Vec<u8> {
        self.air.sent.clear();
        let f = self.frame(0, 2, 0, 0, &OWN, &[&SNAP[..], &[0x88, 0x8E], m].concat());
        self.hear(&f);
        self.air.sent.pop().unwrap_or_default()
    }

    /// The access point's side from the association on, with the key `pmk`.
    fn shake(&mut self, akm: u8, rsn: &[u8], pmk: [u8; 32]) {
        self.until(frame::ASSOC_REQUEST);
        self.manage(frame::ASSOC_ANSWER, &OWN, &[0x11, 0, 0, 0, 1, 0xC0]);
        let second = self.eapol(&message(akm, FIRST, 1, 7, &[], None));
        assert_eq!(self.air.peer.unwrap().aid, 1);
        // The access point's handshake is the station's with its nonce.
        let nonce: [u8; 32] = second[EAPOL + 17..EAPOL + 49].try_into().unwrap();
        let hs = Handshake::new(akm, akm != frame::PSK, pmk, AP, OWN, Kept::NONE, (Kept::NONE, Kept::NONE), nonce);
        let (kck, kek, tk) = hs.parts(&[7; 32]);
        self.keys.pair(&tk).unwrap();
        self.counter = 2;
        let data = [&[48, rsn.len() as u8], rsn, &gtk(1, 3), &igtk(4)].concat();
        let third = message(akm, THIRD, 2, 7, &wrap(&kek, &data), Some(&kck));
        let fourth = self.eapol(&third);
        assert_eq!(fourth[1] & frame::PROTECTED, 0, "the last message is in the clear");
        assert!(self.st.online());
        // Again, as after a lost answer: answered, with no other effect.
        assert!(self.eapol(&message(akm, THIRD, 3, 7, &wrap(&kek, &data), Some(&kck))).len() > EAPOL);
        self.run(20);
    }

    fn online(rsn: &[u8]) -> World {
        World::new(rsn).joined(rsn)
    }

    /// Joins with WPA2.
    pub fn joined(self, rsn: &[u8]) -> World {
        let mut w = self;
        w.known.put(net("password"));
        w.until(frame::AUTH);
        w.manage(frame::AUTH, &OWN, &[0, 0, 2, 0, 0, 0]);
        w.shake(frame::PSK, rsn, Pbkdf2::new(b"password", b"home", 4096).step(4096).unwrap());
        w
    }

    pub fn wpa3() -> World {
        World::new(RSN_WPA3).joined3()
    }

    pub fn joined3(self) -> World {
        let mut w = self;
        w.st.connect(net("password"), &mut w.air);
        let f = w.until(frame::AUTH);
        assert_eq!(f[24..32], [3, 0, 1, 0, 0, 0, 19, 0]);
        // It is busy: it wants its token back.
        w.manage(frame::AUTH, &OWN, &[3, 0, 1, 0, 76, 0, 19, 0, 5, 6, 7]);
        let f = w.until(frame::AUTH);
        assert_eq!(f[32..35], [5, 6, 7]);
        let mut ap = Sae::new(sae::by_hunting(b"password", &AP, &OWN).unwrap(), &[1; 64]);
        assert!(ap.committed(&[&f[30..32], &f[35..]].concat()));
        let mut b = [0; 6 + COMMIT];
        b[..4].copy_from_slice(&[3, 0, 1, 0]);
        ap.commit(&[], false, &mut b[6..]);
        w.manage(frame::AUTH, &OWN, &b);
        let f = w.until(frame::AUTH);
        assert!(ap.confirmed(&f[30..]));
        let mut b = vec![3, 0, 2, 0, 0, 0];
        b.extend(ap.confirm(1));
        w.manage(frame::AUTH, &OWN, &b);
        w.shake(frame::SAE, RSN_WPA3, ap.pmk);
        w
    }
}

pub const TEXT: &[u8] = b"\xAA\xAA\x03\0\0\0\x08\0hello";

#[test]
fn wpa2_from_the_scan_to_frames() {
    let mut w = World::online(RSN_WPA2);
    assert_eq!((w.st.state(&w.known), w.st.protection()), (State::Online, "WPA2"));
    let mut near = [Near { name: Name::EMPTY, signal: 0, channel: 0, security: Security::Open, known: false, used: false }; 4];
    assert_eq!(w.st.list(&w.known, w.now, &mut near), 1);
    assert!(near[0].known && near[0].used && near[0].security == Security::Wpa2);
    let f = w.sealed(0, 5, 0, 0, &OWN, TEXT);
    w.hear(&f);
    assert_eq!(w.got, [[&OWN[..], &[9; 6], &[8, 0], b"hello"].concat()]);
    // Once only.
    w.hear(&f);
    assert_eq!(w.got.len(), 1);
    // What the station sends can be opened by the access point.
    w.air.sent.clear();
    let mut out = [&[8; 6][..], &OWN, &[8, 0], b"to the network"].concat();
    assert!(w.st.send(&out, w.now, &mut w.air));
    let mut f = w.air.sent.pop().unwrap();
    let h = Head::parse(&f).unwrap();
    assert_eq!((h.to, h.third, h.flags), (AP, [8; 6], frame::TO_DS | frame::PROTECTED));
    assert!(w.keys.open(&mut f, &h).is_some());
    assert_eq!(f[34..f.len() - 8], [&SNAP[..], &[8, 0], b"to the network"].concat());
    // Nobody forges the handshake from here.
    out[12..14].copy_from_slice(&[0x88, 0x8E]);
    assert!(!w.st.send(&out, w.now, &mut w.air));
}

/// CVE-2020-24586 to 26147: frames in the clear, pieces of several frames,
/// and one frame taken for several.
#[test]
fn injected_frames_are_dropped() {
    let mut w = World::online(RSN_WPA2);
    let ok = |w: &mut World| {
        let n = core::mem::take(&mut w.got).len();
        n
    };
    for f in [
        w.frame(0, 5, 0, 0, &OWN, TEXT),
        w.frame(0, 5, 0, 0, &[0xFF; 6], TEXT),
        w.frame(frame::MORE, 5, 0, 0, &OWN, TEXT),
        w.frame(0, 5, 0, 0x80, &OWN, &[&OWN[..], &[9; 6], &[0, 13], TEXT].concat()),
    ] {
        w.hear(&f);
    }
    assert_eq!(ok(&mut w), 0, "in the clear");
    // In pieces.
    let (a, b) = TEXT.split_at(6);
    let one = w.sealed(frame::MORE, 7, 0, 0, &OWN, a);
    let two = w.sealed(0, 7, 1, 0, &OWN, b);
    w.hear(&one);
    w.hear(&two);
    assert_eq!(ok(&mut w), 1);
    // The second in the clear; of another frame; with a number between; a
    // piece alone; the first one much later.
    let one = w.sealed(frame::MORE, 8, 0, 0, &OWN, a);
    w.hear(&one);
    let clear = w.frame(0, 8, 1, 0, &OWN, b);
    w.hear(&clear);
    let two = w.sealed(0, 9, 1, 0, &OWN, b);
    w.hear(&two);
    let one = w.sealed(frame::MORE, 10, 0, 0, &OWN, a);
    w.hear(&one);
    w.sealed(0, 1, 0, 0, &OWN, TEXT);
    let two = w.sealed(0, 10, 1, 0, &OWN, b);
    w.hear(&two);
    w.hear(&two);
    let one = w.sealed(frame::MORE, 11, 0, 0, &OWN, a);
    let two = w.sealed(0, 11, 1, 0, &OWN, b);
    w.hear(&one);
    w.run(1500);
    w.hear(&two);
    assert_eq!(ok(&mut w), 0, "pieces that do not go together");
    // Several in one: for the station, for another, and one cut.
    let sub = |to: &Mac, len: usize| {
        let mut s = [&to[..], &[9; 6], &(len as u16).to_be_bytes(), TEXT].concat();
        s.resize(s.len().next_multiple_of(4), 0);
        s
    };
    let f = w.sealed(0, 12, 0, 0x80, &OWN, &[sub(&OWN, 13), sub(&[4; 6], 13), sub(&OWN, 13), sub(&OWN, 60)].concat());
    w.hear(&f);
    assert_eq!(ok(&mut w), 2);
    // What it said itself, repeated.
    let f = w.sealed(0, 12, 0, 0x80, &OWN, &[&[0xFF; 6][..], &OWN, &[0, 13], TEXT].concat());
    w.hear(&f);
    assert_eq!(ok(&mut w), 0);
    // The bit flipped on a frame that is one.
    let f = w.sealed(0, 13, 0, 0x80, &OWN, &[TEXT, &[0; 40]].concat());
    w.hear(&f);
    // A message of the handshake is not for the stack.
    let f = w.sealed(0, 14, 0, 0, &OWN, &[&SNAP[..], &[0x88, 0x8E], &[0; 120]].concat());
    w.hear(&f);
    // Too long for the stack.
    let f = w.sealed(0, 15, 0, 0, &OWN, &[&TEXT[..8], &[0; 1501]].concat());
    w.hear(&f);
    assert_eq!(ok(&mut w), 0);
    // After all that it still works.
    let f = w.sealed(0, 16, 0, 0, &OWN, TEXT);
    w.hear(&f);
    assert_eq!(ok(&mut w), 1);
}

#[test]
fn wpa3_with_protected_goodbyes() {
    let mut w = World::wpa3();
    assert_eq!(w.st.protection(), "WPA3");
    assert!(w.known.iter().any(|n| *n == Network { only_wpa3: true, ..net("password") }), "it worked, so it is known");
    // Goodbyes nobody signed: the access point is asked if it is true.
    w.air.sent.clear();
    w.manage(frame::DEAUTH, &[0xFF; 6], &[7, 0]);
    w.manage(frame::DEAUTH, &OWN, &[7, 0]);
    assert!(w.st.online());
    w.run(10);
    let mut ask = w.until(frame::ACTION);
    let h = Head::parse(&ask).unwrap();
    assert!(h.flags & frame::PROTECTED != 0 && w.keys.open(&mut ask, &h).is_some());
    assert_eq!(ask[32..34], [8, 0]);
    let mut answer = [0; 24 + 8 + 4 + 8];
    let mut f = Writer::new(&mut answer, frame::ACTION, 0, &OWN, &AP, &AP, 9);
    f.put(&[0; 8]).put(&[8, 1, ask[34], ask[35]]).put(&[0; 8]);
    let h = Head::parse(&answer).unwrap();
    assert!(w.keys.seal(&mut answer, &h, 4));
    w.hear(&answer);
    w.run(3000);
    assert!(w.st.online());
    // Asked and no answer: it is true.
    w.manage(frame::DEAUTH, &OWN, &[7, 0]);
    w.run(2000);
    assert!(!w.st.online());
}

#[test]
fn a_password_that_is_wrong_is_told() {
    let mut w = World::new(RSN_WPA3);
    w.st.connect(net("password"), &mut w.air);
    w.until(frame::AUTH);
    let mut ap = Sae::new(sae::by_hunting(b"another one", &AP, &OWN).unwrap(), &[1; 64]);
    let mut b = [0; 6 + COMMIT];
    b[..4].copy_from_slice(&[3, 0, 1, 0]);
    ap.commit(&[], false, &mut b[6..]);
    w.manage(frame::AUTH, &OWN, &b);
    let f = w.until(frame::AUTH);
    assert!(ap.committed(&f[30..]) || !ap.confirmed(&f[30..]));
    w.manage(frame::AUTH, &OWN, &[3, 0, 1, 0, 1, 0]);
    let mut b = vec![3, 0, 2, 0, 0, 0];
    b.extend(ap.confirm(1));
    w.manage(frame::AUTH, &OWN, &b);
    w.run(100);
    assert_eq!(w.st.error, Some((Name::new(b"home").unwrap(), Why::Password)));
    assert_eq!(w.known.iter().count(), 0);
    // WPA2: message 3 never comes.
    let mut w = World::new(RSN_WPA2);
    w.st.connect(net("password"), &mut w.air);
    w.until(frame::AUTH);
    w.manage(frame::AUTH, &OWN, &[0, 0, 2, 0, 0, 0]);
    w.until(frame::ASSOC_REQUEST);
    w.manage(frame::ASSOC_ANSWER, &OWN, &[0x11, 0, 0, 0, 1, 0xC0]);
    w.eapol(&message(frame::PSK, FIRST, 1, 7, &[], None));
    w.manage(frame::DEAUTH, &OWN, &[15, 0]);
    assert_eq!(w.st.error.unwrap().1, Why::Password);
}

#[test]
fn never_less_protected_than_known() {
    // A network without protection that has the name of a known one.
    let mut w = World::new(&[]);
    w.known.put(net("password"));
    w.run(20_000);
    assert!(!w.air.sent.iter().any(|f| f[0] == frame::AUTH));
    // WPA2 where it said WPA3 only; and a name nobody has.
    let mut w = World::new(RSN_WPA2);
    w.known.put(Network { only_wpa3: true, ..net("password") });
    w.run(20_000);
    assert!(!w.air.sent.iter().any(|f| f[0] == frame::AUTH));
    w.st.connect(Network { name: Name::new(b"nowhere").unwrap(), ..net("password") }, &mut w.air);
    w.run(5000);
    assert_eq!(w.st.error.unwrap().1, Why::NotFound);
}

#[test]
fn lost_and_found_again() {
    let mut w = World::online(RSN_WPA2);
    let old = core::mem::take(&mut w.beacon);
    w.beacon = vec![0];
    w.run(8500);
    assert!(!w.st.online());
    assert_eq!(w.st.error.unwrap().1, Why::Lost);
    w.beacon = old;
    w.air.sent.clear();
    w.until(frame::AUTH);
    // Left by the user: nothing is joined by itself.
    w.st.disconnect(&mut w.air);
    w.air.sent.clear();
    w.run(20_000);
    assert!(!w.air.sent.iter().any(|f| f[0] == frame::AUTH));
    // Turned off.
    w.known.on = false;
    w.run(10);
    assert_eq!(w.st.state(&w.known), State::Off);
}

#[test]
fn a_better_access_point_of_the_same_network() {
    let mut w = World::online(RSN_WPA2);
    // The one in use gets weak; another is near, on channel 11.
    let mut other = w.beacon.clone();
    other[10..16].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
    other[16..22].copy_from_slice(&[2, 0, 0, 0, 0, 9]);
    let at = other.windows(3).position(|b| b == [3, 1, 6]).unwrap();
    other[at + 2] = 11;
    for _ in 0..8000 {
        w.now += 10;
        if w.now % 100 == 0 {
            let f = if w.air.channel == 6 { Some((&w.beacon, -80)) } else if w.air.channel == 11 { Some((&other, -50)) } else { None };
            if let Some((f, signal)) = f {
                w.st.receive(&mut f.clone(), w.air.channel, signal, w.now, &mut w.air, &mut |_| {});
            }
        }
        w.st.step(&mut w.known, w.now, &mut w.air);
        if w.st.with().is_some_and(|t| t.1 == [2, 0, 0, 0, 0, 9]) {
            return;
        }
    }
    panic!("not moved");
}

/// Anything at all, in any state: no panic, and nothing for the stack.
#[test]
fn noise() {
    let mut x = 12345u32;
    let mut random = move || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        x >> 16
    };
    for mut w in [World::new(RSN_WPA3), World::online(RSN_WPA2), World::wpa3()] {
        w.got.clear();
        for _ in 0..20_000 {
            let kinds = [0x80, 0x50, 0xB0, 0x10, 0xC0, 0xA0, 0xD0, 0x08, 0x88, 0x48];
            let mut f = vec![kinds[random() as usize % 10], random() as u8 & 0x47 | 2 * (random() as u8 & 1), 0, 0];
            f.extend(if random() % 4 == 0 { [0xFF; 6] } else { OWN });
            f.extend(AP);
            f.extend(AP);
            f.extend((0..random() % 200).map(|_| random() as u8 & if random() % 3 == 0 { 3 } else { 0xFF }));
            w.hear(&f);
            w.run(10);
        }
        assert!(w.got.is_empty());
    }
}
