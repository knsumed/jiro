//! The EEPROM of the chips from the AR9300 on: what the maker of the card
//! wrote there. It has only what is different from a template, packed, and
//! may be in memory of the chip that can be written once ("OTP"). After
//! Linux' ath9k (ar9003_eeprom.c, eeprom.c):
//!
//! Copyright (c) 2010-2011 Atheros Communications Inc.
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

use super::eeprom::{legal, MAX_POWER, UNUSED};
use super::tables9003::EEPROMS;

pub const SIZE: usize = 1088;

/// Its last byte comes first: a piece starts at `at` and goes down, with a
/// head of 4 bytes and a sum of 2 at its end. The next one is below it.
pub struct Piece {
    pub len: usize,
    code: u8,
    template: u8,
}

/// The head of a piece, or none if nothing was written there.
pub fn head(b: [u8; 4]) -> Option<Piece> {
    if b == [0; 4] || b == [UNUSED; 4] {
        return None;
    }
    let len = (b[1] as usize) << 4 & 0x7F0 | b[2] as usize >> 4;
    Some(Piece { len, code: b[0] >> 5, template: b[0] & 0x1F | b[1] >> 2 & 0x20 })
}

/// The transmitter's power on one channel, in 0.5 dBm.
#[derive(Debug, PartialEq, Eq)]
pub struct Power {
    /// Limits for 1 to 5.5 and 11 Mb/s, long and short preamble; 6 to 24, 36,
    /// 48 and 54; the MCS in the order of `target_power_ht20`.
    pub cck: [u8; 4],
    pub ofdm: [u8; 4],
    pub ht: [u8; 14],
    /// How far each antenna's transmitter is off, the temperature that was
    /// measured at, and what each degree changes.
    pub off: [i32; 3],
    pub warmth: i32,
    pub slope: i32,
}

/// The parts for one of the two bands.
struct Band {
    modal: usize,
    piers: (usize, usize),
    cal: usize,
    ofdm: (usize, usize),
    ht: (usize, usize),
    /// Limits: kinds, their frequencies, the power; how many of each.
    limits: [usize; 3],
    kinds: usize,
    edges: usize,
    modes: [u8; 2],
}

const LOW: Band = Band { modal: 53, piers: (138, 3), cal: 141, ofdm: (197, 214), ht: (200, 226), limits: [310, 322, 370], kinds: 12, edges: 4, modes: [2, 5] };
const HIGH: Band = Band { modal: 418, piers: (503, 8), cal: 511, ofdm: (655, 679), ht: (663, 711), limits: [935, 944, 1016], kinds: 9, edges: 8, modes: [0, 6] };

fn band(mhz: u32) -> &'static Band {
    if mhz < 4800 { &LOW } else { &HIGH }
}

/// The frequency that a number in the tables is (fbin2freq).
fn frequency(bin: u8, high: bool) -> i32 {
    match bin {
        UNUSED => 0xFF,
        b if high => 4800 + 5 * b as i32,
        b => 2300 + b as i32,
    }
}

/// The value at `x` of the line through the points around it, which are in
/// no order (power_interpolate).
fn line(x: i32, points: &[(i32, i32)]) -> i32 {
    let low = points.iter().rev().filter(|p| p.0 <= x).max_by_key(|p| p.0);
    let high = points.iter().filter(|p| p.0 >= x).min_by_key(|p| p.0);
    match (low, high) {
        (Some(l), Some(h)) if l.0 != h.0 => {
            let twice = 2 * (h.1 - l.1) * (x - l.0) / (h.0 - l.0);
            l.1 + twice / 2 + twice % 2
        }
        (Some(p), _) | (_, Some(p)) => p.1,
        _ => 0,
    }
}

pub struct Eeprom {
    b: [u8; SIZE],
}

impl Default for Eeprom {
    /// What the maker's program starts from.
    fn default() -> Eeprom {
        Eeprom { b: EEPROMS[0].1 }
    }
}

impl Eeprom {
    /// Takes what is in a piece: its data, and the sum after it. False: the
    /// sum is wrong, and it changed nothing. None: it is whole, but of a kind
    /// that is not known (compress_decision).
    pub fn take(&mut self, p: &Piece, b: &[u8]) -> Option<bool> {
        let (data, sum) = b.split_at(p.len);
        if data.iter().fold(0u16, |s, &v| s.wrapping_add(v as u16)).to_le_bytes() != *sum {
            return Some(false);
        }
        match p.code {
            0 if p.len == SIZE => self.b.copy_from_slice(data),
            3 => {
                if p.template != 0 {
                    self.b = EEPROMS.iter().find(|t| t.0 == p.template)?.1;
                }
                // How far to go on, how many bytes, and these.
                let (mut at, mut rest) = (0, data);
                while let [skip, len, more @ ..] = rest {
                    let (skip, len) = (*skip as usize, *len as usize);
                    at += skip;
                    if len > more.len() || at + len > SIZE {
                        return None;
                    }
                    let (new, next) = more.split_at(len);
                    self.b[at..at + len].copy_from_slice(new);
                    (at, rest) = (at + len, next);
                }
            }
            _ => return None,
        }
        Some(true)
    }

    pub fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.b[2 + i])
    }

    /// The antennas to hear with and to send with, a bit each.
    pub fn chains(&self) -> (u8, u8) {
        (self.b[32] & 0xF, self.b[32] >> 4)
    }

    /// For which bands the card was made: 2.4 GHz, 5 GHz.
    pub fn bands(&self) -> [bool; 2] {
        [2, 1].map(|bit| self.b[33] & bit != 0)
    }

    /// Whether it may do 802.11n there.
    pub fn n(&self) -> [bool; 2] {
        [0x20, 0x10].map(|bit| self.b[33] & bit == 0)
    }

    pub fn byte(&self, at: usize) -> u32 {
        self.b[at] as u32
    }

    pub fn long(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.b[at], self.b[at + 1], self.b[at + 2], self.b[at + 3]])
    }

    /// Where the radio's values for `mhz` are.
    pub fn modal(&self, mhz: u32) -> usize {
        band(mhz).modal
    }

    /// Of a value with one place for each part of the band: 5180 MHz, the
    /// radio's values, 5785 MHz. If `known`, the first tells whether the
    /// others are there.
    pub fn along(&self, mhz: u32, at: [usize; 3], signed: bool, known: bool) -> i32 {
        let v = |i: usize| if signed { self.b[i] as i8 as i32 } else { self.b[i] as i32 };
        if mhz < 4800 || !known && v(at[0]) == 0 {
            return v(at[1]);
        }
        line(mhz as i32, &[(5180, v(at[0])), (5500, v(at[1])), (5785, v(at[2]))])
    }

    /// Frequencies the card disturbs itself, in MHz; `raw`: 0 is none.
    pub fn spur(&self, mhz: u32, i: usize) -> (u8, i32) {
        let raw = self.b[band(mhz).modal + 22 + i];
        (raw, frequency(raw, mhz > 4800))
    }

    /// The power aimed at on `mhz`: `N` rates for each of `rows` channels.
    fn target<const N: usize>(&self, (bins, at): (usize, usize), rows: usize, mhz: u32) -> [i32; N] {
        core::array::from_fn(|i| {
            let points: [(i32, i32); 8] = core::array::from_fn(|r| {
                let r = r.min(rows - 1);
                (frequency(self.b[bins + r], mhz > 4800), self.b[at + N * r + i] as i32)
            });
            line(mhz as i32, &points[..rows])
        })
    }

    /// The limit of kind `mode` on `mhz`: the lowest of all countries' that
    /// the EEPROM has, as jinxed does not know where it is.
    fn limit(&self, mode: u8, mhz: u32) -> i32 {
        let (l, f) = (band(mhz), mhz as i32);
        let [kinds, bins, powers] = l.limits;
        let groups = self.b[kinds..][..l.kinds].iter().enumerate().take_while(|g| *g.1 != 0).filter(|g| g.1 & 0xF == mode);
        let edges = groups.map(|(g, _)| {
            let (bins, powers) = (&self.b[bins + g * l.edges..][..l.edges], &self.b[powers + g * l.edges..][..l.edges]);
            let at = |i: usize| frequency(bins[i], mhz > 4800);
            for i in (0..l.edges).take_while(|&i| bins[i] != UNUSED) {
                if at(i) == f {
                    return (powers[i] & 0x3F) as i32;
                }
                if i > 0 && f < at(i) {
                    let before = powers[i - 1];
                    return if before >> 6 != 0 && at(i - 1) < f { (before & 0x3F) as i32 } else { MAX_POWER };
                }
            }
            MAX_POWER
        });
        // Early cards have 0 where they mean no limit.
        edges.map(|p| if p == 0 && mhz < 4800 { 60 } else { p }).min().unwrap_or(MAX_POWER)
    }

    /// The power for `mhz` with `chains` antennas sending.
    pub fn power(&self, mhz: u32, chains: u32) -> Power {
        let (b, low) = (band(mhz), mhz < 4800);
        let gain = (self.b[b.modal + 46] as i8 as i32).max(0);
        // Two antennas together are 3 dB louder, three 5 dB.
        let more = [0, 0, 6, 10][chains.min(3) as usize];
        let top = (legal(mhz) - gain - more).clamp(0, MAX_POWER);
        let cap = |mode: u8| {
            let most = top.min(self.limit(mode, mhz));
            move |p: i32| p.clamp(0, most) as u8
        };
        let rows = if low { 3 } else { 8 };
        let measured = |chain: usize, what: usize| {
            let (piers, n) = b.piers;
            let mut points = [(0, 0); 8];
            let mut k = 0;
            for i in 0..n {
                let (f, v) = (frequency(self.b[piers + i], !low), self.b[b.cal + 6 * (n * chain + i) + what]);
                if (f - mhz as i32).abs() < 1000 {
                    points[k] = (f, if what == 0 { v as i8 as i32 } else { v as i32 });
                    k += 1;
                }
            }
            line(mhz as i32, &points[..k])
        };
        let slope = if !low && self.b[43] & 0x20 != 0 {
            let points: [(i32, i32); 8] = core::array::from_fn(|i| (4800 + 5 * self.b[503 + i] as i32, self.b[128 + i] as i8 as i32));
            line(mhz as i32, &points)
        } else {
            self.along(mhz, [489, b.modal + 20, 490], true, false)
        };
        Power {
            cck: if low { self.target::<4>((195, 206), 2, mhz).map(cap(1)) } else { [0; 4] },
            ofdm: self.target::<4>(b.ofdm, rows, mhz).map(cap(b.modes[0])),
            ht: self.target::<14>(b.ht, rows, mhz).map(cap(b.modes[1])),
            off: core::array::from_fn(|chain| measured(chain, 0)),
            warmth: measured(0, 2),
            slope,
        }
    }
}
