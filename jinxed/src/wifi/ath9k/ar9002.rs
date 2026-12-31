//! The radio of the AR9280, AR9285 and AR9287: its registers after a reset,
//! its channel and power, and its calibrations. Channels 20 MHz wide. After
//! Linux' ath9k (hw.c, ar5008_phy.c, ar9002_hw.c, ar9002_phy.c,
//! ar9002_calib.c, calib.c, eeprom_def.c, eeprom_9287.c, eeprom_4k.c); the
//! names in the comments are its own.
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
use super::common::{self, iq, Steps, DO_CAL, TIMING4};
use super::eeprom::{Eeprom, Layout, Power, BOTH, SMALL, TWO};
use super::pci::Card;
use super::tables::Table;
use super::tables9002::*;
use super::mac::{self, End, Switch};
use crate::device::Regs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ar9280,
    Ar9285,
    Ar9287,
}
use Kind::*;

const AGC: u32 = 0x9860;
const AGC_CAL: u32 = 1;
const AGC_NOISE: u32 = 2;
/// The second antenna's registers of the radio are this much further.
const SECOND: u32 = 0x1000;

pub struct Chip {
    kind: Kind,
    revision: u32,
    pub eeprom: Eeprom,
    pub switch: Option<Switch>,
    /// The antennas to send and to hear with, a bit each.
    pub tx: u8,
    pub rx: u8,
    /// An AR9280 on PCI with its clock wired in another way.
    clock: bool,
    /// The last noise readings of each antenna.
    noise: [[i32; 5]; 2],
    /// The power is set by the temperature, not by the detector: the gains
    /// the chip starts with, what the sensor said when the card was made,
    /// and the last correction.
    gains: [u32; 22],
    sensor: i32,
    warmer: i32,
    iq: bool,
    long_at: u64,
}

impl Chip {
    /// Reads what the card is, from a chip that is awake. None: told to `c`.
    pub async fn new<R: Regs>(c: &Card<R>, kind: Kind, revision: u32, device: u16) -> Option<Chip> {
        let at: &'static Layout = match kind {
            Ar9280 => &BOTH,
            Ar9285 => &SMALL,
            Ar9287 => &TWO,
        };
        let magic = word(c, 0).await?;
        let mut words = [0; BOTH.len / 2];
        for (i, w) in words[..at.len / 2].iter_mut().enumerate() {
            *w = word(c, at.start + i as u32).await?;
        }
        let Some(eeprom) = Eeprom::new(at, magic, &words[..at.len / 2]) else {
            c.fail("its EEPROM is not readable");
            return None;
        };
        if eeprom.bands() == [false; 2] || kind != Ar9280 && !eeprom.bands()[0] {
            c.fail("its EEPROM has no band");
            return None;
        }
        // An AR9287 without a sensor has one reading for each gain: the code
        // that the references have for it needs two for a line. The power
        // tables of the others start 5 dB below 0 at the lowest.
        if kind == Ar9287 && !by_sensor(kind, &eeprom) || !(-5..=0).contains(&start(kind, &eeprom)) {
            c.fail("its EEPROM is of a kind that is not known");
            return None;
        }
        let pins = match kind {
            Ar9280 => 10,
            Ar9285 => 12,
            Ar9287 => 11,
        };
        let switch = match Switch::new(eeprom.switch(), pins, (0x4048, pins), [0x404C, 0x4050, 0x4054, 0x405C, 0x9800]) {
            Ok(s) => s,
            Err(why) => {
                c.fail(why);
                return None;
            }
        };
        let (rx, tx) = eeprom.chains();
        let all = if kind == Ar9285 { 1 } else { 3 };
        let some = |m: u8| if m & all == 0 { all } else { m & all };
        let clock = device == 0x0029 && eeprom.revision() & 0xFF > 0xA && eeprom.byte(31) == 0;
        let noise = [[0; 5]; 2];
        Some(Chip { kind, revision, tx: some(tx), rx: some(rx), clock, eeprom, switch, noise, gains: [0; 22], sensor: 0, warmer: 0, iq: false, long_at: 0 })
    }

    /// The MAC's clock in MHz.
    fn clock(&self) -> u32 {
        if self.fast_mac() { 117 } else { 44 }
    }

    /// An AR9287 from 1.3 on, whose MAC has a clock of its own.
    fn fast_mac(&self) -> bool {
        self.kind == Ar9287 && self.revision >= 3
    }

    /// A reset, and all registers again, for `mhz` (ath9k_hw_reset).
    pub async fn reset<R: Regs>(&mut self, c: &Card<R>, mhz: u32, own: &Mac, short_slot: bool) -> End {
        let high = mhz > 4800;
        if !mac::awake(c).await {
            return End::Broken;
        }
        c.write(0x981C, 0);
        let busy = c.read(0x840) != 0 || c.read(8) & 4 != 0;
        let done = match self.kind {
            Ar9280 if by_sensor(self.kind, &self.eeprom) => mac::power_on(c).await,
            Ar9280 => mac::reset(c, true).await,
            _ => mac::reset(c, busy).await,
        };
        if !done || !mac::awake(c).await {
            return End::Broken;
        }
        // The clocks (init_pll).
        c.write(0x7014, 0x142C);
        c.pause(100).await;
        c.write(0x7048, 2);
        c.set(0x4054, 1 << 17);
        if self.fast_mac() {
            c.set(0x8358, 0x400);
            c.set(0xA200, 0x80);
            c.clear(0x8358, 1 << 31);
            c.set(0x8358, 1 << 31);
        }
        self.load_all(c, high).await;
        if let Some(s) = &self.switch {
            s.connect(c);
        }
        c.set(0x8048, mac::DEAF);
        c.modify(0x8344, 0x80, if self.kind == Ar9287 { 0x0210_0040 } else { 0x0010_0040 });
        // Channels of 20 MHz (set_channel_regs), and the antennas.
        let fifo = if self.kind == Ar9280 { 0 } else { c.read(0x9804) & 0x800 };
        c.write(0x9804, 0x3C0 | fifo);
        c.write(0x8318, 0);
        c.write(0x64, 25 << 16);
        c.write(0x6C, 0xF << 16);
        self.ears(c);
        c.write(0x832C, self.tx as u32);
        self.sensors(c).await;
        if !self.power(c, mhz).await {
            c.fail("its EEPROM has no usable calibration");
            return End::Broken;
        }

        c.write(0xA200, if high { 0x104 } else { 4 });
        c.field(0x8060, 0xFFFF_0000, 0xC7FF);
        c.apply(&common::spurs(&self.eeprom, mhz), 0).await;
        self.board(c, mhz).await;
        mac::station(c, own);
        self.synth(c, mhz).await;

        mac::queue(c);
        mac::quiet(c);
        c.set(0x8120, 4);
        self.times(c, high, short_slot);
        if self.fast_mac() {
            c.set(0x8264, 1 << 29);
            c.set(0x4024, 0xC0);
        }
        if self.kind == Ar9287 && self.revision >= 2 {
            c.set(0x8344, 1 << 17);
        }
        // The station numbers its frames.
        c.set(mac::STA_ID1, 1 << 29);
        mac::memory(c, self.kind == Ar9285);
        c.write(0x4080, 8);
        c.write(0x2C, 700 << 16 | 250);
        c.write(0x981C, 1);
        c.pause((c.read(0x9914) & 0x3FFF) / 10 + 100).await;
        if !self.calibrate_first(c, high).await {
            c.note.set("the calibration did not end (a noisy place?)");
            return End::Noisy;
        }
        self.ears(c);
        c.write(0x1F04, 3);
        self.long_at = c.now() + 1000;
        End::Works
    }

    pub fn times<R: Regs>(&self, c: &Card<R>, high: bool, short_slot: bool) {
        let clock = self.clock();
        mac::times(c, clock, high, short_slot);
        if self.fast_mac() {
            c.write(0x10B0, 363 * clock);
            c.write(0x801C, 0x12E0_0000 | clock - 1);
        } else {
            let eifs = c.read(0x10B0) / clock;
            c.write(0x10B0, eifs * clock & 0xFFFF);
            c.modify(0x801C, clock - 1, 0x7F);
        }
    }

    /// init_chain_masks
    fn ears<R: Regs>(&self, c: &Card<R>) {
        c.write(0x99A4, self.rx as u32);
        c.write(0xA39C, self.rx as u32);
    }

    /// process_ini
    async fn load_all<R: Regs>(&self, c: &Card<R>, high: bool) {
        c.write(0x9800, 7);
        c.write(0x9830, 1);
        c.write(0x9830, 0);
        let strong = self.eeprom.high_power();
        match self.kind {
            Ar9280 => {
                let rev = self.eeprom.revision() & 0xFF;
                let two = async |t: &Two| {
                    for &(r, five, low) in t {
                        let v = if high { five } else { low };
                        c.put(r, if r == 0x7894 && self.clock { v & !0x40_0000 } else { v }).await;
                    }
                };
                two(AR9280_MODES).await;
                two(match self.eeprom.byte(34) {
                    0 if rev >= 17 => AR9280_RX_23,
                    1 if rev >= 17 => AR9280_RX_13,
                    _ => AR9280_RX,
                })
                .await;
                two(if rev >= 19 && self.eeprom.byte(38) == 1 { AR9280_TX_HIGH } else { AR9280_TX }).await;
                load(c, AR9280_COMMON).await;
                if high {
                    load(c, AR9280_FAST).await;
                }
            }
            Ar9285 => {
                load(c, AR9285_MODES).await;
                let e = c.read(0x7868) & 7 == 1;
                load(
                    c,
                    match (e, strong) {
                        (false, false) => AR9285_TX,
                        (false, true) => AR9285_TX_HIGH,
                        (true, false) => AR9285E_TX,
                        (true, true) => AR9285E_TX_HIGH,
                    },
                )
                .await;
                load(c, AR9285_COMMON).await;
            }
            Ar9287 => {
                for t in [AR9287_MODES, AR9287_RX, AR9287_TX, AR9287_COMMON] {
                    load(c, t).await;
                }
            }
        }
    }

    /// ar9002_olc_init
    async fn sensors<R: Regs>(&mut self, c: &Card<R>) {
        self.warmer = 0;
        if !by_sensor(self.kind, &self.eeprom) {
            return;
        }
        if self.kind == Ar9287 {
            c.set(0xA27C, 1 << 31);
            c.put(0x7898, c.read(0x7898) & !0xC000 | 2 << 14).await;
            c.pause(100).await;
        } else {
            self.gains = core::array::from_fn(|i| c.read(0xA300 + 4 * i as u32) >> 12 & 0x7F);
        }
    }

    /// set_txpower
    async fn power<R: Regs>(&mut self, c: &Card<R>, mhz: u32) -> bool {
        let Some(p) = self.eeprom.power(mhz, self.tx.count_ones() as usize) else { return false };
        c.apply(&common::gains(&p), 0).await;
        let from = start(self.kind, &self.eeprom);
        self.sensor = if mhz < 4800 { self.eeprom.first_reading() } else { 0 };
        for i in 0..2 {
            if self.tx >> i & 1 != 0 && !self.detector(c, mhz, i, from, &p).await {
                return false;
            }
        }
        let mut p = p;
        if self.kind == Ar9280 && by_sensor(self.kind, &self.eeprom) {
            p.cck = p.cck.map(|v| v.saturating_sub(2));
        }
        let rates = common::rates(&p, (-2 * from) as u8);
        for &(r, v, mask) in rates.list() {
            // 5 GHz has no 802.11b.
            if !(mhz > 4800 && matches!(r, 0xA234 | 0xA238)) {
                c.modify(r, v, mask);
            }
        }
        if self.kind == Ar9280 {
            c.write(0xA3C8, (self.eeprom.value(mhz, 51) & 0x3F) << 6 | self.eeprom.value(mhz, 50) & 0x3F);
        }
        true
    }

    /// The power of antenna `chain`: from the detector's readings, or, by
    /// the sensor, from the gain that gave a known one.
    async fn detector<R: Regs>(&self, c: &Card<R>, mhz: u32, chain: usize, from: i32, p: &Power) -> bool {
        let off = SECOND * chain as u32;
        // The table starts higher than the 5 dB below 0 that it is made for.
        let less = 2 * (from + 5) as usize;
        let shift = |t: &mut [u8; 128]| {
            let last = t[128 - less.max(1)];
            t.copy_within(less.., 0);
            t[128 - less..].fill(last);
        };
        if !by_sensor(self.kind, &self.eeprom) {
            let Some(mut d) = self.eeprom.detector(mhz, chain, p) else { return false };
            if self.kind == Ar9280 {
                for b in &mut d.bounds[..p.count as usize + 1] {
                    *b = (*b - less as i32).clamp(0, 63 - p.overlap);
                }
                shift(&mut d.table);
            }
            c.apply(&common::detector(p, &d), off).await;
            return true;
        }
        let Some([(l, a), (r, b)]) = self.eeprom.around(mhz, chain) else { return false };
        c.field(0xA270, 0x0300_0000, 3);
        c.field(0xB270, 0x0300_0000, 3);
        if self.kind == Ar9287 {
            let power = if l == r { a[0] as i8 as i32 } else { (a[0] as i8 as i32 + b[0] as i8 as i32) / 2 };
            c.field(0xA398 + off, 0xFF_0000, power as u32);
            return true;
        }
        let (power, wanted) = if l == r { (a[0] as usize, a[20]) } else { ((a[0] as usize + b[0] as usize) / 2, b[20]) };
        let gain = self.gains.iter().position(|&g| wanted as u32 <= g).unwrap_or(21);
        c.field(0xA274, 0x1F8_0000, gain as u32);
        let mut table = core::array::from_fn(|i| if i < power / 2 { 0 } else { 0xFF });
        shift(&mut table);
        c.write(0xA26C + off, 0x38 << 22 | 0x38 << 16 | 0x38 << 10 | 0x38 << 4 | 6);
        for (i, w) in table.chunks(4).enumerate() {
            c.write(0xA280 + off + 4 * i as u32, u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
        }
        true
    }

    /// What the EEPROM says of the card's own parts (set_board_values).
    async fn board<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let e = &self.eeprom;
        if self.kind == Ar9285 {
            return c.apply(&common::board_small(e, false), 0).await;
        }
        let both = self.kind == Ar9280;
        let v = |i: usize| e.value(mhz, i);
        let mut s = Steps::new();
        // Where each value is, for the two kinds of EEPROM: 5 for each
        // antenna, then what is there once.
        let (common, settle, rxtx, margin, iq_i, iq_q, atten, bsw) = if both { (12, 19, 20, 23, 40, 43, 55, 58) } else { (8, 14, 15, 17, 28, 30, 37, 39) };
        let (adc, xpa_off, rx_on, xpa_on, thresh, start_data, pa_on) = if both { (26, 31, 32, 33, 34, 52, 53) } else { (19, 20, 21, 22, 23, 34, 35) };
        let rev = e.revision();
        s.write(0x9964, e.long(mhz, common) & if both { 0xFFFF } else { !0 });
        for i in 0..2 {
            let off = SECOND * i as u32;
            s.write(0x9960 + off, e.long(mhz, 4 * i));
            s.modify(TIMING4 + off, (v(iq_i + i) << 5 & 0x7E0) | (v(iq_q + i) & 0x1F), 0x7FF);
            let mut attenuation = if mhz < 4800 { 23 } else { 44 };
            if !both || rev >= 3 {
                attenuation = v(rxtx + i);
                s.modify(0xA20C + off, (v(bsw + i) << 12 & 0x1F000) | (v(atten + i) & 0x3F), 0x1F03F);
            }
            if both && rev >= 3 {
                s.modify(0xA20C + off, (v(65 + i) << 17 & 0x3E_0000) | (v(62 + i) << 6 & 0xFC0), 0x3E_0FC0);
            }
            s.modify(0x9848 + off, (attenuation << 7 & 0x3F80) | (v(margin + i) << 14 & 0x1F_C000), 0x1F_FF80);
        }
        s.field(0x9844, 0x3F80, v(settle));
        s.field(0x9850, 0xFF, v(adc));
        s.write(0x9834, v(xpa_off) * 0x0101_0000 | v(xpa_on) * 0x0101);
        s.field(0x9828, 0xFF_0000, v(rx_on));
        s.field(0x9864, 0xF_F000, v(thresh));
        s.field(0x99B8, 0xFF, v(thresh));
        if !both || rev >= 2 {
            s.modify(0x9824, v(start_data) | v(pa_on) << 8, 0xFFFF);
        }
        if both {
            // The output stages' currents, and what the parts around need.
            let (first, second, ob, db) = if mhz < 4800 { (0x7810, 0x7834, 0x0380_0000, 0x1C00_0000) } else { (0x7818, 0x783C, 0x7_0000, 0x38_0000) };
            for (r, at) in [(first, 47), (second, 68)] {
                s.field(r, ob, v(at));
                s.field(r, db, v(at + 1));
            }
            s.field(0x7894, 0xC000_0000, v(49));
            s.field(0x7894, 0x20_0000, v(70) >> 5);
            s.field(0xA3D8, 1, v(70) >> 6);
            if rev >= 19 {
                s.field(0xA204, 0xC, v(71));
            }
            if rev >= 20 {
                let loud = mhz > 4800 && e.byte(35) != 0;
                s.field(0x7890, 1 << 18, if loud { 0 } else { e.byte(37) });
                s.field(0x9944, 0x38, v(71) >> 2);
                s.field(0xA27C, 0x7C00, e.byte(40));
            }
        }
        c.apply(&s, 0).await;
        if !both {
            // The output stages' currents, for both antennas alike.
            let stages = (v(43) & 7) << 29 | (v(44) & 7) << 26 | (v(45) & 7) << 23 | (v(46) & 7) << 20 | (v(47) & 7) << 17 | (v(48) & 7) << 14;
            for r in [0x7808, 0x785C] {
                c.put(r, c.read(r) & 0x3FFF | stages).await;
            }
            c.put(0x78B4, c.read(0x78B4) & 0x3FFF_FFFF | (v(33) & 3) << 30).await;
        }
    }

    /// The frequency (ar9002_hw_set_channel).
    async fn synth<R: Regs>(&self, c: &Card<R>, mhz: u32) {
        let old = c.read(0x9874) & 0xC000_0000;
        if mhz < 4800 {
            if self.kind == Ar9287 {
                load(c, AR9287_FIR).await;
            } else {
                c.clear(0xA204, 0x10);
            }
            return c.write(0x9874, old | 3 << 28 | mhz * 0x10000 / 15);
        }
        let step = if self.eeprom.revision() & 0xFF >= 22 && self.eeprom.byte(42) != 0 { 5 } else { mhz % 20 };
        let shift = match step {
            0 => 3,
            10 => 2,
            _ => {
                c.put(0x7868, c.read(0x7868) & 0x07FF_FFFF | 1 << 27).await;
                return c.write(0x9874, old | 1 << 28 | mhz * 0x8000 / 15);
            }
        };
        let n = mhz * (24 >> shift) / 60;
        c.write(0x9874, old | shift << 26 | (n & 0x1FF) << 17 | (n & !0x1FF) * 2);
    }

    /// What every reset needs (init_cal).
    async fn calibrate_first<R: Regs>(&mut self, c: &Card<R>, high: bool) -> bool {
        if self.kind == Ar9285 {
            if !self.leak(c).await {
                return false;
            }
        } else {
            if self.kind == Ar9280 {
                c.clear(0x982C, 1 << 15);
            }
            c.set(AGC, 1 << 16);
            c.set(AGC, AGC_CAL);
            if !c.until(AGC, AGC_CAL, 0).await {
                return false;
            }
            if self.kind == Ar9280 {
                c.set(0x982C, 1 << 15);
            }
            c.clear(AGC, 1 << 16);
        }
        self.amplifier(c).await;
        self.noise = [[self.limits(high).2; 5]; 2];
        self.load_noise(c).await;
        start_noise(c, true);
        self.start_iq(c);
        true
    }

    /// The carrier's leak (ar9285_hw_clc), once more with another current if
    /// too much of what came out is zero.
    async fn leak<R: Regs>(&self, c: &Card<R>) -> bool {
        if !leak_once(c).await {
            return false;
        }
        let gains = c.read(0xA274) >> 13 & 0x3F;
        let used = (0..=gains).fold(0u32, |m, i| m | 1 << (c.read(0xA300 + 4 * i) >> 1 & 0xF)).count_ones();
        let zeros = |i: u32| {
            let v = c.read(0xA35C + 4 * i);
            (v & 0x07FF_0000 == 0) as u32 + (v & 0xFFD0 == 0) as u32
        };
        if (0..used).map(zeros).sum::<u32>() <= 1 {
            return true;
        }
        let old = c.read(0x7830);
        c.write(0x7830, old & 0xFFFF_F8FF | if c.read(0x7868) & 7 == 1 { 0x500 } else { 0x400 });
        let done = leak_once(c).await;
        c.write(0x7830, old);
        done
    }

    /// The power amplifier's offset (ar9285_hw_pa_cal).
    async fn amplifier<R: Regs>(&self, c: &Card<R>) {
        if self.kind == Ar9280 || self.kind == Ar9285 && self.eeprom.high_power() {
            return;
        }
        const KEPT: [u32; 7] = [0x786C, 0x7854, 0x7820, 0x7824, 0x7868, 0x783C, 0x7838];
        let kept = KEPT.map(|r| c.read(r));
        c.clear(0x7834, 1);
        c.set(0x9808, 1 << 27);
        c.set(0x786C, 1 << 23);
        c.set(0x7854, 0x1A0);
        c.clear(0x7824, 1 << 12);
        c.clear(0x7838, 2);
        c.clear(0x7820, 0x0380_0800);
        c.field(0x783C, 0x1_C000, 7);
        c.clear(0x7838, 0xE000_0000);
        let current = c.read(0x7834) & 0x7800;
        c.set(0x7834, 0x7800);
        c.write(0x7868, 0xCA03_58A0);
        c.pause(30).await;
        c.clear(0x7834, 0x03F0_0000);
        c.clear(0x7828, 1 << 25);
        // Bit by bit: each stays if the comparator says so.
        for bit in (20..26).rev() {
            c.set(0x7834, 1 << bit);
            c.pause(1).await;
            c.modify(0x7834, (c.read(0x7840) & 1) << bit, 1 << bit);
        }
        c.set(0x7828, 1 << 25);
        c.pause(1).await;
        c.modify(0x7828, (c.read(0x7840) & 1) << 25, 1 << 25);
        c.set(0x7834, 1);
        c.clear(0x9808, 1 << 27);
        for (r, v) in KEPT.into_iter().zip(kept) {
            c.write(r, v);
        }
        c.modify(0x7834, current, 0x7800);
    }

    /// The noise a quiet channel has: most, least and usual, in dBm.
    fn limits(&self, high: bool) -> (i32, i32, i32) {
        match self.kind {
            Ar9280 if high => (-102, -122, -112),
            Ar9285 => (-108, -127, -118),
            _ => (-97, -127, -112),
        }
    }

    fn start_iq<R: Regs>(&mut self, c: &Card<R>) {
        c.field(TIMING4, 0xF000, 10);
        c.write(0x99F0, 0);
        c.set(TIMING4, DO_CAL);
        self.iq = true;
    }

    /// The antennas the receiver uses.
    fn heard(&self) -> impl Iterator<Item = usize> {
        let rx = self.rx;
        (0..2).filter(move |i| rx >> i & 1 != 0)
    }

    /// From time to time, on the access point's channel (ath9k_hw_calibrate).
    pub async fn care<R: Regs>(&mut self, c: &Card<R>, high: bool) {
        let measures = c.read(AGC) & AGC_NOISE != 0;
        if self.iq && !measures && c.read(TIMING4) & DO_CAL == 0 {
            self.iq = false;
            for i in self.heard() {
                let off = SECOND * i as u32;
                if let Some((a, q)) = iq(c.read(0x9C10 + off), c.read(0x9C14 + off), c.read(0x9C18 + off)) {
                    c.modify(TIMING4 + off, (a << 5 & 0x7E0) | (q & 0x1F), 0x7FF);
                }
            }
            c.set(TIMING4, 0x800);
        }
        if c.now() < self.long_at {
            return;
        }
        self.long_at = c.now() + 30_000;
        if !measures {
            let (most, least, usual) = self.limits(high);
            for i in self.heard() {
                let v = (c.read(0x9864 + SECOND * i as u32) << 3) as i32 >> 23;
                self.noise[i].rotate_left(1);
                self.noise[i][4] = if v > most { most } else if v < least { usual } else { v };
            }
            self.load_noise(c).await;
        }
        start_noise(c, false);
        self.amplifier(c).await;
        self.warm(c);
    }

    /// Tells the chip the noise measured before.
    async fn load_noise<R: Regs>(&self, c: &Card<R>) {
        let put = |v: [i32; 2]| self.heard().for_each(|i| c.modify(0x9864 + SECOND * i as u32, (v[i] as u32) << 1 & 0x1FF, 0x1FF));
        put(self.noise.map(|mut n| {
            n.sort_unstable();
            n[2]
        }));
        c.clear(AGC, 1 << 15);
        c.clear(AGC, 1 << 17);
        c.set(AGC, AGC_NOISE);
        // It may hear a frame now: the next time then.
        if c.until(AGC, AGC_NOISE, 0).await {
            put([-50; 2]);
        }
    }

    /// The transmitter is warmer or colder than when the card was made
    /// (olc_temp_compensation).
    fn warm<R: Regs>(&mut self, c: &Card<R>) {
        let now = (c.read(0xA264) >> 1 & 0xFF) as i32;
        if !by_sensor(self.kind, &self.eeprom) || self.sensor == 0 || now == 0 {
            return;
        }
        if self.kind == Ar9287 {
            let slope = if self.eeprom.revision() >= 2 { self.eeprom.byte(33) as i8 as i32 } else { 0 };
            let by = ((now - self.sensor) * 4).checked_div(slope).unwrap_or(0);
            c.field(0xA398, 0xFC00, by as u32);
            c.field(0xB398, 0xFC00, by as u32);
            return;
        }
        let by = if self.eeprom.revision() & 0xFF >= 20 && self.eeprom.byte(35) != 0 { (now - self.sensor + 4) / 8 } else { (now - self.sensor + 5) / 10 };
        if by != self.warmer {
            self.warmer = by;
            for (i, &g) in self.gains.iter().enumerate().skip(1) {
                c.field(0xA300 + 4 * i as u32, 0x7_F000, (g as i32 - by).max(0) as u32);
            }
        }
    }
}

/// Whether the power is set by a temperature sensor ("open loop").
fn by_sensor(kind: Kind, e: &Eeprom) -> bool {
    match kind {
        Ar9280 => e.revision() & 0xFF >= 19 && e.byte(36) != 0,
        Ar9285 => false,
        Ar9287 => e.byte(31) != 0,
    }
}

/// The power that the power tables start with, in dBm.
fn start(kind: Kind, e: &Eeprom) -> i32 {
    match kind {
        Ar9280 if e.revision() & 0xFF >= 21 => e.byte(41) as i8 as i32,
        _ => -5,
    }
}

async fn load<R: Regs>(c: &Card<R>, t: &Table) {
    for &(r, v) in t {
        c.put(r, v).await;
    }
}

/// A word of the EEPROM (ath_pci_eeprom_read).
async fn word<R: Regs>(c: &Card<R>, at: u32) -> Option<u16> {
    c.read(0x2000 + 4 * at);
    if !c.until(0x407C, 0x5_0000, 0).await {
        c.fail("its EEPROM does not answer");
        return None;
    }
    Some(c.read(0x407C) as u16)
}

fn start_noise<R: Regs>(c: &Card<R>, update: bool) {
    c.set(AGC, 1 << 15);
    c.modify(AGC, if update { 0 } else { 1 << 17 }, 1 << 17);
    c.set(AGC, AGC_NOISE);
}

/// The carrier's leak, narrow then wide (ar9285_hw_cl_cal).
async fn leak_once<R: Regs>(c: &Card<R>) -> bool {
    c.set(0xA358, 3);
    c.set(0x9804, 4);
    c.clear(AGC, 1 << 16);
    c.clear(0xA258, 1 << 22);
    c.set(AGC, AGC_CAL);
    if !c.until(AGC, AGC_CAL, 0).await {
        return false;
    }
    c.clear(0x9804, 4);
    c.clear(0xA358, 3);
    c.clear(0x982C, 1 << 15);
    c.set(AGC, 1 << 16);
    c.set(0xA258, 1 << 22);
    c.set(AGC, AGC_CAL);
    if !c.until(AGC, AGC_CAL, 0).await {
        return false;
    }
    c.set(0x982C, 1 << 15);
    c.clear(0xA358, 2);
    c.clear(AGC, 1 << 16);
    true
}

/// What a card on PCI Express wants first (ar9002_hw_configpcipowersave).
pub async fn bus<R: Regs>(c: &Card<R>, kind: Kind) {
    load(c, PCIE).await;
    c.pause(1000).await;
    let late = kind == Ar9285 && c.read(0x7868) & 7 == 1;
    c.write(0x4004, if kind == Ar9280 { 0x0040_073B & !0x4000 } else { 0x004A_05CB & !0x4000 | (late as u32) << 23 });
    c.set(0x4014, 1 << 19);
}
