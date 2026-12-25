//! MP3: MPEG 1, 2 and 2.5 Layer III (ISO/IEC 11172-3 and 13818-3).
//!
//! The transforms are done as the standard writes them, not in the fast
//! ways there are: some millions of multiplications a second, about 1 % of a
//! CPU, for half the code.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::bits::{Bits, Code};
use crate::mp3_tables::{LONG, PAIRS, QUADS, SHORT, TABLES, WINDOW};
use crate::trig::{cos, sin, turn, ONE};
use crate::{Error, Frame, Input, FULL};

/// Values of a channel in a granule.
const LINES: usize = 576;
/// The bits of a line after the point, from the bands on.
const POINT: u32 = 26;
/// What the first MP3 frame is looked for in, after the tags.
const FIND_MAX: u64 = 1 << 20;
/// Bytes of earlier frames that a frame may use.
const EARLIER: usize = 511;
/// The decoder's own delay, that LAME's does not count.
const DELAY: u64 = 528 + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head {
    /// MPEG 1; else 2 or 2.5, with half the samples.
    one: bool,
    /// Into `LONG` and `SHORT`.
    bands: usize,
    rate: u32,
    /// Bytes, its header too.
    len: usize,
    channels: usize,
    crc: bool,
    mid_side: bool,
    intensity: bool,
}

impl Head {
    fn parse(b: &[u8]) -> Option<Head> {
        let &[a, b, c, d, ..] = b else { return None };
        // Layer III is 01.
        if a != 0xFF || b & 0xE6 != 0xE2 {
            return None;
        }
        let version = b >> 3 & 3;
        let (bitrate, rate, pad) = ((c >> 4) as usize, (c >> 2 & 3) as usize, (c >> 1 & 1) as usize);
        // shortcut: no "free" bit rate (0), which no program writes any more;
        // its frames' length would have to be found from the next one.
        if version == 1 || rate == 3 || bitrate == 0 || bitrate == 15 {
            return None;
        }
        let one = version == 3;
        let kbps = if one {
            [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320]
        } else {
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        }[bitrate - 1];
        let hz = [44_100, 48_000, 32_000][rate] >> match version {
            3 => 0,
            2 => 1,
            _ => 2,
        };
        // Joint stereo is 1; mono 3.
        let (mode, how) = (d >> 6, d >> 4 & 3);
        Some(Head {
            one,
            bands: match (version, rate) {
                (0, 2) => 1,
                (0, _) => 0,
                (2, r) => 2 + r,
                (_, r) => 5 + r,
            },
            rate: hz,
            len: if one { 144_000 } else { 72_000 } * kbps / hz as usize + pad,
            channels: if mode == 3 { 1 } else { 2 },
            crc: b & 1 == 0,
            mid_side: mode == 1 && how & 2 != 0,
            intensity: mode == 1 && how & 1 != 0,
        })
    }

    fn goes_with(&self, o: &Head) -> bool {
        (self.one, self.bands, self.rate) == (o.one, o.bands, o.rate)
    }

    fn granules(&self) -> usize {
        if self.one { 2 } else { 1 }
    }

    fn side_len(&self) -> usize {
        match (self.one, self.channels) {
            (true, 2) => 32,
            (true, _) | (false, 2) => 17,
            _ => 9,
        }
    }
}

/// What a frame says of one channel in one granule.
#[derive(Clone, Copy, Default)]
struct Granule {
    /// Bits it takes, scale factors and lines.
    bits: usize,
    pairs: usize,
    gain: i32,
    factors: usize,
    /// 0: long; 1: the last long one; 2: short; 3: the first long one.
    block: u8,
    /// The two lowest subbands are long all the same.
    mixed: bool,
    tables: [usize; 3],
    /// How many lines the first table is for, and the first two.
    regions: [usize; 2],
    less: [i32; 3],
    pre: bool,
    scale: bool,
    quads: usize,
}

/// A channel's state from one granule to the next.
struct Channel {
    /// The second half of the last transforms.
    over: [[i64; 18]; 32],
    /// The synthesis filter's memory, and where it starts.
    v: [i64; 1024],
    at: usize,
    /// Scale factors: the second granule may use the first one's.
    factors: [u8; 39],
}

struct Tables {
    pairs: Vec<Code>,
    quads: [Code; 2],
    /// n^(4/3), 1 << 40 each.
    power: Vec<u64>,
    /// By block type: the window.
    windows: [[i64; 36]; 4],
    long: Vec<[i64; 18]>,
    short: Vec<[i64; 6]>,
    synth: Vec<[i64; 32]>,
    alias: [(i64, i64); 8],
}

/// The whole part of the cube root of `n`.
fn cube_root(n: u128) -> u128 {
    let mut r = 0u128;
    for bit in (0..42).rev() {
        let t = r | 1 << bit;
        if t * t * t <= n {
            r = t;
        }
    }
    r
}

fn square_root(n: u128) -> u128 {
    let mut r = 0u128;
    for bit in (0..64).rev() {
        let t = r | 1 << bit;
        if t.checked_mul(t).is_some_and(|s| s <= n) {
            r = t;
        }
    }
    r
}

impl Tables {
    fn new() -> Tables {
        // sin(pi / n * (i + 1/2))
        let slope = |i: usize, n: u64| sin(turn(2 * i as u64 + 1, 4 * n));
        let long: [i64; 36] = core::array::from_fn(|i| slope(i, 36));
        let short: [i64; 36] = core::array::from_fn(|i| if i < 12 { slope(i, 12) } else { 0 });
        let last: [i64; 36] = core::array::from_fn(|i| match i {
            0..=17 => long[i],
            18..=23 => ONE,
            24..=29 => slope(i - 18, 12),
            _ => 0,
        });
        let first = core::array::from_fn(|i| last[35 - i]);
        // Annex B, table B.9: c = 1/10000 of these.
        let alias = [6000i128, 5350, 3300, 1850, 950, 410, 142, 37].map(|c| {
            // 1 / sqrt(1 + c^2), and c times that; c is negative.
            let root = square_root(((10_000 * 10_000 + c * c) as u128) << 60) as i128;
            let cs = (10_000i128 << 60) / root;
            (cs as i64, (-cs * c / 10_000) as i64)
        });
        Tables {
            pairs: PAIRS.iter().map(|p| Code::in_order(p)).collect(),
            // The second table is four bits, each the other way.
            quads: [Code::in_order(&QUADS), Code::in_order(&core::array::from_fn::<u16, 16, _>(|i| 4 << 8 | (15 - i as u16)))],
            // n times its cube root; the root of n << 105 is 1 << 35 each.
            power: (0..8207u128).map(|n| (n * cube_root(n << 105) << 5) as u64).collect(),
            windows: [long, last, short, first],
            long: (0..36u64).map(|i| core::array::from_fn(|k| cos(turn((2 * i + 19) * (2 * k as u64 + 1) % 144, 144)))).collect(),
            short: (0..12u64).map(|i| core::array::from_fn(|k| cos(turn((2 * i + 7) * (2 * k as u64 + 1) % 48, 48)))).collect(),
            synth: (0..64u64).map(|i| core::array::from_fn(|k| cos(turn((16 + i) * (2 * k as u64 + 1) % 128, 128)))).collect(),
            alias,
        }
    }
}

pub struct Mp3 {
    head: Head,
    from: u64,
    at: u64,
    /// Frames of the file's bytes, on average: `bytes` are `samples`.
    bytes: u64,
    samples: u64,
    /// Where each hundredth of the time is, in 1/256 of the bytes.
    places: Option<[u8; 100]>,
    /// Samples that are not of the music before it, and how many are.
    lead: u64,
    len: u64,
    /// The next sample.
    now: u64,
    /// What earlier frames left.
    earlier: Vec<u8>,
    channels: [Channel; 2],
    /// Made for the first frame: a list of files only wants their lengths.
    t: Option<Box<Tables>>,
}

impl Mp3 {
    pub fn open(input: &mut Input, start: u64) -> Result<(Mp3, u32, u64), Error> {
        let (from, head) = find(input, start, None, FIND_MAX, 3).ok_or(Error::Unknown)?;
        let per = (LINES * head.granules()) as u64;
        let mut m = Mp3 {
            head,
            from,
            at: from,
            bytes: head.len as u64,
            samples: per,
            places: None,
            lead: 0,
            len: 0,
            now: 0,
            earlier: Vec::new(),
            channels: core::array::from_fn(|_| Channel { over: [[0; 18]; 32], v: [0; 1024], at: 0, factors: [0; 39] }),
            t: None,
        };
        let first = input.view(from, head.len);
        let info = 4 + head.side_len();
        let word = |b: &[u8], i: usize| b.get(i..i + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as u64);
        let mut frames = None;
        if matches!(first.get(info..info + 4), Some(b"Xing" | b"Info")) {
            let mut i = info + 8;
            let has = word(first, info + 4).unwrap_or(0);
            let mut size = None;
            if has & 1 != 0 {
                frames = word(first, i);
                i += 4;
            }
            if has & 2 != 0 {
                size = word(first, i);
                i += 4;
            }
            if has & 4 != 0 {
                m.places = first.get(i..i + 100).map(|p| p.try_into().unwrap());
                i += 100;
            }
            if has & 8 != 0 {
                i += 4;
            }
            // LAME's: samples to leave out at both ends.
            let (mut lead, mut tail) = (0, 0);
            if let Some(d) = first.get(i..i + 24).filter(|d| d[0] != 0) {
                let d = u32::from_be_bytes([0, d[21], d[22], d[23]]) as u64;
                (lead, tail) = ((d >> 12) + DELAY, (d & 0xFFF).saturating_sub(DELAY));
            }
            m.at = from + head.len as u64;
            if let Some(n) = frames.filter(|n| *n > 0) {
                (m.samples, m.lead) = (n * per, lead);
                m.len = (n * per).saturating_sub(lead + tail);
                m.bytes = size.filter(|s| *s > 0).unwrap_or(input.size - from).min(input.size - from);
            }
        } else if first.get(36..40) == Some(b"VBRI") {
            frames = word(first, 36 + 14).filter(|n| *n > 0);
            m.at = from + head.len as u64;
            if let Some(n) = frames {
                (m.samples, m.len, m.bytes) = (n * per, n * per, input.size - m.at);
            }
        }
        if m.len == 0 {
            // All frames are taken to be as long as this one.
            m.len = (input.size - from) / head.len as u64 * per;
        }
        let len = m.len;
        Ok((m, head.rate, len))
    }

    pub fn next(&mut self, input: &mut Input, out: &mut Vec<Frame>) -> Result<bool, Error> {
        loop {
            let near = input.view(self.at, 4);
            let head = match Head::parse(near).filter(|h| h.goes_with(&self.head)) {
                Some(h) => h,
                None => {
                    let Some((at, h)) = find(input, self.at, Some(&self.head), FIND_MAX, 1) else { return Ok(false) };
                    self.at = at;
                    h
                }
            };
            let b = input.view(self.at, head.len);
            if b.len() < head.len {
                return Ok(false);
            }
            self.at += head.len as u64;
            let mut pcm = [[[0i32; 2]; LINES]; 2];
            // A frame with something wrong is silent.
            self.frame(&head, b, &mut pcm);
            let all = pcm[..head.granules()].iter().flatten();
            let n = (LINES * head.granules()) as u64;
            let (from, end) = (self.lead.saturating_sub(self.now).min(n), if self.lead > 0 { (self.lead + self.len).saturating_sub(self.now).min(n) } else { n });
            self.now += n;
            out.extend(all.skip(from as usize).take(end.saturating_sub(from) as usize));
            if end == 0 {
                return Ok(false);
            }
            if end > from {
                return Ok(true);
            }
        }
    }

    /// Goes near sample `to`; says which one it takes the next to be.
    /// shortcut: where it is in a file whose bit rate changes is a guess, to
    /// a hundredth of the time; reading every header up to it would tell.
    pub fn seek(&mut self, _: &mut Input, to: u64) -> u64 {
        let to = to + self.lead;
        let all = self.samples.max(1);
        let byte = match &self.places {
            Some(p) if to < all => {
                let x = to as u128 * 100 * 256 / all as u128;
                let (i, part) = ((x / 256) as usize, x % 256);
                let (a, b) = (p[i.min(99)] as u128, p.get(i + 1).map_or(256, |b| *b as u128));
                (a * 256 + b.saturating_sub(a) * part) * self.bytes as u128 / 65536
            }
            _ => to as u128 * self.bytes as u128 / all as u128,
        };
        self.at = self.from + byte as u64;
        self.now = to;
        self.earlier.clear();
        for c in &mut self.channels {
            (c.over, c.v) = ([[0; 18]; 32], [0; 1024]);
        }
        to - self.lead
    }

    /// Decodes a frame. `None`: something is wrong in it, and what is after
    /// that is silent.
    fn frame(&mut self, h: &Head, b: &[u8], pcm: &mut [[Frame; LINES]; 2]) -> Option<()> {
        let from = 4 + if h.crc { 2 } else { 0 };
        let data = b.get(from + h.side_len()..)?;
        let mut r = Bits::new(&b[from..from + h.side_len()]);
        let back = r.get(if h.one { 9 } else { 8 }) as usize;
        r.get(match (h.one, h.channels) {
            (true, 1) => 5,
            (true, _) => 3,
            (false, n) => n as u32,
        });
        // Which groups of factors the second granule has from the first.
        let mut same = [0; 2];
        if h.one {
            for s in &mut same[..h.channels] {
                *s = r.get(4);
            }
        }
        let mut g = [[Granule::default(); 2]; 2];
        for g in &mut g[..h.granules()] {
            for g in &mut g[..h.channels] {
                *g = granule(&mut r, h);
            }
        }
        let had = self.earlier.len();
        let mut all = core::mem::take(&mut self.earlier);
        all.extend_from_slice(data);
        let start = had.checked_sub(back);
        self.earlier = all[all.len().saturating_sub(EARLIER)..].to_vec();
        let t = self.t.get_or_insert_with(|| Box::new(Tables::new()));
        // After a seek, what it starts with may not have been read.
        let main = &all[start?..];

        let mut at = 0;
        for (i, (g, pcm)) in g[..h.granules()].iter().zip(pcm).enumerate() {
            let mut lines = [[0i32; LINES]; 2];
            // How wide each position of the intensity is in the right one's.
            let mut places = [0u8; 39];
            for (k, g) in g[..h.channels].iter().enumerate() {
                let mut r = Bits::new(main);
                r.at = at;
                at += g.bits;
                if at > main.len() * 8 {
                    return None;
                }
                let same = if i == 1 { same[k] } else { 0 };
                let limits = factors(&mut r, h, g, k == 1, same, &mut self.channels[k].factors);
                if k == 1 {
                    // What stands for "none" is as big as its bits allow.
                    places = core::array::from_fn(|i| {
                        let f = self.channels[1].factors[i];
                        if f as u32 == limits[i] as u32 { u8::MAX } else { f }
                    });
                }
                t.lines(&mut r, at, h, g, &self.channels[k].factors, &mut lines[k]);
            }
            if h.channels == 2 {
                together(h, &g[1], &mut lines, &places);
            }
            for (k, g) in g[..h.channels].iter().enumerate() {
                t.hear(h, g, &mut lines[k], &mut self.channels[k], pcm, k);
            }
            if h.channels == 1 {
                pcm.iter_mut().for_each(|f| f[1] = f[0]);
            }
        }
        Some(())
    }
}

/// The next frame from `at` on, within `far` bytes, that goes with `like` and
/// has `more` such frames right after it (or the end of the file).
fn find(input: &mut Input, at: u64, like: Option<&Head>, far: u64, more: u32) -> Option<(u64, Head)> {
    let mut i = at;
    while i < at + far {
        let b = input.view(i, 4096);
        if b.len() < 4 {
            return None;
        }
        let Some(k) = b.windows(2).position(|w| w[0] == 0xFF && w[1] & 0xE6 == 0xE2) else {
            i += b.len() as u64 - 1;
            continue;
        };
        i += k as u64;
        let head = |input: &mut Input, at| Head::parse(input.view(at, 4));
        if let Some(h) = head(input, i).filter(|h| like.is_none_or(|l| l.goes_with(h))) {
            let mut next = i + h.len as u64;
            let mut found = next <= input.size;
            for _ in 0..more {
                if !found || next + 4 > input.size {
                    break;
                }
                match head(input, next).filter(|n| n.goes_with(&h)) {
                    Some(n) => next += n.len as u64,
                    None => found = false,
                }
            }
            if found {
                return Some((i, h));
            }
        }
        i += 1;
    }
    None
}

fn granule(r: &mut Bits, h: &Head) -> Granule {
    let mut g = Granule { bits: r.get(12) as usize, pairs: (r.get(9) as usize).min(LINES / 2), gain: r.get(8) as i32, ..Granule::default() };
    g.factors = r.get(if h.one { 4 } else { 9 }) as usize;
    if r.bit() {
        g.block = r.get(2) as u8;
        g.mixed = r.bit();
        g.tables = [r.get(5) as usize, r.get(5) as usize, 0];
        g.less = core::array::from_fn(|_| r.get(3) as i32);
        // The first table is for as many lines as eight long bands have, or
        // three short ones in their three windows.
        let first = if g.block == 2 { SHORT[h.bands][..3].iter().map(|w| *w as usize * 3).sum() } else { LONG[h.bands][..8].iter().map(|w| *w as usize).sum() };
        g.regions = [first, LINES];
    } else {
        g.tables = core::array::from_fn(|_| r.get(5) as usize);
        let first = r.get(4) as usize + 1;
        let second = first + r.get(3) as usize + 1;
        g.regions = [first, second].map(|n| LONG[h.bands].iter().take(n).map(|w| *w as usize).sum());
    }
    g.pre = h.one && r.bit();
    g.scale = r.bit();
    g.quads = r.get(1) as usize;
    g
}

/// The bands of a granule: how many are long ones, and where the short ones
/// start.
fn split(h: &Head, g: &Granule) -> (usize, usize) {
    match (g.block, g.mixed) {
        (2, false) => (0, 0),
        (2, true) if h.one => (8, 3),
        (2, true) => (6, 3),
        _ => (22, 13),
    }
}

/// Each band: its number, how many lines it has, and which window of a short
/// one it is (3 for a long one).
fn bands(h: &Head, g: &Granule) -> impl Iterator<Item = (usize, usize, usize)> {
    let (long, short) = split(h, g);
    let (l, s) = (&LONG[h.bands], &SHORT[h.bands]);
    let longs = l[..long].iter().map(|w| (*w as usize, 3));
    let shorts = s[short..].iter().flat_map(|w| (0..3).map(move |k| (*w as usize, k)));
    longs.chain(shorts).enumerate().map(|(i, (w, k))| (i, w, k))
}

/// Reads the scale factors, one for each of `bands`. The last ones, for the
/// highest lines, are not sent. Gives what each can be at most.
fn factors(r: &mut Bits, h: &Head, g: &Granule, right: bool, same: u32, out: &mut [u8; 39]) -> [u8; 39] {
    let (sizes, counts): ([u32; 4], [usize; 4]) = if h.one {
        let (a, b) = [(0, 0), (0, 1), (0, 2), (0, 3), (3, 0), (1, 1), (1, 2), (1, 3), (2, 1), (2, 2), (2, 3), (3, 1), (3, 2), (3, 3), (4, 2), (4, 3)][g.factors];
        let counts = match (g.block, g.mixed) {
            (2, false) => [9, 9, 9, 9],
            (2, true) => [8, 9, 9, 9],
            _ => [6, 5, 5, 5],
        };
        ([a, a, b, b], counts)
    } else {
        // 13818-3, 2.4.3.2.
        const COUNTS: [[[usize; 4]; 3]; 6] = [
            [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
            [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
            [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
            [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
            [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
            [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
        ];
        let n = g.factors as u32;
        let (sizes, row) = if right && h.intensity {
            match n / 2 {
                n @ 0..=179 => ([n / 36, n % 36 / 6, n % 6, 0], 3),
                n @ 180..=243 => ([(n - 180) / 16, (n - 180) % 16 / 4, (n - 180) % 4, 0], 4),
                n => ([(n - 244) / 3, (n - 244) % 3, 0, 0], 5),
            }
        } else {
            match n {
                0..=399 => ([n / 80, n / 16 % 5, n % 16 / 4, n % 4], 0),
                400..=499 => ([(n - 400) / 20, (n - 400) / 4 % 5, (n - 400) % 4, 0], 1),
                _ => ([(n - 500) / 3, (n - 500) % 3, 0, 0], 2),
            }
        };
        let counts = match (g.block, g.mixed) {
            (2, false) => COUNTS[row][1],
            (2, true) => COUNTS[row][2],
            _ => COUNTS[row][0],
        };
        (sizes, counts)
    };
    let mut limits = [u8::MAX; 39];
    let mut i = 0;
    for (k, (size, n)) in sizes.into_iter().zip(counts).enumerate() {
        let kept = same >> (3 - k) & 1 == 1;
        for _ in 0..n {
            if !kept {
                out[i] = r.get(size) as u8;
            }
            if !h.one && size > 0 {
                limits[i] = ((1u32 << size) - 1) as u8;
            }
            i += 1;
        }
    }
    // The positions above are those of the band below.
    let step = if g.block == 2 { 3 } else { 1 };
    let sent = i;
    for i in sent..sent + step {
        (out[i], limits[i]) = (0, 0);
    }
    limits
}

/// `v` (1 << 40 each) times 2^(quarters / 4), 1 << `POINT` each.
fn scaled(v: u64, quarters: i32) -> i32 {
    // 2^(0/4) to 2^(3/4), 1 << 30 each.
    const ROOTS: [u64; 4] = [1 << 30, 1_276_901_417, 1_518_500_250, 1_805_811_301];
    let down = 40 + 30 - POINT as i32 - (quarters >> 2);
    let v = v as u128 * ROOTS[(quarters & 3) as usize] as u128;
    match down {
        // 2^58 * 2^31 at most.
        1..=127 => ((v >> (down - 1)) + 1 >> 1).min(i32::MAX as u128) as i32,
        ..=0 if v > 0 => i32::MAX,
        _ => 0,
    }
}

impl Tables {
    /// Reads the lines of a granule, up to bit `end`; the rest stay zeros.
    fn lines(&self, r: &mut Bits, end: usize, h: &Head, g: &Granule, factors: &[u8; 39], out: &mut [i32; LINES]) {
        // Where the band of the line ends, and how loud it is.
        let mut all = bands(h, g);
        let (mut until, mut loud) = (0, 0);
        let mut follow = |i: usize| {
            while i >= until {
                let Some((k, w, window)) = all.next() else { return loud };
                until += w;
                // Table B.6: for the highest bands, when all need more.
                let pre = if g.pre && window == 3 { [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0][k] } else { 0 };
                let less = if window < 3 { 8 * g.less[window] } else { 0 };
                loud = g.gain - 210 - less - ((factors[k] as i32 + pre) << (1 + g.scale as i32));
            }
            loud
        };
        let mut i = 0;
        while i < g.pairs * 2 {
            let table = g.tables[g.regions.iter().filter(|r| i >= **r).count()];
            let (code, more) = TABLES[table];
            let mut two = 0;
            if code > 0 {
                let Some((v, len)) = self.pairs[code as usize - 1].find(r.peek()) else { return };
                r.at += len as usize;
                two = v;
            }
            for v in [two & 15, two >> 4] {
                let loud = follow(i);
                if v > 0 {
                    let v = if v == 15 { v + r.get(more as u32) } else { v };
                    let x = scaled(self.power[v as usize], loud);
                    out[i] = if r.bit() { -x } else { x };
                }
                i += 1;
            }
            if r.at > end {
                // More than its bits: the last ones are not its own.
                out[i - 2..i].fill(0);
                return;
            }
        }
        while i + 4 <= LINES && r.at < end {
            let Some((four, len)) = self.quads[g.quads].find(r.peek()) else { break };
            r.at += len as usize;
            for k in 0..4 {
                let loud = follow(i + k);
                if four >> (3 - k) & 1 == 1 {
                    let x = scaled(1 << 40, loud);
                    out[i + k] = if r.bit() { -x } else { x };
                }
            }
            if r.at > end {
                out[i..i + 4].fill(0);
                return;
            }
            i += 4;
        }
    }

    /// From lines to samples, in channel `k` of `pcm`.
    fn hear(&self, h: &Head, g: &Granule, lines: &mut [i32; LINES], c: &mut Channel, pcm: &mut [Frame; LINES], k: usize) {
        let (long, short) = split(h, g);
        let start: usize = LONG[h.bands][..long].iter().map(|w| *w as usize).sum();
        if g.block == 2 {
            // Short bands come window after window: put line after line.
            let was = *lines;
            let mut at = start;
            for w in &SHORT[h.bands][short..] {
                let w = *w as usize;
                for i in 0..w * 3 {
                    lines[at + i % w * 3 + i / w] = was[at + i];
                }
                at += w * 3;
            }
        }
        // Between long subbands: each took a little of the other.
        let edges = match (g.block, g.mixed) {
            (2, false) => 0,
            (2, true) => 1,
            _ => 31,
        };
        for b in 1..=edges {
            for (i, (cs, ca)) in self.alias.iter().enumerate() {
                let (u, d) = (lines[b * 18 - 1 - i] as i64, lines[b * 18 + i] as i64);
                lines[b * 18 - 1 - i] = ((u * cs - d * ca) >> 30) as i32;
                lines[b * 18 + i] = ((d * cs + u * ca) >> 30) as i32;
            }
        }
        let mut time = [[0i64; 32]; 18];
        for (b, (x, over)) in lines.chunks_exact(18).zip(&mut c.over).enumerate() {
            // The two lowest subbands of a mixed granule are plain long ones.
            let block = if g.mixed && b < 2 { 0 } else { g.block };
            let mut y = [0i64; 36];
            if x.iter().any(|v| *v != 0) {
                if block == 2 {
                    for w in 0..3 {
                        for (i, (row, win)) in self.short.iter().zip(&self.windows[2]).enumerate() {
                            let s: i64 = row.iter().enumerate().map(|(k, c)| (x[w + 3 * k] as i64 * c) >> 4).sum();
                            y[6 + 6 * w + i] += (s >> 30) * win >> 26;
                        }
                    }
                } else {
                    for ((y, row), win) in y.iter_mut().zip(&self.long).zip(&self.windows[block as usize]) {
                        let s: i64 = row.iter().zip(x).map(|(c, x)| (*x as i64 * c) >> 4).sum();
                        *y = (s >> 30) * win >> 26;
                    }
                }
            }
            for i in 0..18 {
                let v = y[i] + over[i];
                time[i][b] = if i & b & 1 == 1 { -v } else { v };
                over[i] = y[i + 18];
            }
        }
        for (time, pcm) in time.iter().zip(pcm.chunks_exact_mut(32)) {
            c.at = (c.at + 1024 - 64) % 1024;
            for (v, row) in c.v[c.at..c.at + 64].iter_mut().zip(&self.synth) {
                *v = row.iter().zip(time).fold(0i64, |s, (c, t)| s.wrapping_add(t.wrapping_mul(*c) >> 8)) >> 22;
            }
            for (j, f) in pcm.iter_mut().enumerate() {
                let mut sum = 0i64;
                for i in 0..8 {
                    let at = |o: usize| c.v[(c.at + i * 128 + o) % 1024];
                    sum += at(j) * window(i * 64 + j) + at(96 + j) * window(i * 64 + 32 + j);
                }
                // 1/65536 of the window, and a sample's bits after the point.
                let s = (sum + (1 << 18)) >> (16 + POINT - FULL.trailing_zeros());
                f[k] = s.clamp(-8 * FULL as i64, 8 * FULL as i64) as i32;
            }
        }
    }
}

fn window(i: usize) -> i64 {
    let v = WINDOW[i.min(512 - i)] as i64;
    if i >> 6 & 1 == 1 { -v } else { v }
}

/// Two channels from their middle and half their difference.
fn mid_side(left: &mut [i32], right: &mut [i32]) {
    // 1 / sqrt(2)
    const HALF: i64 = 759_250_125;
    for (l, r) in left.iter_mut().zip(right) {
        let (m, s) = (*l as i64, *r as i64);
        (*l, *r) = (((m + s) * HALF >> 30) as i32, ((m - s) * HALF >> 30) as i32);
    }
}

/// Two channels sent as one and what is between; or, with intensity, as one
/// and `places` where each band is heard, for those above the last one the
/// right has lines in.
fn together(h: &Head, g: &Granule, lines: &mut [[i32; LINES]; 2], places: &[u8; 39]) {
    let [left, right] = lines;
    if !h.intensity {
        if h.mid_side {
            mid_side(left, right);
        }
        return;
    }
    // The first band above, for each window of short ones, and for long ones.
    let mut top = [0; 4];
    let mut at = 0;
    let mut count = 0;
    for (i, w, window) in bands(h, g) {
        if right[at..at + w].iter().any(|v| *v != 0) {
            top[window] = i + 1;
        }
        at += w;
        count += 1;
    }
    if g.block == 2 && top[..3] != [0; 3] {
        // Long bands of a mixed granule are under all short ones.
        top[3] = count;
    }
    let step = if g.block == 2 { 3 } else { 1 };
    at = 0;
    for (i, w, window) in bands(h, g) {
        let (l, r) = (&mut left[at..at + w], &mut right[at..at + w]);
        at += w;
        // The highest band has the place of the one below, or the middle.
        let place = match i {
            _ if i + step < count => places[i],
            _ if i - step >= top[window] => places[i - step],
            _ if h.one => 3,
            _ => 0,
        };
        if i < top[window] || place >= if h.one { 7 } else { u8::MAX } {
            if h.mid_side {
                mid_side(l, r);
            }
            continue;
        }
        let (kl, kr) = if h.one {
            // As the tangent of place * pi / 12 is to 1, and 1 together.
            const LEFT: [i64; 7] = [0, 226_908_346, 393_016_785, ONE / 2, 680_725_039, 846_833_478, ONE];
            (LEFT[place as usize], LEFT[6 - place as usize])
        } else {
            // 2^(-1/4) or 2^(-1/2) for each step, on one side or the other.
            let steps = (place as i32 + 1) / 2 * if g.factors & 1 == 1 { 2 } else { 1 };
            let less = scaled(1 << 40, -steps) as i64 * (ONE >> POINT);
            if place & 1 == 1 { (less, ONE) } else { (ONE, less) }
        };
        for (l, r) in l.iter_mut().zip(r) {
            let v = *l as i64;
            (*l, *r) = ((v * kl >> 30) as i32, (v * kr >> 30) as i32);
        }
    }
}
