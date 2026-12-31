//! The radio of the AR9300 (and AR9380), AR9580, AR9485, AR9462 and AR9565:
//! its registers after a reset, its channel and power, and its calibrations.
//! Channels 20 MHz wide. After Linux' ath9k (hw.c, ar9003_hw.c,
//! ar9003_phy.c, ar9003_calib.c, ar9003_eeprom.c, calib.c); the names in the
//! comments are its own.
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

use super::super::Mac;
use super::common::slope;
use super::eeprom9003::{head, Eeprom, Power, SIZE};
use super::mac::{self, End, Noise, Switch};
use super::pci::{Card, Facts};
use super::tables::Table;
use super::tables9002::Two;
use super::tables9003::*;
use crate::device::Regs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ar9300,
    Ar9580,
    Ar9485,
    Ar9462,
    Ar9565,
}
use Kind::*;

const ACTIVE: u32 = 0xA20C;
const RX_DELAY: u32 = 0xA254;
const AGC: u32 = 0xA2C4;
const AGC_CAL: u32 = 1;
const LEAK: u32 = 0xA2D8;
const TIMING4: u32 = 0x980C;
const DO_CAL: u32 = 1 << 16;
const IQ_CORRECTION: u32 = 0x98DC;
/// The next antenna's registers of the radio are this much further, and the
/// analog half's.
const NEXT: u32 = 0x1000;
const NEXT_ANALOG: u32 = 0x400;

pub struct Chip {
    kind: Kind,
    set: &'static Set,
    eeprom: Eeprom,
    pub switch: Option<Switch>,
    /// The antennas to send and to hear with, a bit each, and those the chip
    /// has.
    tx: u8,
    rx: u8,
    all: u8,
    /// What the temperature sensor of an AR9462 is off.
    sensor: u32,
    noise: Noise,
    iq: bool,
    long_at: u64,
}

fn chains(mask: u8) -> impl Iterator<Item = usize> {
    (0..3).filter(move |i| mask >> i & 1 != 0)
}

impl Chip {
    /// Reads what the card is, from a chip that is awake. None: told to `c`.
    pub async fn new<R: Regs>(c: &Card<R>, kind: Kind, revision: u32) -> Option<Chip> {
        let set = match (kind, revision) {
            (Ar9300, _) => &SET_9300,
            (Ar9580, _) => &SET_9580,
            (Ar9485, _) => &SET_9485,
            (Ar9462, 2) => &SET_9462,
            (Ar9462, _) => &SET_9462_21,
            (Ar9565, 0..2) => &SET_9565,
            (Ar9565, _) => &SET_9565_11,
        };
        let Some(eeprom) = eeprom(c, kind).await else {
            c.fail("its EEPROM is not readable");
            return None;
        };
        let both = !matches!(kind, Ar9485 | Ar9565);
        if eeprom.bands() == [false; 2] || !both && !eeprom.bands()[0] {
            c.fail("its EEPROM has no band");
            return None;
        }
        let gains = eeprom.byte(48) as usize;
        if gains & 0xF > 3 || set.tx.get(gains >> 4).is_none_or(|t| t.is_none()) {
            c.fail("its EEPROM is of a kind that is not known");
            return None;
        }
        let all = match kind {
            Ar9300 | Ar9580 => 7,
            Ar9462 => 3,
            _ => 1,
        };
        // Those with Bluetooth may have it on any pin.
        let (mask, pins) = match kind {
            Ar9300 | Ar9580 => (7, 17),
            Ar9485 => (7, 11),
            _ => (0x3F, 14),
        };
        let switch = match Switch::new(eeprom.byte(35) as u16, mask, pins, (0x404C, 0), [0x4050, 0x4058, 0x405C, 0x4064, 0xA360]) {
            Ok(s) => s,
            Err(why) => {
                c.fail(why);
                return None;
            }
        };
        let some = |m: u8| if m & all == 0 { all } else { m & all };
        let (rx, tx) = eeprom.chains();
        let sensor = if kind == Ar9462 { burnt(c, 1).await.unwrap_or(0) } else { 0 };
        Some(Chip { kind, set, eeprom, switch, tx: some(tx), rx: some(rx), all, sensor, noise: Noise::new(AGC, 0x9E1C), iq: false, long_at: 0 })
    }

    pub fn facts(&self) -> Facts {
        let e = &self.eeprom;
        let high = e.bands()[1] && !matches!(self.kind, Ar9485 | Ar9565);
        Facts { mac: e.mac(), bands: [e.bands()[0], high], n: e.n(), streams: self.rx.count_ones() as usize }
    }

    fn soc(&self) -> bool {
        matches!(self.kind, Ar9300 | Ar9580)
    }

    /// The antennas for a frame at a rate of one stream: all three together
    /// may be more than the card's supply can give (txchainmask_reduction).
    pub fn sends(&self, high: bool) -> u8 {
        if high && self.tx == 7 && self.weak() { 3 } else { self.tx }
    }

    fn weak(&self) -> bool {
        self.eeprom.byte(43) & 8 != 0
    }

    /// A reset, and all registers again, for `mhz` (ath9k_hw_reset).
    pub async fn reset<R: Regs>(&mut self, c: &Card<R>, mhz: u32, own: &Mac, short_slot: bool) -> End {
        let high = mhz > 4800;
        if !mac::awake(c).await {
            return End::Broken;
        }
        c.write(ACTIVE, 0);
        let busy = c.read(0x840) != 0 || c.read(8) & 0xC != 0;
        if !mac::reset(c, busy).await || !mac::awake(c).await {
            return End::Broken;
        }
        self.clocks(c).await;
        c.set(0x405C, 1 << 17);
        self.load_all(c, high).await;
        if let Some(s) = &self.switch {
            s.connect(c);
        }

        // override_ini
        c.set(0x8048, mac::DEAF);
        c.modify(0x8344, 0x2_0088, 0x40);
        if !self.soc() && self.kind != Ar9485 {
            c.write(0x2002C, 3);
        }
        // Channels of 20 MHz (set_channel_regs), and the antennas.
        c.modify(0xA204, 0x2C0, 0x400);
        c.write(0x8318, 0);
        c.write(0x64, 25 << 16);
        c.write(0x6C, 0xF << 16);
        self.ears(c);
        self.power(c, mhz);

        c.write(0xA208, if high { 0x104 } else { 4 });
        c.field(0x8060, 0xFFFF_0000, 0xC7FF);
        let x = 0x6400_0000 / mhz;
        let (man, exp) = slope(x);
        c.modify(0x9808, man << 17 | exp << 13 & 0x1_E000, 0xFFFF_E000);
        let (man, exp) = slope(9 * x / 10);
        c.modify(0x9C14, man << 4 & 0x7_FFF0 | exp & 0xF, 0x7_FFFF);
        if self.kind != Ar9565 {
            self.spurs_old(c, mhz);
        }
        self.spurs(c, mhz);
        self.board(c, mhz).await;
        mac::station(c, own);
        self.synth(c, mhz);

        mac::queue(c);
        mac::quiet(c);
        for r in [0x40D4, 0x40C8, 0x40C4, 0x40CC] {
            c.write(r, 0);
        }
        c.set(0x8120, 0x1000_0004);
        self.times(c, high, short_slot);
        // The station numbers its frames.
        c.set(mac::STA_ID1, 1 << 29);
        mac::memory(c, false);
        c.write(0x4088, 8);
        c.write(0x2C, 2000 << 16 | 500);
        c.write(ACTIVE, 1);
        c.pause((c.read(RX_DELAY) & 0x3FFF) / 10 + 100).await;
        if !self.calibrate_first(c, high).await {
            c.note.set("the calibration did not end (a noisy place?)");
            return End::Noisy;
        }
        c.write(0x1F04, 3);
        self.noise.first(c, self.rx, self.limits(high).2).await;
        // It says when the receiver hangs, but does not reset by itself.
        c.modify(0xA7C8, 4, 6);
        c.write(0xA7C4, 0xFFFF_0001 | (100 * 25 / 74) << 2);
        self.long_at = c.now() + 1000;
        End::Works
    }

    pub fn times<R: Regs>(&self, c: &Card<R>, high: bool, short_slot: bool) {
        mac::times(c, 44, high, short_slot);
        let eifs = c.read(0x10B0) / 44;
        c.write(0x10B0, eifs * 44 & 0xFFFF);
        c.modify(0x801C, 43, 0x7F);
    }

    /// init_pll
    async fn clocks<R: Regs>(&self, c: &Card<R>) {
        if self.kind == Ar9485 || self.kind == Ar9565 {
            c.set(0x16184, 1 << 16);
            c.modify(0x16184, 0x40 << 19 | 4 << 26, 0x3FF8_0000);
            c.modify(0x16180, 5 << 27 | 0x58 << 18, !0);
            c.modify(0x16184, 1 << 13 | 1 << 30 | 1 << 18, 0xE000);
            c.field(0x16188, 0x3F80_0000, 6);
            c.clear(0x16184, 1 << 16);
            c.pause(1000).await;
        }
        c.write(0x7014, if self.kind == Ar9565 { 0x4_142C } else { 0x142C });
        c.pause(if self.kind == Ar9485 { 1100 } else { 100 }).await;
        c.write(0x7048, 2);
    }

    /// set_chain_masks
    fn ears<R: Regs>(&self, c: &Card<R>) {
        if self.tx == 5 || self.rx == 5 {
            c.set(0xA34C, 0x40);
        }
        c.write(0xA2A0, self.rx as u32);
        c.write(0xA2C0, self.rx as u32);
        c.write(0x832C, if self.tx == 7 && self.weak() { 3 } else { self.tx as u32 });
    }

    /// process_ini
    async fn load_all<R: Regs>(&self, c: &Card<R>, high: bool) {
        let one = |t: &Table| t.iter().for_each(|&(r, v)| c.write(r, v));
        let two = |t: &Two| t.iter().for_each(|&(r, five, low)| c.write(r, if high { five } else { low }));
        self.set.first.iter().for_each(|t| one(t));
        self.set.post.iter().for_each(|t| two(t));
        if self.soc() {
            // doubler_fix
            let all = [0x16104, 0x16504, 0x16904];
            all.iter().for_each(|&r| c.set(r, 12));
            c.pause(200).await;
            all.iter().for_each(|&r| c.clear(r, 4));
            c.pause(1).await;
            all.iter().for_each(|&r| c.set(r, 4));
            c.pause(200).await;
            c.field(0x160AC, 0x78_0000, 0xF);
            all.iter().for_each(|&r| c.clear(r, 12));
        }
        let gains = self.eeprom.byte(48) as usize;
        self.set.rx[gains & 3].iter().for_each(|t| one(t));
        self.set.rx_post[gains & 3].iter().for_each(|t| two(t));
        if let Some(t) = self.set.tx[gains >> 4 & 7] {
            two(t);
        }
        if high {
            one(self.set.fast);
        }
    }

    /// set_txpower
    fn power<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let Power { cck: k, ofdm: o, ht: h, off, warmth, slope } = self.eeprom.power(mhz, self.tx.count_ones());
        let low = mhz < 4800;
        c.write(0xA458, 0);
        for (i, v) in [
            (0, [o[0]; 4]),
            (1, o),
            (2, [k[0], 0, k[0], k[0]]),
            (3, [k[0], k[1], k[2], k[3]]),
            (8, [k[0], o[0], k[0], o[0]]),
            (4, [h[0], h[1], h[2], h[3]]),
            (5, [h[4], h[5], h[6], h[7]]),
            (9, [h[8], h[9], h[10], h[11]]),
            (10, [h[12], h[13], 0, 0]),
            (6, [0; 4]),
            (7, [0; 4]),
            (11, [0; 4]),
        ] {
            c.write(0xA3C0 + 4 * i, u32::from_le_bytes(v));
        }
        // calibration_apply
        for i in chains(self.tx | 1) {
            let off_i = NEXT * i as u32;
            // The sign goes on into the bits above, as with ath9k.
            c.modify(0xA420 + off_i, (off[i] as u32) << 16, 0xFF_0000);
            c.field(0xA40C + off_i, 0x300_0000, 3);
        }
        c.field(0xA440, 0xFF, slope as u32);
        if self.kind == Ar9462 {
            c.field(0xB440, 0xFF, slope as u32);
        }
        c.field(0xA43C, 0xFF, warmth as u32);
        let answer = if low { k[0] } else { o[0] } as u32;
        c.write(0x80E8, 0x3F3F_0000 | answer << 8 | answer);
        c.write(0xA3F0, 0);
    }

    /// Frequencies the card disturbs itself are left out, for 802.11b
    /// (spur_mitigate_mrc_cck).
    fn spurs_old<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let e = &self.eeprom;
        let (list, range) = match self.kind {
            Ar9485 if e.spur(mhz, 0).0 == 0 => return,
            Ar9485 => (core::array::from_fn(|i| e.spur(mhz, i).1), 10),
            Ar9462 => ([2440, 2464, 0, 0, 0], 5),
            _ => ([2420, 2440, 2464, 2480, 0], 10),
        };
        let off = list.iter().map(|s| s - mhz as i32).find(|o| o.abs() < range);
        c.field(AGC, 0x3C0, if off.is_some() { 7 } else { 5 });
        if off.is_some() {
            c.field(0x9FCC, 0x1FE, 0x7F);
            c.field(0x9FCC, 0x6000_0000, 2);
        }
        c.field(0x9FCC, 1, off.is_some() as u32);
        c.field(0x9FCC, 0x1FFF_FE00, off.map_or(0, |o| (o << 19) / 11) as u32 & 0xF_FFFF);
    }

    /// The same for the other rates (spur_mitigate_ofdm).
    fn spurs<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let e = &self.eeprom;
        if e.spur(mhz, 0).0 == 0 {
            return;
        }
        c.clear(TIMING4, 0xF000_0000);
        c.write(0x9818, 0);
        c.clear(0x982C, 1 << 28);
        c.clear(0x981C, 0x7FE_0100);
        c.clear(0x9C0C, 0xFFF);
        c.clear(0x9C10, 0xFFF);
        c.clear(0xA220, 0x1_FFFF);
        let off = |i: usize| e.spur(mhz, i).1 - mhz as i32;
        let Some(i) = (0..5).take_while(|&i| e.spur(mhz, i).0 != 0).find(|&i| off(i).abs() < 10) else { return };
        let carrier = |o: i32| ((o << 4) / 5 - (o < 0 && (o << 4) / 5 != 0) as i32) as u32 & 0x7F;
        let (o, at) = (off(i), carrier(off(i)));
        let both = if self.kind == Ar9565 && mhz == 2437 { 1 << 30 } else { 3 << 30 };
        c.write(0x9818, both | ((o << 9) / 11) as u32 % 0x400 << 20 | ((o << 18) / 5) as u32 & 0xF_FFFF);
        c.set(TIMING4, 0xF000_0000);
        c.modify(0x981C, 34 | 0x3FE_0100 | 1 << 26, 0xFF);
        c.modify(0x9C0C, at << 5 | 0xC, 0xFFF);
        c.modify(0x9C10, at << 5 | 0xC, 0xFFF);
        c.modify(0xA220, at << 10 | 0xA0, 0x1_FFFF);
        if self.kind == Ar9565 && i < 4 && off(i + 1).abs() < 10 {
            let at = carrier(off(i + 1));
            c.modify(0x9C0C, at << 17 | 0xE << 12, 0xFF_F000);
            c.modify(0x9C10, at << 17 | 0xE << 12, 0xFF_F000);
            c.modify(0xA224, at << 10 | 0xA0, 0x1_FFFF);
        }
    }

    /// What the EEPROM says of the card's own parts (set_board_values).
    async fn board<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let (e, low, m) = (&self.eeprom, mhz < 4800, self.eeprom.modal(mhz));
        let v = |i: usize| e.byte(m + i);
        let (feature, misc) = (e.byte(42), e.byte(43));
        // When the output stage goes on, and its current.
        if feature & 0x80 != 0 && self.soc() {
            c.field(0xA264, if low { 0xFF00 } else { 0xFF }, v(51));
        }
        match self.kind {
            Ar9485 => c.field(0x16284, 0xF000, v(42)),
            Ar9462 | Ar9565 => c.field(0x1628C, 0x300, v(42)),
            _ => {
                c.field(0x16288, 0x300, v(42));
                c.field(0x16290, 3, v(42) >> 2);
                c.set(0x16290, 4);
            }
        }

        // The antenna switches (ant_ctrl_apply).
        if self.kind == Ar9485 && e.byte(48) & 0xF == 0 {
            c.set(0x4050, 3 << 18);
            c.field(0x406C, 0xF_8000, 1);
        }
        if matches!(self.kind, Ar9462 | Ar9565) {
            c.field(0xA288, 0xFF_FFFF, e.long(m));
            c.field(0x20044, 0xFFF0, e.long(m + 61) & 0xFFFF);
            c.set(0x20044, 1);
        } else {
            c.field(0xA288, 0xFFFF, e.long(m));
        }
        c.field(0xA28C, 0xFF_FFFF, e.long(m + 4));
        // An AR9462 that hears with its second antenna only needs the first
        // one's registers too.
        let other = self.kind == Ar9462 && self.rx == 2;
        for i in chains(self.rx | self.tx | other as u8) {
            let from = if i == 0 && other && (self.rx | self.tx) & 1 == 0 { 1 } else { i };
            c.field(0xA284 + NEXT * i as u32, 0xFFF, e.long(m + 8 + 2 * from));
        }
        if matches!(self.kind, Ar9485 | Ar9565) {
            // The EEPROM of an AR9565 says it wrong.
            let d = if self.kind == Ar9565 { 0xC9 } else { e.byte(124) };
            let mut both = d >> 6 & 1;
            if self.kind == Ar9565 {
                both = 0;
                c.clear(0x9E28, 1 << 23);
                c.clear(0x1A64, 1 << 15);
            }
            // Two antennas compared: the first is the main one.
            let which = if d >> 6 == 3 { 2 << 27 | 1 << 25 } else { (d & 0x3F) << 25 };
            c.modify(0x9E28, which | both << 24, 0x7F00_0000);
            c.field(0x9FC0, 0x2000, d >> 7);
        }

        // Currents of the synthesizer and of the first amplifiers.
        if misc & 1 != 0 {
            let fives = |from: u32| (from..32).step_by(3).fold(0, |r, b| r | 5 << b);
            c.modify(0x160C0, fives(6) & 0xFF_FFC0, 0xFF_FFC0);
            c.modify(0x160C4, fives(5), 0xFFFF_FFE0);
            c.modify(0x160CC, fives(23), 0xFF80_0000);
        }
        if misc & 0x40 != 0 && self.soc() {
            for i in 0..3 {
                c.field(0x1610C + NEXT_ANALOG * i, 0xC000_0000, v(63) >> (2 * i));
            }
        }
        // atten_apply
        for i in chains(self.tx | other as u8) {
            let from = if i == 0 && other && self.tx & 1 == 0 { 1 } else { i };
            let at = |modal: usize, low: usize| e.along(mhz, [low + from, m + modal + from, low + 6 + from], false, false) as u32;
            c.field(0x9E18 + NEXT * i as u32, 0x3F, at(14, 491));
            c.field(0x9E18 + NEXT * i as u32, 0x1_F000, at(17, 494));
        }
        if misc & 0x10 != 0 && self.soc() {
            c.field(0x9E14, 0x3C0_0000, e.along(mhz, [136, m + 41, 137], true, true) as u32);
        }
        self.regulator(c, feature & 0x10 != 0).await;
        if feature & 0x40 != 0 {
            let r = match self.kind {
                Ar9300 | Ar9580 => 0x16294,
                Ar9485 => 0x16290,
                _ => 0x16298,
            };
            c.field(r, 0x7F00_0000, e.byte(40));
            c.field(r, 0xFE_0000, e.byte(40));
        }
        if e.byte(127) & if low { 4 } else { 8 } != 0 {
            for i in chains(self.tx) {
                c.field(0x9E20 + NEXT * i as u32, 0x1FF, v(27 + i) as i8 as u32);
            }
        }
        c.modify(0xA264, v(49) * 0x101_0000, 0xFFFF_0000);
        // Which antenna's temperature sensor.
        let which = (misc >> 1 & 3) as usize;
        for i in chains(self.all) {
            let on = (which != 0) as u32 * 2 | (which == i + 1) as u32;
            c.field(0x1610C + NEXT_ANALOG * i as u32, 0x3000_0000, on);
        }
        if self.sensor & 0xFFFF != 0 {
            c.modify(0xA450, self.sensor & 0xFF | ((self.sensor >> 8 & 0xFF) + 256) << 8, 0x1_FFFF);
        }
    }

    /// internal_regulator_apply
    async fn regulator<R: Regs>(&self, c: &Card<R>, on: bool) {
        const ONE: u32 = 0x16C40;
        const TWO: u32 = 0x16C44;
        let word = self.eeprom.long(49);
        match (self.kind, on) {
            (Ar9485, true) => {
                let steps: [(u32, u32, u32); 4] = [
                    (TWO, 0, 1 << 21),
                    (ONE, 5 << 1 | 7 << 4 | 2 << 8 | 2 << 14 | 6 << 17 | 1 << 20 | 3 << 24 | 1 << 28, !0),
                    (TWO, 4 << 26, 0xFFC0_0000),
                    (TWO, 1 << 21, 1 << 21),
                ];
                for (r, v, mask) in steps {
                    let v = c.read(r) & !mask | v;
                    if !self.sure(c, r, v).await {
                        return;
                    }
                }
            }
            (Ar9485, false) => {
                for (r, v, bit) in [(TWO, 0, 1 << 21), (ONE, 1, 1), (TWO, 1 << 21, 1 << 21)] {
                    c.modify(r, v, bit);
                    c.until(r, bit, v).await;
                }
            }
            (Ar9462 | Ar9565, true) => c.write(0x16340, word),
            (Ar9462 | Ar9565, false) => c.set(0x16340, 1),
            (_, true) => {
                c.clear(0x700C, 1);
                c.write(0x7008, word);
                c.set(0x700C, 1);
            }
            (_, false) => c.set(0x7048, 4),
        }
    }

    /// Writes `v` until it is there (is_pmu_set).
    async fn sure<R: Regs>(&self, c: &Card<R>, r: u32, v: u32) -> bool {
        for _ in 0..100 {
            c.write(r, v);
            if c.read(r) == v {
                return true;
            }
            c.pause(10).await;
        }
        false
    }

    /// The frequency (ar9003_hw_set_channel).
    fn synth<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let low = mhz < 4800;
        let n = match self.kind {
            Ar9485 | Ar9565 => (4 * mhz / 120) << 17 | 4 * mhz % 120 * 0x2_0000 / 120,
            _ if low => mhz * 0x1_0000 / 15,
            _ => mhz * 0x8000 / 15 / 2,
        };
        c.write(0xA340, (low as u32) << 29);
        c.set(0x1608C, 2);
        c.write(0x16098, 1 << 30 | n << 2);
        c.write(0x16098, 3 << 30 | n << 2);
    }

    /// The noise a quiet channel has.
    fn limits(&self, high: bool) -> mac::Limits {
        match self.kind {
            Ar9462 | Ar9565 => (-60, -127, -127),
            _ => (-60, -125, if high { -115 } else { -110 }),
        }
    }

    /// What every reset needs (init_cal).
    async fn calibrate_first<R: Regs>(&mut self, c: &Card<R>, high: bool) -> bool {
        let (start, control) = if self.kind == Ar9485 { (0xA5C4, 0xA5C4) } else { (0xA640, 0xA644) };
        // Whether the tables want the transmitter's halves measured.
        let halves = self.soc() || self.kind == Ar9485 || c.read(control) & 1 << 31 != 0;
        let leak = c.read(LEAK) & 2 != 0;
        if halves {
            c.field(control + 4, 0x1FC_0000, 32);
        }
        let mut done = halves;
        if self.soc() {
            c.clear(0xA458, 1);
            c.set(start, 1);
            done = c.until(start, 1, 0).await;
            c.write(ACTIVE, 0);
            c.pause(5).await;
            c.write(ACTIVE, 1);
            for i in chains(self.rx) {
                self.peak(c, i, high).await;
            }
            c.set(AGC, AGC_CAL);
            if !c.until(AGC, AGC_CAL, 0).await {
                return false;
            }
        } else {
            if halves {
                c.set(control, 1 << 31);
            }
            let delay = c.read(RX_DELAY);
            if leak {
                c.write(ACTIVE, 0);
                c.pause(5).await;
                c.write(RX_DELAY, 0x3FFF);
                c.write(ACTIVE, 1);
            }
            c.set(AGC, AGC_CAL);
            let ended = c.until(AGC, AGC_CAL, 0).await;
            for i in chains(self.rx) {
                self.peak(c, i, high).await;
            }
            if leak {
                c.write(RX_DELAY, delay);
                c.pause(5).await;
            }
            if !ended {
                return false;
            }
        }
        if done {
            self.halves(c);
        }
        // The receiver's halves, from what it hears.
        c.field(TIMING4, 0xF000, 10);
        c.write(0xA2C8, 0);
        c.set(TIMING4, DO_CAL);
        self.iq = true;
        true
    }

    /// Where the detector for strong signals of one antenna starts, bit by
    /// bit (manual_peak_cal).
    async fn peak<R: Regs>(&self, c: &Card<R>, chain: usize, high: bool) {
        let off = NEXT_ANALOG * chain as u32;
        let (gains, on, agc) = (0x16008 + off, 0x16104 + off, 0x1600C + off);
        let (gain, zero, level) = if high { (0x380_0000, 0x7_8000, 0x7E00) } else { (0x7000_0000, 0x1E00_0000, 0x1F8_0000) };
        c.modify(gains, 1 << 31, 1 << 31 | 2 | if self.soc() { 0 } else { gain });
        c.modify(on, 0x1000, 0x1800);
        c.set(agc, 0xE000_0000);
        c.clear(agc, zero);
        let mut total = 0;
        for bit in (0..6).rev() {
            c.field(agc, level, total | 1 << bit);
            c.pause(100).await;
            if c.read(agc) & 4 == 0 {
                total |= 1 << bit;
            }
        }
        c.field(agc, level, total);
        c.clear(gains, 1 << 31);
        c.clear(on, 0x1000);
        c.clear(agc, 1 << 29);
    }

    /// The correction for the transmitter's two halves, for each of its gains
    /// (tx_iq_cal_post_proc). Nothing if one of them makes no sense.
    fn halves<R: Regs>(&self, c: &Card<R>) {
        let (status, table) = if self.kind == Ar9485 { (0xA5F0, 0xA5D0) } else { (0xA68C, 0xA650) };
        let n = (c.read(status) >> 1 & 0x1F).min(8) as usize;
        let mut found = [[(0, 0); 8]; 3];
        for i in chains(self.tx) {
            let off = NEXT * i as u32;
            for (gain, out) in found[i][..n].iter_mut().enumerate() {
                if c.read(status + off) & 1 != 0 {
                    return;
                }
                let part = |j: usize| {
                    let r = 0x9B00 + off + 4 * (3 * gain + j / 4) as u32;
                    c.clear(0xA370, 8);
                    let low = c.read(r) as u64;
                    c.set(0xA370, 8);
                    let all = low | (c.read(r) as u64 & 0xFFFF) << 32;
                    (all >> (12 * (j % 4)) & 0xFFF) as i64
                };
                let Some(v) = correction(core::array::from_fn(part)) else { return };
                *out = v;
            }
        }
        for i in chains(self.tx) {
            let (mut size, mut phase) = (found[i].map(|v| v.0), found[i].map(|v| v.1));
            if n > 1 {
                outlier(&mut size[..n], 11);
                outlier(&mut phase[..n], 10);
            }
            for gain in 0..n {
                let v = (size[gain] & 0x7F) << 7 | phase[gain] & 0x7F;
                let r = table + NEXT * i as u32 + 4 * (gain as u32 / 2);
                c.field(r, if gain % 2 == 0 { 0x3FFF } else { 0xFFF_C000 }, v as u32);
            }
        }
        c.set(0x98B0, 1 << 31);
        c.set(IQ_CORRECTION, 1 << 29);
    }

    /// From time to time, on the access point's channel (ath9k_hw_calibrate).
    pub async fn care<R: Regs>(&mut self, c: &Card<R>, high: bool) {
        if self.iq && c.read(TIMING4) & DO_CAL == 0 {
            self.iq = false;
            let mut heard = true;
            // ath9k counts them from 0 even where the first is not wired.
            for i in chains(self.rx & self.tx) {
                let off = NEXT * i as u32;
                let Some((a, q)) = iq(c.read(0x98C0 + off), c.read(0x98C4 + off), c.read(0x98C8 + off)) else { continue };
                // At an end of its range (±63) it was no signal (iqcalibrate).
                if self.kind == Ar9565 && [a, q].iter().any(|v| matches!(v, 63 | 0x41)) {
                    heard = false;
                    break;
                }
                c.modify(IQ_CORRECTION + off, a << 7 | q, 0x3FFF);
            }
            if heard {
                c.set(IQ_CORRECTION, 0x4000);
            }
        }
        if c.now() < self.long_at {
            return;
        }
        self.long_at = c.now() + 30_000;
        if self.noise.again(c, self.rx, self.limits(high)).await {
            self.noise.start(c, false);
        }
    }
}

/// The correction for the receiver's two halves, from their powers and
/// their product.
fn iq(i: u32, q: u32, product: u32) -> Option<(u32, u32)> {
    let (by_i, by_q) = ((i / 2 + q / 2) / 256, q / 64);
    if by_i == 0 || by_q == 0 {
        return None;
    }
    let negative = product > 0x8000_0000;
    let size = if negative { product.wrapping_neg() } else { product };
    let a = (size / by_i).min(63) as i32;
    let b = (i / by_q).min(127) as i32 - 64;
    Some((if negative { a } else { -a } as u32 & 0x7F, b.max(-63) as u32 & 0x7F))
}

/// From what came back of a tone, with and without a delay in one half, each
/// at two phases: the size and the phase to correct (calc_iq_corr,
/// solve_iq_cal). The numbers: I²-Q², I²+Q² and I·Q, 12 bits each.
fn correction(v: [i64; 12]) -> Option<(i32, i32)> {
    const ONE: i64 = 1 << 15;
    let signed = |v: i64| if v > 0x800 { v - 0x1000 } else { v };
    let mut m = [(0, 0); 4];
    for (k, m) in m.iter_mut().enumerate() {
        let (diff, product) = (signed(v[3 * k]), signed(v[3 * k + 2]));
        let sum = if k == 1 { v[4] } else { signed(v[3 * k + 1]) };
        if sum <= 0 || k == 0 && !(1024..2048).contains(&sum) || sum <= diff || sum <= product {
            return None;
        }
        *m = (diff * ONE / sum, product * ONE / sum);
    }
    let turn = |a: (i64, i64), b: (i64, i64)| {
        let (sin, cos) = ((a.0 - b.0) * 256 / 32, (b.1 - a.1) * 256 / 32);
        let (most, least) = (sin.abs().max(cos.abs()), sin.abs().min(cos.abs()));
        let size = most - most / 32 + least / 8 + least / 4;
        (size != 0).then(|| (sin * ONE / size, cos * ONE / size))
    };
    let ((sin, cos), (sin2, cos2)) = (turn(m[0], m[1])?, turn(m[2], m[3])?);
    let (f1, f3) = (cos - cos2, sin - sin2);
    let f2 = ((f1 >> 3) * (f1 >> 3) + (f3 >> 3) * (f3 >> 3)) >> 9;
    if f2 == 0 {
        return None;
    }
    let (size, phase) = (m[0].0 - m[2].0, m[0].1 - m[2].1);
    let (tx, tx_phase) = ((f1 * size + f3 * phase) / f2, (f1 * phase - f3 * size) / f2);
    let rx = m[0].0 - (cos * tx + sin * tx_phase) / ONE;
    if tx == ONE || rx == -ONE {
        return None;
    }
    let small = |v: i64| v.clamp(-63, 63) as i32;
    Some((small(tx * ONE / (ONE - tx) * 128 / ONE), small(-tx_phase * 256 / ONE)))
}

/// One value that is far from the others becomes like them (detect_outlier).
fn outlier(v: &mut [i32], far: i32) {
    let (mut most, mut least) = ((-64, 0), (63, 0));
    for (i, &x) in v.iter().enumerate() {
        if x > most.0 {
            most = (x, i);
        } else if x < least.0 {
            least = (x, i);
        }
    }
    let usual = || v.iter().filter(|x| x.abs() < most.0.abs() || x.abs() < least.0.abs());
    let n = usual().count() as i32;
    let mean = if n > 0 { usual().sum::<i32>() / n } else { v[v.len() - 1] };
    if most.0 - least.0 > far {
        let at = if (most.0 - mean).abs() > (least.0 - mean).abs() { most.1 } else { least.1 };
        v[at] = mean;
    }
}

/// A word of the memory that is written once (otp_read_word).
async fn burnt<R: Regs>(c: &Card<R>, at: u32) -> Option<u32> {
    c.read(0x14000 + 4 * at);
    for _ in 0..100 {
        if c.read(0x15F18) & 7 == 4 {
            return Some(c.read(0x15F1C));
        }
        c.pause(10).await;
    }
    None
}

/// The bytes at `at` and below, of the EEPROM or of the memory in the chip.
async fn bytes<R: Regs>(c: &Card<R>, chip: bool, at: usize, out: &mut [u8]) -> bool {
    let mut last = (!0, 0);
    for (i, b) in out.iter_mut().enumerate() {
        let Some(at) = at.checked_sub(i) else { return false };
        let size = if chip { 4 } else { 2 };
        if last.0 != at / size {
            let word = if chip { burnt(c, (at / 4) as u32).await } else { word(c, (at / 2) as u32).await };
            let Some(word) = word else { return false };
            last = (at / size, word);
        }
        *b = (last.1 >> (8 * (at % size))) as u8;
    }
    true
}

/// ath_pci_eeprom_read
async fn word<R: Regs>(c: &Card<R>, at: u32) -> Option<u32> {
    c.read(0x2000 + 4 * at);
    c.until(0x4084, 0x5_0000, 0).await.then(|| c.read(0x4084) & 0xFFFF)
}

/// eeprom_restore_internal
async fn eeprom<R: Regs>(c: &Card<R>, kind: Kind) -> Option<Eeprom> {
    let small = kind == Ar9485;
    let mut from = None;
    for (chip, at) in [(false, if small { 0xFFF } else { 0x3FF }), (false, 0xFFF), (false, 0x1FF), (true, 0x3FF), (true, 0x1FF)] {
        let mut h = [0; 4];
        if bytes(c, chip, at, &mut h).await && head(h).is_some() {
            from = Some((chip, at));
            break;
        }
    }
    let (chip, mut at) = from?;
    let mut e = Eeprom::default();
    let mut good = false;
    let mut b = [0; SIZE + 2];
    for _ in 0..100 {
        let mut h = [0; 4];
        if !bytes(c, chip, at, &mut h).await {
            return None;
        }
        let Some(p) = head(h) else { break };
        if p.len > at || p.len > if small { SIZE } else { 1023 } {
            at = at.checked_sub(4)?;
            continue;
        }
        let all = &mut b[..p.len + 2];
        if at < 4 || !bytes(c, chip, at - 4, all).await {
            return None;
        }
        good |= e.take(&p, all)?;
        at = at.checked_sub(4 + p.len + 2)?;
    }
    // Without one whole piece there is only the maker's example.
    good.then_some(e)
}
