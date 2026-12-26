//! USB sound cards and headsets (audio class 1 and 2): what their
//! descriptors say, which of their formats jinxed takes, how many frames go
//! in each packet, and the samples in them. The transfers are
//! `xhci::audio`'s.

/// Most bytes in one packet, and most channels in one frame: what jinxed
/// makes room for.
pub const PACKET_MAX: u32 = 1024;
const CHANNELS_MAX: u8 = 8;
/// The rate of jinxed's own sound.
pub const RATE: u32 = 48_000;
/// The highest rate of a device it takes.
pub const RATE_MAX: u32 = 192_000;

const AUDIO: u8 = 1;
const CONTROL: u8 = 1;
const STREAMING: u8 = 2;
const CS_INTERFACE: u8 = 0x24;
const CS_ENDPOINT: u8 = 0x25;

// The entities of the control interface, by their subtype.
const INPUT: u8 = 2;
const OUTPUT: u8 = 3;
const MIXER: u8 = 4;
const SELECTOR: u8 = 5;
const FEATURE: u8 = 6;
const EFFECT2: u8 = 7;
const PROCESSING2: u8 = 8;
const EXTENSION2: u8 = 9;
const CLOCK_SOURCE: u8 = 10;
const CLOCK_SELECTOR: u8 = 11;
const CLOCK_MULTIPLIER: u8 = 12;

/// The volume and the mute of one way of the sound: its feature unit, and
/// the channels that have each (bit 0: all of them at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unit {
    pub id: u8,
    pub volume: u16,
    pub mute: u16,
}

/// A clock of a class 2 device: its source, and the selector before it
/// with the pin to choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub source: u8,
    pub selector: Option<(u8, u8)>,
}

/// An isochronous endpoint: its number, its packets' size, and its
/// interval (2^n frames, or 125 us ones at high speed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    pub number: u8,
    pub mps: u32,
    pub every: u8,
}

/// One way of the sound, in the format jinxed takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    pub interface: u8,
    pub setting: u8,
    pub endpoint: Endpoint,
    /// Where the device says how fast it plays, when it has its own clock.
    pub feedback: Option<Endpoint>,
    pub channels: u8,
    /// Bytes of each sample.
    pub bytes: u8,
    /// Frames a second; for class 2, asked from its clock.
    pub rate: u32,
    /// Class 1: the endpoint wants to be told the rate.
    pub tell_rate: bool,
    pub clock: Option<Clock>,
    pub unit: Option<Unit>,
}

impl Stream {
    pub fn frame(&self) -> u32 {
        self.channels as u32 * self.bytes as u32
    }

    /// Bytes to make room for in each packet at `rate`: what the rate asks,
    /// which must fit, and `more` frames if they do too, for a device a
    /// little fast.
    pub fn room(&self, rate: u32, high: bool, more: u32) -> Option<u32> {
        let fit = self.endpoint.mps / self.frame().max(1);
        let frames = per_packet(rate, self.endpoint.every, high).div_ceil(1 << 16);
        (frames <= fit).then(|| (frames + more).min(fit) * self.frame())
    }
}

/// A sound card on USB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub config: u8,
    /// Its audio control interface.
    pub control: u8,
    /// Class 2.
    pub two: bool,
    pub output: Option<Stream>,
    pub input: Option<Stream>,
}

/// The descriptors of `desc`, one after the other.
pub(super) fn each(desc: &[u8]) -> impl Iterator<Item = &[u8]> + Clone {
    let mut rest = desc;
    core::iter::from_fn(move || {
        let len = *rest.first()? as usize;
        if len < 2 || len > rest.len() {
            return None;
        }
        let (d, after) = rest.split_at(len);
        rest = after;
        Some(d)
    })
}

pub(super) fn byte(d: &[u8], at: usize) -> u8 {
    d.get(at).copied().unwrap_or(0)
}

pub(super) fn word(d: &[u8], at: usize) -> u16 {
    byte(d, at) as u16 | (byte(d, at + 1) as u16) << 8
}

/// The entities of the control interface.
#[derive(Clone, Copy)]
struct Entities<'a> {
    d: &'a [u8],
    two: bool,
}

impl<'a> Entities<'a> {
    fn get(&self, id: u8) -> Option<&'a [u8]> {
        self.all().find(|d| byte(d, 3) == id && id != 0)
    }

    fn all(&self) -> impl Iterator<Item = &'a [u8]> {
        each(self.d).filter(|d| d[1] == CS_INTERFACE && (INPUT..=CLOCK_MULTIPLIER).contains(&byte(d, 2)))
    }

    /// Entities `d` hears.
    fn sources(&self, d: &'a [u8]) -> &'a [u8] {
        let list = |at: usize| {
            let n = byte(d, at) as usize;
            d.get(at + 1..at + 1 + n).unwrap_or(&[])
        };
        match byte(d, 2) {
            OUTPUT => d.get(7..8).unwrap_or(&[]),
            FEATURE => d.get(4..5).unwrap_or(&[]),
            MIXER | SELECTOR => list(4),
            EFFECT2 if self.two => d.get(6..7).unwrap_or(&[]),
            // Class 1 has them one lower.
            EFFECT2 | PROCESSING2 => list(6),
            EXTENSION2 if self.two => list(6),
            _ => &[],
        }
    }

    fn unit(&self, d: &[u8]) -> Unit {
        let mut u = Unit { id: byte(d, 3), volume: 0, mute: 0 };
        let size = if self.two { 4 } else { byte(d, 5) as usize };
        let from = if self.two { 5 } else { 6 };
        // The last byte names it.
        let all = d.get(from..d.len() - 1).unwrap_or(&[]);
        for (ch, c) in all.chunks_exact(size.max(1)).take(CHANNELS_MAX as usize + 1).enumerate() {
            // Class 2: two bits each, both set if jinxed may change it.
            let (mute, volume) = if self.two { (c[0] & 3 == 3, c[0] >> 2 & 3 == 3) } else { (c[0] & 1 != 0, c[0] & 2 != 0) };
            u.mute |= (mute as u16) << ch;
            u.volume |= (volume as u16) << ch;
        }
        u
    }

    /// Goes from entity `id` against the sound, to what `goal` accepts;
    /// the feature unit nearest to `id` on that way, if it got there.
    fn back(&self, id: u8, goal: &impl Fn(&[u8]) -> bool, left: &mut u32, depth: u32) -> Option<Option<Unit>> {
        if *left == 0 || depth == 8 {
            return None;
        }
        *left -= 1;
        let d = self.get(id)?;
        if goal(d) {
            return Some(None);
        }
        let after = self.sources(d).iter().find_map(|&s| self.back(s, goal, left, depth + 1))?;
        Some(if byte(d, 2) == FEATURE { Some(self.unit(d)) } else { after })
    }

    /// The feature unit between the streaming terminal `link` and the
    /// speakers (`out`) or the microphone.
    fn unit_of(&self, link: u8, out: bool) -> Option<Unit> {
        let mut left = 200;
        if out {
            self.all()
                .filter(|d| byte(d, 2) == OUTPUT && !streaming(d))
                .find_map(|d| self.back(byte(d, 3), &|d| byte(d, 3) == link, &mut left, 0))
                .flatten()
        } else {
            self.back(link, &|d| byte(d, 2) == INPUT && !streaming(d), &mut left, 0).flatten()
        }
    }

    /// The clock of streaming terminal `link` (class 2).
    fn clock(&self, link: u8) -> Option<Clock> {
        let t = self.get(link)?;
        let mut id = match byte(t, 2) {
            INPUT => byte(t, 7),
            OUTPUT => byte(t, 8),
            _ => return None,
        };
        let mut selector = None;
        for _ in 0..8 {
            let d = self.get(id)?;
            id = match byte(d, 2) {
                CLOCK_SOURCE => return Some(Clock { source: id, selector }),
                CLOCK_SELECTOR => {
                    selector.get_or_insert((id, 1));
                    byte(d, 5)
                }
                CLOCK_MULTIPLIER => byte(d, 4),
                _ => return None,
            };
        }
        None
    }
}

/// Is terminal `d` the USB side of a stream?
fn streaming(d: &[u8]) -> bool {
    word(d, 4) >> 8 == 1
}

/// How much jinxed likes a rate, more being better.
fn liking(rate: u32) -> u32 {
    match rate {
        RATE => 4,
        44_100 => 3,
        RATE..=RATE_MAX => 2,
        8_000..RATE => 1,
        _ => 0,
    }
}

/// The rate jinxed takes from those a class 1 format has.
fn rate_one(d: &[u8]) -> u32 {
    let at = |i: usize| word(d, 8 + 3 * i) as u32 | (byte(d, 10 + 3 * i) as u32) << 16;
    match byte(d, 7) {
        // Any between two.
        0 => RATE.clamp(at(0), at(1).max(at(0))),
        n => (0..n as usize).map(at).max_by_key(|r| liking(*r)).unwrap_or(0),
    }
}

/// The rate jinxed takes from what a class 2 clock answered to GET RANGE:
/// a count, then (lowest, highest, step) each.
pub fn rate_two(answer: &[u8]) -> Option<u32> {
    let n = word(answer, 0) as usize;
    let all = answer.get(2..)?.chunks_exact(12).take(n);
    all.map(|r| {
        let v = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        let (lo, hi, step) = (v(0), v(4), v(8));
        // 44 100 too, for a range that has it and not 48 000.
        [RATE, 44_100].into_iter().find(|&w| (lo..=hi).contains(&w) && (step == 0 || (w - lo) % step == 0)).unwrap_or(lo)
    })
    .max_by_key(|r| liking(*r))
    .filter(|r| liking(*r) > 0)
}

/// What one setting of a streaming interface is made of.
#[derive(Clone, Copy, Default)]
struct Setting {
    interface: u8,
    setting: u8,
    link: u8,
    pcm: bool,
    channels: u8,
    bytes: u8,
    rate: u32,
    out: Option<Endpoint>,
    into: Option<Endpoint>,
    /// Bits 4 and 5 of `into`'s attributes: 1 for feedback, 2 for sound that
    /// is feedback too.
    usage: u8,
    refresh: u8,
    tell_rate: bool,
}

impl Setting {
    fn read(&mut self, d: &[u8], two: bool, high: bool) {
        match (d[1], byte(d, 2)) {
            // AS_GENERAL
            (CS_INTERFACE, 1) if two => {
                (self.link, self.channels) = (byte(d, 3), byte(d, 10));
                self.pcm = byte(d, 5) == 1 && byte(d, 6) & 1 != 0;
            }
            (CS_INTERFACE, 1) => (self.link, self.pcm) = (byte(d, 3), word(d, 5) == 1),
            // FORMAT_TYPE_I
            (CS_INTERFACE, 2) if byte(d, 3) == 1 => {
                if two {
                    self.bytes = byte(d, 4);
                } else {
                    (self.channels, self.bytes, self.rate) = (byte(d, 4), byte(d, 5), rate_one(d));
                }
            }
            (5, address) if d.len() >= 7 && address & 0xF != 0 && byte(d, 3) & 3 == 1 => {
                let size = word(d, 4) as u32;
                // More than one packet in 125 us: more than jinxed needs.
                let mps = if high && size >> 11 & 3 != 0 { 0 } else { (size & 0x7FF).min(PACKET_MAX) };
                let e = Endpoint { number: address & 0xF, mps, every: byte(d, 6).clamp(1, 16) - 1 };
                if address & 0x80 == 0 {
                    self.out = self.out.or(Some(e));
                } else if self.into.is_none() {
                    (self.into, self.usage, self.refresh) = (Some(e), byte(d, 3) >> 4 & 3, byte(d, 7));
                }
            }
            // The sound's own endpoint comes first, then what is said of it.
            (CS_ENDPOINT, 1) if !two => self.tell_rate |= byte(d, 3) & 1 != 0,
            _ => {}
        }
    }

    /// The stream it is, with how much jinxed likes it.
    fn stream(&self, all: Entities, high: bool) -> Option<(bool, u32, Stream)> {
        let out = self.out.is_some();
        let mut s = Stream {
            interface: self.interface,
            setting: self.setting,
            endpoint: self.out.or(self.into)?,
            // The one that says how fast it plays may say so more rarely than
            // it could.
            // shortcut: a device whose microphone is its only feedback plays
            // at the PC's pace, so it may click every few minutes; follow the
            // microphone's packets when one shows up.
            feedback: self.into.filter(|_| out && self.usage < 2).map(|e| Endpoint { every: e.every.max(self.refresh.min(9)), ..e }),
            channels: self.channels,
            bytes: self.bytes,
            rate: self.rate,
            tell_rate: self.tell_rate,
            clock: None,
            unit: None,
        };
        if !out && self.usage == 1 || !self.pcm || !(1..=CHANNELS_MAX).contains(&s.channels) || !(2..=4).contains(&s.bytes) || s.endpoint.every > 3 {
            return None;
        }
        if s.feedback.is_some_and(|f| f.mps < 3 || f.every > 9) {
            s.feedback = None;
        }
        if all.two {
            s.clock = Some(all.clock(self.link)?);
        } else if liking(s.rate) == 0 {
            return None;
        }
        s.room(if all.two { RATE } else { s.rate }, high, 0)?;
        // Two channels, then the rate, then no more bits than jinxed has.
        let channels = match s.channels {
            2 => 9,
            1 => 8,
            n => 8 - n as u32 / 2,
        };
        Some((out, channels << 16 | liking(s.rate) << 8 | (8 - s.bytes as u32), s))
    }
}

/// The sound card in configuration `desc` (with all its descriptors), if it
/// is one jinxed can play on or record from. `high`: at high speed or more.
pub fn find(desc: &[u8], high: bool) -> Option<Found> {
    if desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let desc = &desc[..(word(desc, 2) as usize).min(desc.len())];
    // The first control interface, and its entities. Its protocol is 0x20
    // for class 2, 0x30 for class 3, which jinxed does not know; anything
    // else is class 1 (QEMU's says 4).
    let mut at = 0;
    let mut control = None;
    for d in each(desc) {
        at += d.len();
        match (&mut control, d[1]) {
            (None, 4) if byte(d, 5) == AUDIO && byte(d, 6) == CONTROL && byte(d, 7) != 0x30 => {
                control = Some((byte(d, 2), byte(d, 7) == 0x20, at, at));
            }
            (Some(_), 4) => break,
            (Some(c), _) => c.3 = at,
            _ => {}
        }
    }
    let (number, two, from, to) = control?;
    let all = Entities { d: &desc[from..to], two };
    let mut f = Found { config: desc[5], control: number, two, output: None, input: None };
    // How much the best ones are liked, and their terminals.
    let mut best = [(0, 0); 2];
    let mut now: Option<Setting> = None;
    let mut keep = |it: Option<Setting>| {
        let Some((out, liked, s)) = it.and_then(|s| s.stream(all, high)) else { return };
        if liked > best[out as usize].0 {
            best[out as usize] = (liked, it.map_or(0, |s| s.link));
            *(if out { &mut f.output } else { &mut f.input }) = Some(s);
        }
    };
    for d in each(desc) {
        if d[1] == 4 {
            keep(now.take());
            if byte(d, 5) == AUDIO && byte(d, 6) == STREAMING && byte(d, 3) != 0 && (byte(d, 7) == 0x20) == two {
                now = Some(Setting { interface: byte(d, 2), setting: byte(d, 3), ..Setting::default() });
            }
        } else if let Some(s) = &mut now {
            s.read(d, two, high);
        }
    }
    keep(now);
    for (s, out) in [(&mut f.input, false), (&mut f.output, true)] {
        if let Some(s) = s {
            s.unit = all.unit_of(best[out as usize].1, out);
        }
    }
    (f.output.is_some() || f.input.is_some()).then_some(f)
}

/// Frames in a packet, in 1/65536: one packet each 2^`every` frames of 1 ms,
/// or of 125 us at high speed.
pub fn per_packet(rate: u32, every: u8, high: bool) -> u32 {
    let us = (if high { 125 } else { 1000 }) << every.min(9);
    (((rate as u64) << 16).saturating_mul(us) / 1_000_000).min(u32::MAX as u64) as u32
}

/// How many frames go in each packet.
pub struct Pace {
    /// What the rate asks, and what the device last said, in 1/65536.
    asked: u32,
    now: u32,
    left: u32,
}

impl Pace {
    pub fn new(rate: u32, every: u8, high: bool) -> Pace {
        let asked = per_packet(rate, every, high);
        Pace { asked, now: asked, left: 0 }
    }

    /// Frames of the next packet: at most one more than the rate asks.
    pub fn next(&mut self) -> u32 {
        self.left += self.now;
        let n = self.left >> 16;
        self.left &= 0xFFFF;
        n
    }

    /// The device said how fast it plays: frames in 1 ms (10.14 bits, 3
    /// bytes) or 125 us (16.16, 4 bytes). `every`: of the sound's packets.
    /// Some devices have the point elsewhere, or count for longer: it is
    /// put where the number is near what is asked, or not believed.
    pub fn heard(&mut self, said: &[u8], every: u8) {
        let v = match *said {
            [a, b, c] => (u32::from_le_bytes([a, b, c, 0]) as u64) << 2,
            [a, b, c, d, ..] => u32::from_le_bytes([a, b, c, d]) as u64,
            _ => return,
        } << every.min(9);
        // A frame at most, or an eighth of a big packet.
        let off = (self.asked / 8).min(1 << 16) as u64;
        let near = |v: u64| (v + off >= self.asked as u64 && v <= self.asked as u64 + off).then_some(v as u32);
        if let Some(v) = (0..8).find_map(|s| near(v << s).or(near(v >> s))) {
            self.now = v;
        }
    }
}

/// Changes the rate of the sound, in straight lines between its frames.
/// shortcut: high notes lose a little on the way to a card that has no
/// 48 000; filter them first if one matters.
pub struct Resample {
    from: u32,
    to: u32,
    at: u32,
    last: [i16; 2],
}

impl Resample {
    pub fn new(from: u32, to: u32) -> Resample {
        Resample { from: from.max(1), to: to.max(1), at: 0, last: [0; 2] }
    }

    /// Frame `x` came: `out` gets those that end before it.
    pub fn push(&mut self, x: [i16; 2], mut out: impl FnMut([i16; 2])) {
        while self.at < self.to {
            let (at, to) = (self.at as i64, self.to as i64);
            out(core::array::from_fn(|i| {
                let (a, b) = (self.last[i] as i64, x[i] as i64);
                (a + (b - a) * at / to) as i16
            }));
            self.at += self.from;
        }
        self.at -= self.to;
        self.last = x;
    }
}

/// Puts frame `x` in `to`, one frame of `bytes` bytes a sample: the top
/// bytes are the sound, whatever their number.
pub fn put(x: [i16; 2], to: &mut [u8], bytes: usize) {
    let one = to.len() == bytes;
    for (i, s) in to.chunks_exact_mut(bytes).enumerate() {
        let v = match i {
            _ if one => ((x[0] as i32 + x[1] as i32) / 2) as i16,
            0 | 1 => x[i],
            _ => 0,
        };
        s[..bytes - 2].fill(0);
        s[bytes - 2..].copy_from_slice(&v.to_le_bytes());
    }
}

/// The frame in `from`, `bytes` bytes a sample; both sides are the same if
/// it has one channel.
pub fn take(from: &[u8], bytes: usize) -> [i16; 2] {
    let s = |i: usize| i16::from_le_bytes([from[i * bytes + bytes - 2], from[i * bytes + bytes - 1]]);
    [s(0), if from.len() >= 2 * bytes { s(1) } else { s(0) }]
}

/// A volume of `percent`, in 1/256 dB: what class 1 and 2 count in.
/// 100: 0; 50: about -6 dB. Silence is far down.
pub fn decibels(percent: u8) -> i32 {
    if percent == 0 {
        return -0x8000;
    }
    // log2 of percent / 100, 16 bits after the point: squared again and
    // again, each time past 2 is a bit.
    let mut x = ((percent.min(100) as u64) << 32) / 100;
    let mut log = 0i64;
    while x < 1 << 32 {
        x <<= 1;
        log -= 1 << 16;
    }
    for bit in (0..16).rev() {
        x = (x as u128 * x as u128 >> 32) as u64;
        if x >= 2 << 32 {
            x >>= 1;
            log += 1 << bit;
        }
    }
    // 20 log10(2) = 6.0206 dB, in 1/256.
    (log * 1541 >> 16) as i32
}

/// What a feature unit goes to for a volume of `percent`, between its `low`
/// and `high` (1/256 dB), and the percent jinxed still has to take off
/// itself.
pub fn volume(percent: u8, low: i16, high: i16) -> (i16, u8) {
    let want = decibels(percent);
    let set = want.clamp(low as i32, (high as i32).max(low as i32));
    let left = want - set;
    let rest = if percent == 0 { 0 } else { (1..=100).rev().find(|&p| decibels(p) <= left).unwrap_or(1) };
    (set as i16, rest)
}

#[cfg(test)]
mod tests;
