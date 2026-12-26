//! The channels of a link (L2CAP, Core specification, volume 3, part A):
//! packets put together from their pieces, and the signals that open,
//! configure and close the channels of a classic link. Over LE the channels
//! are fixed, and only the signal that asks for other timings is known.
//! Basic mode only: a device that wants another one is told so.

use super::{bytes, le16, Packet};

pub const SIGNALS: u16 = 1;
pub const ATT: u16 = 4;
pub const LE_SIGNALS: u16 = 5;
pub const SMP: u16 = 6;

/// The longest packet jinxed takes, its 4 first bytes with it: more than
/// either side may send in a channel as jinxed opens them.
pub const LONGEST: usize = 1024;
/// What is sent in a channel at most, when neither side says.
pub const MTU: u16 = 672;
const MIN_MTU: u16 = 48;

/// Packets being put together, in room the caller has.
#[derive(Default)]
pub struct Joiner {
    want: usize,
    have: usize,
}

impl Joiner {
    /// One more piece; `first`: it starts a packet. The channel and length of
    /// the packet once it is whole: it is in `room`, from byte 4. One too
    /// long, or a piece of nothing, is dropped.
    pub fn add(&mut self, room: &mut [u8; LONGEST], first: bool, data: &[u8]) -> Option<(u16, usize)> {
        if first {
            (self.want, self.have) = (0, 0);
            // The length may not be split (part A, 7.2.1).
            let whole = 4 + le16(data, 0).filter(|_| data.len() >= 4)? as usize;
            if whole > LONGEST {
                return None;
            }
            self.want = whole;
        }
        if self.have + data.len() > self.want {
            (self.want, self.have) = (0, 0);
            return None;
        }
        room[self.have..self.have + data.len()].copy_from_slice(data);
        self.have += data.len();
        if self.want == 0 || self.have < self.want {
            return None;
        }
        (self.want, self.have) = (0, 0);
        Some((le16(room, 2)?, whole_len(room)))
    }
}

fn whole_len(room: &[u8]) -> usize {
    le16(room, 0).unwrap_or(0) as usize
}

/// The services jinxed uses, by their number.
pub mod psm {
    pub const SDP: u16 = 0x01;
    pub const RFCOMM: u16 = 0x03;
    pub const HID_CONTROL: u16 = 0x11;
    pub const HID_INTERRUPT: u16 = 0x13;
    pub const AVCTP: u16 = 0x17;
    pub const AVDTP: u16 = 0x19;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Free,
    /// Asked for; the device has not answered.
    Asked,
    /// The device asked for it before the link was secured.
    Held,
    Configuring,
    Open,
    Closing,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Channel {
    pub state: State,
    pub psm: u16,
    /// Its number at the device.
    pub theirs: u16,
    /// The most the device takes at once.
    pub mtu: u16,
    /// Both sides' configurations: the device's was taken, and ours.
    settled: (bool, bool),
    /// The signal it is an answer to, or that is waiting for one.
    id: u8,
    /// Who asked for it.
    pub by_them: bool,
}

/// Channels a classic link has at once: the signals, the sound, the buttons
/// and the serial line of headphones, what each side is, and two more.
pub const CHANNELS: usize = 8;
/// The first channel's number here.
const FIRST: u16 = 0x40;

/// What came of a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Channel so-and-so is open, or closed.
    Open(usize),
    Closed(usize),
}

/// What to answer to a device that asks for a channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Welcome {
    Yes,
    /// Once the link is secured.
    Later,
    No,
}

#[derive(Default)]
pub struct Channels {
    pub all: [Channel; CHANNELS],
    last_id: u8,
}

type Send<'a> = &'a mut dyn FnMut(u16, &[u8]);

fn signal(send: Send, code: u8, id: u8, parts: &[&[u8]]) {
    let n = parts.iter().map(|p| p.len()).sum::<usize>() as u16;
    let mut p = Packet::<32>::of(&[&[code, id], &n.to_le_bytes()]);
    parts.iter().for_each(|b| p.put(b));
    send(SIGNALS, &p);
}

fn number(i: usize) -> [u8; 2] {
    (FIRST + i as u16).to_le_bytes()
}

impl Channels {
    fn next_id(&mut self) -> u8 {
        self.last_id = self.last_id % 255 + 1;
        self.last_id
    }

    /// The channel with number `cid` here, if it is open.
    pub fn with(&self, cid: u16) -> Option<usize> {
        let i = cid.checked_sub(FIRST)? as usize;
        self.all.get(i).filter(|c| c.state == State::Open).map(|_| i)
    }

    /// The first channel for `psm`, in whatever state.
    pub fn of(&self, psm: u16) -> Option<usize> {
        self.all.iter().position(|c| c.state != State::Free && c.psm == psm)
    }

    /// Asks for a channel for `psm`. None if all are taken.
    pub fn connect(&mut self, psm: u16, send: Send) -> Option<usize> {
        let i = self.all.iter().position(|c| c.state == State::Free)?;
        let id = self.next_id();
        self.all[i] = Channel { state: State::Asked, psm, id, mtu: MTU, ..Channel::default() };
        signal(send, 2, id, &[&psm.to_le_bytes(), &number(i)]);
        Some(i)
    }

    pub fn close(&mut self, i: usize, send: Send) {
        if matches!(self.all[i].state, State::Configuring | State::Open) {
            let id = self.next_id();
            signal(send, 6, id, &[&self.all[i].theirs.to_le_bytes(), &number(i)]);
            self.all[i].state = State::Closing;
        }
    }

    /// The link is secured: what the device asked for before is there now.
    pub fn release(&mut self, send: Send) {
        for i in 0..CHANNELS {
            if self.all[i].state == State::Held {
                let (id, theirs) = (self.all[i].id, self.all[i].theirs);
                signal(send, 3, id, &[&number(i), &theirs.to_le_bytes(), &[0; 4]]);
                self.configure(i, send);
            }
        }
    }

    fn configure(&mut self, i: usize, send: Send) {
        self.all[i].state = State::Configuring;
        let id = self.next_id();
        // As the specification has it when nothing is said.
        signal(send, 4, id, &[&self.all[i].theirs.to_le_bytes(), &[0; 2]]);
    }

    /// The signals in `b`: `welcome` says what a device may open, `event` is
    /// told what came of them.
    pub fn receive(&mut self, mut b: &[u8], welcome: impl Fn(u16) -> Welcome, send: Send, mut event: impl FnMut(Event)) {
        while let (Some([code, id]), Some(n)) = (bytes(b, 0), le16(b, 2)) {
            let Some(data) = b.get(4..4 + n as usize) else { return };
            b = &b[4 + n as usize..];
            if id == 0 {
                continue;
            }
            if let Some(e) = self.one(code, id, data, &welcome, send) {
                event(e);
            }
        }
    }

    fn one(&mut self, code: u8, id: u8, d: &[u8], welcome: &impl Fn(u16) -> Welcome, send: Send) -> Option<Event> {
        // The channel here that a signal names, in one of these states.
        let ours = |at: usize| le16(d, at)?.checked_sub(FIRST).map(|i| i as usize).filter(|&i| i < CHANNELS);
        match code {
            // It knows no such signal, or no such channel.
            1 => {
                let i = self.all.iter().position(|c| c.id == id && c.state == State::Asked)?;
                self.all[i].state = State::Free;
                Some(Event::Closed(i))
            }
            2 => {
                let (psm, theirs) = (le16(d, 0)?, le16(d, 2)?);
                let taken = self.all.iter().any(|c| c.state != State::Free && c.theirs == theirs);
                let free = self.all.iter().position(|c| c.state == State::Free);
                let mut answer = |cid: [u8; 2], result: u8, status: u8| signal(send, 3, id, &[&cid, &theirs.to_le_bytes(), &[result, 0, status, 0]]);
                match (welcome(psm), free) {
                    // No such service; no room; a number that is none.
                    (Welcome::No, _) => answer([0; 2], 2, 0),
                    (_, None) => answer([0; 2], 4, 0),
                    _ if taken || theirs < FIRST => answer([0; 2], 6, 0),
                    (w, Some(i)) => {
                        self.all[i] = Channel { state: State::Held, psm, theirs, id, mtu: MTU, by_them: true, ..Channel::default() };
                        if w == Welcome::Later {
                            answer(number(i), 1, 1);
                        } else {
                            answer(number(i), 0, 0);
                            self.configure(i, send);
                        }
                    }
                }
                None
            }
            3 => {
                let (theirs, i, result) = (le16(d, 0)?, ours(2)?, le16(d, 4)?);
                if self.all[i].state != State::Asked || self.all[i].id != id || result == 1 {
                    return None;
                }
                if result != 0 || theirs < FIRST {
                    self.all[i].state = State::Free;
                    return Some(Event::Closed(i));
                }
                self.all[i].theirs = theirs;
                self.configure(i, send);
                None
            }
            4 => {
                let (i, flags) = (ours(0)?, le16(d, 2)?);
                if !matches!(self.all[i].state, State::Configuring | State::Open) {
                    signal(send, 1, id, &[&[2, 0], &d[..2], &[0; 2]]);
                    return None;
                }
                let theirs = self.all[i].theirs.to_le_bytes();
                let more = flags & 1;
                let mut options = &d[4..];
                while let [kind, n, rest @ ..] = options {
                    let Some(v) = rest.get(..*n as usize) else { return None };
                    options = &rest[v.len()..];
                    match (kind & 0x7F, v) {
                        (1, &[a, b]) if u16::from_le_bytes([a, b]) >= MIN_MTU => self.all[i].mtu = u16::from_le_bytes([a, b]),
                        // Too small: what it must be at least.
                        (1, _) => {
                            signal(send, 5, id, &[&theirs, &[0, 0, 1, 0, 1, 2], &MIN_MTU.to_le_bytes()]);
                            return None;
                        }
                        // Retransmissions and streaming: basic mode or none.
                        (4, [mode, ..]) if *mode != 0 => {
                            signal(send, 5, id, &[&theirs, &[0, 0, 1, 0, 4, 9], &[0; 9]]);
                            return None;
                        }
                        (2..=7, _) => {}
                        // A hint may be left alone.
                        _ if kind & 0x80 != 0 => {}
                        _ => {
                            signal(send, 5, id, &[&theirs, &[0, 0, 3, 0, *kind, 0]]);
                            return None;
                        }
                    }
                }
                signal(send, 5, id, &[&theirs, &[more as u8, 0, 0, 0]]);
                if more == 0 {
                    self.all[i].settled.0 = true;
                }
                self.maybe_open(i)
            }
            5 => {
                let (i, flags, result) = (ours(0)?, le16(d, 2)?, le16(d, 4)?);
                if self.all[i].state != State::Configuring || flags & 1 != 0 || result == 4 {
                    return None;
                }
                if result != 0 {
                    self.close(i, send);
                    return None;
                }
                self.all[i].settled.1 = true;
                self.maybe_open(i)
            }
            6 => {
                let (i, theirs) = (ours(0)?, le16(d, 2)?);
                if self.all[i].state == State::Free || self.all[i].theirs != theirs {
                    signal(send, 1, id, &[&[2, 0], &d[..4]]);
                    return None;
                }
                signal(send, 7, id, &[&d[..4]]);
                self.all[i].state = State::Free;
                Some(Event::Closed(i))
            }
            7 => {
                let i = ours(2)?;
                if self.all[i].state != State::Closing {
                    return None;
                }
                self.all[i].state = State::Free;
                Some(Event::Closed(i))
            }
            8 => {
                signal(send, 9, id, &[]);
                None
            }
            // What jinxed can do: fixed channels, of which the signals' only.
            10 => {
                match le16(d, 0)? {
                    2 => signal(send, 11, id, &[&[2, 0, 0, 0, 0x80, 0, 0, 0]]),
                    3 => signal(send, 11, id, &[&[3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]]),
                    k => signal(send, 11, id, &[&k.to_le_bytes(), &[1, 0]]),
                }
                None
            }
            9 | 11 => None,
            _ => {
                signal(send, 1, id, &[&[0; 2]]);
                None
            }
        }
    }

    fn maybe_open(&mut self, i: usize) -> Option<Event> {
        let c = &mut self.all[i];
        (c.state == State::Configuring && c.settled == (true, true)).then(|| {
            c.state = State::Open;
            Event::Open(i)
        })
    }
}

/// The timings a device asks for over LE: the shortest and longest interval
/// (1.25 ms), the reports it may skip, and when the link is lost (10 ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings(pub [u16; 4]);

/// A signal over LE: the timings asked for, if they are right.
pub fn le_signal(b: &[u8], send: Send) -> Option<Timings> {
    let ([code, id], n) = (bytes(b, 0)?, le16(b, 2)?);
    let mut answer = |parts: &[&[u8]]| send(LE_SIGNALS, &Packet::<16>::of(parts));
    if code != 0x12 {
        // Answers are left alone, all else is not known.
        if id != 0 && matches!(code, 0x14 | 0x17 | 0x06 | 0x19) {
            answer(&[&[1, id, 2, 0, 0, 0]]);
        }
        return None;
    }
    let t = [le16(b, 4)?, le16(b, 6)?, le16(b, 8)?, le16(b, 10)?];
    let [min, max, latency, lost] = t;
    let good = n == 8
        && (6..=3200).contains(&min)
        && (min..=3200).contains(&max)
        && latency < 500
        && (10..=3200).contains(&lost)
        // It would be lost before it had to say anything (4 = 10 / 1.25 / 2).
        && lost as u32 * 4 > (latency as u32 + 1) * max as u32;
    answer(&[&[0x13, id, 2, 0, !good as u8, 0]]);
    good.then_some(Timings(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_make_a_packet() {
        let mut room = [0; LONGEST];
        let mut j = Joiner::default();
        assert_eq!(j.add(&mut room, true, &[5, 0, 4, 0, 1, 2]), None);
        assert_eq!(j.add(&mut room, false, &[3, 4, 5]), Some((4, 5)));
        assert_eq!(room[4..9], [1, 2, 3, 4, 5]);
        // Too much, a piece of nothing, too long, too short to tell.
        assert_eq!(j.add(&mut room, false, &[1]), None);
        assert_eq!(j.add(&mut room, true, &[2, 0, 4, 0, 1, 2, 3]), None);
        assert_eq!(j.add(&mut room, true, &[0xFF, 0xFF, 4, 0]), None);
        assert_eq!(j.add(&mut room, false, &[0; 100]), None);
        assert_eq!(j.add(&mut room, true, &[1, 0, 4]), None);
        // One that starts again leaves the first.
        assert_eq!(j.add(&mut room, true, &[4, 0, 4, 0, 9]), None);
        assert_eq!(j.add(&mut room, true, &[1, 0, 6, 0, 8]), Some((6, 1)));
        assert_eq!(j.add(&mut room, true, &[0, 0, 6, 0]), Some((6, 0)));
        let all = LONGEST - 4;
        assert_eq!(j.add(&mut room, true, &[all as u8, (all >> 8) as u8, 6, 0]), None);
        for i in 0..101 {
            assert_eq!(j.add(&mut room, false, &[7; 10]), None, "{i}");
        }
        assert_eq!(j.add(&mut room, false, &[7; 10]), Some((6, all)));
    }

    /// Two ends, each with the signals of the other, until both are silent.
    fn talk(a: &mut Channels, b: &mut Channels, first: Vec<Vec<u8>>, secure: bool) -> (Vec<Event>, Vec<Event>) {
        let (mut to_b, mut seen) = (first, (vec![], vec![]));
        while !to_b.is_empty() {
            let mut to_a: Vec<Vec<u8>> = vec![];
            let welcome = |p| if p != psm::HID_CONTROL { Welcome::No } else if secure { Welcome::Yes } else { Welcome::Later };
            for p in to_b.drain(..) {
                b.receive(&p, welcome, &mut |_, p| to_a.push(p.to_vec()), |e| seen.1.push(e));
            }
            for p in to_a {
                a.receive(&p, |_| Welcome::No, &mut |_, p| to_b.push(p.to_vec()), |e| seen.0.push(e));
            }
        }
        seen
    }

    #[test]
    fn a_channel_opens_and_closes() {
        let (mut a, mut b) = (Channels::default(), Channels::default());
        let mut out = vec![];
        assert_eq!(a.connect(psm::HID_CONTROL, &mut |_, p| out.push(p.to_vec())), Some(0));
        assert_eq!(talk(&mut a, &mut b, out, true), (vec![Event::Open(0)], vec![Event::Open(0)]));
        assert_eq!((a.with(0x40), a.with(0x41), a.with(0), a.with(0xFFFF)), (Some(0), None, None, None));
        let mut out = vec![];
        a.close(0, &mut |_, p| out.push(p.to_vec()));
        assert_eq!(talk(&mut a, &mut b, out, true), (vec![Event::Closed(0)], vec![Event::Closed(0)]));
        // A service that is not there.
        let mut out = vec![];
        a.connect(psm::SDP, &mut |_, p| out.push(p.to_vec()));
        assert_eq!(talk(&mut a, &mut b, out, true), (vec![Event::Closed(0)], vec![]));
    }

    #[test]
    fn nothing_opens_before_the_link_is_secured() {
        let (mut a, mut b) = (Channels::default(), Channels::default());
        let mut out = vec![];
        a.connect(psm::HID_CONTROL, &mut |_, p| out.push(p.to_vec()));
        assert_eq!(talk(&mut a, &mut b, out, false), (vec![], vec![]));
        assert_eq!((b.all[0].state, b.with(0x40)), (State::Held, None));
        let mut out = vec![];
        b.release(&mut |_, p| out.push(p.to_vec()));
        assert_eq!(talk(&mut b, &mut a, out, true).0, [Event::Open(0)]);
    }

    /// What `b` answers to one signal.
    fn answer(c: &mut Channels, p: &[u8]) -> Vec<Vec<u8>> {
        let mut out = vec![];
        c.receive(p, |_| Welcome::Yes, &mut |cid, p| out.push([&[cid as u8], p].concat()), |_| {});
        out
    }

    #[test]
    fn odd_signals() {
        let mut c = Channels::default();
        assert_eq!(answer(&mut c, &[2, 9, 4, 0, 0x11, 0, 0x50, 0]).len(), 2);
        // The same number again, one that is none, and too many.
        assert_eq!(answer(&mut c, &[2, 9, 4, 0, 0x11, 0, 0x50, 0])[0][9], 6);
        assert_eq!(answer(&mut c, &[2, 9, 4, 0, 0x11, 0, 0x01, 0])[0][9], 6);
        for i in 1..CHANNELS as u8 {
            answer(&mut c, &[2, 9, 4, 0, 0x11, 0, 0x50 + i, 0]);
        }
        assert_eq!(answer(&mut c, &[2, 9, 4, 0, 0x11, 0, 0x60, 0])[0][9], 4);
        // A mode jinxed does not have; an option it does not know, and a hint.
        assert_eq!(answer(&mut c, &[4, 9, 15, 0, 0x40, 0, 0, 0, 4, 9, 3, 1, 1, 0, 0, 0, 0, 0, 0])[0][9], 1);
        assert_eq!(answer(&mut c, &[4, 9, 6, 0, 0x40, 0, 0, 0, 0x33, 0])[0][9], 3);
        assert_eq!(answer(&mut c, &[4, 9, 6, 0, 0x40, 0, 0, 0, 0xB3, 0])[0][9], 0);
        assert_eq!(answer(&mut c, &[4, 9, 8, 0, 0x40, 0, 0, 0, 1, 2, 10, 0])[0][9], 1);
        // Another's channel; a signal nobody knows; an answer to nothing.
        assert_eq!(answer(&mut c, &[6, 9, 4, 0, 0x40, 0, 0x99, 0])[0][1], 1);
        assert_eq!(answer(&mut c, &[0x77, 9, 0, 0])[0][1], 1);
        assert!(answer(&mut c, &[7, 9, 4, 0, 0x50, 0, 0x40, 0]).is_empty());
        assert!(answer(&mut c, &[8, 0, 0, 0]).is_empty());
        let mut x = 1u32;
        for _ in 0..200_000 {
            let mut p = [0u8; 24];
            for b in &mut p {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = (x >> 16) as u8;
            }
            (p[0], p[2], p[3], p[5], p[7]) = (p[0] % 13, p[2] % 21, 0, 0, 0);
            answer(&mut c, &p);
            le_signal(&p, &mut |_, _| {});
        }
    }

    #[test]
    fn timings() {
        let mut out = vec![];
        let mut ask = |t: [u16; 4]| {
            let mut p = vec![0x12, 3, 8, 0];
            t.iter().for_each(|v| p.extend(v.to_le_bytes()));
            le_signal(&p, &mut |_, p| out = p.to_vec()).is_some()
        };
        assert!(ask([6, 12, 30, 300]));
        assert!(!ask([5, 12, 30, 300]) && !ask([12, 6, 0, 300]) && !ask([6, 12, 499, 100]) && !ask([6, 4000, 0, 300]));
        assert_eq!(out, [0x13, 3, 2, 0, 1, 0]);
    }
}
