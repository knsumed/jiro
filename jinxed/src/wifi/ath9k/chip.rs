//! The registers of an AR9271: what it takes to start its radio, to tune it
//! to a channel of 2.4 GHz (20 MHz wide), and to keep it calibrated. After
//! Linux' ath9k (hw.c, ar5008_phy.c, ar9002_phy.c, ar9002_calib.c, calib.c,
//! mac.c); the names in the comments are its own.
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

use super::super::Mac;
use super::eeprom::{self, Eeprom};
use super::{tables, Bus};

/// The noise a quiet channel has, in dBm: at most, at least, usually.
const NOISE: (i32, i32, i32) = (-116, -127, -118);
/// The MAC's clock on 2.4 GHz, in MHz.
const CLOCK: u32 = 44;

const AGC: u32 = 0x9860;
const AGC_CAL: u32 = 1;
const AGC_NOISE: u32 = 2;
const TIMING4: u32 = 0x9920;
const DO_CAL: u32 = 1 << 16;
const STA_ID1: u32 = 0x8004;
const TURBO: u32 = 0x9804;
const RF_CTL3: u32 = 0x9828;

pub struct Chip {
    pub eeprom: Eeprom,
    revision: u32,
    /// The channel it is on, 0 at first.
    channel: u8,
    first: bool,
    /// The last noise readings, and the calibrations' next times.
    noise: [i32; 5],
    long_at: u64,
    short_at: u64,
    /// The receiver's two halves are being compared.
    iq: bool,
}

pub fn mhz(channel: u8) -> u32 {
    2407 + 5 * channel.clamp(1, 13) as u32
}

/// The channel's frequency as the correlators want it (get_delta_slope_vals):
/// mantissa and exponent.
fn slope(x: u32) -> (u32, u32) {
    let exp = 14 + 24 - x.max(1).ilog2();
    ((x + (1 << (24 - exp - 1))) >> (24 - exp), exp - 16)
}

/// The correction for the receiver's two halves, from their powers and
/// their product.
fn iq(i: u32, q: u32, product: u32) -> Option<(u32, u32)> {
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

impl Chip {
    /// Finds the chip awake, and reads what it is. None: told to `b`.
    pub async fn new(b: &Bus) -> Option<Chip> {
        let id = b.read(0x4020).await;
        let (version, revision) = if id & 0xFF == 0xFF { ((id & 0xFFFC_0000) >> 12, id >> 8 & 0xF) } else { (id >> 4 & 0xF, id & 7) };
        b.chip.set(id);
        if version != 0x140 {
            b.fail("the chip is not an AR9271");
            return None;
        }
        if !power_on(b).await || !awake(b).await {
            b.fail("the chip does not wake up");
            return None;
        }
        let magic = b.read(0x2000).await as u16;
        let mut words = [0; eeprom::LEN / 2];
        for (i, w) in words.chunks_mut(8).enumerate() {
            let at = |k: usize| 0x2000 + 4 * (eeprom::START + 8 * i as u32 + k as u32);
            let got = b.read_all(&core::array::from_fn::<u32, 8, _>(at)[..w.len()]).await;
            w.iter_mut().zip(got).for_each(|(w, g)| *w = g as u16);
        }
        let Some(eeprom) = Eeprom::new(magic, &words) else {
            b.fail("its EEPROM is not readable");
            return None;
        };
        // Keys left in the chip would be used.
        for entry in 0..128 {
            for i in 0..8 {
                b.write(0x8800 + 32 * entry + 4 * i, if i == 5 { 7 } else { 0 }).await;
            }
        }
        Some(Chip { eeprom, revision, channel: 0, first: true, noise: [NOISE.2; 5], long_at: 0, short_at: 0, iq: false })
    }

    /// A reset, and all registers again, for `channel` (ath9k_hw_reset).
    pub async fn reset(&mut self, b: &Bus, channel: u8, mac: &Mac, short_slot: bool) -> bool {
        if !awake(b).await {
            return false;
        }
        b.write(0x981C, 0).await;
        if self.first {
            b.write(0x50044, 0x20).await;
            b.flush().await;
        }
        let busy = b.read(0x840).await != 0 || b.read(8).await & 4 != 0;
        if !mac_reset(b, busy).await || !awake(b).await {
            return false;
        }
        // The clocks (init_pll).
        b.write(0x7014, 0x142C).await;
        b.flush().await;
        b.pause().await;
        b.write(0x50040, 0x304).await;
        b.flush().await;
        b.pause().await;
        b.write(0x7048, 2).await;
        if self.first {
            b.write(0x50044, 0x4000).await;
            b.flush().await;
            self.first = false;
        }
        b.set(0x4054, 1 << 17).await;

        // process_ini
        b.write(0x9800, 7).await;
        b.write(0x9830, 1).await;
        b.write(0x9830, 0).await;
        load(b, tables::MODES).await;
        load(b, if self.eeprom.high_power() { tables::GAIN_HIGH } else { tables::GAIN_NORMAL }).await;
        if self.revision == 0 {
            b.set(0x9910, 1).await;
            b.field(RF_CTL3, 0xFF00_0000, 0xA).await;
        }
        load(b, tables::COMMON).await;
        b.set(0x8048, 0x0200_0020).await;
        b.modify(0x8344, 0x80, 0x40).await;
        channel_registers(b).await;
        b.write(0x99A4, 1).await;
        b.write(0xA39C, 1).await;
        b.write(0x832C, 1).await;
        if !self.power(b, channel).await {
            return false;
        }

        b.write(0xA200, 4).await;
        b.field(0x8060, 0xFFFF_0000, 0xC7FF).await;
        self.tune(b, channel).await;
        self.board(b).await;

        // Its address, as a station (reset_opmode).
        let word = |i: usize| u32::from_le_bytes([mac[i], mac[i + 1], *mac.get(i + 2).unwrap_or(&0), *mac.get(i + 3).unwrap_or(&0)]);
        b.write(0x8000, word(0)).await;
        b.write(STA_ID1, 0x9880_0000 | word(4)).await;
        b.write(0x80E0, !0).await;
        b.write(0x80E4, 0xFFFF).await;
        b.write(0x8058, 1).await;
        b.write(0x80, !0).await;
        b.write(0x8018, 0x700).await;
        b.clear(0x14, 0x20).await;
        synth(b, channel).await;

        queues(b).await;
        // Interrupts, for the firmware (init_interrupt_masks).
        b.write(0xA0, 0x8180_0964).await;
        b.write(0xAC, 1 << 23).await;
        b.write(0x4028, !0).await;
        b.write(0x402C, 0x23F60).await;
        b.write(0x4034, 0).await;
        // Priorities (init_qos).
        b.write(0x8118, 0x100AA).await;
        b.write(0x811C, 0x3210).await;
        b.write(0x8108, 0x52).await;
        b.write(0x81EC, 0xFF).await;
        for r in [0x81F0, 0x81F4, 0x81F8, 0x81FC] {
            b.write(r, !0).await;
        }
        times(b, short_slot).await;
        b.set(STA_ID1, 1 << 29).await;
        // How it moves frames (set_dma), and gathers interrupts.
        b.set(0x4024, 4).await;
        b.modify(0x30, 5 | 0x40, 7 | 0x3F0).await;
        b.modify(0x34, 5, 7).await;
        b.write(0x8114, 0x200).await;
        b.write(0x4080, 8).await;
        b.write(0x2C, 700 << 16 | 250).await;
        b.write(0x981C, 1).await;
        b.flush().await;
        if !self.calibrate_first(b).await {
            return false;
        }
        b.write(0x1F04, 3).await;
        b.write(0x14, 0xA).await;
        self.channel = channel;
        self.started(b);
        b.good()
    }

    /// To another channel, without a reset (ath9k_hw_channel_change).
    pub async fn change(&mut self, b: &Bus, channel: u8) -> bool {
        b.write(0x997C, 1).await;
        if !b.until(0x9C20, 1, 1).await {
            return false;
        }
        channel_registers(b).await;
        synth(b, channel).await;
        if !self.power(b, channel).await {
            return false;
        }
        self.tune(b, channel).await;
        b.write(0x981C, 1).await;
        b.flush().await;
        b.write(0x997C, 0).await;
        self.noise = [NOISE.2; 5];
        self.load_noise(b).await;
        self.start_noise(b, true).await;
        // The first of them shares its register with another value.
        for &(r, v) in tables::NOISE {
            if r == 0xA208 {
                b.modify(r as u32, v & 0x3F, 0x3F).await;
            } else {
                b.write(r as u32, v).await;
            }
        }
        self.channel = channel;
        self.started(b);
        b.good()
    }

    fn started(&mut self, b: &Bus) {
        (self.long_at, self.short_at, self.iq) = (b.now() + 1000, b.now() + 1000, false);
    }

    /// From time to time, on the access point's channel (ath9k_hw_calibrate).
    pub async fn care(&mut self, b: &Bus) {
        if b.now() >= self.short_at {
            self.short_at = b.now() + 1000;
            if !self.iq {
                b.field(TIMING4, 0xF000, 10).await;
                b.write(0x99F0, 0).await;
                b.set(TIMING4, DO_CAL).await;
                self.iq = true;
            } else if b.read(TIMING4).await & DO_CAL == 0 {
                let [i, q, product, ..] = b.read_all(&[0x9C10, 0x9C14, 0x9C18]).await;
                if let Some((a, c)) = iq(i, q, product) {
                    b.modify(TIMING4, (a << 5 & 0x7E0) | (c & 0x1F) | 0x800, 0x7FF).await;
                }
                self.short_at = u64::MAX;
            }
        }
        if b.now() >= self.long_at {
            self.long_at = b.now() + 30_000;
            if b.read(AGC).await & AGC_NOISE == 0 {
                let v = b.read(0x9864).await >> 20 & 0x1FF;
                let v = if v & 0x100 != 0 { v as i32 - 0x200 } else { v as i32 };
                self.noise.rotate_left(1);
                self.noise[4] = if v > NOISE.0 { NOISE.0 } else if v < NOISE.1 { NOISE.2 } else { v };
                self.load_noise(b).await;
            }
            self.start_noise(b, false).await;
            amplifier(b).await;
        }
    }

    /// The filter for the frames wanted, and the receiver on.
    pub async fn listen(&mut self, b: &Bus, scanning: bool) {
        b.write(8, 4).await;
        b.write(0x803C, 0x1407 | if scanning { 0x10 } else { 0x200 }).await;
        b.write(0x810C, 0).await;
        b.clear(0x34, 0x10).await;
        b.write(0x8040, !0).await;
        b.write(0x8044, !0).await;
        b.clear(0x8048, 0x0200_0020).await;
        b.flush().await;
    }

    async fn power(&mut self, b: &Bus, channel: u8) -> bool {
        let Some(p) = self.eeprom.power(mhz(channel)) else {
            b.fail("its EEPROM has no usable calibration");
            return false;
        };
        b.modify(0xA258, p.count << 14 | p.gains[0] << 16 | p.gains[1] << 18, 0x3F_C000).await;
        let bounds = p.bounds.iter().enumerate().fold(p.overlap as u32, |r, (i, &v)| r | (v as u32 & 0x3F) << (4 + 6 * i));
        b.write(0xA26C, bounds).await;
        for (i, w) in p.table.chunks(4).enumerate() {
            b.write(0xA280 + 4 * i as u32, u32::from_le_bytes([w[0], w[1], w[2], w[3]])).await;
        }
        // The registers count from -5 dBm.
        let reg = |r: [u8; 4]| u32::from_le_bytes(r.map(|p| (p + 10) & 0x3F));
        let (c, o, h) = (p.cck, p.ofdm, p.ht);
        b.write(0x9934, reg([o[0]; 4])).await;
        b.write(0x9938, reg(o)).await;
        b.write(0xA234, reg([c[0], o[0], c[1], c[1]])).await;
        b.write(0xA238, reg([c[2], c[2], c[3], c[3]])).await;
        b.write(0xA38C, reg([h[0], h[1], h[2], h[3]])).await;
        b.write(0xA390, reg([h[4], h[5], h[6], h[7]])).await;
        b.write(0x993C, 63).await;
        true
    }

    /// What depends on the frequency besides the synthesizer.
    async fn tune(&mut self, b: &Bus, channel: u8) {
        let x = 0x6400_0000 / mhz(channel);
        let (man, exp) = slope(x);
        b.modify(0x9814, (man << 17) | (exp << 13 & 0x1E000), 0xFFFF_E000).await;
        let (man, exp) = slope(9 * x / 10);
        b.modify(0x99D0, (man << 4 & 0x7FFF0) | (exp & 0xF), 0x7FFFF).await;

        // Frequencies it disturbs itself are left out (spur_mitigate).
        b.clear(0xA22C, 0x40).await;
        let near = self.eeprom.spurs().map(|s| s - mhz(channel) as i32).find(|s| (-9..10).contains(s));
        let Some(spur) = near else { return };
        b.set(TIMING4, 0xF000_0000).await;
        b.write(0x994C, 0x03FF_FF28).await;
        let phase = (spur * 524_288 / 10) as u32 & 0xF_FFFF;
        let freq = (spur * 2048 / 44) as u32 & 0x3FF;
        b.write(0x99A0, 1 << 30 | freq << 20 | phase).await;
        b.write(0x99C0, 0).await;
        let bin = spur * 320;
        for (i, (pilot, chan)) in [(0x9980, 0x9998), (0x9984, 0x999C), (0xA3B0, 0x99D4), (0xA3B4, 0x99D8)].into_iter().enumerate() {
            let first = -6000 + 3000 * i as i32 + if i > 1 { 100 } else { 0 };
            let mask = (0..30).filter(|k| (first + 100 * k - bin).abs() < 100).fold(0, |m, k| m | 1 << k);
            b.write(pilot, mask).await;
            b.write(chan, mask).await;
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
            b.write(r, v).await;
            b.write(copy, v).await;
        }
    }

    /// What the EEPROM says of the adapter's own parts (set_board_values).
    async fn board(&mut self, b: &Bus) {
        let e = &self.eeprom;
        let rev = e.revision();
        b.write(0x9964, e.modal_long(4)).await;
        b.set(0x9960, e.modal_long(0)).await;
        b.modify(TIMING4, (e.modal(22) << 5 & 0x7E0) | (e.modal(23) & 0x1F), 0x7FF).await;
        let mut attenuation = 23;
        if rev >= 3 {
            attenuation = e.modal(10);
            let gain = (e.modal(32) << 12 & 0x1F000) | (e.modal(31) & 0x3F) | (e.modal(35) << 17 & 0x3E_0000) | (e.modal(34) << 6 & 0xFC0);
            for r in [0xA20C, 0xB20C] {
                b.modify(r, gain, 0x3F_FFFF).await;
            }
        }
        for r in [0x9848, 0xA848] {
            b.modify(r, (attenuation << 7 & 0x3F80) | (e.modal(11) << 14 & 0x1F_C000), 0x1F_FF80).await;
        }
        let version = e.modal(37);
        if version >= 3 {
            let (one, two) = (e.halves(39).1, e.halves(41).1);
            let v = (one & 1) << 24 | (two & 3) << 25 | (two >> 2 & 3) << 27 | (one >> 1 & 1) << 29 | (one >> 2 & 1) << 30;
            b.modify(0x99AC, v, 0x7F00_0000).await;
            b.modify(0xA208, (one >> 3 & 1) << 13, 1 << 13).await;
        }
        // The output stages' currents.
        let (ob, db1, db2) = (e.halves(25), e.halves(26), e.halves(36));
        let ob = match version {
            2.. => [ob.0, ob.1, e.halves(38).0],
            1 => [ob.0, ob.1, ob.1],
            _ => [ob.0; 3],
        };
        let db2 = if version >= 1 { db2.0 } else { db1.0 };
        b.modify(0x7828, (ob[0] & 7) << 18 | (ob[1] & 7) << 15 | (ob[2] & 7) << 12 | (db1.0 & 7) << 21, 0xFF_F000).await;
        b.modify(0x782C, (db2 & 7) << 29, 0xE000_0000).await;
        b.field(0x9844, 0x3F80, e.modal(9)).await;
        b.field(0x9850, 0xFF, e.modal(12)).await;
        b.set(0x9834, e.modal(15) * 0x0101_0000 | e.modal(17) * 0x0101).await;
        b.field(RF_CTL3, 0xFF_0000, e.modal(16)).await;
        b.field(0x9864, 0xF_F000, e.modal(18)).await;
        b.field(0x99B8, 0xFF, e.modal(18)).await;
        if rev >= 2 {
            b.modify(0x9824, e.modal(28) | e.modal(29) << 8, 0xFFFF).await;
        }
        let scale = e.modal(46) & 0x1F;
        if !e.high_power() && scale != 0 {
            for (r, mask) in [(0xA278, 0x210_8421), (0xA394, 0x210_8421), (0xA3DC, 0x210_8421), (0xA27C, 0x8021), (0xA398, 0x21), (0xA3E0, 0x21)] {
                b.modify(r, mask * scale, mask * 0x1F).await;
            }
        }
    }

    /// After a reset (init_cal).
    async fn calibrate_first(&mut self, b: &Bus) -> bool {
        // The carrier's leak, narrow then wide (ar9285_hw_cl_cal).
        b.set(0xA358, 3).await;
        b.set(TURBO, 4).await;
        b.clear(AGC, 1 << 16).await;
        b.clear(0xA258, 1 << 22).await;
        b.set(AGC, AGC_CAL).await;
        let narrow = b.until(AGC, AGC_CAL, 0).await;
        b.clear(TURBO, 4).await;
        b.clear(0xA358, 3).await;
        b.clear(0x982C, 1 << 15).await;
        b.set(AGC, 1 << 16).await;
        b.set(0xA258, 1 << 22).await;
        b.set(AGC, AGC_CAL).await;
        if !narrow || !b.until(AGC, AGC_CAL, 0).await {
            b.note.set("the calibration did not end (a noisy place?)");
            return false;
        }
        b.set(0x982C, 1 << 15).await;
        b.clear(0xA358, 2).await;
        b.clear(AGC, 1 << 16).await;
        amplifier(b).await;
        self.noise = [NOISE.2; 5];
        self.load_noise(b).await;
        self.start_noise(b, true).await;
        true
    }

    async fn start_noise(&mut self, b: &Bus, update: bool) {
        b.modify(AGC, 1 << 15 | if update { 0 } else { 1 << 17 }, 1 << 17).await;
        b.set(AGC, AGC_NOISE).await;
    }

    /// Tells the chip the noise measured before.
    async fn load_noise(&mut self, b: &Bus) {
        let mut sorted = self.noise;
        sorted.sort_unstable();
        b.modify(0x9864, (sorted[2] as u32) << 1 & 0x1FF, 0x1FF).await;
        b.clear(AGC, AGC_NOISE).await;
        b.flush().await;
        b.clear(AGC, 1 << 15 | 1 << 17).await;
        b.set(AGC, AGC_NOISE).await;
        // It may hear a frame now: the next time then.
        if b.until(AGC, AGC_NOISE, 0).await {
            b.modify(0x9864, (-50i32 as u32) << 1 & 0x1FF, 0x1FF).await;
        }
    }
}

async fn load(b: &Bus, t: &tables::Table) {
    for &(r, v) in t {
        b.write(r as u32, v).await;
    }
}

/// ath9k_hw_set_power_awake
async fn awake(b: &Bus) -> bool {
    if b.read(0x7044).await & 0xF == 1 && !power_on(b).await {
        return false;
    }
    b.set(0x704C, 1).await;
    let on = b.until(0x7044, 0xF, 2).await;
    b.clear(STA_ID1, 1 << 18).await;
    on
}

/// ath9k_hw_set_reset_power_on
async fn power_on(b: &Bus) -> bool {
    b.write(0x704C, 3).await;
    b.write(0x4000, 1).await;
    b.write(0x7040, 0).await;
    b.flush().await;
    b.write(0x4000, 0).await;
    b.write(0x7040, 1).await;
    b.until(0x7044, 0xF, 2).await && mac_reset(b, false).await
}

/// ath9k_hw_set_reset
async fn mac_reset(b: &Bus, cold: bool) -> bool {
    b.write(0x704C, 3).await;
    if b.read(0x4028).await & 0x3000 != 0 {
        b.write(0x402C, 0).await;
        b.write(0x4000, 0x101).await;
    } else {
        b.write(0x4000, 1).await;
    }
    b.write(0x7000, if cold { 3 } else { 1 }).await;
    b.flush().await;
    b.write(0x7000, 0).await;
    let done = b.until(0x7000, 3, 0).await;
    b.write(0x4000, 0).await;
    b.flush().await;
    done
}

async fn channel_registers(b: &Bus) {
    let fifo = b.read(TURBO).await & 0x800;
    b.write(TURBO, 0x3C0 | fifo).await;
    b.write(0x8318, 0).await;
    b.write(0x64, 25 << 16).await;
    b.write(0x6C, 0xF << 16).await;
}

/// The synthesizer (ar9002_hw_set_channel).
async fn synth(b: &Bus, channel: u8) {
    b.clear(0xA204, 0x10).await;
    let old = b.read(0x9874).await & 0xC000_0000;
    b.write(0x9874, old | 3 << 28 | mhz(channel) * 0x1_0000 / 15).await;
}

/// The transmit queues: four of data, 8 for what waits for a beacon and 9
/// for beacons, which only access points use but the firmware sets up.
async fn queues(b: &Bus) {
    for q in 0..10 {
        b.write(0x1000 + 4 * q, 1 << q).await;
    }
    for q in [0, 1, 2, 3, 8, 9] {
        // Shortest and longest wait, and the pause before it.
        let wait = if q == 9 { 1 << 20 } else { 15 | 1023 << 10 | 2 << 20 };
        b.write(0x1040 + 4 * q, wait).await;
        b.write(0x1080 + 4 * q, 0x8200A).await;
        b.write(0x9C0 + 4 * q, 0x800 | [0x62, 0xA2][(q == 9) as usize] * (q > 7) as u32).await;
        b.write(0x1100 + 4 * q, 0x1102 | [0x4_0000, 0x25_0000][(q == 9) as usize] * (q > 7) as u32).await;
        b.write(0x10C0 + 4 * q, 0).await;
    }
    // A frame's descriptor done, and the end of a list: for the firmware.
    b.write(0xA4, 0x10F << 16).await;
    b.write(0xA8, 0x10F << 16).await;
}

/// How long to wait for an answer and between frames (init_global_settings).
pub async fn times(b: &Bus, short_slot: bool) {
    let slot = if short_slot { 9 } else { 20 };
    b.write(0x1030, 8 * CLOCK).await;
    b.write(0x1070, slot * CLOCK).await;
    b.modify(0x8014, 64 * CLOCK | 48 * CLOCK << 16, 0x3FFF_3FFF).await;
    b.modify(0x801C, CLOCK - 1, 0x7F).await;
}

/// The amplifier's offset, bit by bit (ar9271_hw_pa_cal).
async fn amplifier(b: &Bus) {
    const KEPT: [u32; 8] = [0x786C, 0x7854, 0x7820, 0x7824, 0x7868, 0x783C, 0x7838, 0x7828];
    let old = b.read_all(&KEPT).await;
    if !b.good() {
        return;
    }
    b.clear(0x7834, 1).await;
    b.set(0x9808, 1 << 27).await;
    b.set(0x786C, 1 << 23).await;
    b.set(0x7854, 0x1A0).await;
    b.clear(0x7824, 1 << 12).await;
    b.clear(0x7838, 0xE000_0002).await;
    b.clear(0x7820, 0x0380_0800).await;
    b.field(0x783C, 0x1_C000, 7).await;
    b.field(0x7828, 0xFFF, 0xFFF).await;
    b.write(0x7868, 0xCA03_58A0).await;
    b.flush().await;
    b.clear(0x7834, 0x07F0_0000).await;
    for i in (21..27).rev() {
        let with = b.read(0x7834).await | 1 << i;
        b.write(0x7834, with).await;
        b.flush().await;
        let over = b.read(0x7840).await & 1;
        b.write(0x7834, with & !(1 << i) | over << i).await;
    }
    b.set(0x7834, 1).await;
    b.clear(0x9808, 1 << 27).await;
    for (r, v) in KEPT.into_iter().zip(old) {
        b.write(r, v).await;
    }
    b.flush().await;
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
        assert!((1..=13).all(|c| slope(0x6400_0000 / mhz(c)).0 < 1 << 15));
    }

    #[test]
    fn halves_of_the_receiver() {
        assert_eq!(iq(0, 0, 5), None);
        assert_eq!(iq(6400, 6400, 0), Some((0x40, 0)));
        assert_eq!(iq(6400, 6400, 500u32.wrapping_neg()), Some((10, 0)));
        assert_eq!(iq(25600, 6400, 0), Some((0x40, 15)));
    }
}
