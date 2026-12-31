//! The EEPROM of the chips up to the AR9287: what the maker of the card
//! measured of its transmitter and wrote there, and the power tables made
//! from it. After Linux' ath9k (eeprom.c, eeprom_4k.c, eeprom_def.c,
//! eeprom_9287.c):
//!
//! Copyright (c) 2008-2011 Atheros Communications Inc.
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
//! ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
//! ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
//! OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

pub(super) const UNUSED: u8 = 0xFF;
/// The most power the tables can say, and the most jinxed asks for, in
/// 0.5 dBm: 20 dBm with the antenna, the limit for 2.4 GHz in Europe and for
/// the lower half of 5 GHz there, and below the one of most other countries.
/// From 5725 MHz on it is 14 dBm there.
pub(super) const MAX_POWER: i32 = 63;

pub(super) fn legal(mhz: u32) -> i32 {
    if mhz < 5725 { 40 } else { 28 }
}

/// Where the parts are in one of the three kinds, in bytes.
pub struct Layout {
    pub len: usize,
    /// Its place in the chip's memory, in 16-bit words.
    pub start: u32,
    /// For 2.4 GHz, and for 5 GHz.
    bands: [Option<Band>; 2],
    limits: usize,
    /// Kinds of limits, for how many antennas each, and its frequencies.
    kinds: usize,
    chains: usize,
    edges: usize,
    /// Of the transmitter's detector, at most.
    pub gains: usize,
    /// In the radio's values: the antennas' gains, which gains the detector
    /// uses, how far these overlap, the frequencies it disturbs.
    pub antenna: usize,
    pub detector: usize,
    pub overlap: usize,
    pub spurs: usize,
}

struct Band {
    /// The radio's values.
    modal: usize,
    /// The channels measured, and how many at most; what was measured.
    piers: (usize, usize),
    cal: usize,
    /// The power aimed at: 802.11b, 802.11a/g and 802.11n, and channels each.
    cck: Option<(usize, usize)>,
    ofdm: (usize, usize),
    ht: (usize, usize),
    /// The kinds of the limits for the three.
    modes: [u8; 3],
}

/// Of an AR9271 and an AR9285: 2.4 GHz, one antenna.
pub static SMALL: Layout = Layout {
    len: 376,
    start: 64,
    bands: [Some(Band { modal: 52, piers: (120, 3), cal: 123, cck: Some((183, 3)), ofdm: (198, 3), ht: (213, 3), modes: [1, 2, 5] }), None],
    limits: 267,
    kinds: 12,
    chains: 1,
    edges: 4,
    gains: 2,
    antenna: 8,
    detector: 20,
    overlap: 24,
    spurs: 48,
};
/// Of an AR9280.
pub static BOTH: Layout = Layout {
    len: 3256,
    start: 256,
    bands: [
        Some(Band { modal: 232, piers: (344, 4), cal: 1308, cck: Some((1972, 3)), ofdm: (1987, 4), ht: (2007, 4), modes: [1, 2, 5] }),
        Some(Band { modal: 128, piers: (336, 8), cal: 348, cck: None, ofdm: (1788, 8), ht: (1828, 8), modes: [0, 0, 6] }),
    ],
    limits: 2079,
    kinds: 24,
    chains: 3,
    edges: 8,
    gains: 4,
    antenna: 16,
    detector: 38,
    overlap: 46,
    spurs: 84,
};
/// Of an AR9287: 2.4 GHz, two antennas.
pub static TWO: Layout = Layout {
    len: 726,
    start: 128,
    bands: [Some(Band { modal: 96, piers: (195, 3), cal: 198, cck: Some((438, 3)), ofdm: (453, 3), ht: (468, 3), modes: [1, 2, 5] }), None],
    limits: 522,
    kinds: 12,
    chains: 2,
    edges: 4,
    gains: 4,
    antenna: 12,
    detector: 26,
    overlap: 32,
    spurs: 79,
};

pub struct Eeprom {
    b: [u8; BOTH.len],
    at: &'static Layout,
    /// Numbers have their high byte first.
    big: bool,
}

/// The transmitter's power on one channel.
#[derive(Debug, PartialEq, Eq)]
pub struct Power {
    /// How many gains its detector uses, less one, and which.
    pub count: u32,
    pub gains: [u32; 3],
    pub overlap: i32,
    /// Limits for 1, 2, 5.5 and 11 Mb/s; 6 to 24, 36, 48 and 54; MCS 0 to 7.
    pub cck: [u8; 4],
    pub ofdm: [u8; 4],
    pub ht: [u8; 8],
}

/// What the detector reads for each power, and where each gain ends.
#[derive(Debug, PartialEq, Eq)]
pub struct Detector {
    pub bounds: [i32; 4],
    pub table: [u8; 128],
}

/// The number of a frequency in the tables.
fn fbin(mhz: u32) -> u8 {
    if mhz < 4800 { (mhz - 2300) as u8 } else { ((mhz - 4800) / 5) as u8 }
}

/// The two of `list` that `at` is between.
fn around(at: i32, list: &[u8]) -> (usize, usize) {
    let last = list.len() - 1;
    if at <= list[0] as i32 {
        return (0, 0);
    }
    if at >= list[last] as i32 {
        return (last, last);
    }
    let i = (0..last).find(|&i| at < list[i + 1] as i32).unwrap_or(last - 1);
    if list[i] as i32 == at { (i, i) } else { (i, i + 1) }
}

/// The value at `x` of the line through (x0, y0) and (x1, y1).
fn line(x: i32, x0: i32, x1: i32, y0: i32, y1: i32) -> i32 {
    if x0 == x1 { y0 } else { ((x - x0) * y1 + (x1 - x) * y0) / (x1 - x0) }
}

impl Eeprom {
    /// From the words at the layout's start, and the magic number at 0. None
    /// if they are not what the card's maker writes: then no power is right.
    pub fn new(at: &'static Layout, magic: u16, words: &[u16]) -> Option<Eeprom> {
        let swap = magic == 0x5AA5;
        if !swap && magic != 0xA55A || words.len() != at.len / 2 {
            return None;
        }
        let mut e = Eeprom { b: [0; BOTH.len], at, big: false };
        for (b, &w) in e.b.chunks_mut(2).zip(words) {
            b.copy_from_slice(&if swap { w.to_be_bytes() } else { w.to_le_bytes() });
        }
        e.big = e.b[7] & 1 != 0;
        let len = (e.word(0) as usize).min(at.len) / 2;
        let sum = e.b.chunks(2).take(len).fold(0, |s, w| s ^ u16::from_le_bytes([w[0], w[1]]));
        let version = e.word(4);
        (sum == 0xFFFF && version >> 12 == 0xE && version & 0xFFF >= 1).then_some(e)
    }

    pub fn byte(&self, at: usize) -> u32 {
        self.b[at] as u32
    }

    fn word(&self, at: usize) -> u16 {
        let b = [self.b[at], self.b[at + 1]];
        if self.big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
    }

    pub fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.b[12 + i])
    }

    pub fn revision(&self) -> u16 {
        self.word(4) & 0xFFF
    }

    pub fn high_power(&self) -> bool {
        self.b[31] == 1
    }

    /// The antennas to hear with and to send with, a bit each.
    pub fn chains(&self) -> (u8, u8) {
        (self.b[18], self.b[19])
    }

    /// For which bands the card was made: 2.4 GHz, 5 GHz.
    pub fn bands(&self) -> [bool; 2] {
        [2, 1].map(|bit| self.b[6] & bit != 0)
    }

    /// Whether it may do 802.11n there.
    pub fn n(&self) -> [bool; 2] {
        [0x20, 0x10].map(|bit| self.b[6] & bit == 0)
    }

    /// How the laptop's switch for the radio is wired (rfSilent).
    pub fn switch(&self) -> u16 {
        self.word(20)
    }

    fn band(&self, mhz: u32) -> Option<&'static Band> {
        self.at.bands[(mhz > 4800) as usize].as_ref()
    }

    /// Byte `i` of the radio's values for `mhz`.
    pub fn value(&self, mhz: u32, i: usize) -> u32 {
        self.band(mhz).map_or(0, |b| self.b[b.modal + i] as u32)
    }

    pub fn long(&self, mhz: u32, i: usize) -> u32 {
        let Some(at) = self.band(mhz).map(|b| b.modal + i) else { return 0 };
        let (a, b) = (self.word(at) as u32, self.word(at + 2) as u32);
        if self.big { a << 16 | b } else { b << 16 | a }
    }

    /// Frequencies the card disturbs itself, in MHz.
    pub fn spurs(&self, mhz: u32) -> impl Iterator<Item = i32> + '_ {
        let (at, from) = (self.band(mhz).map(|b| b.modal + self.at.spurs), if mhz > 4800 { 4900 } else { 2300 });
        (0..5).filter_map(move |i| Some(self.word(at? + 4 * i))).take_while(|&s| s != 0x8000).map(move |s| s as i32 / 10 + from)
    }

    /// The power aimed at on `mhz`, from rows of a channel and `N` rates.
    fn target<const N: usize>(&self, (at, rows): (usize, usize), mhz: u32) -> [u8; N] {
        let row = |i: usize| &self.b[at + i * (N + 1)..][..N + 1];
        let n = (0..rows).take_while(|&i| i == 0 || row(i)[0] != UNUSED).count();
        let piers: [u8; 8] = core::array::from_fn(|i| row(i.min(rows - 1))[0]);
        let f = fbin(mhz) as i32;
        let (l, r) = around(f, &piers[..n]);
        core::array::from_fn(|i| line(f, row(l)[0] as i32, row(r)[0] as i32, row(l)[1 + i] as i32, row(r)[1 + i] as i32) as u8)
    }

    /// The limit of kind `mode` on `mhz` when `chains` antennas send: the
    /// lowest of all countries' that the EEPROM has, as jinxed does not know
    /// where it is.
    fn limit(&self, mode: u8, mhz: u32, chains: usize) -> i32 {
        let (f, l) = (fbin(mhz), self.at);
        let groups = self.b[l.limits..][..l.kinds].iter().enumerate().take_while(|g| *g.1 != 0).filter(|g| g.1 & 0xF == mode);
        let edges = groups.map(|(i, _)| {
            let e = &self.b[l.limits + l.kinds + 2 * l.edges * (l.chains * i + chains - 1)..][..2 * l.edges];
            let n = e.chunks(2).take_while(|e| e[0] != UNUSED).count();
            for i in 0..n {
                let (ch, power) = (e[2 * i], e[2 * i + 1]);
                if f == ch {
                    return (power & 0x3F) as i32;
                }
                if i > 0 && f < ch {
                    let before = e[2 * i - 1];
                    return if before >> 6 != 0 && e[2 * i - 2] < f { (before & 0x3F) as i32 } else { MAX_POWER };
                }
            }
            MAX_POWER
        });
        edges.min().unwrap_or(MAX_POWER)
    }

    /// The power for `mhz` with `chains` antennas sending. None if the
    /// EEPROM does not say.
    pub fn power(&self, mhz: u32, chains: usize) -> Option<Power> {
        let band = self.band(mhz)?;
        let gain = (0..self.at.chains).map(|i| self.b[band.modal + self.at.antenna + i]);
        // Signed in an AR9287's only. One that loses power is no reason to be
        // louder.
        let gain = gain.map(|g| if self.at.len == TWO.len { (g as i8).max(0) as i32 } else { g as i32 }).max()?;
        // Two antennas together are 3 dB louder.
        let top = (legal(mhz) - gain - if chains > 1 { 6 } else { 0 }).clamp(0, MAX_POWER);
        let cap = |i: usize, p: u8| (p as i32).min(top).min(self.limit(band.modes[i], mhz, chains)) as u8;
        let mask = self.value(mhz, self.at.detector);
        let mut gains = [0; 4];
        let mut count = 0;
        for g in (0..4).rev().filter(|g| mask >> g & 1 != 0).take(self.at.gains) {
            gains[count] = g;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        Some(Power {
            count: count as u32 - 1,
            gains: [gains[0], gains[1], gains[2]],
            overlap: if self.revision() >= 2 { self.value(mhz, self.at.overlap) as i32 & 0xF } else { 6 },
            cck: band.cck.map_or([0; 4], |t| self.target::<4>(t, mhz)).map(|p| cap(0, p)),
            ofdm: self.target::<4>(band.ofdm, mhz).map(|p| cap(1, p)),
            ht: self.target::<8>(band.ht, mhz).map(|p| cap(2, p)),
        })
    }

    /// The channels measured around `mhz`, and where what was measured there
    /// for antenna `chain` is.
    pub fn around(&self, mhz: u32, chain: usize) -> Option<[(i32, &[u8]); 2]> {
        let band = self.band(mhz)?;
        let (at, max) = band.piers;
        let piers = &self.b[at..at + max];
        let n = piers.iter().take_while(|p| **p != UNUSED).count();
        if n == 0 {
            return None;
        }
        let (l, r) = around(fbin(mhz) as i32, &piers[..n]);
        let size = 10 * self.at.gains;
        Some([l, r].map(|p| (piers[p] as i32, &self.b[band.cal + size * (max * chain + p)..][..size])))
    }

    /// What the temperature sensor said when the card was made.
    pub fn first_reading(&self) -> i32 {
        self.at.bands[0].as_ref().map_or(0, |b| self.b[b.cal + 10] as i32)
    }

    /// What the power detector of antenna `chain` reads for each power (in
    /// 0.5 dB steps), one gain after the other, and where each gain ends.
    /// None if the calibration makes no sense.
    pub fn detector(&self, mhz: u32, chain: usize, p: &Power) -> Option<Detector> {
        let (count, overlap) = (p.count as usize + 1, p.overlap);
        let f = fbin(mhz) as i32;
        let [(cl, dl), (cr, dr)] = self.around(mhz, chain)?;
        // The 5 powers measured with gain `g`, and the readings.
        let half = 5 * self.at.gains;
        let measured = |d: &'_ [u8], g: usize| -> ([u8; 5], [u8; 5]) {
            (core::array::from_fn(|i| d[5 * g + i]), core::array::from_fn(|i| d[half + 5 * g + i]))
        };
        let mut v = [[0i32; 64]; 4];
        let (mut low, mut high, mut size) = ([0i32; 4], [0i32; 4], [0usize; 4]);
        for g in 0..count {
            let ((pl, vl), (pr, vr)) = (measured(dl, g), measured(dr, g));
            let (min, max) = (pl[0].max(pr[0]) as i32, pl[4].min(pr[4]) as i32);
            size[g] = usize::try_from((max - min) / 2 + 1).ok().filter(|n| (2..=64).contains(n))?;
            (low[g], high[g]) = (min, max);
            let read = |power: i32, p: &[u8], v: &[u8]| {
                let (a, b) = around(power, p);
                let (a, b) = (a.min(3), b.max(1));
                line(power, p[a] as i32, p[b] as i32, v[a] as i32, v[b] as i32)
            };
            for (j, out) in v[g][..size[g]].iter_mut().enumerate() {
                let power = min + 2 * j as i32;
                *out = line(f, cl, cr, read(power, &pl, &vl), read(power, &pr, &vr)).clamp(0, 255);
            }
        }
        let mut bounds = [0; 4];
        let mut out = [0u8; 128];
        let mut k = 0;
        let mut put = |x: i32| {
            if k < 127 {
                out[k] = x.clamp(0, 255) as u8;
                k += 1;
            }
        };
        for g in 0..count {
            bounds[g] = if g + 1 == count { high[g] / 2 } else { (high[g] + low[g + 1]) / 4 }.min(MAX_POWER);
            let mut s = if g == 0 { -(low[g] / 2) } else { bounds[g - 1] - low[g] / 2 - overlap + 1 };
            let step = (v[g][1] - v[g][0]).max(1);
            while s < 0 {
                put(v[g][0] + s * step);
                s += 1;
            }
            let end = bounds[g] + overlap - low[g] / 2;
            let known = end.min(size[g] as i32);
            while s < known {
                put(v[g][s as usize]);
                s += 1;
            }
            let last = size[g] - 1;
            let step = (v[g][last] - v[g][last - 1]).max(1);
            while s <= end {
                put(v[g][last] + (s - known + 1) * step);
                s += 1;
            }
        }
        // Those not used: the small EEPROM's chips want this number.
        let rest = if self.at.gains == 2 { 58 } else { bounds[count - 1] };
        bounds[count..].fill(rest);
        if k == 0 {
            return None;
        }
        let last = out[k - 1];
        out[k..].fill(last);
        Some(Detector { bounds, table: out })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const LEN: usize = SMALL.len;
    const MODAL: usize = 52;
    const PIERS: usize = 120;
    const CAL: usize = 123;
    const CCK: usize = 183;
    const OFDM: usize = 198;
    const HT20: usize = 213;
    const LIMITS: usize = 267;

    /// An EEPROM as a maker could write it.
    pub fn words() -> [u16; 188] {
        let mut b = [0u8; LEN];
        b[0..2].copy_from_slice(&(LEN as u16).to_le_bytes());
        b[4..6].copy_from_slice(&0xE003u16.to_le_bytes());
        b[12..18].copy_from_slice(&[2, 0x15, 0x6D, 1, 2, 3]);
        (b[18], b[19]) = (1, 1);
        b[MODAL + 20] = 0b0011;
        b[MODAL + 24] = 6;
        b[MODAL + 37] = 2;
        b[MODAL + 48..MODAL + 52].copy_from_slice(&[0, 0x80, 0, 0]);
        b[PIERS..PIERS + 3].copy_from_slice(&[112, 142, 172]);
        for p in 0..3 {
            let d = &mut b[CAL + 20 * p..][..20];
            d[..5].copy_from_slice(&[20, 28, 36, 44, 50]);
            d[5..10].copy_from_slice(&[0, 8, 14, 20, 26]);
            d[10..15].copy_from_slice(&[2, 20, 40, 70, 100]);
            d[15..20].copy_from_slice(&[4, 30, 60, 90, 120]);
        }
        for (at, n) in [(CCK, 4), (OFDM, 4), (HT20, 8)] {
            for (i, ch) in [112, 172, UNUSED].into_iter().enumerate() {
                b[at + i * (n + 1)] = ch;
                b[at + i * (n + 1) + 1..][..n].fill(34 + 4 * i as u8);
            }
        }
        // A country's limit for 802.11g: 15 dBm on channel 1, then more.
        b[LIMITS] = 0x12;
        b[LIMITS + 12..LIMITS + 20].copy_from_slice(&[112, 30, 117, 60 | 0x40, 172, 32, UNUSED, 0]);
        let sum = b.chunks(2).fold(0xFFFF, |s, w| s ^ u16::from_le_bytes([w[0], w[1]]));
        b[2..4].copy_from_slice(&sum.to_le_bytes());
        core::array::from_fn(|i| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]))
    }

    #[test]
    fn power_of_a_channel() {
        let e = Eeprom::new(&SMALL, 0xA55A, &words()).unwrap();
        assert_eq!((e.mac(), e.revision(), e.chains()), ([2, 0x15, 0x6D, 1, 2, 3], 3, (1, 1)));
        let p = e.power(2412, 1).unwrap();
        assert_eq!((p.count, p.gains, p.cck, p.ofdm), (1, [1, 0, 0], [34; 4], [30; 4]));
        // Half way between the two channels measured.
        let p = e.power(2442, 1).unwrap();
        assert_eq!((p.cck, p.ofdm, p.ht), ([36; 4], [36; 4], [36; 8]));
        let p = e.detector(2442, 0, &p).unwrap();
        assert_eq!(p.bounds, [12, 13, 58, 58]);
        // It starts at 0 dBm, below what was measured, and goes up with the
        // power within a gain.
        assert!(p.table[..10].iter().all(|&x| x <= 2) && p.table[10] == 2);
        assert!(p.table[10..16].windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(e.power(2472, 1).unwrap().ofdm, [32; 4]);
    }

    #[test]
    fn one_that_is_wrong() {
        let good = words();
        assert!(Eeprom::new(&SMALL, 0xFFFF, &good).is_none());
        assert!(Eeprom::new(&SMALL, 0x5AA5, &good.map(u16::swap_bytes)).is_some());
        // Whatever it says, no panic.
        let mut x = 99u32;
        for _ in 0..20_000 {
            let mut w = good;
            for _ in 0..1 + x % 9 {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                w[2 + (x >> 9) as usize % 186] = (x >> 16) as u16;
            }
            w[2] = 0xE003;
            w[1] = 0;
            w[1] = w.iter().fold(0xFFFF, |s, w| s ^ w);
            if let Some(e) = Eeprom::new(&SMALL, 0xA55A, &w) {
                (2412..=2472).step_by(5).for_each(|f| drop(e.power(f, 1).map(|p| e.detector(f, 0, &p))));
                e.spurs(2412).for_each(drop);
            }
        }
    }
}
