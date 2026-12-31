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
use super::common::{self, iq, mhz, Steps, DO_CAL, TIMING4};
use super::eeprom::{Eeprom, SMALL};
use super::{tables, Bus};

/// The noise a quiet channel has, in dBm: at most, at least, usually.
const NOISE: (i32, i32, i32) = (-116, -127, -118);
/// The MAC's clock on 2.4 GHz, in MHz.
const CLOCK: u32 = 44;

const AGC: u32 = 0x9860;
const AGC_CAL: u32 = 1;
const AGC_NOISE: u32 = 2;
const STA_ID1: u32 = 0x8004;
const TURBO: u32 = 0x9804;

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
        let mut words = [0; SMALL.len / 2];
        for (i, w) in words.chunks_mut(8).enumerate() {
            let at = |k: usize| 0x2000 + 4 * (SMALL.start + 8 * i as u32 + k as u32);
            let got = b.read_all(&core::array::from_fn::<u32, 8, _>(at)[..w.len()]).await;
            w.iter_mut().zip(got).for_each(|(w, g)| *w = g as u16);
        }
        let Some(eeprom) = Eeprom::new(&SMALL, magic, &words) else {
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
            b.field(0x9828, 0xFF00_0000, 0xA).await;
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
        apply(b, &common::spurs(&self.eeprom, mhz(channel))).await;
        apply(b, &common::board_small(&self.eeprom, true)).await;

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
        apply(b, &common::spurs(&self.eeprom, mhz(channel))).await;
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
        let mhz = mhz(channel);
        let Some((p, d)) = self.eeprom.power(mhz, 1).and_then(|p| Some((self.eeprom.detector(mhz, 0, &p)?, p))).map(|(d, p)| (p, d)) else {
            b.fail("its EEPROM has no usable calibration");
            return false;
        };
        apply(b, &common::gains(&p)).await;
        apply(b, &common::detector(&p, &d)).await;
        apply(b, &common::rates(&p, 10)).await;
        true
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

async fn apply(b: &Bus, s: &Steps) {
    for &(r, v, mask) in s.list() {
        if mask == !0 {
            b.write(r, v).await;
        } else {
            b.modify(r, v, mask).await;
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
