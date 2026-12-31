//! What the chips of the ath9k family have in common, whether they are on USB
//! or on PCI: which registers get what for a channel, from the EEPROM. Told
//! as lists, because a register on USB has to be waited for. After Linux'
//! ath9k (ar5008_phy.c, ar9002_phy.c, ar9002_calib.c, eeprom_4k.c); the names
//! in the comments are its own.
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

use super::eeprom::{Detector, Eeprom, Power};

pub const TIMING4: u32 = 0x9920;
pub const DO_CAL: u32 = 1 << 16;
const RF_CTL3: u32 = 0x9828;

/// Registers to change: which, the bits that get a value, and the mask of
/// those (all: the register is written without being read).
pub struct Steps {
    list: [(u32, u32, u32); 64],
    n: usize,
}

impl Steps {
    pub const fn new() -> Steps {
        Steps { list: [(0, 0, 0); 64], n: 0 }
    }

    pub fn list(&self) -> &[(u32, u32, u32)] {
        &self.list[..self.n]
    }

    pub fn modify(&mut self, reg: u32, v: u32, mask: u32) {
        self.list[self.n] = (reg, v, mask);
        self.n += 1;
    }

    pub fn write(&mut self, reg: u32, v: u32) {
        self.modify(reg, v, !0);
    }

    pub fn set(&mut self, reg: u32, bits: u32) {
        self.modify(reg, bits, 0);
    }

    /// Puts `v` where the bits of `mask` are.
    pub fn field(&mut self, reg: u32, mask: u32, v: u32) {
        self.modify(reg, v << mask.trailing_zeros() & mask, mask);
    }
}

/// The channels of 5 GHz that 802.11n has, without those that only a few
/// countries allow.
pub const HIGH: [u8; 25] = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165];

pub fn mhz(channel: u8) -> u32 {
    if channel > 14 { 5000 + 5 * channel as u32 } else { 2407 + 5 * channel.clamp(1, 13) as u32 }
}

/// The channel's frequency as the correlators want it (get_delta_slope_vals):
/// mantissa and exponent.
pub fn slope(x: u32) -> (u32, u32) {
    let exp = 14 + 24 - x.max(1).ilog2();
    ((x + (1 << (24 - exp - 1))) >> (24 - exp), exp - 16)
}

/// The correction for the receiver's two halves, from their powers and
/// their product.
pub fn iq(i: u32, q: u32, product: u32) -> Option<(u32, u32)> {
    let (by_i, by_q) = ((i / 2 + q / 2) / 128, q / 64);
    if q == 0 || by_i == 0 || by_q == 0 {
        return None;
    }
    let negative = product > 0x8000_0000;
    let size = if negative { product.wrapping_neg() } else { product };
    let a = size / by_i & 0x3F;
    let b = (i / by_q) as i32 - 64;
    Some((if negative { a } else { 0x40 - a }, b.clamp(-16, 15) as u32))
}

/// The gains the power detector uses.
pub fn gains(p: &Power) -> Steps {
    let mut s = Steps::new();
    s.modify(0xA258, p.count << 14 | p.gains[0] << 16 | p.gains[1] << 18 | p.gains[2] << 20, 0x3F_C000);
    s
}

/// What it reads for each power, for the first antenna.
pub fn detector(p: &Power, d: &Detector) -> Steps {
    let mut s = Steps::new();
    s.write(0xA26C, d.bounds.iter().enumerate().fold(p.overlap as u32, |r, (i, &v)| r | (v as u32 & 0x3F) << (4 + 6 * i)));
    for (i, w) in d.table.chunks(4).enumerate() {
        s.write(0xA280 + 4 * i as u32, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    }
    s
}

/// The limit of each rate; the registers count from `-from` (in 0.5 dBm).
pub fn rates(p: &Power, from: u8) -> Steps {
    let mut s = Steps::new();
    let reg = |r: [u8; 4]| u32::from_le_bytes(r.map(|p| (p + from).min(63)));
    let (c, o, h) = (p.cck, p.ofdm, p.ht);
    s.write(0x9934, reg([o[0]; 4]));
    s.write(0x9938, reg(o));
    s.write(0xA234, reg([c[0], o[0], c[1], c[1]]));
    s.write(0xA238, reg([c[2], c[2], c[3], c[3]]));
    s.write(0xA38C, reg([h[0], h[1], h[2], h[3]]));
    s.write(0xA390, reg([h[4], h[5], h[6], h[7]]));
    s.write(0x993C, 63);
    s
}

/// set_delta_slope
pub fn correlators(s: &mut Steps, mhz: u32) {
    let x = 0x6400_0000 / mhz;
    let (man, exp) = slope(x);
    s.modify(0x9814, (man << 17) | (exp << 13 & 0x1E000), 0xFFFF_E000);
    let (man, exp) = slope(9 * x / 10);
    s.modify(0x99D0, (man << 4 & 0x7FFF0) | (exp & 0xF), 0x7FFFF);
}

/// What depends on the frequency besides the synthesizer.
pub fn spurs(e: &Eeprom, mhz: u32) -> Steps {
    let mut s = Steps::new();
    correlators(&mut s, mhz);

    // Frequencies it disturbs itself are left out (spur_mitigate).
    s.modify(0xA22C, 0, 0x40);
    let near = e.spurs(mhz).map(|s| s - mhz as i32).find(|s| (-9..10).contains(s));
    let Some(spur) = near else { return s };
    s.set(TIMING4, 0xF000_0000);
    s.write(0x994C, 0x03FF_FF28);
    let phase = (spur * 524_288 / 10) as u32 & 0xF_FFFF;
    let freq = (spur * 2048 / if mhz < 4800 { 44 } else { 40 }) as u32 & 0x3FF;
    s.write(0x99A0, 1 << 30 | freq << 20 | phase);
    s.write(0x99C0, 0);
    let bin = spur * 320;
    for (i, (pilot, chan)) in [(0x9980, 0x9998), (0x9984, 0x999C), (0xA3B0, 0x99D4), (0xA3B4, 0x99D8)].into_iter().enumerate() {
        let first = -6000 + 3000 * i as i32 + if i > 1 { 100 } else { 0 };
        let mask = (0..30).filter(|k| (first + 100 * k - bin).abs() < 100).fold(0, |m, k| m | 1 << k);
        s.write(pilot, mask);
        s.write(chan, mask);
    }
    // Two bits for each carrier near it, below 0 and above.
    let m = |i: i32| (i != 0 && (-100 * i - bin).abs() < 75) as u32;
    let p = |i: i32| (i != 0 && (100 * i - bin).abs() < 75) as u32;
    let pack = |of: &dyn Fn(i32) -> u32| (0..16).fold(0, |w, k| w << 2 | of(k));
    let odd = [16, 16, 18, 18, 20, 20, 22, 22, 24, 24, 25, 26, 27, 28, 29, 30];
    for (r, copy, v) in [
        (0x9900, 0xA3A0, pack(&|k| m(46 + k))),
        (0x9904, 0xA3A4, pack(&|k| if k == 0 { 0 } else { m(30 + k) })),
        (0x9908, 0xA3A8, pack(&|k| m(odd[k as usize]))),
        (0x990C, 0xA3AC, pack(&m)),
        (0x9988, 0xA3B8, pack(&|k| p(if k == 0 { 0 } else { 16 - k }))),
        (0x998C, 0xA3BC, pack(&|k| p(if k == 0 { 0 } else { 31 - k }))),
        (0x9990, 0xA3C0, pack(&|k| p(if k == 0 { 0 } else { 46 - k }))),
        (0x9994, 0xA3C4, pack(&|k| p(61 - k))),
    ] {
        s.write(r, v);
        s.write(copy, v);
    }
    s
}

/// What the EEPROM says of the adapter's own parts (set_board_values).
/// For the chips with the small EEPROM; `usb`: the AR9271.
pub fn board_small(e: &Eeprom, usb: bool) -> Steps {
    let mut s = Steps::new();
    let modal = |i: usize| e.value(2412, i);
    let halves = |i: usize| (modal(i) & 0xF, modal(i) >> 4);
    let rev = e.revision();
    s.write(0x9964, e.long(2412, 4));
    // Written whole, as OpenBSD's athn does: ath9k adds the bits to what the
    // tables left, which is the maker's value only if that has them all.
    s.write(0x9960, e.long(2412, 0));
    s.modify(TIMING4, (modal(22) << 5 & 0x7E0) | (modal(23) & 0x1F), 0x7FF);
    let mut attenuation = 23;
    if rev >= 3 {
        attenuation = modal(10);
        let gain = (modal(32) << 12 & 0x1F000) | (modal(31) & 0x3F) | (modal(35) << 17 & 0x3E_0000) | (modal(34) << 6 & 0xFC0);
        for r in [0xA20C, 0xB20C] {
            s.modify(r, gain, 0x3F_FFFF);
        }
    }
    for r in [0x9848, 0xA848] {
        s.modify(r, (attenuation << 7 & 0x3F80) | (modal(11) << 14 & 0x1F_C000), 0x1F_FF80);
    }
    let version = modal(37);
    if version >= 3 {
        let (one, two) = (halves(39).1, halves(41).1);
        let v = (one & 1) << 24 | (two & 3) << 25 | (two >> 2 & 3) << 27 | (one >> 1 & 1) << 29 | (one >> 2 & 1) << 30;
        s.modify(0x99AC, v, 0x7F00_0000);
        s.modify(0xA208, (one >> 3 & 1) << 13, 1 << 13);
        // Both antennas in turn: the first is the main one.
        if !usb && one & 9 == 9 {
            s.modify(0x99AC, 2 << 27 | 1 << 25, 0x1E00_7E00);
        }
    }
    // The output stages' currents.
    let all = |at: [usize; 3]| {
        let all = [halves(at[0]).0, halves(at[0]).1, halves(at[1]).0, halves(at[1]).1, halves(at[2]).0];
        match version {
            2.. => all,
            1 => [all[0], all[1], all[1], all[1], all[1]],
            _ => [all[0]; 5],
        }
    };
    let (ob, db1) = (all([25, 38, 39]), all([26, 40, 41]));
    let db2 = if version >= 1 { all([36, 42, 43]) } else { db1 };
    // Three bits each, from the highest down.
    let pack = |v: &[u32], low: u32| v.iter().fold(0, |r, v| r << 3 | v & 7) << low;
    if usb {
        s.modify(0x7828, pack(&[db1[0], ob[0], ob[1], ob[2]], 12), 0xFF_F000);
        s.modify(0x782C, pack(&db2[..1], 29), 0xE000_0000);
    } else {
        s.modify(0x7828, pack(&ob, 9) | pack(&db1[..3], 0), 0xFF_FFFF);
        s.modify(0x782C, pack(&db1[3..], 26) | pack(&db2, 11), 0xFFFF_F800);
    }
    s.field(0x9844, 0x3F80, modal(9));
    s.field(0x9850, 0xFF, modal(12));
    s.write(0x9834, modal(15) * 0x0101_0000 | modal(17) * 0x0101);
    s.field(RF_CTL3, 0xFF_0000, modal(16));
    s.field(0x9864, 0xF_F000, modal(18));
    s.field(0x99B8, 0xFF, modal(18));
    if rev >= 2 {
        s.modify(0x9824, modal(28) | modal(29) << 8, 0xFFFF);
    }
    let scale = modal(46) & 0x1F;
    if !e.high_power() && scale != 0 {
        for (r, mask) in [(0xA278, 0x210_8421), (0xA394, 0x210_8421), (0xA3DC, 0x210_8421), (0xA27C, 0x8021), (0xA398, 0x21), (0xA3E0, 0x21)] {
            s.modify(r, mask * scale, mask * 0x1F);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_for_the_correlators() {
        // Worked out by hand from the formula, for channel 1.
        let x = 0x6400_0000 / 2412;
        let (man, exp) = slope(x);
        assert_eq!(exp, 14 + 24 - 19 - 16);
        assert_eq!(man, (x + (1 << 4)) >> 5);
        assert!((1..=165).all(|c| slope(0x6400_0000 / mhz(c)).0 < 1 << 15));
    }

    #[test]
    fn halves_of_the_receiver() {
        assert_eq!(iq(0, 0, 5), None);
        assert_eq!(iq(6400, 6400, 0), Some((0x40, 0)));
        assert_eq!(iq(6400, 6400, 500u32.wrapping_neg()), Some((10, 0)));
        assert_eq!(iq(25600, 6400, 0), Some((0x40, 15)));
    }
}
