//! Keyboards, mice and other input devices over LE: the client of the
//! attribute protocol (ATT, Core specification, volume 3, part F) for the
//! HID over GATT profile, and the battery service. One question at a time:
//! where the services are, what is in them, the report map, which report
//! each characteristic is; then the device is told to send them.
//! shortcut: the first HID service of a device only, when one with two
//! (some gaming keyboards) shows up.

use super::{bytes, le16, Packet};

/// The longest packet jinxed says it takes; its own are no longer than the
/// 23 bytes all devices take.
pub const MTU: u16 = 247;
type Pdu = Packet<32>;
type Send<'a> = &'a mut dyn FnMut(&[u8]);

const ERROR: u8 = 0x01;
const MTU_REQUEST: u8 = 0x02;
const FIND_INFORMATION: u8 = 0x04;
const FIND_BY_VALUE: u8 = 0x06;
const READ: u8 = 0x0A;
const READ_BLOB: u8 = 0x0C;
const WRITE: u8 = 0x12;
const WRITE_COMMAND: u8 = 0x52;
const NOTIFICATION: u8 = 0x1B;
const INDICATION: u8 = 0x1D;

const HID: u16 = 0x1812;
const BATTERY: u16 = 0x180F;
const LEVEL: u16 = 0x2A19;
const REPORT: u16 = 0x2A4D;
const REPORT_MAP: u16 = 0x2A4B;
const REFERENCE: u16 = 0x2908;
const CONFIGURATION: u16 = 0x2902;

/// Reports of a device, at most.
const REPORTS: usize = 24;
/// Questions asked of a device, at most: one that always has more to say is
/// not listened to for ever.
const QUESTIONS: u16 = 600;

/// The kind of a report, in its reference.
const INPUT: u8 = 1;
const OUTPUT: u8 = 2;
const FEATURE: u8 = 3;

#[derive(Clone, Copy, Debug, Default)]
struct Report {
    value: u16,
    configuration: u16,
    reference: u16,
    id: u8,
    kind: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum At {
    #[default]
    Idle,
    Mtu,
    FindHid,
    HidHandles,
    FindBattery,
    BatteryHandles,
    Map,
    /// Report so-and-so: its reference, or its configuration.
    Reference(usize),
    Listen(usize),
    Level,
    ListenLevel,
    Ready,
}

#[derive(Default)]
pub struct Client {
    at: At,
    asked: u16,
    /// The code of the question there is no answer to yet.
    pending: u8,
    /// The handles still to look at.
    from: u16,
    to: u16,
    reports: [Report; REPORTS],
    n: usize,
    map: u16,
    map_len: usize,
    level: u16,
    level_configuration: u16,
    /// How full its battery is, if it said it.
    pub percent: Option<u8>,
}

/// What came of a packet.
#[derive(Debug, PartialEq, Eq)]
pub enum Got<'a> {
    Nothing,
    /// All is known: the report map is the first so many bytes of the room.
    Ready(usize),
    /// It is no input device jinxed can use, or it speaks nonsense.
    Failed,
    /// Report number so-and-so (0: it has no numbers).
    Report(u8, &'a [u8]),
}

impl Client {
    pub fn start(&mut self, send: Send) {
        *self = Client::default();
        self.go(At::Mtu, send);
    }

    fn ask(&mut self, parts: &[&[u8]], send: Send) {
        self.asked += 1;
        self.pending = parts[0][0];
        send(&Pdu::of(parts));
    }

    /// Asks what `at` stands for.
    fn go(&mut self, at: At, send: Send) {
        self.at = at;
        match at {
            At::Mtu => self.ask(&[&[MTU_REQUEST], &MTU.to_le_bytes()], send),
            At::FindHid | At::FindBattery => {
                let what = if at == At::FindHid { HID } else { BATTERY };
                // A primary service (0x2800) with this number.
                self.ask(&[&[FIND_BY_VALUE, 1, 0, 0xFF, 0xFF, 0, 0x28], &what.to_le_bytes()], send);
            }
            At::HidHandles | At::BatteryHandles => self.ask(&[&[FIND_INFORMATION], &self.from.to_le_bytes(), &self.to.to_le_bytes()], send),
            At::Map if self.map_len == 0 => self.read(self.map, send),
            At::Map => self.ask(&[&[READ_BLOB], &self.map.to_le_bytes(), &(self.map_len as u16).to_le_bytes()], send),
            At::Reference(i) => self.read(self.reports[i].reference, send),
            At::Listen(i) => self.listen(self.reports[i].configuration, send),
            At::Level => self.read(self.level, send),
            At::ListenLevel => self.listen(self.level_configuration, send),
            At::Idle | At::Ready => {}
        }
    }

    fn read(&mut self, handle: u16, send: Send) {
        self.ask(&[&[READ], &handle.to_le_bytes()], send);
    }

    fn listen(&mut self, handle: u16, send: Send) {
        self.ask(&[&[WRITE], &handle.to_le_bytes(), &[1, 0]], send);
    }

    /// The first step from `at` on that has something to ask.
    fn next(&mut self, mut at: At, send: Send) -> Got<'static> {
        loop {
            at = match at {
                At::Reference(i) if i >= self.n => At::Listen(0),
                At::Reference(i) if self.reports[i].reference == 0 => At::Reference(i + 1),
                At::Listen(i) if i >= self.n => At::Level,
                At::Listen(i) if self.reports[i].configuration == 0 || self.reports[i].kind > INPUT => At::Listen(i + 1),
                At::Level if self.level == 0 => At::Ready,
                At::ListenLevel if self.level_configuration == 0 => At::Ready,
                _ => break,
            };
        }
        self.go(at, send);
        if at == At::Ready { Got::Ready(self.map_len) } else { Got::Nothing }
    }

    /// The device sent `pdu`; the report map is put together in `room`.
    pub fn receive<'a>(&mut self, pdu: &'a [u8], room: &mut [u8], send: Send) -> Got<'a> {
        let Some(&code) = pdu.first() else { return Got::Nothing };
        match code {
            NOTIFICATION | INDICATION => {
                if code == INDICATION {
                    send(&[0x1E]);
                }
                let (Some(handle), Some(value)) = (le16(pdu, 1), pdu.get(3..)) else { return Got::Nothing };
                if self.at != At::Ready || handle == 0 {
                    return Got::Nothing;
                }
                if handle == self.level {
                    self.percent = value.first().map(|&v| v.min(100));
                    return Got::Nothing;
                }
                let report = self.reports[..self.n].iter().find(|r| r.value == handle && r.kind == INPUT);
                report.map_or(Got::Nothing, |r| Got::Report(r.id, value))
            }
            // The device asks something itself: nothing is here to be read.
            MTU_REQUEST => {
                let [a, b] = MTU.to_le_bytes();
                send(&[3, a, b]);
                Got::Nothing
            }
            // A command wants no answer.
            _ if code & 0x40 != 0 => Got::Nothing,
            _ if code != ERROR && code & 1 == 0 => {
                send(&[ERROR, code, 0, 0, 6]);
                Got::Nothing
            }
            _ => self.answered(pdu, room, send),
        }
    }

    fn answered(&mut self, pdu: &[u8], room: &mut [u8], send: Send) -> Got<'static> {
        // An answer to what was not asked is left alone.
        let refused = pdu[0] == ERROR;
        let to = if refused { pdu.get(1).copied().unwrap_or(0) } else { pdu[0] - 1 };
        if to != self.pending || self.pending == 0 {
            return Got::Nothing;
        }
        self.pending = 0;
        if self.asked > QUESTIONS {
            return Got::Failed;
        }
        let body = if refused { &[] } else { &pdu[1..] };
        match self.at {
            At::Mtu => self.next(At::FindHid, send),
            At::FindHid => match (le16(body, 0), le16(body, 2)) {
                (Some(from), Some(to)) if from != 0 && from <= to => {
                    (self.from, self.to) = (from, to);
                    self.next(At::HidHandles, send)
                }
                _ => Got::Failed,
            },
            At::HidHandles => {
                if self.handles(body) {
                    return self.next(At::HidHandles, send);
                }
                if self.map == 0 || self.n == 0 { Got::Failed } else { self.next(At::FindBattery, send) }
            }
            At::FindBattery => match (le16(body, 0), le16(body, 2)) {
                (Some(from), Some(to)) if from != 0 && from <= to => {
                    (self.from, self.to) = (from, to);
                    self.next(At::BatteryHandles, send)
                }
                _ => self.next(At::Map, send),
            },
            At::BatteryHandles => {
                let more = self.handles(body);
                self.next(if more { At::BatteryHandles } else { At::Map }, send)
            }
            At::Map => {
                let Some(place) = room.get_mut(self.map_len..self.map_len + body.len()) else { return Got::Failed };
                place.copy_from_slice(body);
                self.map_len += body.len();
                // Whole packets of 22 bytes, until one that is not.
                if !refused && body.len() >= 22 {
                    return self.next(At::Map, send);
                }
                if self.map_len == 0 { Got::Failed } else { self.next(At::Reference(0), send) }
            }
            At::Reference(i) => {
                if let Some([id, kind]) = bytes(body, 0) {
                    (self.reports[i].id, self.reports[i].kind) = (id, kind);
                }
                self.next(At::Reference(i + 1), send)
            }
            At::Listen(i) => self.next(At::Listen(i + 1), send),
            At::Level => {
                self.percent = body.first().map(|&v| v.min(100));
                self.next(At::ListenLevel, send)
            }
            At::ListenLevel => self.next(At::Ready, send),
            At::Idle | At::Ready => Got::Nothing,
        }
    }

    /// The attributes in an answer to `FIND_INFORMATION`: false once there
    /// are no more.
    fn handles(&mut self, body: &[u8]) -> bool {
        let Some((&format, pairs)) = body.split_first() else { return false };
        let size = if format == 1 { 4 } else { 18 };
        let mut last = 0;
        for p in pairs.chunks_exact(size) {
            let handle = le16(p, 0).unwrap_or(0);
            if handle < self.from || handle > self.to || handle <= last {
                return false;
            }
            last = handle;
            // The numbers of 16 bytes are the makers' own.
            let what = if format == 1 { le16(p, 2).unwrap_or(0) } else { 0 };
            let report = self.reports[..self.n].last_mut();
            match (self.at, what) {
                (At::HidHandles, REPORT_MAP) if self.map == 0 => self.map = handle,
                (At::HidHandles, REPORT) if self.n < REPORTS => {
                    self.reports[self.n] = Report { value: handle, kind: INPUT, ..Report::default() };
                    self.n += 1;
                }
                (At::HidHandles, REFERENCE) => report.into_iter().for_each(|r| r.reference = handle),
                (At::HidHandles, CONFIGURATION) => report.into_iter().for_each(|r| r.configuration = handle),
                (At::BatteryHandles, LEVEL) if self.level == 0 => self.level = handle,
                (At::BatteryHandles, CONFIGURATION) if self.level != 0 => self.level_configuration = handle,
                _ => {}
            }
        }
        if last == 0 || last >= self.to {
            return false;
        }
        self.from = last + 1;
        true
    }

    /// Sends output report `id` (a keyboard's lights) or feature report
    /// `id`, if the device has it.
    pub fn write(&self, feature: bool, id: u8, report: &[u8], send: Send) {
        // A setting is only taken when it is asked to answer; what it answers
        // makes no difference.
        let (kind, how) = if feature { (FEATURE, WRITE) } else { (OUTPUT, WRITE_COMMAND) };
        let handle = self.reports[..self.n].iter().find(|r| r.kind == kind && r.id == id).map(|r| r.value);
        if let (At::Ready, Some(h)) = (self.at, handle) {
            send(&Pdu::of(&[&[how], &h.to_le_bytes(), report]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A device: its attributes (handle, type, value), and what was written.
    struct Device {
        all: Vec<(u16, u16, Vec<u8>)>,
        written: Vec<(u16, Vec<u8>)>,
        mtu: usize,
    }

    fn keyboard() -> Device {
        let a = |h: u16, t: u16, v: &[u8]| (h, t, v.to_vec());
        let all = vec![
            a(1, 0x2800, &[0, 0x18]),
            a(4, 0x2800, &[0x12, 0x18]),
            a(5, 0x2803, &[]),
            a(6, REPORT_MAP, &(0..70).collect::<Vec<u8>>()),
            a(7, 0x2803, &[]),
            a(8, REPORT, &[]),
            a(9, CONFIGURATION, &[0, 0]),
            a(10, REFERENCE, &[1, 1]),
            a(11, 0x2803, &[]),
            a(12, REPORT, &[]),
            a(13, REFERENCE, &[1, 2]),
            a(20, 0x2800, &[0x0F, 0x18]),
            a(21, 0x2803, &[]),
            a(22, LEVEL, &[87]),
            a(23, CONFIGURATION, &[0, 0]),
        ];
        Device { all, written: vec![], mtu: 23 }
    }

    impl Device {
        fn answer(&mut self, q: &[u8]) -> Vec<u8> {
            let no = |h: u16, why| vec![1, q[0], h as u8, (h >> 8) as u8, why];
            let h = le16(q, 1).unwrap_or(0);
            let value = |h| self.all.iter().find(|a| a.0 == h).map(|a| a.2.clone());
            match q[0] {
                MTU_REQUEST => vec![3, self.mtu as u8, 0],
                FIND_BY_VALUE => {
                    let start = self.all.iter().find(|a| a.1 == 0x2800 && a.2 == q[7..9]).map(|a| a.0);
                    let Some(start) = start else { return no(1, 10) };
                    let end = self.all.iter().filter(|a| a.1 == 0x2800 && a.0 > start).map(|a| a.0 - 1).min().unwrap_or(0xFFFF);
                    [&[7][..], &start.to_le_bytes(), &end.to_le_bytes()].concat()
                }
                FIND_INFORMATION => {
                    let to = le16(q, 3).unwrap();
                    let mut out = vec![5, 1];
                    for a in self.all.iter().filter(|a| (h..=to).contains(&a.0)).take(5) {
                        out.extend(a.0.to_le_bytes());
                        out.extend(a.1.to_le_bytes());
                    }
                    if out.len() == 2 { no(h, 10) } else { out }
                }
                READ => value(h).map_or(no(h, 1), |v| [&[0x0B], &v[..v.len().min(self.mtu - 1)]].concat()),
                READ_BLOB => {
                    let (v, at) = (value(h).unwrap(), le16(q, 3).unwrap() as usize);
                    if at > v.len() { no(h, 7) } else { [&[0x0D], &v[at..v.len().min(at + self.mtu - 1)]].concat() }
                }
                WRITE => {
                    self.written.push((h, q[3..].to_vec()));
                    vec![0x13]
                }
                _ => panic!("{q:?}"),
            }
        }

        /// Asked until the client is done.
        fn run(&mut self, c: &mut Client, room: &mut [u8]) -> Option<usize> {
            let mut sent = vec![];
            c.start(&mut |p| sent.push(p.to_vec()));
            while let Some(q) = sent.pop() {
                let a = self.answer(&q);
                match c.receive(&a, room, &mut |p| sent.push(p.to_vec())) {
                    Got::Ready(n) => return Some(n),
                    Got::Nothing => {}
                    _ => return None,
                }
            }
            panic!("it stopped")
        }
    }

    #[test]
    fn a_keyboard_is_read() {
        for mtu in [23, 60, 100] {
            let (mut c, mut d, mut room) = (Client::default(), keyboard(), [0; 512]);
            d.mtu = mtu;
            assert_eq!(d.run(&mut c, &mut room), Some(70));
            assert_eq!(room[..70], (0..70).collect::<Vec<u8>>());
            assert_eq!(d.written, [(9, vec![1, 0]), (23, vec![1, 0])]);
            assert_eq!(c.percent, Some(87));
            let mut out = vec![];
            let mut send = |p: &[u8]| out.push(p.to_vec());
            assert_eq!(c.receive(&[NOTIFICATION, 8, 0, 1, 2], &mut room, &mut send), Got::Report(1, &[1, 2]));
            // Not an input report; not a report; no report at all.
            for h in [12, 6, 0, 99] {
                assert_eq!(c.receive(&[NOTIFICATION, h, 0, 1, 2], &mut room, &mut send), Got::Nothing);
            }
            c.receive(&[NOTIFICATION, 22, 0, 200], &mut room, &mut send);
            assert_eq!(c.percent, Some(100));
            c.write(false, 1, &[2], &mut send);
            c.write(false, 3, &[2], &mut send);
            c.receive(&[READ, 1, 0], &mut room, &mut send);
            assert_eq!(out, [vec![WRITE_COMMAND, 12, 0, 2], vec![1, READ, 0, 0, 6]]);
        }
    }

    #[test]
    fn what_is_missing_or_too_much() {
        let mut room = [0; 512];
        let mut d = keyboard();
        d.all.retain(|a| a.0 < 20);
        let mut c = Client::default();
        assert_eq!((d.run(&mut c, &mut room), c.percent), (Some(70), None));
        d.all.retain(|a| a.1 != REPORT_MAP);
        assert_eq!(d.run(&mut c, &mut room), None);
        // A map longer than the room, or that never ends.
        let mut d = keyboard();
        d.all[3].2 = vec![1; 600];
        assert_eq!(d.run(&mut c, &mut room), None);
        d.all[3].2 = vec![1; 512];
        assert_eq!(d.run(&mut c, &mut room), Some(512));
        // Reports before all is known are no keys.
        c.start(&mut |_| {});
        assert_eq!(c.receive(&[NOTIFICATION, 8, 0, 1], &mut room, &mut |_| {}), Got::Nothing);
    }

    #[test]
    fn nonsense_never_panics() {
        let mut x = 7u32;
        let mut room = [0; 128];
        for round in 0..20_000 {
            let mut c = Client::default();
            c.start(&mut |_| {});
            for _ in 0..40 {
                let mut p = [0u8; 24];
                for b in &mut p {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    *b = (x >> 16) as u8 % if round % 2 == 0 { 8 } else { 255 };
                }
                p[0] = if p[1] == 0 { ERROR } else { c.pending.wrapping_add(1) };
                let n = (x >> 8) as usize % 25;
                c.receive(&p[..n], &mut room, &mut |_| {});
            }
        }
    }
}
