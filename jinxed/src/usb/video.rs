//! Webcams (USB Video Class 1.0 to 1.5): what their descriptors say they can
//! do, the 34 bytes a picture's shape is agreed on with, and pictures put
//! together from the payloads they come in. From the class's documents
//! (usb.org: UVC 1.5, "Uncompressed Payload", "MJPEG Payload"). Everything
//! read here is what the device says, so nothing is taken for granted.

use super::audio::{byte, each, word};

const VIDEO: u8 = 14;
/// What class-specific descriptors are, and those of a streaming interface.
const CS_INTERFACE: u8 = 0x24;
const FORMAT_RAW: u8 = 4;
const FRAME_RAW: u8 = 5;
const FORMAT_JPEG: u8 = 6;
const FRAME_JPEG: u8 = 7;

/// The most bytes one picture has: 2560x1600 in YUY2.
pub const FRAME_MAX: u32 = 8 << 20;
/// The most jinxed takes in one interval of an isochronous endpoint: a page.
/// shortcut: USB 3 cameras have settings up to 48 KiB; past 32 MB a second
/// they need transfers of several TRBs.
pub const INTERVAL_MAX: u32 = 4096;
/// 100 ns units in a second.
pub const SECOND: u32 = 10_000_000;

/// How the pixels of a picture come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Yuy2,
    Nv12,
    Jpeg,
}

impl Kind {
    /// The bytes of a picture this large; for JPEG, the most there may be.
    pub fn bytes(self, w: u32, h: u32) -> u32 {
        if self == Kind::Nv12 { w * h * 3 / 2 } else { w * h * 2 }
    }

    /// Its FOURCC, which the GUID in the descriptor starts with too.
    pub fn fourcc(self) -> [u8; 4] {
        *match self {
            Kind::Yuy2 => b"YUYV",
            Kind::Nv12 => b"NV12",
            Kind::Jpeg => b"MJPG",
        }
    }
}

/// A size a camera has, in one format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode<'a> {
    pub kind: Kind,
    /// Their numbers in the descriptors.
    pub format: u8,
    pub frame: u8,
    pub w: u16,
    pub h: u16,
    /// Time between two pictures, in 100 ns: the one it likes, and all of
    /// them, four bytes each; if `range`, the least, the most and the step.
    pub usual: u32,
    times: &'a [u8],
    pub range: bool,
}

impl<'a> Mode<'a> {
    pub fn bytes(&self) -> u32 {
        self.kind.bytes(self.w as u32, self.h as u32)
    }

    pub fn times(&self) -> impl Iterator<Item = u32> + Clone + 'a {
        self.times.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// The time between pictures it has that is nearest to `want`.
    pub fn near(&self, want: u32) -> u32 {
        if self.range {
            let mut t = self.times();
            let (low, high, step) = (t.next().unwrap_or(1), t.next().unwrap_or(1), t.next().unwrap_or(1));
            let want = want.clamp(low, high);
            return want - (want - low) % step.max(1);
        }
        self.times().min_by_key(|t| t.abs_diff(want)).unwrap_or(self.usual)
    }

    fn read(kind: Kind, format: u8, d: &'a [u8]) -> Option<Mode<'a>> {
        let (w, h) = (word(d, 5), word(d, 7));
        let odd = kind == Kind::Yuy2 && w % 2 != 0 || kind == Kind::Nv12 && (w % 2 != 0 || h % 2 != 0);
        if w == 0 || h == 0 || odd || w as u64 * h as u64 * 2 > FRAME_MAX as u64 {
            return None;
        }
        let range = byte(d, 25) == 0;
        let n = if range { 3 } else { byte(d, 25) as usize };
        // What is not there is not read: fewer times, or none.
        let times = d.get(26..)?;
        let times = &times[..times.len().min(n * 4) / 4 * 4];
        let m = Mode { kind, format, frame: byte(d, 3), w, h, usual: double(d, 21), times, range };
        let mut t = m.times();
        let fine = |t: &u32| (SECOND / 1000..=SECOND * 60).contains(t);
        let good = if range { t.clone().count() == 3 && t.clone().take(2).all(|t| fine(&t)) && t.next() <= t.next() } else { !times.is_empty() && t.all(|t| fine(&t)) };
        // `near` needs what was looked at first.
        good.then(|| Mode { usual: if fine(&m.usual) { m.usual } else { m.near(SECOND / 30) }, ..m })
    }
}

fn double(d: &[u8], at: usize) -> u32 {
    word(d, at) as u32 | (word(d, at + 2) as u32) << 16
}

/// The camera of a configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub config: u8,
    /// Its interface that pictures come from.
    pub streaming: u8,
    /// The class's version: 0x0150 is 1.5.
    pub version: u16,
}

/// The descriptors of each interface `number` and setting: (setting, it).
fn of_streaming(desc: &[u8], number: u8) -> impl Iterator<Item = (u8, &[u8])> + Clone {
    let mut now = None;
    each(desc).filter_map(move |d| {
        if byte(d, 1) == 4 {
            now = (byte(d, 2) == number && byte(d, 5) == VIDEO && byte(d, 6) == 2).then(|| byte(d, 3));
        }
        now.map(|setting| (setting, d))
    })
}

/// The sizes streaming interface `number` has, in the formats jinxed knows.
pub fn modes(desc: &[u8], number: u8) -> impl Iterator<Item = Mode<'_>> + Clone {
    let mut format = None;
    of_streaming(desc, number).filter(|(_, d)| byte(d, 1) == CS_INTERFACE).filter_map(move |(_, d)| {
        match byte(d, 2) {
            FORMAT_RAW => {
                // The GUID: the FOURCC, then the same end for all.
                let end = [0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113];
                let kind = d.get(5..21).filter(|g| g[4..] == end).and_then(|g| match &g[..4] {
                    b"YUY2" => Some(Kind::Yuy2),
                    b"NV12" => Some(Kind::Nv12),
                    _ => None,
                });
                format = kind.map(|k| (k, byte(d, 3)));
            }
            FORMAT_JPEG => format = Some((Kind::Jpeg, byte(d, 3))),
            what @ (FRAME_RAW | FRAME_JPEG) => {
                let (kind, number) = format?;
                return ((kind == Kind::Jpeg) == (what == FRAME_JPEG)).then(|| Mode::read(kind, number, d)).flatten();
            }
            // Another format's; its sizes are not for those before it.
            // (3 and 13: a still picture, the colours.)
            3 | 13 | 1 => {}
            _ => format = None,
        }
        None
    })
}

/// The one for a window of `w` x `h`: the largest that is no larger and moves
/// (15 pictures a second or more), as plain pixels rather than JPEG, or else
/// the smallest.
pub fn best<'a>(all: impl Iterator<Item = Mode<'a>> + Clone, w: u32, h: u32) -> Option<Mode<'a>> {
    let area = |m: &Mode| m.w as u32 * m.h as u32;
    all.clone()
        .filter(|m| m.w as u32 <= w && m.h as u32 <= h && m.near(SECOND / 30) <= SECOND / 15 + 1)
        .max_by_key(|m| (area(m), m.kind != Kind::Jpeg))
        .or_else(|| all.min_by_key(area))
}

/// A setting of the streaming interface, and the endpoint it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub setting: u8,
    pub number: u8,
    pub bulk: bool,
    pub mps: u32,
    /// Packets at once, less one, and times that happens in an interval, less
    /// one (USB 3).
    pub burst: u32,
    pub mult: u32,
    /// 2^`every` frames of 1 ms or 125 us.
    pub every: u8,
    /// The most bytes in an interval.
    pub bytes: u32,
}

/// The settings with an endpoint jinxed can take pictures from. `high`: at
/// high speed or more.
pub fn links(desc: &[u8], number: u8, high: bool) -> impl Iterator<Item = Link> + '_ {
    let mut all = of_streaming(desc, number).peekable();
    core::iter::from_fn(move || {
        loop {
            let (setting, d) = all.next()?;
            let (address, how) = (byte(d, 2), byte(d, 3) & 3);
            if byte(d, 1) != 5 || address & 0x80 == 0 || address & 0xF == 0 || !matches!(how, 1 | 2) {
                continue;
            }
            let bulk = how == 2;
            let size = word(d, 4) as u32;
            let mut l = Link { setting, number: address & 0xF, bulk, mps: size & 0x7FF, burst: 0, mult: 0, every: byte(d, 6).clamp(1, 16) - 1, bytes: 0 };
            if let Some((_, c)) = all.peek().filter(|(_, c)| byte(c, 1) == 0x30) {
                l.burst = byte(c, 2).min(15) as u32;
                l.mult = if bulk { 0 } else { (byte(c, 3) & 3).min(2) as u32 };
                l.bytes = word(c, 4) as u32;
            } else if high && !bulk {
                l.burst = (size >> 11 & 3).min(2);
                l.bytes = l.mps * (l.burst + 1);
            } else {
                l.bytes = l.mps;
            }
            let most = l.mps * (l.burst + 1) * (l.mult + 1);
            if bulk {
                (l.every, l.bytes) = (0, l.mps);
            }
            // Bulk packets fill a page a whole number of times.
            let fits = if bulk { matches!(l.mps, 64 | 512 | 1024) } else { (1..=most.min(INTERVAL_MAX)).contains(&l.bytes) && l.mps <= 1024 && l.every < 8 };
            if fits {
                return Some(l);
            }
        }
    })
}

/// The setting for payloads of `need` bytes: the smallest that has room, or
/// the largest there is.
pub fn link(desc: &[u8], number: u8, high: bool, need: u32) -> Option<Link> {
    // In a second, as settings may differ in how often they come.
    let rate = |l: &Link| if l.bulk { u32::MAX } else { l.bytes << 8 >> l.every };
    links(desc, number, high)
        .filter(|l| l.bulk || l.bytes >= need)
        .min_by_key(rate)
        .or_else(|| links(desc, number, high).max_by_key(rate))
}

/// The camera in configuration `desc`, if it has one jinxed can use.
pub fn find(desc: &[u8], high: bool) -> Option<Found> {
    let mut version = 0x100;
    let mut control = false;
    for d in each(desc) {
        if byte(d, 1) == 4 {
            control = byte(d, 5) == VIDEO && byte(d, 6) == 1;
            let n = byte(d, 2);
            if byte(d, 5) == VIDEO && byte(d, 6) == 2 && modes(desc, n).next().is_some() && links(desc, n, high).next().is_some() {
                return Some(Found { config: byte(desc, 5), streaming: n, version });
            }
        } else if control && byte(d, 1) == CS_INTERFACE && byte(d, 2) == 1 {
            version = word(d, 3);
        }
    }
    None
}

/// The bytes the shape of the pictures is agreed on with, the most of any
/// version.
pub const SHAPE: usize = 48;

/// How many of them a version of the class has.
pub fn shape_len(version: u16) -> usize {
    match version {
        ..0x110 => 26,
        0x110..0x150 => 34,
        _ => 48,
    }
}

/// Asks for `m` with `time` between pictures.
pub fn shape(m: &Mode, time: u32) -> [u8; SHAPE] {
    let mut b = [0; SHAPE];
    // The time between pictures is what must stay.
    b[0] = 1;
    (b[2], b[3]) = (m.format, m.frame);
    b[4..8].copy_from_slice(&time.to_le_bytes());
    b
}

/// The bytes of one payload that the camera's answer `b` says, if it agrees
/// to `m`.
pub fn agreed(b: &[u8], m: &Mode) -> Option<u32> {
    let payload = double(b, 22);
    (byte(b, 2) == m.format && byte(b, 3) == m.frame && (2..=FRAME_MAX + 256).contains(&payload)).then_some(payload)
}

/// Puts the pictures together. Payloads come in order; each starts with a
/// header that says which of two pictures (in turn) it is of, and whether it
/// is the last one.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pictures {
    /// The bytes every picture has, if they are all as long; the most one has.
    whole: Option<u32>,
    most: u32,
    /// Of the picture now: which it is, the bytes so far, and whether some
    /// are missing.
    turn: Option<bool>,
    n: u32,
    bad: bool,
    /// It is over: what is left of it is not looked at.
    over: bool,
}

/// What `Pictures` has for who keeps the picture.
#[derive(Debug, PartialEq, Eq)]
pub enum Part<'a> {
    /// Bytes at a place in it.
    Bytes(u32, &'a [u8]),
    /// It is whole, with this many.
    Whole(u32),
}

impl Pictures {
    pub fn new(m: &Mode) -> Pictures {
        let most = m.bytes();
        Pictures { whole: (m.kind != Kind::Jpeg).then_some(most), most, over: true, ..Pictures::default() }
    }

    fn end(&mut self, give: &mut impl FnMut(Part)) {
        if !self.over && !self.bad && self.n > 0 && self.whole.is_none_or(|w| w == self.n) {
            give(Part::Whole(self.n));
        }
        (self.over, self.n) = (true, 0);
    }

    /// Something was lost.
    pub fn lost(&mut self) {
        self.bad = true;
    }

    /// The first bytes of a payload: true if the rest of it is the picture's.
    pub fn starts(&mut self, b: &[u8], mut give: impl FnMut(Part)) -> bool {
        let Some(&[len, bits]) = b.get(..2) else { return false };
        if len < 2 || len as usize > b.len() {
            self.bad = true;
            return false;
        }
        let turn = Some(bits & 1 != 0);
        if turn != self.turn {
            self.end(&mut give);
            // The first one seen may have started before.
            (self.over, self.bad) = (false, self.turn.is_none());
            self.turn = turn;
        }
        self.bad |= bits & 0x40 != 0;
        if self.over {
            return false;
        }
        self.goes_on(&b[len as usize..], &mut give);
        true
    }

    /// More bytes of the same payload.
    pub fn goes_on(&mut self, b: &[u8], mut give: impl FnMut(Part)) {
        if self.over || self.bad || b.is_empty() {
            return;
        }
        if b.len() as u32 > self.most - self.n {
            self.bad = true;
            return;
        }
        give(Part::Bytes(self.n, b));
        self.n += b.len() as u32;
    }

    /// The payload whose header had `bits` is over.
    pub fn ends(&mut self, bits: u8, mut give: impl FnMut(Part)) {
        if bits & 2 != 0 {
            self.end(&mut give);
        }
    }
}

/// Cuts a bulk pipe's transfers into payloads: one ends with a short packet,
/// or when it is as long as was agreed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cutter {
    payload: u32,
    /// Bytes of the payload now, its header's bits, and whether it is of the
    /// picture.
    n: u32,
    bits: u8,
    ours: bool,
}

impl Cutter {
    /// For payloads of `payload` bytes at most, and the bytes to ask for at
    /// a time: whole packets, a page at most, that end where a payload does.
    pub fn new(payload: u32, mps: u32) -> (Cutter, u32) {
        let mut room = INTERVAL_MAX;
        while room > mps && payload % mps == 0 && payload % room != 0 {
            room /= 2;
        }
        (Cutter { payload, ..Cutter::default() }, room)
    }

    /// A transfer that brought `b`, `short` of what was asked for.
    pub fn take(&mut self, p: &mut Pictures, b: &[u8], short: bool, mut give: impl FnMut(Part)) {
        if self.n == 0 {
            self.bits = byte(b, 1);
            self.ours = p.starts(b, &mut give);
        } else if self.ours {
            p.goes_on(b, &mut give);
        }
        self.n += b.len() as u32;
        if short || self.n >= self.payload {
            if self.ours {
                p.ends(self.bits, give);
            }
            self.n = 0;
        }
    }
}

#[cfg(test)]
mod tests;
