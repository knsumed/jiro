//! The PS/2 touchpads that are not Synaptics' (`elantech`, `alps`): what they
//! say of their fingers goes through the same gestures as a touchpad on USB
//! or I2C, and a pointing stick beside them is a mouse of its own.

use super::alps::Alps;
use super::elantech::Elantech;
use super::gestures::{Contact, Taste, Touch, MAX};
use super::touchpad::Stick;
use super::Packet;

/// No byte for so many ms: the next one starts a packet.
pub const SILENT_MS: u64 = 100;
/// Packets that one frame of fingers can come to, and some to spare.
const QUEUE: usize = 12;

/// The fingers on a pad, in its own units from the top left.
#[derive(Clone, Copy, Default)]
pub struct Frame {
    pub fingers: [Contact; MAX],
    pub n: usize,
    /// 1: the pad itself; 2, 4 and 8: left, right and middle beside it.
    pub buttons: u8,
    /// Clicks of a wheel.
    pub dz: i8,
}

impl Frame {
    /// `n` fingers of which a pad tells the place of one. `touch` counts
    /// what is no move from the frame before: other fingers, another touch.
    pub fn same(n: usize, touch: u32, x: i32, y: i32, buttons: u8) -> Frame {
        let id = touch.wrapping_mul(MAX as u32);
        let fingers = core::array::from_fn(|i| Contact { id: id.wrapping_add(i as u32), x, y, palm: false });
        Frame { fingers, n: n.min(MAX), buttons, dz: 0 }
    }
}

/// What a packet said.
pub enum Said {
    Nothing,
    Fingers(Frame),
    /// The pad itself took a touch that is over for a tap.
    Tap(Frame),
    Stick(Packet),
}

pub enum Kind {
    Elantech(Elantech),
    Alps(Alps),
}

pub struct Pad {
    pub(super) kind: Kind,
    /// How far its units go, and that in hundredths of a mm.
    max: (i32, i32),
    size: (i32, i32),
    touch: Touch,
    stick: Stick,
    /// The pad's own buttons, as last told.
    down: u8,
    /// Fingers in the last frame, and when it came.
    n: usize,
    framed: u64,
    /// The last two bytes, and when the last one was read.
    tail: [u8; 2],
    last: u64,
    queue: [Packet; QUEUE],
    queued: usize,
}

impl Pad {
    pub fn new(kind: Kind) -> Pad {
        let (max, size) = match &kind {
            Kind::Elantech(e) => (e.max, e.size()),
            Kind::Alps(a) => (a.max(), a.size),
        };
        Pad {
            kind,
            max,
            size,
            touch: Touch::new(),
            stick: Stick::default(),
            down: 0,
            n: 0,
            framed: 0,
            tail: [0; 2],
            last: 0,
            queue: [Packet::NOTHING; QUEUE],
            queued: 0,
        }
    }

    pub fn kind(&self) -> &Kind {
        &self.kind
    }

    /// One byte from the pad, at `now` ms; `paused`: the pad was silent for
    /// `SILENT_MS` before it. (`now` does not tell: it is late when jinxed
    /// was busy.)
    pub fn feed(&mut self, b: u8, now: u64, paused: bool) -> Option<Packet> {
        (self.tail, self.last) = ([self.tail[1], b], now);
        let said = match &mut self.kind {
            Kind::Elantech(e) => e.feed(b, paused),
            Kind::Alps(a) => a.feed(b, paused),
        };
        match said {
            Said::Nothing => {}
            Said::Fingers(f) => self.fingers(&f, now),
            Said::Tap(f) => {
                if self.n == 0 {
                    self.fingers(&f, now);
                }
                self.fingers(&Frame { n: 0, ..f }, now);
            }
            Said::Stick(p) => {
                let p = self.stick.packet(p, self.down);
                self.push(p);
            }
        }
        self.next()
    }

    fn fingers(&mut self, f: &Frame, now: u64) {
        let mut fingers = f.fingers;
        for c in &mut fingers {
            c.x = c.x.clamp(0, self.max.0) * self.size.0 / self.max.0.max(1);
            c.y = c.y.clamp(0, self.max.1) * self.size.1 / self.max.1.max(1);
        }
        // They come 100 times a second at most; two taken together did not
        // come together.
        let dt = (now.saturating_sub(self.framed) * 10).clamp(100, 500) as u32;
        (self.n, self.framed) = (f.n, now);
        let size = self.size;
        self.touched(|t, mut out| t.pad((&fingers[..f.n], size), f.buttons, now, dt, Taste::now(), &mut out));
        if f.dz != 0 {
            let mut p = Packet { dz: f.dz, ..Packet::default() };
            p.set_buttons(self.down | self.stick.buttons);
            self.push(p);
        }
    }

    /// Queues what `f` makes of the gestures, with the stick's buttons.
    fn touched(&mut self, f: impl FnOnce(&mut Touch, &mut dyn FnMut(Packet))) {
        let mut touch = core::mem::take(&mut self.touch);
        f(&mut touch, &mut |mut p| {
            self.down = p.buttons();
            p.set_buttons(self.down | self.stick.buttons);
            self.push(p);
        });
        self.touch = touch;
    }

    fn push(&mut self, p: Packet) {
        // One too many takes the last one's place: its buttons are the ones
        // that are down now.
        let at = self.queued.min(QUEUE - 1);
        self.queue[at] = p;
        self.queued = at + 1;
    }

    fn next(&mut self) -> Option<Packet> {
        let p = (self.queued > 0).then_some(self.queue[0])?;
        self.queue.copy_within(1..self.queued, 0);
        self.queued -= 1;
        Some(p)
    }

    /// What is still to be told once there are no more bytes, at `now` ms.
    pub fn owed(&mut self, now: u64) -> Option<Packet> {
        if self.queued == 0 {
            self.touched(|t, mut out| {
                t.tick(now, &mut out);
            });
        }
        self.next().or_else(|| self.stick.owed(self.down))
    }

    /// When `owed` or `restarted` has something to say.
    pub fn due(&self) -> Option<u64> {
        let again = self.says_again().then_some(self.last + SILENT_MS);
        [self.touch.due(), again].into_iter().flatten().min()
    }

    /// Its last bytes are those of a device that just got its power.
    fn says_again(&self) -> bool {
        self.tail == [0xAA, 0]
    }

    /// It lost its power for a moment, and is a silent mouse now: OpenBSD has
    /// seen that. A finger can say the same bytes, but seldom as its last.
    pub fn restarted(&self, now: u64) -> bool {
        self.says_again() && now >= self.last + SILENT_MS
    }
}

/// The pads as the tests have them: a model on the port, and a hand.
#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::vec::Vec;

    impl Pad {
        pub fn n_fingers(&self) -> usize {
            self.n
        }
    }

    /// All that `bytes` at `now` come to.
    pub fn feed(p: &mut Pad, bytes: &[u8], now: u64) -> Vec<Packet> {
        let mut paused = now.saturating_sub(p.last) > SILENT_MS;
        let mut v: Vec<Packet> = bytes.iter().filter_map(|&b| p.feed(b, now, std::mem::take(&mut paused))).collect();
        v.extend(rest(p, now));
        v
    }

    pub fn rest(p: &mut Pad, now: u64) -> Vec<Packet> {
        std::iter::from_fn(|| p.owed(now)).collect()
    }

    pub fn way(v: &[Packet]) -> (i32, i32) {
        v.iter().fold((0, 0), |s, p| (s.0 + p.dx as i32, s.1 + p.dy as i32))
    }

    pub fn wheel(v: &[Packet]) -> (i32, i32) {
        v.iter().fold((0, 0), |s, p| (s.0 + p.dh as i32, s.1 + p.dz as i32))
    }

    pub fn buttons(v: &[Packet]) -> Vec<u8> {
        let mut b: Vec<u8> = v.iter().map(Packet::buttons).collect();
        b.dedup();
        b
    }

    /// Any bytes at all, some of them made to look right by `fit`; then a
    /// pause, and it works again.
    pub fn garbage(p: &mut Pad, fit: impl Fn(usize, u8) -> u8) {
        let mut x = 7u32;
        for i in 0..200_000usize {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let b = (x >> 24) as u8;
            p.feed(if x & 0x700 != 0 { fit(i % 6, b) } else { b }, i as u64 / 6 * 10, false);
            if i % 64 == 0 {
                assert!(rest(p, i as u64 / 6 * 10).len() <= QUEUE + 2);
            }
        }
        p.stick = Stick::default();
    }
}
