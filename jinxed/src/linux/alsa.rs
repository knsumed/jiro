//! What Linux programs ask of `/dev/snd` (ALSA, `<sound/asound.h>`): which
//! shapes a stream may have, where it is, and the answers' bytes. jinxed has
//! one kind of stream, 48 000 frames a second of two 16-bit samples: programs
//! that want another go through alsa-lib's own conversions. The calls and
//! the memory are `lx::snd`'s.

pub mod i386;

use super::abi::{EACCES, EBADFD, EBUSY, EINVAL, EPIPE};

/// Frames a second, and bytes of one.
pub const RATE: u32 = 48_000;
pub const FRAME: u64 = 4;
/// Frames in a period and in the whole ring: the cards take 10 ms at once.
const PERIOD_MIN: u32 = 480;
pub const BUFFER_MAX: u32 = 32_768;

/// An `ioctl` number of 64-bit programs: `dir` 1: it gives, 2: it takes.
const fn io(dir: u64, kind: u8, n: u64, size: u64) -> u64 {
    dir << 30 | size << 16 | (kind as u64) << 8 | n
}

pub mod req {
    use super::io;

    pub const CTL_VERSION: u64 = io(2, b'U', 0x00, 4);
    pub const CARD_INFO: u64 = io(2, b'U', 0x01, 376);
    pub const ELEM_LIST: u64 = io(3, b'U', 0x10, 80);
    pub const ELEM_INFO: u64 = io(3, b'U', 0x11, 272);
    pub const ELEM_READ: u64 = io(3, b'U', 0x12, 1224);
    pub const ELEM_WRITE: u64 = io(3, b'U', 0x13, 1224);
    pub const SUBSCRIBE: u64 = io(3, b'U', 0x16, 4);
    pub const HWDEP_NEXT: u64 = io(3, b'U', 0x20, 4);
    pub const PCM_NEXT: u64 = io(2, b'U', 0x30, 4);
    pub const PCM_INFO: u64 = io(3, b'U', 0x31, 288);
    pub const PCM_PREFER: u64 = io(1, b'U', 0x32, 4);
    pub const RAWMIDI_NEXT: u64 = io(3, b'U', 0x40, 4);
    pub const POWER_STATE: u64 = io(2, b'U', 0xD1, 4);

    pub const VERSION: u64 = io(2, b'A', 0x00, 4);
    pub const INFO: u64 = io(2, b'A', 0x01, 288);
    pub const TSTAMP: u64 = io(1, b'A', 0x02, 4);
    pub const TTSTAMP: u64 = io(1, b'A', 0x03, 4);
    pub const USER_VERSION: u64 = io(1, b'A', 0x04, 4);
    pub const HW_REFINE: u64 = io(3, b'A', 0x10, super::PARAMS as u64);
    pub const HW_PARAMS: u64 = io(3, b'A', 0x11, super::PARAMS as u64);
    pub const HW_FREE: u64 = io(0, b'A', 0x12, 0);
    pub const SW_PARAMS: u64 = io(3, b'A', 0x13, 136);
    pub const STATUS: u64 = io(2, b'A', 0x20, 152);
    pub const DELAY: u64 = io(2, b'A', 0x21, 8);
    pub const HWSYNC: u64 = io(0, b'A', 0x22, 0);
    pub const SYNC_PTR: u64 = io(3, b'A', 0x23, 136);
    pub const STATUS_EXT: u64 = io(3, b'A', 0x24, 152);
    pub const CHANNEL_INFO: u64 = io(2, b'A', 0x32, 24);
    pub const PREPARE: u64 = io(0, b'A', 0x40, 0);
    pub const RESET: u64 = io(0, b'A', 0x41, 0);
    pub const START: u64 = io(0, b'A', 0x42, 0);
    pub const DROP: u64 = io(0, b'A', 0x43, 0);
    pub const DRAIN: u64 = io(0, b'A', 0x44, 0);
    pub const PAUSE: u64 = io(1, b'A', 0x45, 4);
    pub const REWIND: u64 = io(1, b'A', 0x46, 8);
    pub const XRUN: u64 = io(0, b'A', 0x48, 0);
    pub const FORWARD: u64 = io(1, b'A', 0x49, 8);
    pub const WRITEI: u64 = io(1, b'A', 0x50, 24);
    pub const READI: u64 = io(2, b'A', 0x51, 24);
}

fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn get64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn text(b: &mut [u8], at: usize, s: &str) {
    b[at..at + s.len()].copy_from_slice(s.as_bytes());
}

/// `struct snd_pcm_hw_params`: masks of what may be, then intervals.
pub const PARAMS: usize = 608;
const MASKS: usize = 4;
const INTERVALS: usize = 260;
// The parameters, by the kernel's numbers; the first intervals are 8.
const SAMPLE_BITS: usize = 8;
const FRAME_BITS: usize = 9;
const CHANNELS: usize = 10;
const RATES: usize = 11;
const PERIOD_TIME: usize = 12;
const PERIOD_SIZE: usize = 13;
const PERIOD_BYTES: usize = 14;
const PERIODS: usize = 15;
const BUFFER_TIME: usize = 16;
const BUFFER_SIZE: usize = 17;
const BUFFER_BYTES: usize = 18;
/// Mapped or `read` and `write`, both with the samples side by side;
/// S16_LE; the standard subformat.
const MASK_SETS: [u32; 3] = [1 << 0 | 1 << 3, 1 << 2, 1 << 0];
/// It can be mapped, its samples are side by side, it moves by blocks, it
/// can pause.
const ABILITIES: u32 = 1 | 1 << 1 | 1 << 4 | 1 << 8 | 1 << 16 | 1 << 19;

/// Whole numbers from `min` to `max`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    min: u32,
    max: u32,
}

impl Range {
    fn and(&mut self, min: u32, max: u32) {
        self.min = self.min.max(min);
        self.max = self.max.min(max);
    }

    fn empty(&self) -> bool {
        self.min > self.max
    }
}

/// Parameter `i` as the program gave it, in units of which `num` make `den`
/// of ours: what of ours fits in it. (1, 1) but for bytes and times.
fn asked(p: &[u8], i: usize, num: u64, den: u64) -> Range {
    let at = INTERVALS + (i - SAMPLE_BITS) * 12;
    let (min, max, flags) = (get32(p, at) as u64 * den, get32(p, at + 4) as u64 * den, get32(p, at + 8));
    if flags & 8 != 0 {
        return Range { min: 1, max: 0 };
    }
    // Bit 0: more than `min`; bit 1: less than `max`.
    let min = if flags & 1 != 0 { min / num + 1 } else { min.div_ceil(num) };
    let max = if flags & 2 != 0 { max.div_ceil(num).checked_sub(1) } else { Some(max / num) };
    match max {
        Some(max) => Range { min: min.min(u32::MAX as u64) as u32, max: max.min(u32::MAX as u64) as u32 },
        None => Range { min: 1, max: 0 },
    }
}

/// Gives the program parameter `i`, our `r`.
fn answer(p: &mut [u8], i: usize, r: Range, num: u64, den: u64) {
    let at = INTERVALS + (i - SAMPLE_BITS) * 12;
    let (min, max) = (r.min as u64 * num, r.max as u64 * num);
    let flags = (min % den != 0) as u32 | ((max % den != 0) as u32) << 1 | ((den == 1) as u32) << 2;
    put32(p, at, (min / den) as u32);
    put32(p, at + 4, max.div_ceil(den) as u32);
    put32(p, at + 8, flags);
}

/// A period of `RATE` / 1 000 000 frames lasts 1 us: 125 us are 6 frames.
const TIME: (u64, u64) = (125, 6);

/// What of the shapes `p` allows jinxed has too, put in `p`; with `choose`,
/// one of them: its period and its ring, in frames. EINVAL: none.
pub fn refine(p: &mut [u8; PARAMS], choose: bool) -> Result<(u32, u32), i64> {
    let was = *p;
    for (i, set) in MASK_SETS.iter().enumerate() {
        let at = MASKS + i * 32;
        let mut left = get32(p, at) & set;
        if left == 0 {
            return Err(-EINVAL);
        }
        if choose {
            left &= left.wrapping_neg();
        }
        p[at..at + 32].fill(0);
        put32(p, at, left);
    }
    for (i, v) in [(SAMPLE_BITS, 16), (FRAME_BITS, 32), (CHANNELS, 2), (RATES, RATE)] {
        let mut r = asked(p, i, 1, 1);
        r.and(v, v);
        if r.empty() {
            return Err(-EINVAL);
        }
        answer(p, i, r, 1, 1);
    }
    let mut period = Range { min: PERIOD_MIN, max: BUFFER_MAX / 2 };
    let mut buffer = Range { min: 2 * PERIOD_MIN, max: BUFFER_MAX };
    let mut periods = asked(p, PERIODS, 1, 1);
    periods.and(2, BUFFER_MAX / PERIOD_MIN);
    for (r, size, bytes, time) in [(&mut period, PERIOD_SIZE, PERIOD_BYTES, PERIOD_TIME), (&mut buffer, BUFFER_SIZE, BUFFER_BYTES, BUFFER_TIME)] {
        for a in [asked(p, size, 1, 1), asked(p, bytes, FRAME, 1), asked(p, time, TIME.0, TIME.1)] {
            r.and(a.min, a.max);
        }
    }
    agree(&mut period, &mut buffer, &mut periods)?;
    if choose {
        // As Linux: the shortest period, then the longest ring.
        period.max = period.min;
        agree(&mut period, &mut buffer, &mut periods)?;
        buffer.min = buffer.max;
        agree(&mut period, &mut buffer, &mut periods)?;
    }
    for (r, size, bytes, time) in [(period, PERIOD_SIZE, PERIOD_BYTES, PERIOD_TIME), (buffer, BUFFER_SIZE, BUFFER_BYTES, BUFFER_TIME)] {
        answer(p, size, r, 1, 1);
        answer(p, bytes, r, FRAME, 1);
        answer(p, time, r, TIME.0, TIME.1);
    }
    answer(p, PERIODS, periods, 1, 1);
    let mut changed = 0;
    for i in 0..3 {
        let at = MASKS + i * 32;
        changed |= ((was[at..at + 32] != p[at..at + 32]) as u32) << i;
    }
    for i in SAMPLE_BITS..=BUFFER_BYTES {
        let at = INTERVALS + (i - SAMPLE_BITS) * 12;
        changed |= ((was[at..at + 12] != p[at..at + 12]) as u32) << i;
    }
    // rmask, cmask, info, msbits, rate_num, rate_den, fifo_size
    for (at, v) in [(512, 0), (516, changed), (520, ABILITIES), (524, 16), (528, RATE), (532, 1), (536, 0), (540, 0)] {
        put32(p, at, v);
    }
    Ok((period.min, buffer.max))
}

/// Keeps only what goes together: a ring is a whole number of periods.
fn agree(period: &mut Range, buffer: &mut Range, periods: &mut Range) -> Result<(), i64> {
    loop {
        if period.empty() || buffer.empty() || periods.empty() {
            return Err(-EINVAL);
        }
        let was = (*period, *buffer, *periods);
        buffer.and(period.min.saturating_mul(periods.min), period.max.saturating_mul(periods.max));
        if buffer.empty() {
            return Err(-EINVAL);
        }
        period.and(buffer.min.div_ceil(periods.max), buffer.max / periods.min);
        if period.empty() {
            return Err(-EINVAL);
        }
        periods.and(buffer.min.div_ceil(period.max), buffer.max / period.min);
        if period.min == period.max {
            // Only its multiples.
            buffer.and(buffer.min.next_multiple_of(period.min), buffer.max / period.min * period.min);
        } else if buffer.min == buffer.max {
            // Only what divides it.
            let (all, was) = (buffer.min, *period);
            let mut whole = (periods.min..=periods.max).filter(|n| all % n == 0).map(|n| all / n).filter(|p| (was.min..=was.max).contains(p));
            let max = whole.next().ok_or(-EINVAL)?;
            period.and(whole.last().unwrap_or(max), max);
        }
        if was == (*period, *buffer, *periods) {
            return Ok(());
        }
    }
}

/// The states of a stream, by Linux's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No shape yet.
    Open = 0,
    Setup = 1,
    Prepared = 2,
    Running = 3,
    /// It ran out of sound to play, or of room for what it hears.
    Xrun = 4,
    /// It plays what is left, or gives what it heard, then stops.
    Draining = 5,
    Paused = 6,
}

/// Where a stream is. Positions grow, and start again at `boundary` (a
/// multiple of the ring).
#[derive(Clone, Copy, Debug)]
pub struct Stream {
    pub capture: bool,
    pub state: State,
    pub period: u64,
    pub buffer: u64,
    boundary: u64,
    /// Frames that start it, and frames of room that stop it.
    start: u64,
    stop: u64,
    pub avail_min: u64,
    /// The program's side, and the card's.
    appl: u64,
    hw: u64,
    /// When it started and when the card's side last moved, in ns.
    pub started: u64,
    pub moved: u64,
    /// The clock of its times: 0 the day's, 1 since the PC started.
    pub clock: u32,
    /// It records, and may go on after it fell behind, even now that the
    /// screen is locked.
    pub heard: bool,
}

/// What `pause`, `drain`... leave to do: nothing, or to wait for the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Done,
    Wait,
}

impl Stream {
    pub const fn new(capture: bool) -> Stream {
        Stream { capture, state: State::Open, period: 0, buffer: 0, boundary: 0, start: 1, stop: 0, avail_min: 1, appl: 0, hw: 0, started: 0, moved: 0, clock: 0, heard: false }
    }

    /// Gives it a shape: `refine`'s.
    pub fn shape(&mut self, (period, buffer): (u32, u32)) -> Result<(), i64> {
        if !matches!(self.state, State::Open | State::Setup | State::Prepared) {
            return Err(-EBADFD);
        }
        let (period, buffer) = (period as u64, buffer as u64);
        let mut boundary = buffer;
        // Half a day of sound: an i386 program counts no further.
        while boundary * 2 <= i32::MAX as u64 - buffer {
            boundary *= 2;
        }
        *self = Stream { state: State::Setup, period, buffer, boundary, start: 1, stop: buffer, avail_min: period, clock: self.clock, ..Stream::new(self.capture) };
        Ok(())
    }

    /// Takes its shape away.
    pub fn free(&mut self) -> Result<(), i64> {
        match self.state {
            State::Setup | State::Prepared => *self = Stream { clock: self.clock, ..Stream::new(self.capture) },
            State::Open => {}
            _ => return Err(-EBADFD),
        }
        Ok(())
    }

    /// `struct snd_pcm_sw_params`: when it starts and stops by itself.
    pub fn rules(&mut self, p: &mut [u8; 136]) -> Result<(), i64> {
        if self.state == State::Open {
            return Err(-EBADFD);
        }
        let (avail_min, start, stop, silence, size) = (get64(p, 16), get64(p, 32), get64(p, 40), get64(p, 48), get64(p, 56));
        // What is past the program's side is always played as silence, so
        // how much of it to make silent is only checked.
        let bad = if size >= self.boundary { silence != 0 } else { size > silence || silence > self.buffer };
        if get32(p, 0) > 1 || avail_min == 0 || bad {
            return Err(-EINVAL);
        }
        // From 2.0.12 on: the clock too.
        if get32(p, 72) >= 0x2000C {
            self.set_clock(get32(p, 76))?;
        }
        (self.avail_min, self.start, self.stop) = (avail_min, start, stop);
        put64(p, 64, self.boundary);
        Ok(())
    }

    pub fn set_clock(&mut self, clock: u32) -> Result<(), i64> {
        if clock > 2 {
            return Err(-EINVAL);
        }
        self.clock = clock;
        Ok(())
    }

    /// Frames the program may write, or read: more than the ring has if it
    /// is late.
    pub fn avail(&self) -> u64 {
        let ahead = if self.capture { self.hw } else { self.hw + self.buffer };
        if ahead >= self.appl { (ahead - self.appl) % self.boundary.max(1) } else { ahead + self.boundary - self.appl }
    }

    /// Frames between the program's side and the card's: to be played, or
    /// heard and not read.
    pub fn waiting(&self) -> u64 {
        if self.capture { self.avail() } else { self.buffer.saturating_sub(self.avail()) }
    }

    fn on(&self, at: u64, n: u64) -> u64 {
        let to = at + n;
        if to >= self.boundary { to - self.boundary } else { to }
    }

    pub fn prepare(&mut self) -> Result<(), i64> {
        match self.state {
            State::Open => Err(-EBADFD),
            State::Running => Err(-EBUSY),
            _ => {
                self.heard &= self.state != State::Paused;
                (self.state, self.appl, self.hw) = (State::Prepared, 0, 0);
                Ok(())
            }
        }
    }

    /// `may`: whether the user lets it record, asked just now; for nothing
    /// if it plays.
    pub fn start(&mut self, now: u64, may: bool) -> Result<(), i64> {
        if self.state != State::Prepared {
            return Err(-EBADFD);
        }
        if self.capture && !may {
            return Err(-EACCES);
        }
        if !self.capture && self.waiting() == 0 && self.stop < self.boundary {
            return Err(-EPIPE);
        }
        (self.state, self.started, self.moved, self.heard) = (State::Running, now, now, self.capture);
        Ok(())
    }

    /// Stops at once; what is queued is lost.
    pub fn stop(&mut self) -> Result<(), i64> {
        if self.state == State::Open {
            return Err(-EBADFD);
        }
        (self.state, self.heard) = (State::Setup, false);
        Ok(())
    }

    /// Stops once what is queued is played; what was heard can still be
    /// read.
    pub fn drain(&mut self, now: u64) -> Result<After, i64> {
        self.heard = false;
        match self.state {
            State::Open => return Err(-EBADFD),
            State::Prepared if !self.capture && self.waiting() > 0 => self.start(now, false)?,
            State::Paused => self.state = State::Running,
            _ => {}
        }
        match self.state {
            State::Running | State::Draining if self.waiting() > 0 => {
                self.state = State::Draining;
                Ok(if self.capture { After::Done } else { After::Wait })
            }
            _ => {
                self.state = State::Setup;
                Ok(After::Done)
            }
        }
    }

    /// `may`: as for `start`. While it pauses it does not record.
    pub fn pause(&mut self, on: bool, may: bool) -> Result<(), i64> {
        let (from, to) = if on { (State::Running, State::Paused) } else { (State::Paused, State::Running) };
        if self.state != from {
            return Err(-EBADFD);
        }
        if self.capture && !on && !may {
            return Err(-EACCES);
        }
        (self.state, self.heard) = (to, self.capture && !on);
        Ok(())
    }

    /// `ioctl(XRUN)`: as if it had run out.
    pub fn fail(&mut self) -> Result<(), i64> {
        match self.state {
            State::Running | State::Xrun => {
                self.state = State::Xrun;
                Ok(())
            }
            _ => Err(-EBADFD),
        }
    }

    /// The user does not let it record any more: it stops as if it had fallen
    /// behind, from where it has to start again.
    pub fn silence(&mut self) {
        self.heard = false;
        if matches!(self.state, State::Running | State::Paused) {
            self.state = State::Xrun;
        }
    }

    /// Its position may be asked.
    pub fn check(&self) -> Result<(), i64> {
        match self.state {
            State::Running | State::Prepared | State::Paused => Ok(()),
            State::Draining if !self.capture => Ok(()),
            State::Xrun => Err(-EPIPE),
            _ => Err(-EBADFD),
        }
    }

    /// The program may write or read now.
    pub fn may_move(&self) -> Result<(), i64> {
        match self.state {
            State::Running | State::Prepared | State::Paused => Ok(()),
            State::Draining if self.capture => if self.avail() > 0 { Ok(()) } else { Err(-EPIPE) },
            State::Xrun => Err(-EPIPE),
            _ => Err(-EBADFD),
        }
    }

    /// Where the program's side is in the ring, and how many of `n` frames
    /// it can move by without going round or past the card's side.
    pub fn next(&self, n: u64) -> (u64, u64) {
        let at = self.appl % self.buffer.max(1);
        (at, n.min(self.avail()).min(self.buffer - at))
    }

    /// The program wrote or read `n` frames more.
    pub fn moved_by(&mut self, n: u64, now: u64) {
        self.appl = self.on(self.appl, n);
        if self.state == State::Draining && self.capture && self.avail() == 0 {
            self.state = State::Setup;
        }
        if !self.capture && self.state == State::Prepared && self.waiting() >= self.start {
            let _ = self.start(now, true);
        }
    }

    /// Does a program that is to read `n` frames start a microphone?
    pub fn wanted(&self, n: u64) -> bool {
        self.capture && self.state == State::Prepared && n >= self.start
    }

    /// The program moves its side back (or `forward`) by up to `n` frames;
    /// by how many it did.
    pub fn slide(&mut self, n: u64, forward: bool) -> Result<u64, i64> {
        self.check()?;
        let free = self.avail().min(self.buffer);
        let n = n.min(if forward { free } else { self.buffer - free });
        self.appl = self.on(self.appl, if forward { n } else { self.boundary - n });
        Ok(n)
    }

    /// The card takes or gives `n` frames (no more than the ring has): where
    /// they are in the ring, and how many of them there are.
    pub fn card(&mut self, n: u64, now: u64) -> (u64, u64) {
        let at = self.hw % self.buffer;
        let there = if self.capture { n } else { self.waiting().min(n) };
        let draining = self.state == State::Draining;
        self.hw = self.on(self.hw, if draining { there } else { n });
        self.moved = now;
        if draining && self.waiting() == 0 {
            self.state = State::Setup;
        } else if !draining && self.avail() >= self.stop {
            self.state = State::Xrun;
        }
        (at, there)
    }

    /// Does the card's side move?
    pub fn runs(&self) -> bool {
        self.state == State::Running || self.state == State::Draining && !self.capture
    }

    /// `poll`: there is enough to do for the program, or something is wrong
    /// (None).
    pub fn ready(&self) -> Option<bool> {
        match self.state {
            State::Running | State::Prepared | State::Paused => Some(self.avail() >= self.avail_min),
            State::Draining if !self.capture => Some(false),
            State::Draining if self.avail() > 0 => Some(true),
            _ => None,
        }
    }

    /// `struct snd_pcm_sync_ptr`: both sides tell where they are. `time`:
    /// turns `moved` into the program's clock.
    pub fn sync(&mut self, p: &mut [u8; 136], time: impl Fn(u64) -> u64) -> Result<(), i64> {
        let flags = get32(p, 0);
        if flags & 1 != 0 {
            self.check()?;
        }
        if flags & 2 == 0 {
            let appl = get64(p, 72);
            if appl != self.appl {
                if appl >= self.boundary {
                    return Err(-EINVAL);
                }
                self.appl = appl;
            }
        }
        if flags & 4 == 0 {
            self.avail_min = get64(p, 80).max(1);
        }
        p[8..].fill(0);
        put32(p, 8, self.state as u32);
        put64(p, 16, self.hw);
        stamp(p, 24, time(self.moved));
        put64(p, 72, self.appl);
        put64(p, 80, self.avail_min);
        Ok(())
    }

    /// `struct snd_pcm_status`. `late`: frames the card has on the way.
    pub fn status(&self, p: &mut [u8; 152], late: u64, time: impl Fn(u64) -> u64) {
        p.fill(0);
        put32(p, 0, self.state as u32);
        if self.state != State::Open {
            stamp(p, 8, time(self.started));
            stamp(p, 24, time(self.moved));
            put64(p, 40, self.appl);
            put64(p, 48, self.hw);
            put64(p, 56, self.waiting() + late);
            put64(p, 64, self.avail());
            put64(p, 72, self.avail());
        }
    }
}

/// A `struct timespec`.
fn stamp(p: &mut [u8], at: usize, ns: u64) {
    put64(p, at, ns / 1_000_000_000);
    put64(p, at + 8, ns % 1_000_000_000);
}

/// `struct snd_pcm_info`, of substream `sub` of `count`, `free` of them not
/// open.
pub fn pcm_info(p: &mut [u8; 288], capture: bool, name: &str, sub: u32, count: u32, free: u32) {
    p.fill(0);
    put32(p, 4, sub);
    put32(p, 8, capture as u32);
    text(p, 16, name);
    text(p, 80, name);
    text(p, 160, "subdevice");
    put32(p, 200, count);
    put32(p, 204, free);
}

/// What a `struct snd_pcm_info` asks for: device, substream, capture.
pub fn pcm_asked(p: &[u8; 288]) -> (u32, u32, bool) {
    (get32(p, 0), get32(p, 4), get32(p, 8) == 1)
}

/// `struct snd_pcm_channel_info`: where channel `n`'s samples are.
pub fn channel_info(p: &mut [u8; 24]) -> Result<(), i64> {
    let n = get32(p, 0);
    if n > 1 {
        return Err(-EINVAL);
    }
    p.fill(0);
    for (at, v) in [(0, n), (16, n * 16), (20, FRAME as u32 * 8)] {
        put32(p, at, v);
    }
    Ok(())
}

/// `struct snd_ctl_card_info`.
pub fn card_info(p: &mut [u8; 376], name: &str) {
    p.fill(0);
    for (at, s) in [(8, "arcane"), (24, "arcane"), (40, name), (72, name), (168, name)] {
        text(p, at, s);
    }
}

/// The only control: the volume.
const VOLUME: &str = "Master Playback Volume";

/// `struct snd_ctl_elem_id` at the start of `p`: is it the volume's, by its
/// number or by its name?
fn is_volume(p: &[u8]) -> bool {
    match get32(p, 0) {
        // Interface MIXER, device, subdevice and index 0.
        0 => {
            let name = &p[16..60];
            let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
            get32(p, 4) == 2 && get64(p, 8) == 0 && get32(p, 60) == 0 && &name[..end] == VOLUME.as_bytes()
        }
        n => n == 1,
    }
}

fn volume_id(p: &mut [u8]) {
    p[..64].fill(0);
    put32(p, 0, 1);
    put32(p, 4, 2);
    text(p, 16, VOLUME);
}

/// `struct snd_ctl_elem_list`: the numbers of the controls. Where the
/// program wants the ids, if it has room for one.
pub fn elem_list(p: &mut [u8; 80], id: &mut [u8; 64]) -> Option<u64> {
    let (offset, space, at) = (get32(p, 0), get32(p, 4), get64(p, 16));
    let used = offset == 0 && space > 0;
    put32(p, 8, used as u32);
    put32(p, 12, 1);
    volume_id(id);
    used.then_some(at)
}

/// `struct snd_ctl_elem_info`: a whole number from 0 to 100, read and
/// written.
pub fn elem_info(p: &mut [u8; 272]) -> bool {
    if !is_volume(p) {
        return false;
    }
    p[64..].fill(0);
    volume_id(p);
    for (at, v) in [(64, 2), (68, 3), (72, 1), (88, 100), (96, 1)] {
        put32(p, at, v);
    }
    true
}

/// `struct snd_ctl_elem_value` with the volume in it.
pub fn elem_read(p: &mut [u8; 1224], volume: u8) -> bool {
    if !is_volume(p) {
        return false;
    }
    p[64..].fill(0);
    volume_id(p);
    put64(p, 72, volume as u64);
    true
}

/// The volume a program writes: None if it is not the volume, EINVAL if it
/// cannot be.
pub fn elem_write(p: &mut [u8; 1224]) -> Option<Result<u8, i64>> {
    if !is_volume(p) {
        return None;
    }
    volume_id(p);
    Some(u8::try_from(get64(p, 72)).ok().filter(|v| *v <= 100).ok_or(-EINVAL))
}

/// `struct snd_ctl_event`: the volume changed.
pub fn volume_event() -> [u8; 72] {
    let mut e = [0; 72];
    put32(&mut e, 4, 1);
    volume_id(&mut e[8..]);
    e
}

#[cfg(test)]
mod tests;
