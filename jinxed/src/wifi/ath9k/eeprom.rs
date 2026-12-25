//! The 4 KiB EEPROM of an AR9271: what its maker measured of its transmitter
//! and wrote there, and the power tables made from it. After Linux' ath9k
//! (eeprom.c, eeprom_4k.c):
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

/// Bytes read, and where they start, in 16-bit words.
pub const LEN: usize = 376;
pub const START: u32 = 64;
/// Where the parts are: the radio's values, then the calibration.
const MODAL: usize = 52;
const PIERS: usize = MODAL + 68;
const CAL: usize = PIERS + 3;
const CCK: usize = CAL + 3 * 20;
const OFDM: usize = CCK + 3 * 5;
const HT20: usize = OFDM + 3 * 5;
const LIMITS: usize = HT20 + 2 * 3 * 9;
const UNUSED: u8 = 0xFF;
/// The most power the tables can say, and the most jinxed asks for, in
/// 0.5 dBm: 20 dBm with the antenna, the limit for 2.4 GHz in Europe and
/// below the one of most other countries.
const MAX_POWER: i32 = 63;
const LEGAL: i32 = 40;

pub struct Eeprom {
    b: [u8; LEN],
    /// Numbers have their high byte first.
    big: bool,
}

/// For the transmitter's power control on one channel.
#[derive(Debug, PartialEq, Eq)]
pub struct Power {
    /// How many gains it uses, less one, and which.
    pub count: u32,
    pub gains: [u32; 2],
    pub overlap: i32,
    pub bounds: [i32; 4],
    pub table: [u8; 128],
    /// Limits for 1, 2, 5.5 and 11 Mb/s; 6 to 24, 36, 48 and 54; MCS 0 to 7.
    pub cck: [u8; 4],
    pub ofdm: [u8; 4],
    pub ht: [u8; 8],
}

fn fbin(mhz: u32) -> u8 {
    (mhz - 2300) as u8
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
    /// From the words at `START`, and the magic number at 0. None if they are
    /// not what an AR9271's maker writes: then no power is right.
    pub fn new(magic: u16, words: &[u16; LEN / 2]) -> Option<Eeprom> {
        let swap = magic == 0x5AA5;
        if !swap && magic != 0xA55A {
            return None;
        }
        let mut e = Eeprom { b: [0; LEN], big: false };
        for (b, &w) in e.b.chunks_mut(2).zip(words) {
            b.copy_from_slice(&if swap { w.to_be_bytes() } else { w.to_le_bytes() });
        }
        e.big = e.b[7] & 1 != 0;
        let len = (e.word(0) as usize).min(LEN) / 2;
        let sum = e.b.chunks(2).take(len).fold(0, |s, w| s ^ u16::from_le_bytes([w[0], w[1]]));
        let version = e.word(4);
        (sum == 0xFFFF && version >> 12 == 0xE && version & 0xFFF >= 1).then_some(e)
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

    pub fn chains(&self) -> (u8, u8) {
        (self.b[18], self.b[19])
    }

    /// Byte `i` of the radio's values, and the two halves of one.
    pub fn modal(&self, i: usize) -> u32 {
        self.b[MODAL + i] as u32
    }

    pub fn halves(&self, i: usize) -> (u32, u32) {
        (self.modal(i) & 0xF, self.modal(i) >> 4)
    }

    pub fn modal_long(&self, i: usize) -> u32 {
        let (a, b) = (self.word(MODAL + i) as u32, self.word(MODAL + i + 2) as u32);
        if self.big { a << 16 | b } else { b << 16 | a }
    }

    /// Frequencies the adapter disturbs itself, in MHz.
    pub fn spurs(&self) -> impl Iterator<Item = i32> + '_ {
        (0..5).map(|i| self.word(MODAL + 48 + 4 * i)).take_while(|&s| s != 0x8000).map(|s| s as i32 / 10 + 2300)
    }

    /// The power aimed at on `mhz`, from 3 rows of a channel and `N` rates.
    fn target<const N: usize>(&self, at: usize, mhz: u32) -> [u8; N] {
        let row = |i: usize| &self.b[at + i * (N + 1)..][..N + 1];
        let n = (0..3).take_while(|&i| i == 0 || row(i)[0] != UNUSED).count();
        let piers: [u8; 3] = core::array::from_fn(|i| row(i)[0]);
        let f = fbin(mhz) as i32;
        let (l, r) = around(f, &piers[..n]);
        core::array::from_fn(|i| line(f, row(l)[0] as i32, row(r)[0] as i32, row(l)[1 + i] as i32, row(r)[1 + i] as i32) as u8)
    }

    /// The limit of kind `mode` (1: 802.11b, 2: g, 5: n) on `mhz`: the lowest
    /// of all countries' that the EEPROM has, as jinxed does not know where
    /// it is.
    fn limit(&self, mode: u8, mhz: u32) -> i32 {
        let f = fbin(mhz);
        let groups = self.b[LIMITS..LIMITS + 12].iter().enumerate().take_while(|g| *g.1 != 0).filter(|g| g.1 & 0xF == mode);
        let edges = groups.map(|(i, _)| {
            let e = &self.b[LIMITS + 12 + 8 * i..][..8];
            let n = e.chunks(2).take_while(|e| e[0] != UNUSED).count();
            for i in 0..n {
                let (ch, power) = (e[2 * i], e[2 * i + 1]);
                if f == ch {
                    return (power & 0x3F) as i32;
                }
                if i > 0 && f < ch {
                    let before = e[2 * i - 1];
                    return if before >> 6 != 0 { (before & 0x3F) as i32 } else { MAX_POWER };
                }
            }
            MAX_POWER
        });
        edges.min().unwrap_or(MAX_POWER)
    }

    /// The power tables for `mhz`. None if the calibration makes no sense.
    pub fn power(&self, mhz: u32) -> Option<Power> {
        let top = (LEGAL - self.modal(8) as i32).clamp(0, MAX_POWER);
        let cap = |mode, p: u8| (p as i32).min(top).min(self.limit(mode, mhz)) as u8;
        let mask = self.modal(20);
        let mut gains = [0; 2];
        let mut count = 0;
        for g in (0..4).rev().filter(|g| mask >> g & 1 != 0).take(2) {
            gains[count] = g;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        let overlap = if self.revision() >= 2 { self.modal(24) as i32 & 0xF } else { 6 };
        let (bounds, table) = self.detector(mhz, count, overlap)?;
        Some(Power {
            count: count as u32 - 1,
            gains,
            overlap,
            bounds,
            table,
            cck: self.target::<4>(CCK, mhz).map(|p| cap(1, p)),
            ofdm: self.target::<4>(OFDM, mhz).map(|p| cap(2, p)),
            ht: self.target::<8>(HT20, mhz).map(|p| cap(5, p)),
        })
    }

    /// What the transmitter's power detector reads for each power (in 0.5 dB
    /// steps), one gain after the other, and where each gain ends.
    fn detector(&self, mhz: u32, count: usize, overlap: i32) -> Option<([i32; 4], [u8; 128])> {
        let piers = &self.b[PIERS..PIERS + 3];
        let n = piers.iter().take_while(|p| **p != UNUSED).count();
        if n == 0 {
            return None;
        }
        let f = fbin(mhz) as i32;
        let (l, r) = around(f, &piers[..n]);
        // The 5 powers measured with gain `g` near pier `p`, and the readings.
        let measured = |p: usize, g: usize| {
            let d = &self.b[CAL + 20 * p..][..20];
            (&d[5 * g..5 * g + 5], &d[10 + 5 * g..10 + 5 * g + 5])
        };
        let mut v = [[0i32; 64]; 2];
        let (mut low, mut size) = ([0i32; 2], [0usize; 2]);
        for g in 0..count {
            let ((pl, vl), (pr, vr)) = (measured(l, g), measured(r, g));
            let (min, max) = (pl[0].max(pr[0]) as i32, pl[4].min(pr[4]) as i32);
            size[g] = usize::try_from((max - min) / 2 + 1).ok().filter(|n| (2..=64).contains(n))?;
            low[g] = min;
            let read = |power: i32, p: &[u8], v: &[u8]| {
                let (a, b) = around(power, p);
                let (a, b) = (a.min(3), b.max(1));
                line(power, p[a] as i32, p[b] as i32, v[a] as i32, v[b] as i32)
            };
            for (j, out) in v[g][..size[g]].iter_mut().enumerate() {
                let power = min + 2 * j as i32;
                *out = line(f, piers[l] as i32, piers[r] as i32, read(power, pl, vl), read(power, pr, vr)).clamp(0, 255);
            }
        }
        let mut bounds = [58; 4];
        let mut out = [0u8; 128];
        let mut k = 0;
        let mut put = |x: i32| {
            if k < 127 {
                out[k] = x.clamp(0, 255) as u8;
                k += 1;
            }
        };
        for g in 0..count {
            let max = low[g] + 2 * (size[g] as i32 - 1);
            bounds[g] = if g + 1 == count { max / 2 } else { (max + low[g + 1]) / 4 }.min(MAX_POWER);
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
        if k == 0 {
            return None;
        }
        let last = out[k - 1];
        out[k..].fill(last);
        Some((bounds, out))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// An EEPROM as a maker could write it.
    pub fn words() -> [u16; LEN / 2] {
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
        let e = Eeprom::new(0xA55A, &words()).unwrap();
        assert_eq!((e.mac(), e.revision(), e.chains()), ([2, 0x15, 0x6D, 1, 2, 3], 3, (1, 1)));
        let p = e.power(2412).unwrap();
        assert_eq!((p.count, p.gains, p.cck, p.ofdm), (1, [1, 0], [34; 4], [30; 4]));
        // Half way between the two channels measured.
        let p = e.power(2442).unwrap();
        assert_eq!((p.cck, p.ofdm, p.ht), ([36; 4], [36; 4], [36; 8]));
        assert_eq!(p.bounds, [12, 13, 58, 58]);
        // It starts at 0 dBm, below what was measured, and goes up with the
        // power within a gain.
        assert!(p.table[..10].iter().all(|&x| x <= 2) && p.table[10] == 2);
        assert!(p.table[10..16].windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(e.power(2472).unwrap().ofdm, [32; 4]);
    }

    #[test]
    fn one_that_is_wrong() {
        let good = words();
        assert!(Eeprom::new(0xFFFF, &good).is_none());
        assert!(Eeprom::new(0x5AA5, &good.map(u16::swap_bytes)).is_some());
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
            if let Some(e) = Eeprom::new(0xA55A, &w) {
                (2412..=2472).step_by(5).for_each(|f| drop(e.power(f)));
                e.spurs().for_each(drop);
            }
        }
    }
}
