//! The half of a card's chip that all of the family have alike: its sleep,
//! its resets, whose frames it takes, its transmit queue, its times. After
//! Linux' ath9k (hw.c, mac.c); the names in the comments are its own.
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
use super::pci::{Card, HEAD};
use crate::device::Regs;

pub const STA_ID1: u32 = 0x8004;
/// The receiver off, and what it is at cut short.
pub const DEAF: u32 = 0x0200_0020;

/// ath9k_hw_set_power_awake
pub async fn awake<R: Regs>(c: &Card<R>) -> bool {
    bridge(c).await;
    if c.read(0x7044) & 0xF == 1 && !power_on(c).await {
        return false;
    }
    c.set(0x704C, 1);
    c.pause(50).await;
    let mut on = false;
    for _ in 0..200 {
        on = c.read(0x7044) & 0xF == 2;
        if on {
            break;
        }
        c.pause(50).await;
        c.set(0x704C, 1);
    }
    c.clear(STA_ID1, 1 << 18);
    on
}

/// The part that is on the PC's bus, of those from the AR9300 on.
async fn bridge<R: Regs>(c: &Card<R>) {
    if c.gen.get() >= Gen::Edma {
        c.write(0x4004, c.bridge.get());
        c.pause(10).await;
    }
}

/// ath9k_hw_set_reset_power_on
pub async fn power_on<R: Regs>(c: &Card<R>) -> bool {
    let old = c.gen.get() == Gen::Rings;
    bridge(c).await;
    c.write(0x704C, 3);
    if old {
        c.write(0x4000, 1);
    }
    c.write(0x7040, 0);
    c.pause(2).await;
    if old {
        c.write(0x4000, 0);
    }
    c.write(0x7040, 1);
    c.until(0x7044, 0xF, 2).await && reset(c, false).await
}

/// ath9k_hw_set_reset
pub async fn reset<R: Regs>(c: &Card<R>, cold: bool) -> bool {
    let old = c.gen.get() == Gen::Rings;
    bridge(c).await;
    c.write(0x704C, 3);
    // The bus had trouble: its half too, then.
    if c.read(0x4028) & 0x3000 != 0 {
        c.write(0x402C, 0);
        c.write(0x4000, 0x100 | old as u32);
    } else if old {
        c.write(0x4000, 1);
    }
    if c.gen.get() == Gen::Halts {
        c.set(0x14, 0x800);
        c.until(0x14, 0x1000, 0x1000).await;
        c.clear(0x14, 0x800);
    }
    c.write(0x7000, if cold { 3 } else { 1 });
    c.pause(if old { 100 } else { 50 }).await;
    c.write(0x7000, 0);
    let done = c.until(0x7000, 3, 0).await;
    c.write(0x4000, 0);
    done
}

/// How the chips differ in the half that is the same for a generation.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gen {
    /// Frames in lists of descriptors.
    Rings,
    /// Each one's address goes into a register, what became of those sent
    /// into a ring.
    Edma,
    /// The same, and a transfer under way during a reset hangs the bus.
    Halts,
}

/// How a reset ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum End {
    Works,
    /// Its calibration did not: a noisy place, as a rule.
    Noisy,
    Broken,
}

/// The laptop's switch for the radio, on a pin of the chip.
pub struct Switch {
    pin: u32,
    /// The radio is off while the pin is this.
    off: bool,
    /// The register and the bit that say what it is.
    at: (u32, u32),
    /// Those that connect it: the pin's direction, its polarity, what comes
    /// in, from which pin, and what the radio listens to.
    wires: [u32; 5],
}

impl Switch {
    /// From `rfSilent` in the EEPROM: none, or one on a pin that the chip,
    /// which has `pins`, may not have. `mask`: the bits that say which.
    pub fn new(silent: u16, mask: u32, pins: u32, at: (u32, u32), wires: [u32; 5]) -> Result<Option<Switch>, &'static str> {
        let pin = silent as u32 >> 2 & mask;
        match silent & 1 {
            0 => Ok(None),
            _ if pin >= pins => Err("its EEPROM has a switch that the chip has not"),
            _ => Ok(Some(Switch { pin, off: silent & 2 != 0, at: (at.0, at.1 + pin), wires })),
        }
    }

    pub fn is_off<R: Regs>(&self, c: &Card<R>) -> bool {
        (c.read(self.at.0) >> self.at.1 & 1 != 0) == self.off
    }

    /// So that the chip obeys it, whatever jinxed does (OpenBSD's
    /// rfsilent_init).
    pub fn connect<R: Regs>(&self, c: &Card<R>) {
        let [direction, polarity, comes_in, from, radio] = self.wires;
        c.set(comes_in, 1 << 15);
        c.clear(from, 0xF0);
        c.clear(direction, 3 << (2 * self.pin));
        c.set(radio, 1 << 13);
        if !self.off {
            c.set(polarity, 1 << self.pin);
        }
    }
}

/// Its address, as a station (reset_opmode).
pub fn station<R: Regs>(c: &Card<R>, mac: &Mac) {
    // Keys that another system left would be used. In pairs: the chip takes
    // the first word of each with the second.
    for entry in 0..128 {
        for i in 0..8 {
            c.write(0x8800 + 32 * entry + 4 * i, if i == 5 { 7 } else { 0 });
        }
    }
    c.write(0x8000, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
    c.write(STA_ID1, 0x9880_0000 | u16::from_le_bytes([mac[4], mac[5]]) as u32);
    c.write(0x80E0, !0);
    c.write(0x80E4, 0xFFFF);
    c.write(0x8058, 1);
    c.write(0x8008, 0);
    c.write(0x800C, 0);
    c.write(0x80, !0);
    c.write(0x8018, 0x700);
    c.clear(0x14, 0x20);
}

/// The access point it is with, or none (write_associd).
pub fn associate<R: Regs>(c: &Card<R>, bssid: &Mac, aid: u16) {
    c.write(0x8008, u32::from_le_bytes([bssid[0], bssid[1], bssid[2], bssid[3]]));
    c.write(0x800C, u16::from_le_bytes([bssid[4], bssid[5]]) as u32 | (aid as u32 & 0x3FFF) << 16);
}

/// The transmit queue: one, for all frames (init_queues, resettxqueue).
pub fn queue<R: Regs>(c: &Card<R>) {
    for q in 0..10 {
        c.write(0x1000 + 4 * q, 1 << q);
    }
    // Shortest and longest wait, and the pause before it; how often a frame
    // is sent again; the queue does not start before its frames are there.
    c.write(0x1040, 15 | 1023 << 10 | 2 << 20);
    c.write(0x1080, 0x8200A);
    c.write(0x9C0, 0x800);
    c.write(0x1100, 0x1102);
    c.write(0x10C0, 0);
    for r in [0xA4, 0xA8, 0xAC] {
        c.write(r, 0);
    }
    if c.gen.get() >= Gen::Edma {
        c.write(0xA44, 1);
    }
}

/// init_interrupt_masks, though the PC is never interrupted; init_qos.
pub fn quiet<R: Regs>(c: &Card<R>) {
    c.write(0xA0, 0x8180_0964 | (c.gen.get() >= Gen::Edma) as u32);
    c.write(0xAC, 1 << 23);
    c.write(0x4028, !0);
    c.write(0x402C, 0x23F60);
    c.write(0x4034, 0);
    c.write(0x8118, 0x100AA);
    c.write(0x811C, 0x3210);
    c.write(0x8108, 0x52);
    c.write(0x81EC, 0xFF);
    for r in [0x81F0, 0x81F4, 0x81F8, 0x81FC] {
        c.write(r, !0);
    }
}

/// How long to wait for an answer and between frames, for a MAC that runs at
/// `clock` MHz (init_global_settings).
pub fn times<R: Regs>(c: &Card<R>, clock: u32, high: bool, short_slot: bool) {
    let slot = if short_slot || high { 9 } else { 20 };
    let (sifs, ack, cts) = if high { (14, 16 + slot, 16 + slot) } else { (8, 64, 48) };
    c.write(0x1030, sifs * clock);
    c.write(0x1070, slot * clock);
    c.modify(0x8014, ack * clock | (cts * clock) << 16, 0x3FFF_3FFF);
}

/// How it reads and writes the PC's memory (set_dma). `half`: the chip has
/// room for one long frame only.
pub fn memory<R: Regs>(c: &Card<R>, half: bool) {
    if c.gen.get() == Gen::Rings {
        c.set(0x4024, 4);
        c.modify(0x30, 5 | if half { 0x40 } else { 0x80 }, 7 | 0x3F0);
    } else {
        c.modify(0x30, 5, 7);
        c.modify(0x18, 0x101, 0x3F0F);
        c.write(0x60, 4096 - HEAD as u32);
    }
    c.modify(0x34, 5, 7);
    c.write(0x8114, 0x200);
    c.write(0x8340, if half { 0x380 } else { 0x700 });
}

/// The receiver on, for the frames wanted (ath_opmode_init,
/// startpcureceive). `all`: beacons of all networks, not only of ours.
pub fn listen<R: Regs>(c: &Card<R>, all: bool) {
    c.write(0x803C, 0x407 | if all { 0x10 } else { 0x200 });
    c.write(0x810C, 0);
    c.clear(0x34, 0x10);
    c.write(0x8040, !0);
    c.write(0x8044, !0);
    // The station has its own keys: the chip opens and closes nothing.
    c.modify(0x8048, 0x18, DEAF);
}

/// Both directions stop (abort_tx_dma, stopdmarecv). It may fail: a reset
/// comes after it, and stops what goes on.
pub async fn halt<R: Regs>(c: &Card<R>) {
    c.write(0x880, 0x3FF);
    c.set(0x8120, 0x104_0000);
    c.set(0x8048, 1 << 22);
    c.set(0x10F0, 1 << 28);
    c.until(0xA00, 3, 0).await;
    c.clear(0x8120, 0x104_0000);
    c.clear(0x8048, 1 << 22);
    c.clear(0x10F0, 1 << 28);
    c.write(0x880, 0);
    c.set(0x8048, DEAF);
    c.write(0x803C, 0);
    c.write(8, 0x20);
    c.until(8, if c.gen.get() == Gen::Rings { 4 } else { 12 }, 0).await;
}

/// The noise of a quiet channel, for each antenna: the last five times
/// (calib.c).
pub struct Noise {
    /// The registers that start it, and that have it for the first antenna.
    agc: u32,
    level: u32,
    seen: [[i32; 5]; 3],
}

/// Most, least and usual, in dBm.
pub type Limits = (i32, i32, i32);
const MEASURES: u32 = 2;

impl Noise {
    pub const fn new(agc: u32, level: u32) -> Noise {
        Noise { agc, level, seen: [[0; 5]; 3] }
    }

    fn put<R: Regs>(&self, c: &Card<R>, ears: u8, v: impl Fn(usize) -> i32) {
        for i in (0..3).filter(|i| ears >> i & 1 != 0) {
            c.modify(self.level + 0x1000 * i as u32, (v(i) as u32) << 1 & 0x1FF, 0x1FF);
        }
    }

    /// Tells the chip the noise measured before.
    async fn load<R: Regs>(&self, c: &Card<R>, ears: u8) {
        self.put(c, ears, |i| {
            let mut n = self.seen[i];
            n.sort_unstable();
            n[2]
        });
        c.clear(self.agc, 1 << 15);
        c.clear(self.agc, 1 << 17);
        c.set(self.agc, MEASURES);
        // It may hear a frame now: the next time then.
        if c.until(self.agc, MEASURES, 0).await {
            self.put(c, ears, |_| -50);
        }
    }

    pub fn start<R: Regs>(&self, c: &Card<R>, update: bool) {
        c.set(self.agc, 1 << 15);
        c.modify(self.agc, if update { 0 } else { 1 << 17 }, 1 << 17);
        c.set(self.agc, MEASURES);
    }

    /// After a reset.
    pub async fn first<R: Regs>(&mut self, c: &Card<R>, ears: u8, usual: i32) {
        self.seen = [[usual; 5]; 3];
        self.load(c, ears).await;
        self.start(c, true);
    }

    /// False: it still measures.
    pub async fn again<R: Regs>(&mut self, c: &Card<R>, ears: u8, (most, least, usual): Limits) -> bool {
        if self.measures(c) {
            return false;
        }
        for i in (0..3).filter(|i| ears >> i & 1 != 0) {
            let v = (c.read(self.level + 0x1000 * i as u32) << 3) as i32 >> 23;
            self.seen[i].rotate_left(1);
            self.seen[i][4] = if v > most { most } else if v < least { usual } else { v };
        }
        self.load(c, ears).await;
        true
    }

    pub fn measures<R: Regs>(&self, c: &Card<R>) -> bool {
        c.read(self.agc) & MEASURES != 0
    }
}
