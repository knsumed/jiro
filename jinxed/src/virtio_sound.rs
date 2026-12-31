//! virtio-sound, the sound card of virtual machines (virtio 1.2, 5.14), but
//! for the hardware: what is asked of it, and what its streams can do.

use crate::mixer::OUT_RATE;

// Its queues.
pub const CONTROL: u16 = 0;
pub const EVENTS: u16 = 1;
pub const PLAY: u16 = 2;
pub const RECORD: u16 = 3;

/// Frames in one message: 10 ms at 48 000, 16-bit, left and right.
pub const FRAMES: usize = 480;
pub const BYTES: u32 = FRAMES as u32 * 4;

/// Streams looked at, at most, and the bytes the device says of each.
pub const STREAMS: u32 = 16;
pub const INFO: usize = 32;

const PCM_INFO: u32 = 0x100;
const SET_PARAMS: u32 = 0x101;
const PREPARE: u32 = 0x102;
const RELEASE: u32 = 0x103;
const START: u32 = 0x104;
const STOP: u32 = 0x105;
/// The answer to what was done.
pub const OK: u32 = 0x8000;

const S16: u8 = 5;
/// The rates that will do, the best first: the number of each, and its Hz.
const RATES: [(u8, u32); 2] = [(7, OUT_RATE as u32), (6, 44_100)];

/// The words of a request, and how many of them.
pub type Request = ([u32; 6], usize);

/// What the first `n` streams can do.
pub fn info(n: u32) -> Request {
    ([PCM_INFO, 0, n, INFO as u32, 0, 0], 4)
}

/// A stream jinxed can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub id: u32,
    pub records: bool,
    /// Frames a second.
    pub hz: u32,
    rate: u8,
}

/// Stream `id`, from what the device says of it. None if it has not two
/// channels of 16 bits, at a rate that will do.
pub fn stream(id: u32, b: &[u8; INFO]) -> Option<Stream> {
    let wide = |at: usize| u64::from_le_bytes(core::array::from_fn(|i| b[at + i]));
    let (formats, rates) = (wide(8), wide(16));
    let (direction, least, most) = (b[24], b[25], b[26]);
    let (rate, hz) = RATES.into_iter().find(|r| rates >> r.0 & 1 != 0)?;
    (formats >> S16 & 1 != 0 && direction < 2 && (least..=most).contains(&2)).then_some(Stream { id, records: direction == 1, hz, rate })
}

impl Stream {
    /// What makes it ready, `messages` of them on their way at most; then it
    /// may be given some, and `start`.
    pub fn ready(&self, messages: u32) -> [Request; 2] {
        let shape = 2 | (S16 as u32) << 8 | (self.rate as u32) << 16;
        [([SET_PARAMS, self.id, messages * BYTES, BYTES, 0, shape], 6), self.tell(PREPARE)]
    }

    pub fn start(&self) -> Request {
        self.tell(START)
    }

    /// What ends it: all its messages come back.
    pub fn stop(&self) -> [Request; 2] {
        [self.tell(STOP), self.tell(RELEASE)]
    }

    fn tell(&self, what: u32) -> Request {
        ([what, self.id, 0, 0, 0, 0], 2)
    }
}

/// The messages on their way at most, of `most`, in a queue of `size`: each
/// has three descriptors.
pub fn slots(size: u16, most: usize) -> usize {
    (size as usize / 3).min(most)
}

/// How fast sound is given. A device that cannot play may give it back at
/// once: until it can again, it gets as much as the clock would play.
#[derive(Default)]
pub struct Pace {
    fails: bool,
    /// The frames the clock has played since.
    due: usize,
}

impl Pace {
    /// A message came back with `status`.
    pub fn back(&mut self, status: u32) {
        self.fails = status != OK;
    }

    /// `frames` more have passed.
    pub fn pass(&mut self, frames: usize) {
        self.due = (self.due + frames).min(2 * FRAMES);
    }

    /// Whether another message may be given now.
    pub fn more(&mut self) -> bool {
        if self.fails && self.due < FRAMES {
            return false;
        }
        if self.fails {
            self.due -= FRAMES;
        }
        true
    }
}

/// The bytes of sound in a message that came back with `len` bytes written
/// and `status`: whole frames.
pub fn heard(len: u32, status: u32) -> usize {
    if status != OK {
        return 0;
    }
    (len.saturating_sub(8).min(BYTES) & !3) as usize
}

#[cfg(test)]
mod tests;
