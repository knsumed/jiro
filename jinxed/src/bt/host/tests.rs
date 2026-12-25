use super::*;
use crate::bt::hci::Joiner;

const KBD: [u8; 6] = [1, 2, 3, 4, 5, 6];
const DESC: [u8; 4] = [5, 1, 9, 6];

#[derive(Default)]
struct Outside {
    attached: Vec<(Vec<u8>, bool)>,
    reports: Vec<Vec<u8>>,
    detached: usize,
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
    let mut b = Bench { h: Host::new(room, file, 0), w: Outside::default(), told: vec![], sent: vec![], now: 0 };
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
    for (vendor, why) in [(0, "the adapter does not answer"), (0x8087, "this adapter needs a firmware arcane does not have")] {
        let room = Box::leak(unsafe { Box::<Room>::new_zeroed().assume_init() });
        let (mut h, mut w) = (Host::new(room, "", vendor), Outside::default());
        h.set(true, &mut w);
        assert!(h.next_command().is_some() && h.next_command().is_none());
        for t in 0..600 {
            h.tick(t * 10, &mut w);
        }
        assert_eq!((h.state, h.view().note.unwrap().1), (State::Dead, why));
        assert!(h.next_command().is_none());
        assert_eq!(h.order(Order::Search, true, &mut w), Err("bluetooth is off"));
    }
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
