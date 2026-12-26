use super::*;
use crate::bt::hci::Joiner;

const KBD: [u8; 6] = [1, 2, 3, 4, 5, 6];
const DESC: [u8; 4] = [5, 1, 9, 6];

#[derive(Default)]
struct Outside {
    attached: Vec<(Vec<u8>, bool)>,
    reports: Vec<Vec<u8>>,
    detached: usize,
    pressed: Vec<avrcp::Said>,
    seed: u8,
}

impl World for Outside {
    fn random(&mut self, out: &mut [u8]) {
        for b in out {
            self.seed = self.seed.wrapping_mul(5).wrapping_add(3);
            *b = self.seed;
        }
    }
    fn attach(&mut self, desc: &[u8], _: Class, keys: bool, _: &str) -> Option<u8> {
        self.attached.push((desc.to_vec(), keys));
        (desc != [0]).then_some(4)
    }
    fn report(&mut self, input: u8, report: &[u8]) {
        assert_eq!(input, 4);
        self.reports.push(report.to_vec());
    }
    fn detach(&mut self, _: u8) {
        self.detached += 1;
    }
    fn pressed(&mut self, what: avrcp::Said) {
        self.pressed.push(what);
    }
    fn log(&mut self, _: core::fmt::Arguments) {}
}

/// The host, and an adapter that says yes to all.
struct Bench {
    h: Host,
    w: Outside,
    /// What it was told, but for the start.
    told: Vec<(u16, Vec<u8>)>,
    sent: Vec<Vec<u8>>,
    now: u64,
}

fn bench(file: &str) -> Bench {
    let room = Box::leak(unsafe { Box::<Room>::new_zeroed().assume_init() });
    let mut b = Bench { h: Host::new(room, file), w: Outside::default(), told: vec![], sent: vec![], now: 0 };
    b.h.set(true, &mut b.w);
    b.run(30);
    assert_eq!(b.h.state, State::On);
    b
}

impl Bench {
    fn event(&mut self, code: u8, p: &[u8]) {
        self.h.event(&[&[code, p.len() as u8], p].concat(), &mut self.w);
    }

    /// `n` ticks, commands answered.
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            self.now += 10;
            self.h.tick(self.now, &mut self.w);
            while let Some(c) = self.h.next_command() {
                let op = le16(&c, 0).unwrap();
                self.told.push((op, c[3..].to_vec()));
                let (a, b) = (c[0], c[1]);
                match op {
                    hci::BD_ADDR => self.event(0x0E, &[1, a, b, 0, 9, 9, 9, 9, 9, 9]),
                    hci::LOCAL_FEATURES => self.event(0x0E, &[1, a, b, 0, 0, 0, 0, 0, 0x40, 0, 8, 0]),
                    hci::BUFFER_SIZE => self.event(0x0E, &[1, a, b, 0, 0x53, 1, 64, 4, 0, 0, 0]),
                    hci::LE_BUFFER_SIZE => self.event(0x0E, &[1, a, b, 0, 27, 0, 3]),
                    hci::LOCAL_VERSION => self.event(0x0E, &[1, a, b, 0, 9, 0, 0, 9, 0x3F, 0, 0, 0]),
                    hci::KEY_SIZE => {}
                    hci::DISCONNECT => {
                        self.event(0x0F, &[0, 1, a, b]);
                        self.event(0x05, &[0, c[3], c[4], 0x16]);
                    }
                    hci::CREATE_CONNECTION | hci::LE_CREATE_CONNECTION | hci::AUTHENTICATE | hci::ENCRYPT | hci::INQUIRY | hci::LE_START_ENCRYPTION | hci::REMOTE_NAME => {
                        self.event(0x0F, &[0, 1, a, b])
                    }
                    _ => self.event(0x0E, &[1, a, b, 0]),
                }
            }
            let mut d = [0; ACL_MAX];
            while let Some(n) = self.h.next_data(&mut d) {
                self.sent.push(d[..n].to_vec());
                self.event(0x13, &[1, d[0], d[1] & 0x0F, 1, 0]);
            }
        }
    }

    fn told(&mut self, op: u16) -> Option<Vec<u8>> {
        let at = self.told.iter().position(|t| t.0 == op)?;
        Some(self.told.remove(at).1)
    }

    fn device(&self, name: &str) -> Device {
        *self.h.view().devices.iter().flatten().find(|d| d.name.as_str() == name).unwrap()
    }

    fn note(&self) -> &'static str {
        self.h.view().note.map_or("", |n| n.1)
    }

    /// Data on link 0x40 (classic) in a channel.
    fn say(&mut self, cid: u16, data: &[u8]) {
        let n = data.len() as u16;
        let b = [&[0x40, 0x20][..], &(n + 4).to_le_bytes(), &n.to_le_bytes(), &cid.to_le_bytes(), data].concat();
        self.h.data(&b, &mut self.w);
    }

    /// The last thing sent, without its first bytes: channel, data.
    fn heard(&mut self) -> Vec<(u16, Vec<u8>)> {
        self.sent.drain(..).map(|b| (le16(&b, 6).unwrap(), b[8..].to_vec())).collect()
    }

    /// Searches, finds a classic keyboard, and starts to pair: until the
    /// link is there and the host asks for proof.
    fn call(&mut self, class: [u8; 3]) {
        self.h.order(Order::Search, true, &mut self.w).unwrap();
        self.run(2);
        assert!(self.told(hci::INQUIRY).is_some());
        let mut found = [&[1][..], &KBD, &[1, 0], &class, &[0, 0, 0xC0]].concat();
        found.extend([4, 9, b'K', b'b', b'd']);
        self.event(0x2F, &found);
        let id = self.device("Kbd").id;
        assert_eq!(self.h.order(Order::Pair(id), false, &mut self.w), Err("not enough random numbers yet: type or move the mouse a little"));
        self.h.order(Order::Pair(id), true, &mut self.w).unwrap();
        self.run(2);
        assert_eq!(self.told(hci::CREATE_CONNECTION).unwrap()[..6], KBD);
        self.linked();
        assert!(self.told(hci::AUTHENTICATE).is_some());
        self.event(0x17, &KBD);
        self.run(1);
        assert!(self.told(hci::NO_LINK_KEY).is_some());
        self.event(0x31, &KBD);
        self.run(1);
        assert_eq!(self.told(hci::IO_CAPABILITY).unwrap()[6..], [1, 0, 5]);
    }

    fn linked(&mut self) {
        self.event(0x03, &[&[0, 0x40, 0][..], &KBD, &[1, 0]].concat());
        self.run(2);
    }

    /// The key is made, the link encrypted.
    fn keyed(&mut self, kind: u8, cipher: u8, size: u8) {
        self.event(0x18, &[&KBD[..], &[7; 16], &[kind]].concat());
        self.event(0x06, &[0, 0x40, 0]);
        self.run(1);
        self.event(0x08, &[0, 0x40, 0, cipher]);
        self.run(1);
        if self.told(hci::KEY_SIZE).is_some() {
            self.event(0x0E, &[1, 0x08, 0x14, 0, 0x40, 0, size]);
        }
        self.run(3);
    }

    /// Plays a device's part of opening channel `ours` (its own number 0x70
    /// and up).
    fn open(&mut self, ours: u16) {
        let theirs = ours + 0x30;
        let asked = self.heard();
        let (_, c) = asked.iter().find(|(cid, p)| *cid == 1 && p[0] == 2).expect("no channel asked");
        assert_eq!(le16(c, 6), Some(ours));
        let id = c[1];
        self.say(1, &[&[3, id, 8, 0][..], &theirs.to_le_bytes(), &ours.to_le_bytes(), &[0; 4]].concat());
        self.run(1);
        let id = self.heard()[0].1[1];
        self.say(1, &[&[5, id, 6, 0][..], &ours.to_le_bytes(), &[0; 4]].concat());
        self.say(1, &[&[4, 9, 4, 0][..], &ours.to_le_bytes(), &[0; 2]].concat());
        self.run(1);
    }

    /// The device says what it sends, and both its channels open.
    fn hid(&mut self) {
        self.open(0x40);
        let q = self.heard();
        let (_, q) = q.iter().find(|(cid, _)| *cid == 0x70).unwrap();
        assert_eq!(q[0], 6);
        let record = [&[0x35, 17, 0x35, 15, 9, 2, 6, 0x35, 10, 0x35, 8, 8, 0x22, 0x25, 4][..], &DESC].concat();
        self.say(0x40, &[&[7, 0, 1, 0, 22, 0, 19][..], &record, &[0]].concat());
        self.run(1);
        self.open(0x41);
        self.open(0x42);
    }
}

const KEYBOARD: [u8; 3] = [0x40, 0x05, 0];
const MOUSE: [u8; 3] = [0x80, 0x05, 0];

#[test]
fn a_classic_keyboard_pairs_types_and_comes_back() {
    let mut b = bench("");
    b.call(KEYBOARD);
    b.event(0x32, &[&KBD[..], &[2, 0, 5]].concat());
    b.event(0x3B, &[&KBD[..], &123_456u32.to_le_bytes()].concat());
    assert_eq!(b.h.view().question, Some((Name::new("Kbd"), Question::Type(123_456))));
    assert_eq!(b.device("Kbd").status, Status::Pairing);
    b.keyed(8, 2, 16);
    assert_eq!((b.device("Kbd").status, b.note(), b.h.view().question), (Status::Connecting, "paired", None));
    b.hid();
    assert_eq!(b.device("Kbd").status, Status::Connected);
    assert_eq!(b.w.attached, [(DESC.to_vec(), true)]);
    b.say(0x42, &[0xA1, 1, 2, 3]);
    b.say(0x42, &[0xA2, 9]);
    b.say(0x41, &[0xA1, 9]);
    b.say(0x43, &[0xA1, 9]);
    assert_eq!(b.w.reports, [[1, 2, 3]]);
    b.h.tell(4, false, 0, &[2]);
    b.run(1);
    assert_eq!(b.heard().last(), Some(&(0x72, vec![0xA2, 2])));
    b.h.tell(4, true, 3, &[3]);
    b.run(1);
    assert_eq!(b.heard().last(), Some(&(0x71, vec![0x53, 3, 3])), "a setting goes the other way");

    // It goes, and calls again: the key kept proves who it is.
    b.event(0x05, &[0, 0x40, 0, 8]);
    assert_eq!((b.w.detached, b.device("Kbd").status), (1, Status::Paired));
    let mut file = String::new();
    assert!(b.h.unsaved() && !b.h.unsaved());
    b.h.write(&mut file).unwrap();
    let mut b = bench(&file);
    assert_eq!(b.told(hci::SCAN_ENABLE).unwrap(), [2]);
    // One call after the start, that nobody takes.
    b.run(3);
    assert!(b.told(hci::CREATE_CONNECTION).is_some());
    b.event(0x03, &[&[4, 0, 0][..], &KBD, &[1, 0]].concat());
    b.event(0x04, &[&KBD[..], &KEYBOARD, &[1]].concat());
    b.run(1);
    assert!(b.told(hci::ACCEPT_CONNECTION).is_some());
    b.linked();
    b.event(0x17, &KBD);
    b.run(1);
    assert_eq!(b.told(hci::LINK_KEY).unwrap()[6..], [7; 16]);
    // It opens its channels before the link is safe: they wait.
    b.say(1, &[2, 5, 4, 0, 0x11, 0, 0x70, 0]);
    b.run(1);
    assert_eq!(b.heard()[0].1[8..], [1, 0, 1, 0]);
    b.event(0x06, &[0, 0x40, 0]);
    b.event(0x08, &[0, 0x40, 0, 2]);
    b.run(1);
    b.event(0x0E, &[1, 0x08, 0x14, 0, 0x40, 0, 16]);
    b.say(1, &[2, 6, 4, 0, 0x13, 0, 0x71, 0]);
    b.run(1);
    for (n, id) in [(0x40, 1), (0x41, 2)] {
        b.say(1, &[5, id, 6, 0, n, 0, 0, 0, 0, 0]);
        b.say(1, &[4, 9, 4, 0, n, 0, 0, 0]);
    }
    assert_eq!((b.device("Kbd").status, b.w.attached.len()), (Status::Connected, 1));
    b.say(0x41, &[0xA1, 1, 2, 3]);
    assert_eq!(b.w.reports.len(), 1);

    // Forgotten: its key is gone, and it may not call.
    let id = b.device("Kbd").id;
    b.h.order(Order::Forget(id), true, &mut b.w).unwrap();
    b.run(2);
    assert_eq!((b.w.detached, b.h.view().devices.iter().flatten().count()), (1, 0));
    b.event(0x04, &[&KBD[..], &KEYBOARD, &[1]].concat());
    b.event(0x17, &KBD);
    b.run(2);
    assert!(b.told(hci::REJECT_CONNECTION).is_some() && b.told(hci::NO_LINK_KEY).is_some());
}

#[test]
fn a_mouse_with_no_code_never_types() {
    let mut b = bench("");
    b.call(MOUSE);
    b.event(0x32, &[&KBD[..], &[3, 0, 0]].concat());
    b.event(0x33, &[&KBD[..], &5u32.to_le_bytes()].concat());
    b.run(1);
    assert!(b.told(hci::CONFIRM).is_some() && b.h.view().question.is_none());
    b.keyed(7, 2, 16);
    b.hid();
    assert_eq!(b.w.attached, [(DESC.to_vec(), false)]);
}

#[test]
fn a_keyboard_with_no_code_is_asked_for() {
    let mut b = bench("");
    b.call(KEYBOARD);
    b.event(0x32, &[&KBD[..], &[3, 0, 0]].concat());
    b.event(0x33, &[&KBD[..], &5u32.to_le_bytes()].concat());
    b.run(1);
    assert!(b.told(hci::CONFIRM).is_none());
    assert_eq!(b.h.view().question.unwrap().1, Question::NoCode);
    b.h.order(Order::Answer(false), true, &mut b.w).unwrap();
    b.run(2);
    assert!(b.told(hci::DO_NOT_CONFIRM).is_some() && b.told(hci::DISCONNECT).is_some());
    assert!(b.h.bonds.iter().all(|b| b.is_none()));

    // And the same number on both.
    let mut b = bench("");
    b.call(KEYBOARD);
    b.event(0x32, &[&KBD[..], &[1, 0, 5]].concat());
    b.event(0x33, &[&KBD[..], &654_321u32.to_le_bytes()].concat());
    assert_eq!(b.h.view().question.unwrap().1, Question::Compare(654_321));
    b.h.order(Order::Answer(true), true, &mut b.w).unwrap();
    b.run(1);
    assert!(b.told(hci::CONFIRM).is_some());
    // A weaker key than what was compared, that nobody said yes to.
    b.keyed(7, 2, 16);
    assert_eq!(b.note(), "not paired: it does not pair safely");
}

/// Nothing of a device whose link is not safe is kept, or heard.
#[test]
fn unsafe_links_are_ended() {
    // The debug key, a key from a PIN; an old cipher with a new key; a key
    // cut short (KNOB).
    for (kind, cipher, size) in [(3, 1, 16), (0, 1, 16), (8, 1, 16), (8, 2, 7), (5, 1, 1)] {
        let mut b = bench("");
        b.call(KEYBOARD);
        b.event(0x3B, &[&KBD[..], &1u32.to_le_bytes()].concat());
        b.keyed(kind, cipher, size);
        b.run(2);
        assert!(b.told(hci::DISCONNECT).is_some(), "{kind} {cipher} {size}");
        assert!(b.h.bonds.iter().all(|b| b.is_none()) && b.w.attached.is_empty());
    }
    // A PIN.
    let mut b = bench("");
    b.call(KEYBOARD);
    b.event(0x16, &KBD);
    b.run(2);
    assert!(b.told(hci::NO_PIN).is_some() && b.told(hci::DISCONNECT).is_some());
    // The channels before the link is encrypted; then not any more.
    let mut b = bench("");
    b.call(KEYBOARD);
    b.say(1, &[2, 5, 4, 0, 0x13, 0, 0x71, 0]);
    b.say(0x40, &[0xA1, 1, 2, 3]);
    b.event(0x3B, &[&KBD[..], &1u32.to_le_bytes()].concat());
    b.keyed(8, 2, 16);
    b.event(0x08, &[0, 0x40, 0, 0]);
    b.run(1);
    assert!(b.told(hci::DISCONNECT).is_some() && b.w.reports.is_empty());
}

#[test]
fn nobody_pairs_unasked() {
    let mut b = bench("");
    b.event(0x04, &[&KBD[..], &KEYBOARD, &[1]].concat());
    b.event(0x31, &KBD);
    b.event(0x33, &[&KBD[..], &[0; 4]].concat());
    b.event(0x34, &KBD);
    b.event(0x16, &KBD);
    b.event(0x18, &[&KBD[..], &[7; 16], &[8]].concat());
    b.linked();
    b.run(9);
    for op in [hci::REJECT_CONNECTION, hci::NO_IO_CAPABILITY, hci::DO_NOT_CONFIRM, hci::NO_PASSKEY, hci::NO_PIN, hci::DISCONNECT] {
        assert!(b.told(op).is_some(), "{op:x}");
    }
    for op in [hci::ACCEPT_CONNECTION, hci::IO_CAPABILITY, hci::CONFIRM] {
        assert!(b.told(op).is_none(), "{op:x}");
    }
    assert!(b.h.links.iter().all(|l| l.is_none()) && b.h.bonds.iter().all(|b| b.is_none()));
}

const LE_FILE: &str = "arcane bluetooth 1\non yes\ndevice random C1:00:00:00:00:01 keyboard\nname LE\nkey 0102030405060708090a0b0c0d0e0f10 1234 0600000000000009\ntrust authenticated keys\nirk 00000000000000000000000000000000\nreport \n";

#[test]
fn a_paired_le_device_is_heard_and_answered() {
    let mut b = bench(LE_FILE);
    assert_eq!(b.told(hci::SCAN_ENABLE).unwrap(), [0]);
    b.run(3);
    assert_eq!(b.told(hci::LE_SCAN_ENABLE).unwrap(), [1, 0]);
    let from = [1, 0, 0, 0, 0, 0xC1];
    b.event(0x3E, &[&[2, 1, 0, 1][..], &from, &[0, 0xC0]].concat());
    b.run(2);
    assert_eq!(b.told(hci::LE_SCAN_ENABLE).unwrap(), [0, 0]);
    assert_eq!(b.told(hci::LE_CREATE_CONNECTION).unwrap()[5..12], [&[1][..], &from].concat());
    b.event(0x3E, &[&[1, 0, 0x41, 0, 0, 1][..], &from, &[6, 0, 0, 0, 200, 0, 0]].concat());
    b.run(1);
    let p = b.told(hci::LE_START_ENCRYPTION).unwrap();
    assert_eq!(p[..12], [0x41, 0, 6, 0, 0, 0, 0, 0, 0, 9, 0x34, 0x12]);
    assert_eq!(p[12..], [16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
    b.run(1);
    assert!(b.sent.is_empty(), "nothing is asked before the link is safe");
    b.event(0x08, &[0, 0x41, 0, 1]);
    b.run(1);
    assert_eq!(b.sent[0][4..], [3, 0, 4, 0, 2, 247, 0]);
    // It does not have the key any more: told so, never paired again alone.
    let mut b = bench(LE_FILE);
    b.event(0x3E, &[&[2, 1, 0, 1][..], &from, &[0, 0xC0]].concat());
    b.run(2);
    b.event(0x3E, &[&[1, 0, 0x41, 0, 0, 1][..], &from, &[6, 0, 0, 0, 200, 0, 0]].concat());
    b.event(0x08, &[6, 0x41, 0, 0]);
    b.run(1);
    assert!(b.note().starts_with("it lost the key"));
    assert!(b.told(hci::DISCONNECT).is_some());
}

/// Events and data take different ways over USB: a question that overtakes
/// the news of its link is answered, unless it came long before.
#[test]
fn data_may_come_before_its_link() {
    for (late, answers) in [(10, 1), (100, 0)] {
        let mut b = bench(LE_FILE);
        b.run(3);
        let from = [1, 0, 0, 0, 0, 0xC1];
        b.event(0x3E, &[&[2, 1, 0, 1][..], &from, &[0, 0xC0]].concat());
        b.run(2);
        let question = [0x41, 0x20, 7, 0, 3, 0, 4, 0, 2, 100, 0];
        b.h.data(&question, &mut b.w);
        // More than there is room for, and longer.
        b.h.data(&[&[0x42, 0x20, 200, 0][..], &[0; 200]].concat(), &mut b.w);
        b.run(late);
        b.event(0x3E, &[&[1, 0, 0x41, 0, 0, 1][..], &from, &[6, 0, 0, 0, 200, 0, 0]].concat());
        b.run(1);
        assert_eq!(b.heard(), vec![(4, vec![3, 247, 0]); answers]);
        (0..20).for_each(|_| b.h.data(&[&[0x43, 0x20, 7, 0][..], &question[4..]].concat(), &mut b.w));
        b.run(100);
        assert!(b.heard().is_empty());
    }
}

#[test]
fn a_deaf_adapter_is_given_up() {
    let room = Box::leak(unsafe { Box::<Room>::new_zeroed().assume_init() });
    let (mut h, mut w) = (Host::new(room, ""), Outside::default());
    h.set(true, &mut w);
    assert!(h.next_command().is_some() && h.next_command().is_none());
    for t in 0..600 {
        h.tick(t * 10, &mut w);
    }
    assert_eq!((h.state, h.view().note.unwrap().1), (State::Dead, "the adapter does not answer"));
    assert!(h.next_command().is_none());
    assert_eq!(h.order(Order::Search, true, &mut w), Err("bluetooth is off"));
    h.prepare();
    h.bare(firmware::Fault::Missing(firmware::FileName::of(&[b"ibt-20-1-3.sfi"])), &mut w);
    let (name, why) = h.view().note.unwrap();
    assert_eq!((h.state, name.as_str(), why), (State::Dead, "ibt-20-1-3.sfi", "this firmware file is missing"));
}

/// Any bytes, at any time: no panic, and the adapter's buffers never grow.
#[test]
fn nonsense_never_panics() {
    let mut x = 1u32;
    let mut random = || {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        x >> 16
    };
    for round in 0..60 {
        let mut b = bench(if round % 2 == 0 { LE_FILE } else { "" });
        if round % 3 == 0 {
            b.call(KEYBOARD);
        }
        let mut j = Joiner::<258, false>::new();
        for _ in 0..3000 {
            let n = random() as usize % 60;
            let mut p: Vec<u8> = (0..n).map(|_| (random() % if round % 5 == 0 { 256 } else { 3 }) as u8).collect();
            // Something that is about the link there may be.
            const CODES: [u8; 24] = [1, 2, 3, 4, 5, 6, 7, 8, 0x0E, 0x0F, 0x10, 0x13, 0x16, 0x17, 0x18, 0x22, 0x2F, 0x31, 0x32, 0x33, 0x36, 0x3B, 0x3E, 0x30];
            if random() % 2 == 0 {
                if n > 9 {
                    let at = random() as usize % 3;
                    p[at..at + 6].copy_from_slice(&KBD);
                    p[7] = 0x40;
                }
                let e = [&[CODES[random() as usize % CODES.len()], n as u8], &p[..]].concat();
                let h = (&mut b.h, &mut b.w);
                assert!(j.add(&e, |e| h.0.event(e, h.1)));
            } else {
                let cid = [1, 4, 5, 6, 0x40, 0x41][random() as usize % 6];
                b.say(cid, &p);
            }
            if random() % 8 == 0 {
                b.run(1);
            }
            assert!(b.h.out.pools.iter().all(|p| p.free <= 300 || p.len != 0x153));
        }
    }
}

const PHONES: [u8; 3] = [0x18, 0x04, 0x24];

impl Bench {
    /// `n` ticks with a note, or silence, in the mixer: how many frames it
    /// gave.
    fn plays(&mut self, n: usize, volume: u8, sound: i16) -> usize {
        let mut taken = 0;
        for _ in 0..n {
            self.run(1);
            self.h.play(self.now * 1000, Some(volume), &mut |b, _| {
                taken += b.len() / 2;
                b.fill(sound);
            });
        }
        self.run(1);
        taken
    }

    /// Paired headphones, found out to be some, whose channel for signals is
    /// open: 0x41 here, 0x71 there.
    fn phones(&mut self) {
        self.call(PHONES);
        self.event(0x32, &[&KBD[..], &[3, 0, 0]].concat());
        self.event(0x33, &[&KBD[..], &5u32.to_le_bytes()].concat());
        self.run(1);
        assert!(self.told(hci::CONFIRM).is_some() && self.h.view().question.is_none());
        self.keyed(7, 2, 16);
        self.open(0x40);
        assert!(self.heard().iter().any(|(cid, q)| *cid == 0x70 && q[8..10] == [0x11, 0x0B]));
        let record = [0x35, 23, 0x35, 21, 9, 0, 4, 0x35, 16, 0x35, 6, 0x19, 1, 0, 9, 0, 0x19, 0x35, 6, 0x19, 0, 0x19, 9, 1, 3];
        self.say(0x40, &[&[7, 0, 1, 0, 28, 0, 25][..], &record, &[0]].concat());
        self.run(1);
        self.open(0x41);
    }

    /// The signal for the stream they were last sent is accepted, with `more`.
    fn accept(&mut self, signal: u8, more: &[u8]) -> Vec<u8> {
        self.run(1);
        let all = self.heard();
        let (_, p) = all.iter().rev().find(|(cid, p)| *cid == 0x71 && p[1] == signal).unwrap_or_else(|| panic!("no {signal} in {all:?}"));
        self.say(0x41, &[&[p[0] | 2, signal], more].concat());
        p.clone()
    }

    fn agreed(&mut self) {
        self.accept(1, &[8, 8]);
        self.accept(12, &[1, 0, 7, 6, 0, 0, 0xFF, 0xFF, 2, 53, 8, 0]);
        assert_eq!(self.accept(3, &[])[4..], [1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 51, 8, 0]);
        self.accept(6, &[]);
        self.run(1);
        self.open(0x42);
    }
}

#[test]
fn headphones_play_and_come_back() {
    let mut b = bench("");
    b.phones();
    assert_eq!(b.device("Kbd").status, Status::Connecting);
    assert!(b.h.play(0, Some(80), &mut |_, _| {}).is_none());
    b.agreed();
    assert_eq!((b.device("Kbd").status, b.device("Kbd").class, b.h.plays()), (Status::Connected, Class::Audio, Some(Name::new("Kbd"))));
    // Silence is not sent, but programs go on.
    let taken = b.plays(100, 80, 0);
    assert!((47_000..49_000).contains(&taken), "{taken}");
    // The buttons' channel is asked for meanwhile: they refuse it.
    let all = b.heard();
    assert!(all.iter().all(|(cid, _)| *cid == 1), "{all:?}");
    let asked = all.iter().find(|(_, p)| p[0] == 2 && p[4..6] == [0x17, 0]).unwrap();
    b.say(1, &[3, asked.1[1], 8, 0, 0, 0, 0x43, 0, 2, 0, 0, 0]);
    // The first sound waits for their yes; then it goes.
    let taken = b.plays(10, 80, 1000);
    assert!(taken < 1000, "{taken}");
    b.accept(7, &[]);
    b.plays(100, 80, 1000);
    // In two pieces each.
    let all = b.heard();
    let n = all.iter().filter(|(cid, p)| *cid == 0x72 && p[..2] == [0x80, 0x60]).count();
    assert!((75..82).contains(&n) && 2 * n == all.len(), "{n} of {}", all.len());
    // A while of silence: they rest.
    b.plays(505, 80, 0);
    b.accept(9, &[]);
    assert!(b.plays(10, 80, 0) > 0 && b.heard().is_empty());
    // Again; they stop it, and it is not forced on them.
    b.plays(2, 80, 1000);
    b.accept(7, &[]);
    b.plays(5, 80, 1000);
    b.say(0x41, &[0x50, 9, 4]);
    b.run(1);
    b.heard();
    b.plays(300, 80, 1000);
    assert_eq!(b.heard(), []);
    b.plays(110, 80, 0);
    b.plays(5, 80, 1000);
    assert!(b.heard().iter().any(|(cid, p)| *cid == 0x71 && p[1] == 7));

    // Kept, and back: they open all themselves.
    let mut file = String::new();
    b.h.write(&mut file).unwrap();
    assert!(file.contains("audio") && file.contains("report 0103"));
    let mut b = bench(&file);
    b.run(3);
    b.event(0x03, &[&[4, 0, 0][..], &KBD, &[1, 0]].concat());
    b.event(0x04, &[&KBD[..], &PHONES, &[1]].concat());
    b.linked();
    b.event(0x06, &[0, 0x40, 0]);
    b.event(0x08, &[0, 0x40, 0, 2]);
    b.run(1);
    b.event(0x0E, &[1, 0x08, 0x14, 0, 0x40, 0, 16]);
    b.heard();
    let theirs = |b: &mut Bench, psm: u8, n: u8| {
        b.say(1, &[2, 6, 4, 0, psm, 0, 0x70 + n, 0]);
        b.run(1);
        let id = b.heard()[1].1[1];
        b.say(1, &[5, id, 6, 0, 0x40 + n, 0, 0, 0, 0, 0]);
        b.say(1, &[4, 9, 4, 0, 0x40 + n, 0, 0, 0]);
        b.run(1);
        b.heard();
    };
    // It never types.
    b.say(1, &[2, 6, 4, 0, 0x11, 0, 0x75, 0]);
    b.run(1);
    assert_eq!(b.heard()[0].1[8..10], [2, 0]);
    theirs(&mut b, 0x19, 0);
    b.say(0x40, &[0x10, 3, 4, 8, 1, 0, 7, 6, 0, 0, 0x21, 0x15, 2, 53]);
    b.say(0x40, &[0x20, 6, 4]);
    b.run(1);
    assert_eq!(b.heard().iter().map(|h| h.1.clone()).collect::<Vec<_>>(), [[0x12, 3], [0x22, 6]]);
    theirs(&mut b, 0x19, 1);
    assert_eq!(b.device("Kbd").status, Status::Connected);
    b.say(0x40, &[0x30, 7, 4]);
    b.plays(20, 80, 1000);
    assert!(b.heard().iter().filter(|(cid, _)| *cid == 0x71).count() > 10);

    // Their buttons, and one volume for both.
    theirs(&mut b, 0x17, 2);
    b.say(0x42, &[0x10, 0x11, 0x0E, 0, 0x48, 0x7C, 0x4B, 0]);
    assert_eq!(b.w.pressed, [avrcp::Said::Key(0x19)]);
    // `open` asked with label 1: they can, and are at half.
    b.say(0x42, &[0x12, 0x11, 0x0E, 12, 0x48, 0, 0, 0x19, 0x58, 0x10, 0, 0, 3, 3, 1, 13]);
    b.say(0x42, &[0x22, 0x11, 0x0E, 15, 0x48, 0, 0, 0x19, 0x58, 0x31, 0, 0, 2, 13, 64]);
    assert_eq!(b.w.pressed[1..], [avrcp::Said::Volume(50)]);
    let mut loud = 0;
    let heard = b.h.play(b.now * 1000 + 100_000, Some(50), &mut |_, v| loud = v);
    assert_eq!((heard, loud), (Some(Heard { volume: Some(50), late: 150 }), 100));
    b.run(1);
    b.heard();
    b.plays(1, 30, 1000);
    assert!(b.heard().iter().any(|(cid, p)| *cid == 0x72 && p[9] == 0x50 && p[13] == 38));
    // They ask what arcane is.
    theirs(&mut b, 1, 3);
    b.say(0x43, &[6, 0, 9, 0, 15, 0x35, 3, 0x19, 0x11, 0x0A, 1, 0, 0x35, 5, 0x0A, 0, 0, 0xFF, 0xFF, 0]);
    b.run(1);
    assert_eq!(b.heard()[0].1[0], 7);

    // The stream is closed for another: they are still there.
    b.say(0x40, &[0x30, 8, 4]);
    b.say(1, &[6, 9, 4, 0, 0x41, 0, 0x71, 0]);
    b.plays(5, 30, 1000);
    assert_eq!(b.device("Kbd").status, Status::Connected);
    // The signals too: they leave.
    b.say(1, &[6, 9, 4, 0, 0x40, 0, 0x70, 0]);
    b.run(3);
    assert!(b.told(hci::DISCONNECT).is_some());
    assert_eq!((b.h.plays(), b.h.play(0, Some(1), &mut |_, _| {})), (None, None));
}

#[test]
fn headphones_that_take_nothing() {
    let mut b = bench("");
    b.phones();
    b.accept(1, &[8, 8]);
    b.accept(12, &[1, 0, 7, 8, 0, 2, 0x80, 1, 0x8C, 4, 0xE2, 0]);
    b.run(3);
    assert_eq!((b.note(), b.device("Kbd").status), ("arcane cannot play to it", Status::Paired));
    // Not even known as such by their record.
    let mut b = bench("");
    b.call(PHONES);
    b.event(0x33, &[&KBD[..], &5u32.to_le_bytes()].concat());
    b.keyed(7, 2, 16);
    b.open(0x40);
    b.say(0x40, &[7, 0, 1, 0, 5, 0, 2, 0x35, 0, 0]);
    b.run(3);
    assert_eq!(b.note(), "arcane cannot play to it");
}

/// The radio takes nothing more: what the sound leaves is not without end,
/// signals go first, and the adapter's last buffer is theirs.
#[test]
fn a_radio_that_is_full() {
    let mut b = bench("");
    b.phones();
    b.agreed();
    b.plays(2, 80, 1000);
    b.accept(7, &[]);
    b.heard();
    let mut d = [0; ACL_MAX];
    let mut out = vec![];
    for _ in 0..100 {
        b.now += 10;
        b.h.tick(b.now, &mut b.w);
        b.h.play(b.now * 1000, Some(80), &mut |b, _| b.fill(1000));
        while let Some(n) = b.h.next_data(&mut d) {
            out.push(d[..n].to_vec());
        }
    }
    assert_eq!((out.len(), b.h.out.pools[0].free), (3, 1));
    assert!(b.h.out.all.iter().flatten().count() <= 9);
    // The second packet is half there: its rest goes first, then the answer.
    b.say(0x41, &[0x10, 1]);
    assert!(b.h.next_data(&mut d).is_none());
    b.event(0x13, &[1, 0x40, 0, 3, 0]);
    b.h.next_data(&mut d).unwrap();
    assert_eq!(d[1] >> 4, 1);
    let next: [_; 2] = core::array::from_fn(|_| {
        b.h.next_data(&mut d).unwrap();
        (d[1] >> 4, le16(&d, 6).unwrap())
    });
    // (The channel for the buttons is asked for too.)
    assert_eq!(next, [(0, 1), (0, 0x71)]);
}

#[test]
fn nonsense_from_headphones() {
    let mut x = 7u32;
    let mut random = |n: u32| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (x >> 16) % n
    };
    for round in 0..40 {
        let mut b = bench("");
        b.phones();
        if round % 4 != 0 {
            b.agreed();
        }
        for _ in 0..1500 {
            let n = random(30) as usize;
            let mut p: Vec<u8> = (0..n).map(|_| [random(256), random(20), 4, 0x40 + random(6), 0x70 + random(6), 0][random(6) as usize] as u8).collect();
            let cid = [1, 0x40, 0x41, 0x41, 0x42, 0x43][random(6) as usize];
            // Signals of the right length, a channel for what they may have.
            if cid == 1 && n > 8 {
                p[2..4].copy_from_slice(&(n as u16 - 4).to_le_bytes());
                (p[0], p[4], p[5]) = (random(12) as u8, [0x19, 0x17, 1, 0x41][random(4) as usize], 0);
            }
            b.say(cid, &p);
            if random(3) == 0 {
                let sound = random(2) as i16 * 900;
                b.plays(1, random(101) as u8, sound);
            }
        }
        assert!(b.h.out.pools[0].free <= 4 && b.w.attached.is_empty());
    }
}

/// After junk in each of their channels the stream is agreed on anew.
#[test]
fn headphones_that_send_junk() {
    let mut b = bench("");
    b.phones();
    b.agreed();
    b.plays(60, 80, 0);
    b.open(0x43);
    for cid in [0x41, 0x42, 0x43] {
        for n in 0..40u8 {
            b.plays(1, 80, 0);
            b.say(cid, &vec![0xFF; n as usize]);
            b.say(cid, &[&[n << 4, n][..], &vec![4; n as usize]].concat());
            b.say(cid, &[&[n << 4, 0x11, 0x0E, 1, 0x48, 0, 0, 0x19, 0x58, 0x10 + n, 0, 0xFF, 0xFF][..], &vec![3; n as usize]].concat());
            b.run(1);
        }
    }
    assert_eq!(b.device("Kbd").status, Status::Connected, "{}", b.note());
    b.run(100);
    b.accept(1, &[8, 8]);
    b.accept(12, &[1, 0, 7, 6, 0, 0, 0xFF, 0xFF, 2, 53, 8, 0]);
    b.accept(3, &[]);
    b.accept(6, &[]);
    b.run(1);
    assert!(b.told(hci::DISCONNECT).is_none(), "{}", b.note());
}

/// They close the stream and agree on one at once: the channel of the first,
/// closed after that, does not take the second with it.
#[test]
fn headphones_change_their_mind() {
    let mut b = bench("");
    b.phones();
    b.agreed();
    b.say(0x41, &[0x10, 8, 4]);
    b.say(0x41, &[0x20, 3, 4, 8, 1, 0, 7, 6, 0, 0, 0x11, 0x15, 2, 51]);
    b.run(1);
    let all = b.heard();
    // The PC closes it as well.
    let (_, close) = all.iter().find(|(cid, p)| *cid == 1 && p[0] == 6).expect("left open");
    assert!(all.contains(&(0x71, vec![0x12, 8])) && all.contains(&(0x71, vec![0x22, 3])), "{all:?}");
    b.say(1, &[&[7, close[1], 4, 0][..], &close[4..8]].concat());
    b.say(0x41, &[0x30, 6, 4]);
    b.run(1);
    assert!(b.heard().contains(&(0x71, vec![0x32, 6])));
}

/// The other end of a headset's serial line.
struct Far {
    line: crate::bt::rfcomm::Line,
    text: String,
}

impl Far {
    /// What was sent to it on channel `cid`, and its answers on `ours`.
    fn hears(&mut self, b: &mut Bench, cid: u16, ours: u16) {
        for _ in 0..4 {
            b.run(1);
            let mut out = vec![];
            for (_, p) in b.heard().iter().filter(|(c, _)| *c == cid) {
                self.line.receive(p, &mut |p| out.push(p.to_vec()), &mut |t| self.text += std::str::from_utf8(t).unwrap());
            }
            out.iter().for_each(|p| b.say(ours, p));
        }
    }

    fn says(&mut self, b: &mut Bench, ours: u16, text: &str) -> String {
        let mut out = vec![];
        self.line.write(text.as_bytes(), &mut |p| out.push(p.to_vec()));
        out.iter().for_each(|p| b.say(ours, p));
        self.hears(b, ours + 0x30, ours);
        std::mem::take(&mut self.text).replace("\r\n", "|")
    }
}

/// What it says until it is ready.
const HELLO: &str = "AT+BRSF=767\rAT+BAC=1,2\rAT+CIND=?\rAT+CIND?\rAT+CMER=3,0,0,1\r";

#[test]
fn a_headset_is_heard() {
    use crate::bt::rfcomm::Line;
    let mut b = bench("");
    b.h.carries(true, true);
    b.h.clear = true;
    b.phones();
    b.agreed();
    b.plays(10, 80, 1000);
    b.accept(7, &[]);
    assert!(!b.h.hears());
    // It calls: channel 0x43, 0x73 there.
    b.heard();
    b.say(1, &[2, 6, 4, 0, 3, 0, 0x73, 0]);
    b.run(1);
    let all = b.heard();
    let (_, yes) = all.iter().find(|(c, p)| *c == 1 && p[0] == 3).unwrap();
    let ours = le16(yes, 4).unwrap();
    let id = all.iter().find(|(c, p)| *c == 1 && p[0] == 4).unwrap().1[1];
    b.say(1, &[5, id, 6, 0, ours as u8, 0, 0, 0, 0, 0]);
    b.say(1, &[4, 9, 4, 0, ours as u8, 0, 0, 0]);
    let mut out = vec![];
    let mut far = Far { line: Line::new(0, Some(3), &mut |p| out.push(p.to_vec())), text: String::new() };
    b.run(1);
    b.heard();
    out.iter().for_each(|p| b.say(ours, p));
    far.hears(&mut b, ours + 0x30, ours);
    let mut says = |b: &mut Bench, text: &str| far.says(b, ours, text);
    assert!(says(&mut b, HELLO).starts_with("|+BRSF: 1568||OK||OK|"));
    assert!(b.h.hears());
    says(&mut b, "AT+BIEV=2,70\r");
    assert_eq!(b.device("Kbd").percent, Some(70));

    // A program listens: a codec, a link, refused in the first way.
    let mut heard = vec![];
    let mut listens = |b: &mut Bench, on: bool, n: usize| {
        heard.clear();
        for _ in 0..n {
            b.run(1);
            assert!(b.h.record(on, true, &mut |s| heard.extend(s.to_vec()), &mut b.w));
        }
        heard.clone()
    };
    listens(&mut b, true, 1);
    assert_eq!(says(&mut b, "AT+BCS=2\r"), "|+BCS: 2||OK|");
    b.run(1);
    let ask = b.told(hci::SYNCHRONOUS_CONNECTION).unwrap();
    assert_eq!(ask, [0x40, 0, 0x40, 0x1F, 0, 0, 0x40, 0x1F, 0, 0, 13, 0, 0x63, 0, 2, 0x80, 3]);
    let came = |b: &mut Bench, status: u8| b.event(0x2C, &[&[status, 0x50, 0][..], &KBD, &[2, 0, 0, 60, 0, 60, 0, 3]].concat());
    came(&mut b, 0x1A);
    b.run(1);
    assert_eq!(b.told(hci::SYNCHRONOUS_CONNECTION).unwrap()[10..], [8, 0, 0x63, 0, 2, 0xC8, 3]);
    came(&mut b, 0);
    assert_eq!(b.h.voice(), Some((0x50, true)));
    // The good sound stops, and goes that way.
    b.plays(2, 80, 1000);
    b.accept(9, &[]);
    b.plays(5, 80, 1000);
    assert!(b.heard().iter().all(|(c, _)| *c != 0x72));
    // What it hears of itself.
    for _ in 0..40 {
        b.plays(1, 80, 1000);
        let mut f = [0; 60];
        b.h.next_voice(&mut f);
        assert_eq!((f[0], f[2]), (1, 0xAD));
        b.h.heard_voice(&f, true);
    }
    let sound = listens(&mut b, true, 2);
    assert!(sound.len() > 1000 && sound[sound.len() - 200..].iter().all(|v| (900..1100).contains(v)), "{} {:?}", sound.len(), &sound[sound.len() - 4..]);

    // Nobody listens any more: as before.
    listens(&mut b, false, 100);
    assert!(b.told(hci::DISCONNECT).is_none());
    listens(&mut b, false, 60);
    assert_eq!(b.told(hci::DISCONNECT).unwrap()[..2], [0x50, 0]);
    assert_eq!((b.h.voice(), b.h.plays().is_some()), (None, true));
    b.plays(5, 80, 1000);
    b.accept(7, &[]);
    b.plays(5, 80, 1000);
    assert!(b.heard().iter().any(|(c, _)| *c == 0x72));

    // It takes no mSBC link: the other codec, which it never answers to; then
    // no link at all. It is tried again later.
    listens(&mut b, true, 1);
    says(&mut b, "AT+BCS=2\r");
    for _ in 0..2 {
        came(&mut b, 0x1A);
        b.run(1);
    }
    assert_eq!(says(&mut b, ""), "|+BCS: 1|");
    b.told.clear();
    listens(&mut b, true, 310);
    for _ in 0..4 {
        assert_eq!(b.told(hci::SYNCHRONOUS_CONNECTION).unwrap()[12], 0x60);
        came(&mut b, 0x1A);
        b.run(1);
    }
    listens(&mut b, true, 900);
    assert_eq!((b.told(hci::SYNCHRONOUS_CONNECTION), b.h.talk.is_none()), (None, true));
    listens(&mut b, true, 200);
    assert!(b.h.talk.is_some());
    // The program goes before the headset answers, while its link is on its
    // way, or while it is heard: nothing is opened, or it is closed at once.
    let leaves = |b: &mut Bench| {
        for _ in 0..2 {
            b.run(1);
            b.h.record(false, false, &mut |_| panic!("it is heard"), &mut b.w);
        }
    };
    b.told.clear();
    leaves(&mut b);
    says(&mut b, "AT+BCS=1\r");
    b.run(400);
    leaves(&mut b);
    assert_eq!((b.told(hci::SYNCHRONOUS_CONNECTION), b.h.talk.is_none()), (None, true));
    for status in [0, 0x1A] {
        listens(&mut b, true, 1);
        says(&mut b, "AT+BCS=1\r");
        b.run(1);
        assert!(b.told(hci::SYNCHRONOUS_CONNECTION).is_some());
        leaves(&mut b);
        came(&mut b, status);
        b.run(1);
        assert_eq!((b.h.voice(), b.h.talk.is_none(), b.told(hci::SYNCHRONOUS_CONNECTION)), (None, true, None));
        assert_eq!(b.told(hci::DISCONNECT).map(|d| d[0]), (status == 0).then_some(0x50));
    }
    listens(&mut b, true, 1);
    says(&mut b, "AT+BCS=1\r");
    b.run(1);
    came(&mut b, 0);
    assert_eq!(b.h.voice(), Some((0x50, false)));
    leaves(&mut b);
    assert_eq!((b.told(hci::DISCONNECT).unwrap()[..2].to_vec(), b.h.voice()), (vec![0x50, 0], None));
    b.event(0x05, &[0, 0x50, 0, 0x16]);
    listens(&mut b, true, 1);
    assert!(b.h.talk.is_some());
    // It goes in the middle of it.
    b.event(0x05, &[0, 0x40, 0, 8]);
    assert!(b.h.talk.is_none() && !b.h.hears());
    came(&mut b, 0);
    b.run(1);
    assert_eq!(b.told(hci::DISCONNECT).unwrap()[..2], [0x50, 0]);
}

#[test]
fn a_headset_that_waits_is_called() {
    use crate::bt::rfcomm::Line;
    let mut b = bench("");
    b.h.carries(true, false);
    b.phones();
    b.agreed();
    b.plays(3, 80, 0);
    b.heard();
    b.run(300);
    // What is its line? The third, as arcane's.
    let asked = b.heard();
    let ours = asked.iter().find(|(c, p)| *c == 1 && p[0] == 2 && p[4] == 1).map(|(_, p)| le16(p, 6).unwrap()).unwrap();
    b.sent = asked.iter().map(|(c, p)| [&[0; 6][..], &c.to_le_bytes(), p].concat()).filter(|p| p[8] == 2 && p[12] == 1).collect();
    b.open(ours);
    assert!(b.heard().iter().any(|(c, q)| *c == ours + 0x30 && q[8..10] == [0x11, 0x1E]));
    let record = [0x35, 19, 0x35, 17, 9, 0, 4, 0x35, 12, 0x35, 3, 0x19, 1, 0, 0x35, 5, 0x19, 0, 3, 8, 3];
    b.say(ours, &[&[7, 0, 1, 0, 24, 0, 21][..], &record, &[0]].concat());
    b.run(1);
    let asked = b.heard();
    let ours = asked.iter().find(|(c, p)| *c == 1 && p[0] == 2 && p[4] == 3).map(|(_, p)| le16(p, 6).unwrap()).expect("no line");
    b.sent = asked.iter().map(|(c, p)| [&[0; 6][..], &c.to_le_bytes(), p].concat()).filter(|p| p[8] == 2 && p[12] == 3).collect();
    let mut far = Far { line: Line::new(0, None, &mut |_| {}), text: String::new() };
    b.open(ours);
    far.hears(&mut b, ours + 0x30, ours);
    // An old one: no codecs, no question about them.
    assert!(far.says(&mut b, ours, "AT+BRSF=24\rAT+CIND=?\rAT+CIND?\rAT+CMER=3,0,0,1\r").ends_with("|OK|"));
    assert!(b.h.record(true, true, &mut |_| {}, &mut b.w));
    b.run(1);
    assert_eq!(b.told(hci::SYNCHRONOUS_CONNECTION).unwrap()[10..], [12, 0, 0x60, 0, 2, 0x80, 3]);
}
