//! Blocks of frames (A-MPDU; IEEE 802.11-2020, 10.25): the access point sends
//! up to a window of them at once, and again only those that did not come. The
//! radio answers a block by itself; what came is put in its order here.
//!
//! A frame is opened when it comes, so that nobody without the key takes a
//! place or moves the window, but its packet number only counts when its turn
//! comes: the check against replays is the same as without blocks. The frame's
//! place is not signed, nor is the message that moves the window: whoever
//! forges them can make frames get lost, never come twice.

use super::*;

/// The frames kept until those before them come. It has to divide 4096.
/// shortcut: half of what 802.11n allows, 5 ms at its best speed on 20 MHz;
/// more with wider channels.
pub(super) const WINDOW: u16 = 32;
/// A block each for the usual priority and for one other.
pub const LANES: usize = 2;
/// The longest frame kept: 1500 bytes and all that goes around them. The
/// access point is told that frames in blocks are not packed ones.
const PLACE: usize = 1600;
/// How long one waits for those before it (ms): the access point has given
/// them up, and what says so was lost, or the radio keeps it to itself.
pub(super) const LATE: u64 = 50;
/// How long the radio may take to be ready: the access point waits 1 s.
const READY: u64 = 500;
/// "The request has been declined."
const DECLINED: u16 = 37;

/// Where the frames are kept, for whoever makes the station: too much for a
/// stack.
pub struct Room([[[u8; PLACE]; WINDOW as usize]; LANES]);

/// What the access point wants to send in blocks, for the radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub tid: u8,
    /// The number of its first frame.
    pub first: u16,
    /// Frames at once.
    pub size: u16,
}

#[derive(Clone, Copy)]
enum Is {
    Off,
    /// The radio gets ready; then the access point is answered.
    Asked { token: u8, params: u16, timeout: u16, until: u64 },
    On,
}

#[derive(Clone, Copy)]
struct Held {
    len: usize,
    opened: Opened,
    since: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Lane {
    is: Is,
    tid: u8,
    size: u16,
    /// The number of the frame whose turn it is.
    next: u16,
    /// By their numbers; the one of `next` is never here.
    held: [Option<Held>; WINDOW as usize],
}

/// How far number `a` is after `b`: from 2048 on it is before.
fn after(a: u16, b: u16) -> u16 {
    a.wrapping_sub(b) & 0xFFF
}

impl Lane {
    pub(super) const OFF: Lane = Lane { is: Is::Off, tid: 0, size: 0, next: 0, held: [None; WINDOW as usize] };

    pub(super) fn of(&self, tid: u16) -> bool {
        !matches!(self.is, Is::Off) && self.tid as u16 == tid
    }
}

impl Station {
    /// The access point asks for blocks (ADDBA).
    pub(super) fn wanted(&mut self, b: &[u8; 9], now: u64, radio: &mut dyn Radio) {
        let word = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let (token, params, timeout, first) = (b[2], word(3), word(5), word(7) >> 4);
        let tid = (params >> 2 & 0xF) as u8;
        let i = (tid != 0) as usize;
        let size = if params >> 6 == 0 { WINDOW } else { WINDOW.min(params >> 6) };
        let free = matches!(self.lanes[i].is, Is::Off) || self.lanes[i].tid == tid;
        // Answered at once, as all do since 802.11n.
        let good = params & 2 != 0 && tid < 8 && free && self.target.is_some_and(|t| t.bss.ht) && self.room.is_some();
        if good && radio.block(i, Some(Block { tid, first, size })) {
            let params = params & 0x3E | size << 6;
            self.lanes[i] = Lane { is: Is::Asked { token, params, timeout, until: now + READY }, tid, size, next: first, ..Lane::OFF };
        } else {
            self.agree(token, DECLINED, params, timeout, radio);
        }
    }

    fn agree(&mut self, token: u8, status: u16, params: u16, timeout: u16, radio: &mut dyn Radio) {
        let ([a, b], [c, d], [e, f]) = (status.to_le_bytes(), params.to_le_bytes(), timeout.to_le_bytes());
        self.manage(frame::ACTION, &[3, 1, token, a, b, c, d, e, f], radio);
    }

    /// The radio is ready, or cannot: the access point is told, and without
    /// blocks it goes on sending one frame at a time.
    pub(super) fn settle(&mut self, now: u64, radio: &mut dyn Radio) {
        for i in 0..LANES {
            let Is::Asked { token, params, timeout, until } = self.lanes[i].is else { continue };
            let good = match radio.blocks(i) {
                Some(good) => good,
                None if now < until => continue,
                None => false,
            };
            self.lanes[i].is = if good { Is::On } else { Is::Off };
            if !good {
                radio.block(i, None);
            }
            self.agree(token, if good { 0 } else { DECLINED }, params, timeout, radio);
        }
    }

    /// The access point ends its blocks (DELBA). Those it would get from here
    /// there are none of.
    pub(super) fn ended(&mut self, params: u16, radio: &mut dyn Radio) {
        if let Some(i) = self.lanes.iter().position(|l| params & 1 << 11 != 0 && l.of(params >> 12)) {
            self.lanes[i] = Lane::OFF;
            radio.block(i, None);
        }
    }

    /// The access point gave up what is before a number (BAR).
    pub(super) fn moved(&mut self, f: &[u8], now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let Some(b) = f.first_chunk::<20>() else { return };
        let (what, first) = (u16::from_le_bytes([b[16], b[17]]), u16::from_le_bytes([b[18], b[19]]) >> 4);
        if b[4..10] != self.mac || self.target.is_none_or(|t| t.bss.bssid != b[10..16]) || what & 2 != 0 {
            return;
        }
        if let Some(i) = self.lanes.iter().position(|l| l.of(what >> 12)).filter(|&i| after(first, self.lanes[i].next) < 2048) {
            self.pass(i, first, now, radio, deliver);
        }
    }

    /// The frame `f`, opened but not counted, when its turn comes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ordered(&mut self, i: usize, f: &mut [u8], h: &Head, opened: Opened, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let l = &mut self.lanes[i];
        let ahead = after(h.seq, l.next);
        if ahead >= 2048 {
            // Come before, or given up: its packet number says so better.
            // Without one it would be new after the access point started its
            // numbers over, or somebody moved the window.
            if opened.key != 0 {
                self.taken(f, h, opened, now, radio, deliver);
            }
            return;
        }
        if matches!(l.is, Is::Asked { .. }) {
            // Not in blocks yet.
            l.next = (h.seq + 1) & 0xFFF;
            return self.taken(f, h, opened, now, radio, deliver);
        }
        let to = match ahead {
            0 => l.next,
            // Too long to be kept: nothing is waited for any more.
            _ if f.len() > PLACE => h.seq,
            _ if ahead >= l.size => h.seq.wrapping_sub(l.size - 1) & 0xFFF,
            _ => l.next,
        };
        if to != l.next {
            self.pass(i, to, now, radio, deliver);
        }
        let l = &mut self.lanes[i];
        let at = (h.seq % WINDOW) as usize;
        if !matches!(l.is, Is::On) {
            // A message of the handshake ended all.
        } else if h.seq == l.next {
            l.next = (h.seq + 1) & 0xFFF;
            self.taken(f, h, opened, now, radio, deliver);
            self.pass(i, self.lanes[i].next, now, radio, deliver);
        } else if let (None, Some(room)) = (&l.held[at], self.room.as_mut().filter(|_| f.len() <= PLACE)) {
            room.0[i][at][..f.len()].copy_from_slice(f);
            l.held[at] = Some(Held { len: f.len(), opened, since: now });
        }
    }

    /// The turn of all that is kept before number `to`, and of what follows
    /// without a gap.
    fn pass(&mut self, i: usize, to: u16, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        let Some(room) = self.room.take() else { return };
        // At most 2048 and a window of rounds.
        while matches!(self.lanes[i].is, Is::On) {
            let l = &mut self.lanes[i];
            let at = (l.next % WINDOW) as usize;
            let held = l.held[at].take();
            if held.is_none() && !(1..2048).contains(&after(to, l.next)) {
                break;
            }
            l.next = (l.next + 1) & 0xFFF;
            if let Some(o) = held {
                let f = &mut room.0[i][at][..o.len];
                if let Some(h) = Head::parse(f) {
                    self.taken(f, &h, o.opened, now, radio, deliver);
                }
            }
        }
        self.room = Some(room);
    }

    /// Every tick: what waited too long for those before it.
    pub fn late(&mut self, now: u64, radio: &mut dyn Radio, deliver: &mut dyn FnMut(&[u8])) {
        for i in 0..LANES {
            let l = &self.lanes[i];
            let last = (1..WINDOW).rev().map(|n| (l.next + n) & 0xFFF).find(|n| l.held[(n % WINDOW) as usize].is_some_and(|o| now >= o.since + LATE));
            if let Some(to) = last {
                self.pass(i, to, now, radio, deliver);
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::super::frame::tests::RSN_WPA2;
    use super::super::tests::{World, AP, OWN, TEXT};
    use super::*;

    pub fn room() -> &'static mut Room {
        Box::leak(Box::new(Room([[[0; PLACE]; WINDOW as usize]; LANES])))
    }

    /// The access point asks for blocks: the station's status and size.
    pub fn asks(w: &mut World, tid: u16, first: u16, size: u16) -> Option<(u16, u16)> {
        w.air.sent.clear();
        let (params, first) = ((2 | tid << 2 | size << 6).to_le_bytes(), (first % 4096 << 4).to_le_bytes());
        w.manage(frame::ACTION, &OWN, &[3, 0, 9, params[0], params[1], 0, 0, first[0], first[1]]);
        w.run(100);
        let f = w.air.sent.iter().find(|f| f[0] == frame::ACTION && f[24..27] == [3, 1, 9])?;
        let word = |i| u16::from_le_bytes([f[i], f[i + 1]]);
        assert_eq!((f.len(), word(29) >> 1 & 0x1F, word(29) & 1), (33, 1 | tid << 1, 0));
        Some((word(27), word(29) >> 6))
    }

    /// Protected frame `seq` with number `n` in it.
    pub fn numbered(w: &mut World, tid: u8, seq: u16, n: u16) -> Vec<u8> {
        w.sealed(0, seq % 4096, 0, tid, &OWN, &[&TEXT[..8], &n.to_le_bytes()].concat())
    }

    /// The numbers in what the stack got.
    pub fn numbers(w: &mut World) -> Vec<u16> {
        w.got.drain(..).map(|f| u16::from_le_bytes([f[14], f[15]])).collect()
    }

    pub fn bar(tid: u16, first: u16) -> Vec<u8> {
        let (what, first) = ((tid << 12 | 5).to_le_bytes(), (first % 4096 << 4).to_le_bytes());
        [&[frame::BAR, 0, 0, 0][..], &OWN, &AP, &what, &first].concat()
    }

    fn agreed(first: u16) -> World {
        let mut w = World::new(RSN_WPA2).n().joined(RSN_WPA2);
        w.air.ready = Some(true);
        assert_eq!(asks(&mut w, 0, first, 64), Some((0, WINDOW)));
        assert_eq!(w.air.blocks, [Some(Block { tid: 0, first: first % 4096, size: WINDOW }), None]);
        w
    }

    #[test]
    fn in_their_order_whatever_order_they_come_in() {
        let mut w = agreed(4094);
        let f: Vec<_> = (0..80).map(|i| numbered(&mut w, 0, 4094 + i, i)).collect();
        for i in [0, 2, 3, 3, 1, 1, 0, 5] {
            w.hear(&f[i]);
        }
        assert_eq!(numbers(&mut w), [0, 1, 2, 3]);
        // The window moves on: 4 is given up, and 5 not when it comes again.
        w.hear(&f[36]);
        assert_eq!(numbers(&mut w), [5]);
        w.hear(&f[4]);
        w.hear(&f[5]);
        assert_eq!(numbers(&mut w), []);
        // Those that waited too long, and not the later one.
        w.run(LATE - 10);
        w.hear(&f[38]);
        assert_eq!(numbers(&mut w), []);
        w.run(20);
        assert_eq!(numbers(&mut w), [36]);
        w.run(LATE);
        assert_eq!(numbers(&mut w), [38]);
        // Given up with a message: nothing moves back, nor for another
        // station or priority, nor by one that is cut.
        w.hear(&f[41]);
        w.hear(&f[42]);
        w.hear(&bar(5, 4094 + 41));
        w.hear(&bar(0, 4094 + 20));
        w.hear(&bar(0, 4094 + 41)[..19]);
        let mut other = bar(0, 4094 + 41);
        other[9] ^= 1;
        w.hear(&other);
        assert_eq!(numbers(&mut w), []);
        w.hear(&bar(0, 4094 + 42));
        assert_eq!(numbers(&mut w), [41, 42]);
        // Another priority goes by itself, and to all as well.
        w.hear(&f[45]);
        let voice = numbered(&mut w, 6, 9, 100);
        w.hear(&voice);
        assert_eq!(numbers(&mut w), [100]);
        // Ended: what is kept is lost, and all goes on without.
        w.manage(frame::ACTION, &OWN, &[3, 2, 0, 0, 1, 0]);
        w.hear(&f[46]);
        w.run(20);
        assert!(w.air.blocks[0].is_some(), "not by the one that gets them");
        w.manage(frame::ACTION, &OWN, &[3, 2, 0, 8, 1, 0]);
        assert_eq!(w.air.blocks[0], None);
        w.hear(&f[50]);
        w.hear(&f[48]);
        assert_eq!(numbers(&mut w), [50]);
    }

    #[test]
    fn nothing_twice_and_nothing_forged() {
        let mut w = agreed(10);
        let f: Vec<_> = (0..20).map(|i| numbered(&mut w, 0, 10 + i, i)).collect();
        // The frame's place is not signed: a copy with another one.
        let at = |f: &[u8], seq: u16| {
            let mut f = f.to_vec();
            f[22..24].copy_from_slice(&(seq << 4).to_le_bytes());
            f
        };
        w.hear(&f[0]);
        w.hear(&at(&f[0], 11));
        w.hear(&at(&f[0], 2000));
        w.hear(&at(&f[0], 9));
        w.hear(&f[2]);
        w.hear(&at(&f[2], 13));
        w.hear(&f[1]);
        assert_eq!(numbers(&mut w), [0, 1, 2]);
        // The copy had the place of this one, which is still taken.
        w.hear(&f[3]);
        // Damaged ones take no place.
        let mut bad = f[4].clone();
        bad[36] ^= 1;
        w.hear(&bad);
        w.hear(&at(&bad, 1500));
        w.hear(&f[4]);
        assert_eq!(numbers(&mut w), [3, 4]);
        // In the clear, and one frame made to look like several.
        let clear = w.frame(0, 15, 0, 0, &OWN, TEXT);
        w.hear(&clear);
        let mut packed = f[5].clone();
        packed[24] |= 0x80;
        w.hear(&packed);
        assert!(w.got.is_empty());
        // The window moved away by a stranger: new ones are still taken, old
        // ones not.
        w.hear(&bar(0, 1800));
        for i in [6, 7, 6, 8] {
            w.hear(&f[i]);
        }
        assert_eq!(numbers(&mut w), [6, 7, 8]);
        // Kept under a key that is not the one in use when its turn comes.
        let mut w = agreed(10);
        let (one, two) = (numbered(&mut w, 0, 10, 0), numbered(&mut w, 0, 11, 1));
        w.hear(&two);
        w.st.keys.pair(&[5; 16]).unwrap();
        w.keys.pair(&[5; 16]).unwrap();
        w.hear(&one);
        let new = numbered(&mut w, 0, 10, 2);
        w.hear(&new);
        assert_eq!(numbers(&mut w), [2]);
    }

    /// Too long to be kept, and packed though it was told not to: in its turn
    /// it is taken, out of it nothing is waited for.
    #[test]
    fn long_ones() {
        let mut w = agreed(0);
        let sub = [&OWN[..], &[9; 6], &(TEXT.len() as u16).to_be_bytes(), TEXT, &[0; 1]].concat();
        let long = |w: &mut World, seq| w.sealed(0, seq, 0, 0x80, &OWN, &sub.repeat(60));
        let (a, b, c, d) = (long(&mut w, 0), numbered(&mut w, 0, 1, 1), numbered(&mut w, 0, 2, 2), long(&mut w, 3));
        assert!(a.len() > PLACE);
        w.hear(&a);
        assert_eq!(core::mem::take(&mut w.got).len(), 60);
        w.hear(&c);
        w.hear(&d);
        assert_eq!(w.got.len(), 61);
        assert_eq!(numbers(&mut w)[0], 2);
        w.hear(&b);
        assert_eq!(numbers(&mut w), []);
    }

    #[test]
    fn what_is_refused() {
        // Without 802.11n, a radio with blocks, or in time.
        let mut w = World::new(RSN_WPA2).joined(RSN_WPA2);
        w.air.ready = Some(true);
        assert_eq!(asks(&mut w, 0, 0, 64), Some((DECLINED, 64)));
        let mut w = World::new(RSN_WPA2).n().joined(RSN_WPA2);
        assert_eq!(asks(&mut w, 0, 0, 64), Some((DECLINED, 64)));
        w.air.ready = Some(false);
        assert_eq!(asks(&mut w, 0, 0, 64), None);
        // Meanwhile frames come as ever.
        let f = numbered(&mut w, 0, 3, 3);
        w.hear(&f);
        assert_eq!(numbers(&mut w), [3]);
        w.run(READY);
        assert!(w.air.sent.iter().any(|f| f[0] == frame::ACTION && f[24..29] == [3, 1, 9, DECLINED as u8, 0]));
        assert_eq!(w.air.blocks[0], None);
        // A priority there is not, a third one, no place to keep them; and
        // one that ends the radio's patience is not in the others' way.
        w.air.ready = Some(true);
        assert_eq!(asks(&mut w, 9, 0, 64), Some((DECLINED, 64)));
        assert_eq!(asks(&mut w, 5, 0, 8), Some((0, 8)));
        assert_eq!(asks(&mut w, 6, 0, 64), Some((DECLINED, 64)));
        assert_eq!(asks(&mut w, 5, 0, 0), Some((0, WINDOW)));
        assert_eq!(asks(&mut w, 0, 4, 64), Some((0, WINDOW)));
        w.st.room = None;
        assert_eq!(asks(&mut w, 0, 4, 64), Some((DECLINED, 64)));
        // Nobody signed it.
        let mut w = World::wpa3();
        w.air.ready = Some(true);
        assert_eq!(asks(&mut w, 0, 0, 64), None);
    }

    /// Any order, losses and copies: what comes is new, in its order, and
    /// nothing that came in time is missing.
    #[test]
    fn a_bad_air() {
        let mut x = 99u32;
        let mut random = move || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 16) as usize
        };
        let mut w = agreed(3000);
        let (mut sent, mut lost, mut all) = (vec![], vec![], vec![]);
        for i in 0..5000 {
            sent.push((i, numbered(&mut w, 0, 3000 + i, i)));
            // The access point has a window's half on its way at most.
            while sent.len() > 12 || sent.first().is_some_and(|s| s.0 + 16 <= i) {
                let at = if sent[0].0 + 16 <= i { 0 } else { random() % sent.len() };
                let (n, f) = &sent[at];
                if random() % 40 == 0 {
                    lost.push(*n);
                } else {
                    w.hear(f);
                }
                if random() % 3 != 0 {
                    sent.remove(at);
                    if lost.last() == Some(&i) {
                        break;
                    }
                }
            }
            all.extend(numbers(&mut w));
        }
        w.run(500);
        all.extend(numbers(&mut w));
        assert!(all.is_sorted_by(|a, b| a < b));
        let missing = (0..4980).filter(|n| all.binary_search(n).is_err()).collect::<Vec<_>>();
        assert!(missing.iter().all(|n| lost.contains(n)), "{missing:?}");
        assert!(missing.len() < 200);
    }

    /// Requests, their ends and moves with anything in them, and frames.
    #[test]
    fn noise_with_blocks() {
        let mut x = 777u32;
        let mut random = move || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 16) as u16
        };
        let mut w = agreed(0);
        let mut n = 0;
        for _ in 0..20_000 {
            match random() % 8 {
                0 => _ = asks(&mut w, random() % 16, random(), random() % 1024),
                1 => w.manage(frame::ACTION, &OWN, &[3, 2, random() as u8, random() as u8, 0, 0]),
                2 => w.hear(&bar(random() % 16, random())),
                3 => {
                    let b: Vec<u8> = (0..random() % 12).map(|_| random() as u8 & 3).collect();
                    w.manage(frame::ACTION, &OWN, &b);
                }
                _ => {
                    n += 1;
                    let f = numbered(&mut w, (random() % 8) as u8, random(), n);
                    w.hear(&f);
                }
            }
        }
        assert!(w.st.online() && !w.got.is_empty());
    }
}
