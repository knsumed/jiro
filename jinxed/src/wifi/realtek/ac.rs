//! Realtek's chips of 802.11ac whose program runs on their "3081" (`first`
//! has the two before them): RTL8811CU
//! and RTL8821C, RTL8812BU and RTL8822B, RTL8812CU and RTL8822C. How they are
//! started and tuned follows Linux' drivers/net/wireless/realtek/rtw88
//! (mac.c, fw.c, phy.c, efuse.c, coex.c, usb.c, pci.c, rtw8821c.c,
//! rtw8822b.c, rtw8822c.c), "GPL-2.0 OR BSD-3-Clause", under the second:
//!
//! Copyright(c) 2018-2019  Realtek Corporation
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions are
//! met: 1. Redistributions of source code must retain the above copyright
//! notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//! notice, this list of conditions and the following disclaimer in the
//! documentation and/or other materials provided with the distribution.
//! 3. Neither the name of the copyright holder nor the names of its
//! contributors may be used to endorse or promote products derived from this
//! software without specific prior written permission.
//!
//! THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
//! IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO,
//! THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
//! PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
//! CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
//! EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
//! PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
//! PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
//! LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
//! NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
//! SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//!
//! Only 2.4 GHz, 20 MHz wide and one stream; keys stay with the station. Not
//! taken over: the 8822C's predistortion (DPK, gain K), for which it sends
//! more quietly at the slowest rates, and power that follows the temperature.

mod first;
mod tables;

use super::{le32, Bus, Goal, Mac, Model, Peer, Wires, MCS0};
use crate::wifi::frame::is_group;
use tables::*;

/// Registers, by their makers' names.
const SYS_FUNC_EN: u16 = 0x002;
const RSV_CTRL: u16 = 0x01C;
const GPIO_MUXCFG: u16 = 0x040;
const LED_CFG: u16 = 0x04C;
const PAD_CTRL1: u16 = 0x064;
const MCUFW_CTRL: u16 = 0x080;
const SYS_CFG1: u16 = 0x0F0;
const SYS_STATUS1: u16 = 0x0F4;
const CR: u16 = 0x100;
const MSR: u16 = 0x102;
const TXDMA_PQ_MAP: u16 = 0x10C;
const C2HEVT: u16 = 0x1A0;
const HMETFR: u16 = 0x1CC;
const FIFOPAGE_CTRL_2: u16 = 0x204;
const AUTO_LLT: u16 = 0x208;
const TXDMA_OFFSET_CHK: u16 = 0x20C;
const RQPN_CTRL_2: u16 = 0x22C;
const FIFOPAGE_INFO_1: u16 = 0x230;
const FWHW_TXQ_CTRL: u16 = 0x420;
const RRSR: u16 = 0x440;
const TXPAUSE: u16 = 0x522;
const BCN_CTRL: u16 = 0x550;
const RCR: u16 = 0x608;
const RXFLTMAP2: u16 = 0x6A4;
const CPU_DMEM_CON: u16 = 0x1080;
const DDMA: u16 = 0x1200;
const H2CQ_CSR: u16 = 0x1330;
const LTECOEX: u16 = 0x1700;

/// What the MAC takes in: broadcasts, multicasts, frames for this station;
/// with how they arrived.
const RCR_IDLE: u32 = 0x7400_220E;
/// And of beacons and data only those of its network.
const RCR_JOINED: u32 = RCR_IDLE | 0xC0;

/// Before a frame out; for the first chips 40.
pub const HEAD: usize = 48;
/// Of its program in one transfer: with the head never a whole number of
/// packets, and no more than an `Op` takes.
const PART: usize = 1984;
/// Which queue a frame is for.
const BEACON: u32 = 16;
const MANAGEMENT: u32 = 18;
const COMMAND: u32 = 19;

/// How loud each rate may be: over the one the factory measured, and at most
/// in each channel, by kind of rate (802.11b, g, n of one and two streams).
pub struct Loud {
    by_rate: [[i8; 28]; 2],
    cap: [[i8; 4]; 14],
}

fn data(model: Model) -> &'static [u8] {
    match model {
        Model::R12a => include_bytes!("ac/8812a.bin"),
        Model::R21a => include_bytes!("ac/8821a.bin"),
        Model::R21c => include_bytes!("ac/8821c.bin"),
        Model::R22b => include_bytes!("ac/8822b.bin"),
        _ => include_bytes!("ac/8822c.bin"),
    }
}

/// The parts of it.
const MAC: usize = 0;
const BB: usize = 1;
const AGC: usize = 2;
const AGC_SHARED: usize = 3;
const CALIBRATION: usize = 4;
const RADIO: usize = 5;

pub struct Chip {
    model: Model,
    pub mac: Mac,
    /// The version, as a letter's number; how it is wired on its board; in
    /// which case.
    cut: u8,
    wiring: u8,
    case: u8,
    /// The first chips only: which amplifiers it has (`first`).
    amplifiers: u32,
    /// Radios, and the antennas used, a bit each.
    radios: usize,
    antennas: u32,
    /// With Bluetooth beside it on the same board.
    bluetooth: bool,
    crystal: u32,
    swing: u8,
    /// What the factory measured of each radio's loudness.
    power: [[u8; 18]; 2],
    /// The first page of the frames' memory that is not for frames out, and
    /// that of commands.
    border: u32,
    commands: u32,
    /// The box for the next short message, the number of the next long one.
    next: u16,
    number: u32,
    filter: [u32; 3],
    calibrated: u8,
    warm: u32,
    gain: u32,
}

/// `v` on a scale where 0x200 and more are below zero.
fn size(v: u32) -> u32 {
    if v >= 0x200 { 0x400 - v } else { v }
}

impl Chip {
    fn c(&self) -> bool {
        self.model == Model::R22c
    }

    pub async fn start(b: &Bus) -> Option<Chip> {
        let mut c = Chip {
            model: b.model,
            mac: [0; 6],
            cut: 0,
            wiring: 0,
            case: 0,
            amplifiers: 0,
            radios: 1,
            antennas: 1,
            bluetooth: false,
            crystal: 0,
            swing: 0,
            power: [[0xFF; 18]; 2],
            border: 0,
            commands: 0,
            next: 0,
            number: 0,
            filter: [0; 3],
            calibrated: 0,
            warm: 0,
            gain: 0,
        };
        b.at("its number");
        let cfg = b.r32(SYS_CFG1).await;
        b.chip.set(cfg);
        c.cut = (cfg >> 12 & 15) as u8;
        if cfg & 1 << 27 != 0 {
            (c.radios, c.antennas) = (2, 3);
        }
        if c.model.is_first() {
            return c.start_first(b).await;
        }
        let pages = if c.model == Model::R21c { 512 } else { 2048 };
        // Pages at the end for what the program answers, for commands, for
        // reports and for the driver.
        let (reports, own) = if c.c() { (50, 16) } else { (0, 8) };
        c.commands = pages - reports - 12;
        c.border = c.commands - 32 - own;
        let file = match c.model {
            Model::R21c => "/arcane/system/firmware/rtw8821c_fw.bin",
            Model::R22b => "/arcane/system/firmware/rtw8822b_fw.bin",
            _ => "/arcane/system/firmware/rtw8822c_fw.bin",
        };
        b.at("its program's file");
        if !b.finds(file).await {
            return None;
        }
        b.at("the power on");
        if !b.sure(c.power(b).await) {
            return None;
        }
        // The program is to say what the chip can.
        b.w8(C2HEVT, 0xFD).await;
        b.at("its program");
        if !b.sure(c.program(b, file).await) {
            return None;
        }
        b.at("the factory's memory");
        if !c.read_rom(b).await {
            b.sure(false);
            return None;
        }
        b.at("the memory for frames");
        if !b.sure(c.memory(b).await) {
            return None;
        }
        b.at("the settings");
        c.settings(b).await;
        if b.wires == Wires::Pci {
            c.link(b).await;
        }
        b.at("the baseband");
        c.baseband(b).await;
        b.at("the radio's table");
        for i in 0..c.radios {
            // The 8822C's second radio is first, as in rtw88's list of them.
            c.table(b, RADIO + if c.c() { c.radios - 1 - i } else { i }).await;
        }
        c.paths(b).await;
        if c.c() {
            b.at("the converters");
            c.converters(b).await;
            c.trim(b).await;
        }
        b.at("its first commands");
        c.command(b, 0x0D, 4, (pages - reports - 4 - c.border) << 16).await;
        let kind = if c.radios == 2 { 4 } else { 0 };
        c.command(b, 0x11, 8, c.wiring as u32 | kind << 8 | (c.cut as u32) << 16 | c.antennas << 24 | c.antennas << 28).await;
        c.share(b).await;
        b.w8(TXPAUSE, 0).await;
        // No keys in the chip.
        b.w32(0x670, 0xC000_0000).await;
        b.w32(RCR, RCR_IDLE).await;
        b.good().then_some(c)
    }

    /// What has to be before the power is switched.
    async fn before_power(&self, b: &Bus) {
        b.w8(RSV_CTRL, 0).await;
        if b.wires == Wires::Pci {
            b.m32(0x074, 0, 0x100).await;
        }
        b.m32(PAD_CTRL1, 0, 0x3000_0000).await;
        b.m32(LED_CFG, 0x0600_0000, 0).await;
        b.m32(GPIO_MUXCFG, 0, 4).await;
        b.m8(SYS_FUNC_EN, 3, 0).await;
        b.m8(0x01F, 7, 0).await;
        b.m32(0x0EC, 0x0700_0000, 0).await;
    }

    async fn switch(&self, b: &Bus, steps: &[Switch]) -> bool {
        let wires = if b.wires == Wires::Pci { 1 } else { 2 };
        for &(reg, cuts, on, what, mask, v) in steps {
            if cuts as u32 >> (self.cut + 1).min(7) & 1 == 0 || on & wires == 0 {
                continue;
            }
            match what {
                0 => b.m8(reg, mask as u32, v as u32).await,
                1 => {
                    let mut ok = b.until(reg, 1, mask as u32, v as u32, 500).await;
                    if !ok && b.wires == Wires::Pci {
                        // Wakes a card that sleeps.
                        b.m8(0x004, 0, 8).await;
                        b.m8(0x004, 8, 0).await;
                        ok = b.until(reg, 1, mask as u32, v as u32, 500).await;
                    }
                    if !ok {
                        return false;
                    }
                }
                _ => b.wait(reg as u32).await,
            }
        }
        b.good()
    }

    async fn power(&self, b: &Bus) -> bool {
        let usb = b.wires != Wires::Pci;
        let (on, off) = match self.model {
            Model::R21c => (ON_8821C, OFF_8821C),
            Model::R22b => (ON_8822B, OFF_8822B),
            _ => (ON_8822C, OFF_8822C),
        };
        b.rings().await;
        self.before_power(b).await;
        let wake = if usb { 0xFE58 } else { 0x3D9 };
        let was = b.r8(wake).await;
        if b.r16(MCUFW_CTRL).await == 0xC078 {
            b.w8(wake, !was & 0x80).await;
        }
        // One left on by an earlier start begins from the same state as one
        // plugged in.
        if b.r8(CR).await != 0xEA && !(usb && b.r8(SYS_STATUS1 + 1).await & 1 != 0) {
            self.switch(b, off).await;
            self.before_power(b).await;
        }
        if !self.switch(b, on).await {
            return false;
        }
        if usb {
            b.m8(SYS_STATUS1 + 1, 1, 0).await;
        }
        b.m32(CPU_DMEM_CON, 0, 0x1_0100).await;
        b.m8(SYS_FUNC_EN + 1, 0, if self.model == Model::R22b { 0xDC } else { 0xD8 }).await;
        b.m8(0x1103, 0x0F, 0x0C).await;
        if b.r32(MCUFW_CTRL).await & 0x10_0000 != 0 {
            b.m32(MCUFW_CTRL, 0x10_0000, 0).await;
            b.m32(GPIO_MUXCFG, 0x8_0000, 0).await;
        }
        b.good()
    }

    /// A register of the part that shares the antenna with Bluetooth.
    async fn shared_read(&self, b: &Bus, reg: u32) -> u32 {
        b.until(LTECOEX + 3, 1, 0x20, 0x20, 50).await;
        b.w32(LTECOEX, 0x800F_0000 | reg).await;
        b.r32(LTECOEX + 8).await
    }

    async fn shared_write(&self, b: &Bus, reg: u32, v: u32) {
        b.until(LTECOEX + 3, 1, 0x20, 0x20, 50).await;
        b.w32(LTECOEX + 4, v).await;
        b.w32(LTECOEX, 0xC00F_0000 | reg).await;
    }

    /// The program: three memories' worth, sent through the frames' memory
    /// and moved from there by the chip itself.
    async fn program(&self, b: &Bus, file: &'static str) -> bool {
        let mut head = [0; 64];
        if b.file(file, 0, &mut head).await < 64 {
            return false;
        }
        let (addr, len) = ([le32(&head, 8), le32(&head, 15), le32(&head, 14)], [le32(&head, 9), le32(&head, 12), le32(&head, 13)]);
        let third = head[0x18] & 0x10 != 0 && len[2] != 0;
        if len.iter().any(|l| *l > 0x4_0000) {
            return false;
        }
        let shared = self.shared_read(b, 0x38).await;
        b.m8(SYS_FUNC_EN + 1, 4, 0).await;
        b.m8(RSV_CTRL + 1, 1, 0).await;
        let was = (b.r8(TXDMA_PQ_MAP + 1).await, b.r16(FIFOPAGE_INFO_1).await, b.r8(BCN_CTRL).await);
        b.w8(TXDMA_PQ_MAP + 1, 0xC0).await;
        // Only what frames out need; the queue of beacons is loaded by hand.
        b.w16(CR, 0x105).await;
        b.w32(H2CQ_CSR, 0x8000_0000).await;
        b.w16(FIFOPAGE_INFO_1, 0x200).await;
        b.m32(RQPN_CTRL_2, 0, 0x8000_0000).await;
        b.w8(BCN_CTRL, was.2 & !8 | 0x10).await;
        let queue = b.r8(FWHW_TXQ_CTRL + 2).await;
        b.w8(FWHW_TXQ_CTRL + 2, queue & !0x40).await;
        b.m8(CPU_DMEM_CON + 2, 1, 0).await;
        b.m8(0x009, 0x40, 0).await;
        b.m8(CPU_DMEM_CON + 2, 0, 1).await;
        b.m8(0x009, 0, 0x40).await;
        let v = b.r16(MCUFW_CTRL).await;
        b.w16(MCUFW_CTRL, v & 0x3800 | 1).await;
        let mut at = 64;
        for i in 0..if third { 3 } else { 2 } {
            // With its sum at the end.
            let len = len[i] + 8;
            if !self.load(b, file, at, addr[i] & !(1 << 31), len).await {
                return false;
            }
            at += len as usize;
        }
        b.w8(TXDMA_PQ_MAP + 1, was.0).await;
        b.w16(CR, 0).await;
        b.w32(H2CQ_CSR, 0x8000_0000).await;
        b.w16(FIFOPAGE_INFO_1, was.1).await;
        b.m32(RQPN_CTRL_2, 0, 0x8000_0000).await;
        b.w16(FIFOPAGE_CTRL_2, self.border | 0x8000).await;
        b.w8(BCN_CTRL, was.2).await;
        b.w8(FWHW_TXQ_CTRL + 2, queue).await;
        b.w32(0x210, 4).await;
        let v = b.r16(MCUFW_CTRL).await;
        if v & 0x50 != 0x50 {
            return false;
        }
        b.at("its program's start");
        b.w16(MCUFW_CTRL, v & !1 | 0x4000).await;
        b.m8(RSV_CTRL + 1, 0, 1).await;
        b.m8(SYS_FUNC_EN + 1, 0, 4).await;
        self.shared_write(b, 0x38, shared).await;
        if !b.until(MCUFW_CTRL, 2, 0xCFFF, 0xC078, 500).await {
            return false;
        }
        b.rings().await;
        b.good()
    }

    async fn load(&self, b: &Bus, file: &'static str, mut from: usize, mut to: u32, len: u32) -> bool {
        b.m32(DDMA + 8, 0, 0x0200_0000).await;
        let (mut left, first) = (len as usize, to);
        while left > 0 {
            let n = left.min(PART);
            let mut m = [0; HEAD + PART + 1];
            if b.file(file, from, &mut m[HEAD..HEAD + n]).await < n {
                return false;
            }
            // Not a whole number of packets: that would not end the transfer.
            let sent = if (HEAD + n) % 512 == 0 { n + 1 } else { n };
            fill(&mut m[..HEAD], [sent as u32 | (HEAD as u32) << 16 | 1 << 26, BEACON << 8, 0, 0, 0, 0, 0, 0, 0, 0], self.c());
            b.w16(FIFOPAGE_CTRL_2, 0x8000).await;
            b.bulk(&m[..HEAD + sent]).await;
            if !b.until(FIFOPAGE_CTRL_2, 2, 0x8000, 0x8000, 100).await || !b.until(DDMA + 8, 4, 1 << 31, 0, 100).await {
                return false;
            }
            b.w32(DDMA, 0x1878_0000 + HEAD as u32).await;
            b.w32(DDMA + 4, to).await;
            b.w32(DDMA + 8, 0xA000_0000 | n as u32 | if to == first { 0 } else { 1 << 24 }).await;
            if !b.until(DDMA + 8, 4, 1 << 31, 0, 100).await {
                return false;
            }
            (from, to, left) = (from + n, to + n as u32, left - n);
        }
        // Its sum was right.
        let right = b.r32(DDMA + 8).await & 0x0800_0000 == 0;
        if right {
            b.m8(MCUFW_CTRL, 0, if first < 0x20_0000 { 0x18 } else { 0x60 }).await;
        }
        right && b.good()
    }

    async fn read_rom(&mut self, b: &Bus) -> bool {
        // What the program found.
        if b.until(C2HEVT, 1, 0xFF, 0x19, 200).await {
            // Bits 21 to 23 of a word that is not at a multiple of four.
            if self.radios == 2 && b.r8(C2HEVT + 8).await >> 5 == 1 {
                self.antennas = 1;
            }
        }
        b.w8(C2HEVT, 0).await;
        // From the part of the memory that is Wi-Fi's.
        b.m32(0x034, 0x300, 0).await;
        b.m8(0x037, 0x80, 0).await;
        let (used, mut rom) = (match self.model {
            Model::R21c => 416,
            Model::R22b => 928,
            _ => 388,
        }, [0; 768]);
        b.fuses(used, true, &mut rom).await;
        let or = |v: u8, other| if v == 0xFF { other } else { v };
        self.wiring = rom[0xCA];
        if self.model == Model::R21c {
            self.case = self.wiring >> 5 & 1;
            self.wiring &= 0x1F;
        }
        self.crystal = or(rom[0xB9], 0) as u32;
        self.swing = or(rom[0xC6], 0);
        self.bluetooth = or(rom[0xC1], 0) & 0xE0 == 0x20;
        for i in 0..2 {
            self.power[i].copy_from_slice(&rom[0x10 + 42 * i..][..18]);
        }
        if self.model == Model::R21c && (self.wiring == 2 || self.wiring == 4) {
            // The other radio's, whose antenna Bluetooth has too.
            self.power[0] = self.power[1];
        }
        let at = match (b.wires, self.model) {
            (Wires::Pci, Model::R22c) => 0x120,
            (Wires::Pci, _) => 0xD0,
            (_, Model::R22c) => 0x157,
            _ => 0x107,
        };
        self.mac.copy_from_slice(&rom[at..at + 6]);
        b.high_power.set(self.wiring == 0);
        let known: &[u8] = match self.model {
            Model::R21c => &[0, 2, 4, 6],
            Model::R22b => &[2, 3, 5],
            _ => &[0, 1, 2, 3, 4, 5, 6],
        };
        if !known.contains(&self.wiring) {
            b.last.set((0xCA, self.wiring as u32));
            b.fail("a wiring of its board that is not known");
        }
        b.good()
    }

    /// The queues and their memory.
    async fn memory(&self, b: &Bus) -> bool {
        // Data of each kind, management and beacons: to the pipes (3 the
        // first, 2, 1 and 0 the last), and how many pages each pipe has.
        let some = if self.model == Model::R21c { 16 } else { 64 };
        let last = if self.model == Model::R21c { 14 } else { 64 };
        let (map, pages) = match b.wires {
            Wires::Usb { outs: 2, .. } => (0xFEA0, [some, 0, some, 0]),
            Wires::Usb { outs: 3, .. } => (0xF5A0, [some, some, some, 0]),
            Wires::Usb { .. } => {
                b.fail("too few pipes");
                return false;
            }
            Wires::Pci => (0xC5A0, [some, some, some, last]),
        };
        b.w16(TXDMA_PQ_MAP, map).await;
        b.w8(CR, 0).await;
        b.w8(CR, 0xFF).await;
        b.w32(H2CQ_CSR, 0x8000_0000).await;
        if b.wires != Wires::Pci {
            b.m8(TXDMA_PQ_MAP, 0, 1).await;
        } else {
            b.m32(H2CQ_CSR, 0, 0x1_0100).await;
        }
        for (i, n) in pages.iter().enumerate() {
            b.w16(FIFOPAGE_INFO_1 + 4 * i as u16, *n).await;
        }
        b.w16(FIFOPAGE_INFO_1 + 16, self.border - pages.iter().sum::<u32>() - 1).await;
        b.m32(RQPN_CTRL_2, 0, 0x8000_0000).await;
        b.w16(FIFOPAGE_CTRL_2, self.border).await;
        b.m8(FWHW_TXQ_CTRL + 2, 0, 0x10).await;
        b.w16(0x424, self.border).await;
        b.w16(FIFOPAGE_CTRL_2 + 2, self.border).await;
        b.w16(0x456, self.border).await;
        let room = if self.model == Model::R21c { 16384 } else { 24576 };
        b.w32(0x11C, room - 0x101).await;
        if b.wires != Wires::Pci {
            b.m8(AUTO_LLT, 0xF0, 3 << 4).await;
            b.w8(AUTO_LLT + 3, 3).await;
            b.m8(TXDMA_OFFSET_CHK + 1, 0, 2).await;
        }
        b.m8(AUTO_LLT, 0, 1).await;
        if !b.until(AUTO_LLT, 1, 1, 0, 100).await {
            return false;
        }
        b.w8(CR + 3, 0).await;
        // The queue of commands.
        let (from, to) = (self.commands << 7, (self.commands + 8) << 7);
        b.m32(0x244, 0x3_FFFF, from).await;
        b.m32(0x24C, 0x3_FFFF, from).await;
        b.m32(0x248, 0x3_FFFF, to).await;
        b.m8(0x254, 3, 1).await;
        b.m8(0x254, 4, 4).await;
        b.m8(TXDMA_OFFSET_CHK + 1, 0, 0x80).await;
        b.good()
    }

    async fn settings(&self, b: &Bus) {
        b.m8(BCN_CTRL, 0, 8).await;
        let v21 = self.model == Model::R21c;
        if self.c() {
            b.m8(FWHW_TXQ_CTRL, 0, 0x80).await;
            b.w8(FWHW_TXQ_CTRL + 1, 0x1F).await;
            b.w16(0x428, 0x100A).await;
            b.w16(0x63C, 0x0A0A).await;
            b.w16(0x63E, 0x0E0E).await;
            for (reg, v) in [
                (0x430, 0x0100_0000), (0x434, 0x0807_0504), (0x43C, 0x0807_0504), (0x444, 0xFE01_F010), (0x448, 0x4000_0000), (0x44C, 0x003F_F010),
                (0x450, 0x4000_0000), (0x49C, 0x0600_F010), (0x4A0, 0x4000_03E0), (0x4A4, 0x0600_F015), (0x4A8, 0xE0),
            ] {
                b.w32(reg, v).await;
            }
        } else if !v21 {
            b.m8(0x4BC, 0x40, 0).await;
        }
        b.w8(0x455, 0x70).await;
        b.m8(0x45E, 0, 4).await;
        if self.model != Model::R22b {
            b.w8(0x4E5, 0xE4).await;
            b.w8(0x4E6, 0x09).await;
        }
        b.w32(0x4C8, 0x2020_08FF).await;
        b.w16(0x4CE, 0x0801).await;
        for reg in [0x1448, 0x144A, 0x144C, 0x144E] {
            b.w8(reg, 6).await;
        }
        if v21 {
            b.m8(0x480, 0, 0x20).await;
        }
        if self.c() {
            b.m8(0x426, 0x20, 0).await;
            b.m32(RRSR, 0x60_0000, 0).await;
            for (reg, v) in [(0x500, 0x002F_A226), (0x504, 0x005E_A328), (0x508, 0x005E_A42B), (0x50C, 0xA44F)] {
                b.w32(reg, v).await;
            }
            b.m8(0x525, 0, 7).await;
            b.m32(0x024, 0x30_0000, 0).await;
            b.w8(0x55C, 80).await;
            b.w8(0x638, 80).await;
            b.m8(0x577, 0, 0x0B).await;
        } else {
            b.w16(0x502, 0x186).await;
            b.w16(0x506, 0x3BC).await;
        }
        b.m8(0x5B4, 0x70, 0).await;
        b.w16(TXPAUSE, 0).await;
        b.w8(0x51B, 9).await;
        b.w8(0x512, 0x19).await;
        b.w32(0x514, 0x1010_0E0A).await;
        b.w32(0x544, 0x001B_0005).await;
        b.w16(0x55E, 0x3030).await;
        b.w32(0x540, 0x6404).await;
        b.w8(0x558, 4).await;
        b.w8(0x559, 2).await;
        b.m8(0x521, 0x10, 0).await;
        if self.c() {
            b.w8(0x551, 0x10).await;
            b.w8(0x55D, 0xFF).await;
            b.w32(0x620, !0).await;
            b.w32(0x624, !0).await;
            b.w8(0x6DE, 0x84).await;
            b.w8(0x640, 0x21).await;
            b.w16(0x642, 0x40).await;
            b.w8(0x652, 0xC8).await;
            b.w8(0x66E, 5).await;
        }
        b.put(0x610, &self.mac).await;
        b.w16(0x6A0, 0xFFFF).await;
        b.w16(0x6A2, 0x0FFF).await;
        b.w16(RXFLTMAP2, 0).await;
        b.w8(0x60C, 0x18).await;
        b.w8(0x606, 0x30).await;
        b.w8(0x605, 0x30).await;
        if v21 {
            b.w8(0x639, 0x40).await;
            b.m8(0x66C, 0, 2).await;
        }
        b.w32(0x7D8, 0xB081_0041).await;
        b.w8(0x7D4, 0x98).await;
        if self.c() {
            b.w8(0x639, 0x6A).await;
            b.m32(0x1664, 0, 0x200).await;
            b.m16(0x1612, 0x0FF0, 0x0550).await;
            b.w16(0x1610, 0x3F80).await;
            b.w32(0x1614, !0).await;
            b.w16(0x1610, 0x3F87).await;
            b.w32(0x304, 0x3333_0000).await;
        }
        // How each frame arrived goes before it.
        b.w8(0x60F, 4).await;
        b.m8(0x115, 0x0F, 0x0F).await;
        b.w32(RCR, 0x7400_220E).await;
        b.m32(0x7D4, 0x300, 0).await;
        if let Wires::Usb { mps, .. } = b.wires {
            let burst = match mps {
                1024 => 0,
                512 => 1,
                _ => 2,
            };
            b.w8(0x290, 0x0E | burst << 4).await;
            b.m16(TXDMA_OFFSET_CHK, 0, 0x200).await;
            // Frames in, several in a transfer: 5 KB at most, or what came
            // within a millisecond.
            b.m8(TXDMA_PQ_MAP, 0, 4).await;
            b.m8(0x283, 0x80, 0).await;
            b.w16(0x280, 0x2005).await;
        } else if self.c() && self.cut >= 3 {
            b.m32(0x3FC, 0, 0x0400_0000).await;
        }
    }

    /// The line to the PC, at its first and its second speed.
    async fn link(&self, b: &Bus) {
        const B1: &[(u8, u16)] = &[
            (0x01, 0xA841), (0x02, 0x60C6), (0x08, 0x3596), (0x09, 0x321C), (0x0A, 0x9623), (0x20, 0x94FF), (0x21, 0xFFCF), (0x26, 0xC006),
            (0x29, 0xFF0E), (0x2A, 0x1840),
        ];
        const B2: &[(u8, u16)] = &[
            (0x01, 0xA841), (0x02, 0x60C6), (0x08, 0x3597), (0x09, 0x321C), (0x0A, 0x9623), (0x20, 0x94FF), (0x21, 0xFFCF), (0x26, 0xC006),
            (0x29, 0xFF0E), (0x2A, 0x3040),
        ];
        let (first, second): (&[(u8, u16)], &[(u8, u16)]) = match self.model {
            Model::R21c => (&[(0x09, 0x6380)], &[]),
            Model::R22b if self.cut == 2 => (B1, B2),
            _ => (&[], &[]),
        };
        for (page, values) in [(0, first), (2, second)] {
            for &(reg, v) in values {
                b.w16(0x3F4, v as u32).await;
                b.w8(0x3F8, reg as u32 & 0x1F).await;
                b.w8(0x3FB, page + (reg >= 0x20) as u32).await;
                b.m32(0x3F8, 0, 0x20).await;
                b.until(0x3F8, 4, 0x20, 0, 2).await;
            }
        }
        if self.c() && self.wiring == 5 {
            b.field(0x1010, 0x3000_0000, 1).await;
        }
    }

    /// The values of a part of the table that are for this chip.
    async fn table(&self, b: &Bus, part: usize) {
        let all = data(self.model);
        let mut t = &all[le32(all, part) as usize..le32(all, part + 1) as usize];
        let here = [if self.cut == 0 { 15 } else { self.cut as u32 }, if self.case == 0 { 15 } else { self.case as u32 }, if b.wires == Wires::Pci { 1 } else { 2 }];
        fn cut<'a>(t: &mut &'a [u8], n: usize) -> &'a [u8] {
            let (a, rest) = t.split_at(n);
            *t = rest;
            a
        }
        while !t.is_empty() && b.good() {
            let mut taken = false;
            for _ in 0..cut(&mut t, 1)[0] {
                let n = cut(&mut t, 1)[0] as usize;
                let ways = cut(&mut t, 4 * n);
                let len = cut(&mut t, 2);
                let len = u16::from_le_bytes([len[0], len[1]]) as usize;
                let values = cut(&mut t, len * if part >= RADIO { 4 } else { 6 });
                let holds = |w: usize| {
                    let w = le32(ways, w);
                    if self.model.is_first() {
                        // Of the amplifiers it names, each there and of its kind.
                        let named = (0..4).filter(|i| w >> i & 1 != 0).fold(0, |m, i| m | 1 << i | 15 << (4 + 4 * i));
                        return self.amplifiers & named == w;
                    }
                    let same = |want: u32, is: u32| want == 0 || want == is;
                    w & 0xFF == self.wiring as u32 && same(w >> 24 & 15, here[0]) && same(w >> 12 & 15, here[1]) && same(w >> 8 & 15, here[2])
                };
                if taken || n > 0 && !(0..n).any(holds) {
                    continue;
                }
                taken = true;
                if part >= RADIO {
                    for i in 0..len {
                        let v = le32(values, i);
                        match v >> 20 {
                            0x800.. => b.wait(50_000).await,
                            0xFE => b.wait(100).await,
                            reg => self.rf_write(b, part - RADIO, reg, v & 0xF_FFFF).await,
                        }
                    }
                    continue;
                }
                for v in values.chunks_exact(6) {
                    let (reg, v) = (u16::from_le_bytes([v[0], v[1]]), u32::from_le_bytes([v[2], v[3], v[4], v[5]]));
                    match (part, reg) {
                        (MAC, _) => b.w8(reg, v).await,
                        (BB | CALIBRATION, 0xFE) => b.wait(50_000).await,
                        (BB | CALIBRATION, 0xFD) => b.wait(5000).await,
                        (BB | CALIBRATION, 0xFC) => b.wait(1000).await,
                        (BB | CALIBRATION, 0xF9..=0xFB) => b.wait(50).await,
                        _ => b.w32(reg, v).await,
                    }
                }
            }
        }
    }

    async fn rf_write(&self, b: &Bus, radio: usize, reg: u32, v: u32) {
        let v = v & 0xF_FFFF;
        let direct = self.c() && reg != 0;
        if direct {
            b.w32([0x3C00, 0x4C00][radio] + 4 * reg as u16, v).await;
        } else {
            b.w32(if self.c() { [0x1808, 0x4108] } else { [0xC90, 0xE90] }[radio], reg << 20 | v).await;
        }
        // The three wires to the radio are slower than PCI Express; a request
        // on USB takes longer than that.
        if b.wires == Wires::Pci {
            b.wait(if direct { 1 } else { 13 }).await;
        }
    }

    async fn rf_read(&self, b: &Bus, radio: usize, reg: u32) -> u32 {
        if self.model.is_first() {
            return self.rf_read_first(b, radio, reg).await;
        }
        let base = if self.c() { [0x3C00, 0x4C00] } else { [0x2800, 0x2C00] }[radio];
        b.r32(base + 4 * reg as u16).await & 0xF_FFFF
    }

    /// Puts `v` where the bits of `mask` are.
    async fn rf_field(&self, b: &Bus, radio: usize, reg: u32, mask: u32, v: u32) {
        let was = self.rf_read(b, radio, reg).await;
        self.rf_write(b, radio, reg, was & !mask | v << mask.trailing_zeros() & mask).await;
    }

    async fn baseband(&self, b: &Bus) {
        if self.model == Model::R21c {
            b.m8(SYS_FUNC_EN, 0, 0x40).await;
            b.m8(SYS_FUNC_EN, 0, 3).await;
            b.m8(SYS_FUNC_EN, 3, 0).await;
        }
        b.m8(SYS_FUNC_EN, 0, 3).await;
        b.m8(0x01F, 0, 7).await;
        b.m32(0x0EC, 0, 0x0700_0000).await;
        if self.c() {
            b.field(0xA70, 0x3FF, 0x3FF).await;
            b.m32(0x180C, 0, 0x1000_0003).await;
            b.m32(0x410C, 0, 0x1000_0003).await;
            b.m32(0x1C3C, 3, 0).await;
        } else {
            b.m32(0x808, 0x3000_0000, 0).await;
        }
        self.table(b, MAC).await;
        self.table(b, BB).await;
        self.table(b, AGC).await;
        if self.model == Model::R21c && (self.wiring == 2 || self.wiring == 4) {
            self.table(b, AGC_SHARED).await;
        }
        if self.c() {
            b.m32(0x1E24, 0, 1 << 17).await;
            b.m32(0x1CD0, 1 << 31, 7 << 28).await;
            self.table(b, CALIBRATION).await;
        }
    }

    /// After the tables: the crystal, and which radios send and listen.
    async fn paths(&mut self, b: &Bus) {
        let (both, on) = (self.antennas == 3, self.antennas);
        if self.c() {
            let x = self.crystal & 0x7F;
            b.field(0x1040, 0x00FF_FC00, x | x << 7).await;
            b.m32(0x180C, 0, 0x1000_0003).await;
            b.m32(0x410C, 0, 0x1000_0003).await;
            b.m32(0x1C3C, 0, 3).await;
            b.field(0x1800, 0xF_FFFF, 0x33312).await;
            b.field(0x4100, 0xF_FFFF, if both { 0x33312 } else { 0x11111 }).await;
            let two = both as u32;
            for (reg, mask) in [
                (0x1A2C, 0x0060_0000), (0x1A2C, 0x0006_0000), (0x1A04, 0x0F00_0000), (0x1D30, 0x300), (0x1D30, 0x60_0000), (0xC44, 1 << 17),
                (0xC54, 1 << 20), (0xC38, 1 << 24),
            ] {
                b.field(reg, mask, two).await;
            }
            b.field(0x824, 0x0F00_0000, on).await;
            b.field(0x824, 0x000F_0000, on).await;
            // One stream leaves by the first.
            b.field(0x1A04, 0xF000_0000, 8).await;
            b.field(0x820, 0xFF, if both { 0x31 } else { 0x11 }).await;
            b.field(0x1E2C, if both { 0xFFFF } else { 0xFF }, if both { 0x400 } else { 0 }).await;
            b.m16(SYS_FUNC_EN, 0, 1).await;
            b.m16(SYS_FUNC_EN, 1, 0).await;
            b.m16(SYS_FUNC_EN, 0, 1).await;
            self.wake_gain(b).await;
            // Sends though others may.
            b.field(0x84C, 0x00FF_0000, 0xFF).await;
            b.field(0x84C, 0xFF00_0000, 0xFF).await;
            b.m32(0x520, 0x8000, 0).await;
            b.m32(0x524, 0, 0x800).await;
            b.m32(0x844, 0x6000_0000, 0).await;
            return;
        }
        let x = self.crystal & 0x3F;
        b.field(0x024, 0x7E00_0000, x).await;
        b.field(0x028, 0x7E, x).await;
        if self.model == Model::R21c {
            b.m32(0xA2C, 1 << 18 | 1 << 22, 0).await;
            b.m32(0x808, 0, 0x3000_0000).await;
            self.filter = [b.r32(0xA24).await, b.r32(0xA28).await, b.r32(0xAAC).await];
            return;
        }
        b.m32(0x808, 0, 0x3000_0000).await;
        b.field(0xC08, 0xFFFF, 0x3231).await;
        b.field(0xE08, 0xFFFF, if both { 0x3231 } else { 0x1111 }).await;
        b.field(0x93C, 0x000C_0000, 3).await;
        b.field(0x80C, 0x3000_0000, 1).await;
        b.field(0x80C, 0x4000_0000, 1).await;
        b.field(0x93C, 0xFFF0_0000, 1).await;
        b.field(0xA04, 0xF000_0000, 8).await;
        b.field(0x940, 0xFFF0, if both { 0x43 } else { 1 }).await;
        b.field(0x80C, 0xFF, on << 4 | on).await;
        b.m32(0xA2C, 1 << 22 | 1 << 18, 0).await;
        b.field(0xA04, 0x0F00_0000, 0).await;
        b.field(0x808, 0xFF, on << 4 | on).await;
        for (reg, bit) in [(0x1904, 16), (0x800, 28), (0x850, 23)] {
            b.field(reg, 1 << bit, both as u32).await;
        }
        for _ in 0..100 {
            self.rf_write(b, 0, 0xEF, 0x80000).await;
            self.rf_write(b, 0, 0x33, 1).await;
            if self.rf_read(b, 0, 0x33).await == 1 {
                break;
            }
        }
        for (reg, v) in [(0xEF, 0x80000), (0x33, 1), (0x3E, 0x34), (0x3F, 0x4080C), (0xEF, 0), (0xEF, 0)] {
            self.rf_write(b, 0, reg, v).await;
        }
        self.wake_gain(b).await;
        b.w16(0x8A4, 0x7F7F).await;
        b.m32(0x520, 0x8000, 0).await;
        b.m32(0x524, 0, 0x800).await;
        b.field(0x944, 0x3000_0000, 1).await;
        b.m32(0x8A0, 3, 0).await;
        b.m32(0x8DC, 0, 0x20).await;
        // The amplifiers' switches.
        b.m32(0x064, 0, 0x3000_0000).await;
        b.m32(0x04C, 0x0600_0000, 0).await;
        b.m32(0x040, 0, 4).await;
        b.m32(0x1990, 0xC3F, 0xC30).await;
        b.m32(0x974, 0, 0xC3F).await;
    }

    /// Makes the receiver look at its gain again.
    async fn wake_gain(&self, b: &Bus) {
        if self.model == Model::R21c {
            return;
        }
        if self.c() {
            let v = b.r32(0x1D70).await & 0x7F;
            for v in [v.saturating_sub(2), v] {
                b.m32(0x1D70, 0x7F7F, v | v << 8).await;
            }
            return;
        }
        let v = b.r32(0xC50).await & 0x7F;
        for reg in [0xC50, 0xE50] {
            b.field(reg, 0x7F, v.saturating_sub(2)).await;
            b.field(reg, 0x7F, v).await;
        }
        b.field(0x808, 0xFF, 0).await;
        b.field(0x808, 0xFF, self.antennas << 4 | self.antennas).await;
    }

    async fn set_gain(&mut self, b: &Bus, v: u32) {
        if self.gain == v {
            return;
        }
        self.gain = v;
        match self.model {
            Model::R22c => b.m32(0x1D70, 0x7F7F, v | v << 8).await,
            _ => {
                b.field(0xC50, 0x7F, v).await;
                if self.radios == 2 {
                    b.field(0xE50, 0x7F, v).await;
                }
            }
        }
    }

    /// The 8822C's converters, whose zero is moved until silence is zero.
    async fn converters(&self, b: &Bus) {
        const KEEP: [u16; 16] = [
            0x180C, 0x1810, 0x410C, 0x4110, 0x1C3C, 0x1C24, 0x1D70, 0x9B4, 0x1A00, 0x1A14, 0x1D58, 0x1C38, 0x1E24, 0x1E28, 0x1860, 0x4160,
        ];
        let mut was = [0; 16];
        for (w, reg) in was.iter_mut().zip(KEEP) {
            *w = b.r32(reg).await;
        }
        let radio = [self.rf_read(b, 0, 0x8F).await, self.rf_read(b, 1, 0x8F).await];
        b.field(0x1D58, 0xFF8, 0x1FF).await;
        b.field(0x1A00, 3, 2).await;
        b.field(0x1A14, 0x300, 3).await;
        b.w32(0x1D70, 0x7E7E_7E7E).await;
        b.m32(0x180C, 3, 0).await;
        b.m32(0x410C, 3, 0).await;
        for v in [8, 10] {
            b.w32(0x1B00, v).await;
            b.w8(0x1BCC, 0x3F).await;
        }
        b.m32(0x1E24, 1 << 31, 0).await;
        b.field(0x1E28, 0xF, 3).await;
        for path in 0..2 {
            self.converter(b, path).await;
        }
        b.w32(0x1B00, 8).await;
        b.m32(0x4130, 0, 1 << 30).await;
        b.w8(0x1BCC, 0).await;
        b.w32(0x1B00, 10).await;
        b.w8(0x1BCC, 0).await;
        for (w, reg) in was.iter().zip(KEEP) {
            b.w32(reg, *w).await;
        }
        for (i, v) in radio.into_iter().enumerate() {
            self.rf_write(b, i, 0x8F, v).await;
        }
    }

    async fn converter(&self, b: &Bus, path: usize) {
        let to = [0x1800, 0x4100][path];
        let from = [0x2800, 0x4500][path];
        let minus = |v: u32| if v == 0 { 0 } else { 0x400 - v };
        // First what it hears.
        b.m32(to + 0x30, 1 << 30, 0).await;
        if path == 1 {
            b.w32(to + 0x30, 0x30DB_8041).await;
        }
        for (reg, v) in [(0x60, 0xF004_0FF0), (0x0C, 0xDFF0_0220), (0x10, 0x02DD_08C4), (0x0C, 0x1000_0260)] {
            b.w32(to + reg, v).await;
        }
        self.rf_write(b, 0, 0, 0x10000).await;
        self.rf_write(b, 1, 0, 0x10000).await;
        let select = [0xA_0000, 0x8_0000][path];
        let (mut heard, mut offset) = ((0, 0), 0);
        for _ in 0..10 {
            b.w32(0x1C3C, select + 0x8003).await;
            b.w32(0x1C24, 0x0001_0002).await;
            let (i, q) = self.silence(b).await;
            let (i, q) = (minus(i), minus(q));
            heard = (if i != 0 { i } else { heard.0 }, if q != 0 { q } else { heard.1 });
            offset = i & 0x3FF | (q & 0x3FF) << 10;
            b.w32(to + 0x68, offset).await;
            b.w32(0x1C3C, select + 0x8103).await;
            let (i, q) = self.silence(b).await;
            if size(i) < 5 && size(q) < 5 || !b.good() {
                break;
            }
        }
        b.w32(0x1C3C, 3).await;
        b.w32(to + 0x0C, 0x1000_0260).await;
        b.w32(to + 0x10, 0x02D5_08C4).await;
        self.rf_field(b, path, 0x8F, 1 << 13, 1).await;
        // Then what it sends.
        let first: [(u16, u32); 6] = [(0xB0, 0x0A11_FB88), (0xBC, 0x0008_FF81), (0xC0, 0x0003_D208), (0xCC, 0x0A11_FB88), (0xD8, 0x0008_FF81), (0xDC, 0x0003_D208)];
        for _ in 0..10 {
            b.w32(to + 0x68, offset).await;
            b.w32(to + 0x0C, 0xDFF0_0220).await;
            if path == 0 {
                b.w32(to + 0x60, 0xF004_0FF0).await;
                b.w32(0x1C38, !0).await;
            }
            b.w32(to + 0x10, 0x02D5_08C5).await;
            b.w32(0x9B4, 0xDB66_DB00).await;
            for (reg, v) in first {
                b.w32(to + reg, v).await;
            }
            b.w32(to + 0xB8, 0x6000_0000).await;
            b.wait(2000).await;
            b.w32(to + 0xBC, 0x000A_FF8D).await;
            self.convert(b, to).await;
            b.until(from + 0x08, 4, 0x7F_FF80, 0xFFFF << 7, 20).await;
            b.until(from + 0x34, 4, 0x7F_FF80, 0xFFFF << 7, 20).await;
            b.w32(to + 0xB8, 0x0200_0000).await;
            b.wait(1000).await;
            b.w32(to + 0xBC, 0x0008_FF87).await;
            b.w32(0x9B4, 0xDB6D_B600).await;
            b.w32(to + 0x10, 0x02D5_08C5).await;
            b.w32(to + 0xBC, 0x0008_FF87).await;
            b.w32(to + 0x60, 0xF000_0000).await;
            // How far off it is, and so what would even it out.
            for (reg, mask, v) in [(0xBC, 0xF000_0000, 0), (0xC0, 15, 8), (0xD8, 0xF000_0000, 0), (0xDC, 15, 8)] {
                b.field(to + reg, mask, v).await;
            }
            b.w32(0x1B00, 8).await;
            b.w8(0x1BCC, 0x3F).await;
            b.w32(to + 0x0C, 0xDFF0_0220).await;
            b.w32(to + 0x10, 0x02D5_08C5).await;
            b.w32(0x1C3C, 0x0008_8103).await;
            let (i, q) = self.silence(b).await;
            let even = |v: u32| {
                let v = minus(v);
                if v < 0x300 { (v * 12 / 5 + 0x80) & 0xFF } else { 0x7Fu32.wrapping_sub((0x400 - v) * 12 / 5) & 0xFF }
            };
            let (i, q) = (even(i), even(q));
            b.w32(to + 0x0C, 0xDFF0_0220).await;
            b.w32(to + 0x10, 0x02D5_08C5).await;
            b.w32(0x9B4, 0xDB66_DB00).await;
            for (n, (reg, v)) in first.into_iter().enumerate() {
                let v = match n {
                    1 => v & 0x0FFF_FFFF | i << 28,
                    2 => v & !15 | i >> 4,
                    4 => v & 0x0FFF_FFFF | q << 28,
                    5 => v & !15 | q >> 4,
                    _ => v,
                };
                b.w32(to + reg, v).await;
            }
            b.w32(to + 0xB8, 0x6000_0000).await;
            b.wait(2000).await;
            b.field(to + 0xBC, 0xE, 6).await;
            self.convert(b, to).await;
            b.until(from + 0x24, 4, 0x07F8_0000, i << 19, 20).await;
            b.until(from + 0x50, 4, 0x07F8_0000, q << 19, 20).await;
            b.w32(to + 0xB8, 0x0200_0000).await;
            b.wait(1000).await;
            b.field(to + 0xBC, 0xE, 3).await;
            b.w32(0x9B4, 0xDB6D_B600).await;
            b.w32(to + 0x68, (heard.0 + 16) & 0x3FF | ((heard.1 + 16) & 0x3FF) << 10).await;
            b.w32(to + 0x10, 0x02D5_08C5).await;
            b.w32(to + 0x60, 0xF000_0000).await;
            let (i, q) = self.silence(b).await;
            let off = |v: u32| size(v.wrapping_sub(16) & 0x3FF);
            if off(i) < 5 && off(q) < 5 || !b.good() {
                break;
            }
        }
        b.w32(to + 0x68, 0).await;
        b.w32(to + 0x10, 0x02D5_08C4).await;
        b.m32(to + 0xBC, 1, 0).await;
        b.m32(to + 0x30, 0, 1 << 30).await;
    }

    async fn convert(&self, b: &Bus, to: u16) {
        b.wait(2000).await;
        b.w32(to + 0xB0, 0x0A11_FB89).await;
        b.w32(to + 0xCC, 0x0A11_FB89).await;
        b.wait(1000).await;
        b.w32(to + 0xB8, 0x6200_0000).await;
        b.w32(to + 0xD4, 0x6200_0000).await;
        b.wait(20_000).await;
    }

    /// What it hears of nothing: the middle of a hundred values of I and Q,
    /// of ten bits, without those far out.
    async fn silence(&self, b: &Bus) -> (u32, u32) {
        let (mut iq, mut n) = ([[0i16; 100]; 2], 0);
        let signed = |v: u32| (v as i16 & 0x3FF) - if v & 0x200 != 0 { 0x400 } else { 0 };
        // Linux asks up to 10000 times, and again while they are far apart.
        for _ in 0..400 {
            let v = b.r32(0x2DBC).await;
            let (i, q) = (signed(v >> 12), signed(v));
            if i.abs() <= 100 && q.abs() <= 100 {
                (iq[0][n], iq[1][n]) = (i, q);
                n += 1;
            }
            if n == 100 || !b.good() {
                break;
            }
        }
        let mut middle = |k: usize| {
            let v = &mut iq[k][..n];
            v.sort_unstable();
            let inner = &v[n / 10..n - n / 10];
            let sum: i32 = inner.iter().map(|v| *v as i32).sum();
            (sum / (inner.len() as i32).max(1)) as u32 & 0x3FF
        };
        (middle(0), middle(1))
    }

    /// What the factory measured of the 8822C's radios.
    async fn trim(&self, b: &Bus) {
        b.wait(1000).await;
        if self.rf_read(b, 0, 0xB8).await & 1 << 15 != 0 {
            for (reg, v) in [(0xB8, 0xC4440), (0xBA, 0x6840D), (0xB8, 0x80440)] {
                self.rf_write(b, 0, reg, v).await;
            }
            b.wait(1000).await;
        }
        for (i, at) in [0x1EF, 0x1B0].into_iter().enumerate() {
            let v = b.fuse(at).await as u32;
            if v == 0xFF {
                break;
            }
            self.rf_field(b, i, 0x43, 0xF_0000, v >> 1 & 7 | (v & 1) << 3).await;
        }
        let mut gain = [[0u32; 3]; 2];
        let mut any = false;
        for (k, at) in [0x1D4, 0x1EE, 0x1D2].into_iter().enumerate() {
            let v = b.fuse(at).await as u32;
            if v != 0xFF {
                any = true;
                (gain[0][k], gain[1][k]) = (v & 15, v >> 4);
            }
        }
        for i in (0..2).filter(|_| any) {
            self.rf_field(b, i, 0xEE, 1 << 19, 1).await;
            for (at, k) in [(0, 0), (1, 1), (2, 2), (3, 2)] {
                self.rf_write(b, i, 0x33, at).await;
                self.rf_write(b, i, 0x3F, gain[i][k]).await;
            }
            self.rf_field(b, i, 0xEE, 1 << 19, 0).await;
        }
        b.field(0xA70, 0x3FF, 0x3FF).await;
        for (i, at) in [0x1D6, 0x1D5].into_iter().enumerate() {
            let v = b.fuse(at).await as u32;
            if v == 0xFF {
                return;
            }
            self.rf_field(b, i, 0x60, 0xF000, v & 15).await;
        }
    }

    /// The antenna, which Bluetooth may want too.
    async fn share(&self, b: &Bus) {
        b.m8(0x790, 0x3F, 5).await;
        b.w8(0x778, 1).await;
        b.m32(GPIO_MUXCFG, 0, 0x220).await;
        b.m8(0x4C6, 0x20, 0x10).await;
        b.m16(0x762, 0, 0x1000).await;
        if self.c() {
            b.m8(0x4FC, 3, 0).await;
            self.rf_write(b, 1, 1, 0x40000).await;
        } else if self.model == Model::R22b {
            b.w8(0x974, 0xFF).await;
            b.m8(0x1991, 3, 0).await;
            b.m8(0xCBE, 8, 0).await;
        }
        if self.model != Model::R21c {
            let v = self.shared_read(b, 0x38).await;
            self.shared_write(b, 0x38, v & !0x80).await;
            for reg in [0xA0, 0xA4] {
                let v = self.shared_read(b, reg).await;
                self.shared_write(b, reg, v | 0xFFFF).await;
            }
        }
        // Answers and beacons go before Bluetooth.
        b.m8(0x6CC, 0, 0x18).await;
        b.m8(0x6CF, 0, 8).await;
        // With Bluetooth they take turns, as the chip's arbiter says; without
        // it Wi-Fi keeps the antenna.
        let v = self.shared_read(b, 0x38).await;
        self.shared_write(b, 0x38, v & !0xFF00 | if self.bluetooth { 0 } else { 0x7700 }).await;
        b.m8(0x073, 0, 4).await;
        // The switch between them: none on the 8822C.
        let both = self.model == Model::R21c && matches!(self.wiring, 2 | 4);
        let there = match self.model {
            Model::R21c => self.wiring != 6,
            Model::R22b => true,
            _ => false,
        };
        if there {
            b.m32(LED_CFG, 0x0080_0000, 0x0100_0000).await;
            b.w8(0xCB4, if self.bluetooth && !both { 0x66 } else { 0x77 }).await;
            if self.model == Model::R21c {
                b.field(0xCB4, 0xF000_0000, 2).await;
                b.m8(0x067, 0, 0x30).await;
            } else {
                b.field(0xCBC, 0x300, 2).await;
            }
        }
        // Wi-Fi is here.
        b.w16(0x0AA, 0x8003).await;
        let turns = if self.bluetooth { (0x6655_5555, 0x5A5A_5A5A) } else { (0x5555_5555, 0x5555_5555) };
        b.w32(0x6C0, turns.0).await;
        b.w32(0x6C4, turns.1).await;
        b.w32(0x6C8, 0xF0FF_FFFF).await;
    }

    /// A long message for the program, through the frames' pipe.
    async fn command(&mut self, b: &Bus, what: u32, len: u32, m: u32) {
        let mut t = [0; HEAD + 32];
        fill(&mut t[..HEAD], [32, COMMAND << 8, 0, 0, 0, 0, 0, 0, 0, 0], self.c());
        for (d, w) in t[HEAD..].chunks_exact_mut(4).zip([0xFF01 | what << 16, 8 + len | self.number << 16, m]) {
            d.copy_from_slice(&w.to_le_bytes());
        }
        self.number = (self.number + 1) & 0xFFFF;
        b.bulk(&t).await;
    }

    /// A short one, through the registers.
    async fn tell(&mut self, b: &Bus, m: u32, more: u32) {
        let i = self.next;
        if !b.until(HMETFR, 1, 1 << i, 0, 20).await {
            return;
        }
        b.w32(0x1F0 + 4 * i, more).await;
        b.w32(0x1D0 + 4 * i, m).await;
        self.next = (i + 1) % 4;
    }

    /// The program evens out the two halves of the radio's signal.
    async fn calibrate(&mut self, b: &Bus, channel: u8) {
        self.calibrated = channel;
        if self.model.is_first() {
            return;
        }
        if self.c() {
            for i in 0..self.radios as u32 {
                b.field(0x1B00, 6, i).await;
                b.m32(0x1B08, 0, 0x80).await;
            }
            self.command(b, 0x0E, 1, 1).await;
            b.until(0x2D9C, 1, 0xFF, 0xAA, 1500).await;
            b.w8(0x1B10, 0).await;
            for i in 0..self.radios as u32 {
                b.field(0x1B00, 6, i).await;
                b.m32(0x1B08, 0x80, 0).await;
            }
        } else {
            self.command(b, 0x0E, 1, 0).await;
            b.until(0x2820, 4, 0xF_FFFF, 0xABCDE, 1500).await;
            self.rf_write(b, 0, 8, 0).await;
        }
    }

    /// How loud a rate is sent, in the chip's steps.
    fn loud(&self, radio: usize, rate: usize, channel: u8) -> i32 {
        let kinds: &[Loud] = match self.model {
            Model::R12a => &LOUD_8812A,
            Model::R21a => &LOUD_8821A,
            Model::R21c => &LOUD_8821C,
            Model::R22b => &LOUD_8822B,
            _ => &LOUD_8822C,
        };
        let which = match (self.model, self.wiring) {
            (Model::R12a, 3) | (Model::R22b, 3) | (Model::R22c, 5) => 1,
            (Model::R22b, 5) => 2,
            _ => 0,
        };
        let (k, rom) = (&kinds[which], &self.power[radio]);
        let (step, most) = if self.c() { (2, 127) } else { (1, 63) };
        let kind = [0, 1, 1, 2, 2, 3, 3][rate / 4];
        let group = match channel {
            0..=2 => 0,
            3..=5 => 1,
            6..=8 => 2,
            9..=11 => 3,
            14 if kind == 0 => 5,
            _ => 4,
        };
        let measured = rom[if kind == 0 { group } else { 6 + group }];
        // The factory measured nothing: a value in the middle.
        let base = if measured == 0xFF { most * 2 / 3 } else { measured as i32 };
        let nibble = |v: u8| ((v << 4) as i8 >> 4) as i32 * step;
        let more = match kind {
            0 => 0,
            1 => nibble(rom[11]),
            2 => nibble(rom[11] >> 4),
            _ => nibble(rom[11] >> 4) + nibble(rom[12]),
        };
        let cap = k.cap[(channel.clamp(1, 14) - 1) as usize][kind];
        // Without its predistortion the 8822C is clean only when quieter.
        let less = if self.c() && matches!(rate, 4 | 5 | 12 | 13 | 20 | 21) { 12 } else { 0 };
        (base + more + k.by_rate[radio][rate].min(cap) as i32 - less).clamp(0, most)
    }

    async fn set_powers(&self, b: &Bus, channel: u8) {
        let rates = if self.radios == 2 { 28 } else { 20 };
        if !self.c() {
            for i in 0..self.radios {
                for r in (0..rates).step_by(4) {
                    let v = [0, 1, 2, 3].map(|k| self.loud(i, r + k, channel) as u8);
                    let at = if self.model.is_first() { 0xC20 + 0x200 * i as u16 } else { 0x1D00 + 0x80 * i as u16 };
                    b.w32(at + r as u16, u32::from_le_bytes(v)).await;
                }
            }
            return;
        }
        // Here by the last of the slow and the last of the fast, and the
        // rest by how much louder.
        let of = |rate| [self.loud(0, rate, channel), self.loud(1, rate, channel)];
        let (slow, fast) = (of(3), of(19));
        b.m32(0x1C90, 0x8000, 0).await;
        for i in 0..2 {
            b.field([0x18A0, 0x41A0][i], 0x7F_0000, slow[i] as u32).await;
            b.field([0x18E8, 0x41E8][i], 0x1_FC00, fast[i] as u32).await;
        }
        for r in (0..rates).step_by(4) {
            let by = if r < 4 { slow } else { fast };
            let v = [0, 1, 2, 3].map(|k| {
                let is = of(r + k);
                (is[0] - by[0]).min(is[1] - by[1]) as u8 & 0x7F
            });
            b.w32(0x3A00 + r as u16, u32::from_le_bytes(v)).await;
        }
    }

    pub async fn tune(&mut self, b: &Bus, channel: u8) {
        match self.model {
            Model::R12a | Model::R21a => return self.tune_first(b, channel).await,
            Model::R21c => {
                b.field(0x808, 1 << 28, 1).await;
                b.m32(0x454, 0x80, 0).await;
                b.m32(0xA80, 1 << 18, 0).await;
                b.field(0x814, 0xFC00, 15).await;
                b.m32(0xC1C, 0xF00, 0).await;
                b.field(0x860, 0x1FFE_0000, 0x96A).await;
                let f = if channel == 14 { [0xB81C, 0, 0x3667] } else { self.filter };
                b.w32(0xA24, f[0]).await;
                b.field(0xA28, 0xFFFF, f[1]).await;
                b.w32(0xAAC, f[2]).await;
                b.m32(0x8AC, 0x0030_03FF, 0x1001_0000).await;
                b.m32(0x8C4, 0, 1 << 30).await;
                let swing = if self.swing > 9 { 0 } else { self.swing / 3 };
                b.field(0xC1C, 0xFFE0_0000, [0x200, 0x16A, 0x101, 0x0B6][swing as usize]).await;
            }
            Model::R22b => {
                b.field(0x808, 1 << 28, 1).await;
                b.m32(0x454, 0x80, 0).await;
                b.m32(0xA80, 1 << 18, 0).await;
                b.field(0x814, 0xFC00, 15).await;
                b.m32(0x958, 0x1F, 0).await;
                b.field(0x860, 0x1FFE_0000, 0x96A).await;
                let f = if channel == 14 { [0x6577, 0] } else { [0x384F_6577, 0x1525] };
                b.w32(0xA24, f[0]).await;
                b.field(0xA28, 0xFFFF, f[1]).await;
                b.field(0xCBC, 0x300, 2).await;
                b.m32(0x8AC, 0x0030_03FF, 0).await;
                b.m32(0x8C4, 0, 1 << 30).await;
            }
            _ => {
                b.m32(0x1A14, 0x300, 0).await;
                b.m32(0x1A9C, 0, 1 << 20).await;
                b.m32(0x454, 0x80, 0).await;
                b.m32(0x1A80, 0x4_0000, 0).await;
                b.field(0x1C80, 0x3F00_0000, 0xF).await;
                for reg in [0x18AC, 0x41AC] {
                    b.m32(reg, 0xF1F0, 0x5060).await;
                }
                b.field(0xC30, 0xFFF, match channel {
                    13 | 14 => 0x969,
                    11 | 12 => 0x96A,
                    _ => 0x9AA,
                }).await;
                let f: [u32; 8] = if channel == 14 {
                    [0x3DA0, 0x4962_C931, 0x6AA3, 0xAA7B, 0xF3D7, 0, 0xFF01_2455, 0xFFFF]
                } else {
                    [0x5284, 0x3E18_FEC8, 0x0A88, 0xACC4, 0xC8B2, 0x00FA_F0DE, 0x0012_2344, 0x0FFF_FFFF]
                };
                b.field(0x1A20, 0xFFFF_0000, f[0]).await;
                b.w32(0x1A24, f[1]).await;
                b.field(0x1A28, 0xFFFF, f[2]).await;
                b.field(0x1A98, 0xFFFF_0000, f[3]).await;
                b.field(0x1A9C, 0xFFFF, f[4]).await;
                b.w32(0x1AA0, f[5]).await;
                b.w32(0x1AAC, f[6]).await;
                b.w32(0x1AB0, f[7]).await;
                b.field(0x808, 0x70, if channel == 13 { 3 } else { 1 }).await;
                b.field(0x810, 0x3FF0, 0x19B).await;
                b.m32(0x9B0, 0xFFCF, 0).await;
                b.m32(0x9B4, 0x70_0700, 0x60_0700).await;
                b.m32(0x1ABC, 0x4000_0000, 0).await;
                b.field(0x88C, 0xF000, 1).await;
                b.m32(0xCBC, 0x20_0000, 0).await;
            }
        }
        b.w8(0x483, 0).await;
        b.m32(0x668, 0x180, 0).await;
        b.m32(0x024, 0x30_0000, 0).await;
        b.w8(0x55C, 80).await;
        b.w8(0x638, 80).await;
        let v = self.rf_read(b, 0, 0x18).await & !0x7_0FFF & 0xF_FFFF | channel as u32 | if self.c() { 0x3000 } else { 0xC00 };
        self.rf_channel(b, v).await;
        if self.model != Model::R22c {
            b.field(0x948, 0x3000_0000, 2).await;
            b.field(0x94C, 0x3000_0000, 2).await;
            b.m32(0xC20, 0, 1 << 31).await;
        }
        if self.model == Model::R21c {
            b.m32(0x8F0, 1 << 31, 0).await;
        }
        if self.model == Model::R22b {
            b.m32(0xE20, 0, 1 << 31).await;
        }
        self.wake_gain(b).await;
        if self.model == Model::R22b {
            self.front(b).await;
        }
        self.set_powers(b, channel).await;
    }

    async fn rf_channel(&self, b: &Bus, v: u32) {
        match self.model {
            Model::R21c => {
                b.m32(CPU_DMEM_CON, 0, 0x1_0000).await;
                b.m32(0x000, 0, 0x0400_0000).await;
                let shared = self.wiring == 2 || self.wiring == 4;
                if shared {
                    b.m32(0xCB8, 0x00F4_0000, 0x1_0000).await;
                } else {
                    b.m32(0xCB8, 0x0085_0000, 0x0070_0000).await;
                }
                b.field(0xA84, 0x00FF_0000, if shared { 0x0E } else { 0x12 }).await;
                b.field(0xA80, 0xFFFF, if shared { 0xFC84 } else { 0x7532 }).await;
                self.rf_field(b, 0, 0xDF, 1 << 6, 1).await;
                self.rf_field(b, 0, 0x64, 15, 15).await;
            }
            Model::R22b => {
                self.rf_field(b, 0, 0xBE, 0x3_8000, 0).await;
                self.rf_field(b, 0, 0xDF, 1 << 18, 0).await;
            }
            _ => {
                b.m32(0x1C90, 0x100, 0).await;
                for i in 0..2 {
                    self.rf_field(b, i, 0xEE, 4, 1).await;
                    self.rf_field(b, i, 0x33, 0x1F, 0x12).await;
                    self.rf_write(b, i, 0x3F, 0x18).await;
                    self.rf_field(b, i, 0xEE, 4, 0).await;
                }
            }
        }
        for i in 0..self.radios {
            self.rf_write(b, i, 0x18, v).await;
        }
        if self.c() {
            b.m32(0x1C90, 0, 0x100).await;
            b.m32(0x1830, 0, 0x2000_0000).await;
            b.m32(0x4130, 0, 0x2000_0000).await;
        } else {
            self.rf_field(b, 0, 0xB8, 1 << 19, 0).await;
            self.rf_field(b, 0, 0xB8, 1 << 19, 1).await;
        }
    }

    /// The 8822B: when the air is taken, and the amplifiers around it.
    async fn front(&self, b: &Bus) {
        let both = self.antennas == 3;
        // An amplifier on the board only for 5 GHz, or for both.
        let outside = self.wiring == 2;
        let v = match (outside, both) {
            (true, false) => [0x75C9_7010, 0x79A0_EAAA, 0x8776_5541],
            (true, true) => [0x75C9_7010, 0x79A0_EAAC, 0x8774_6341],
            (false, false) => [0x75DA_8010, 0x79A0_EAAA, 0x8776_5541],
            (false, true) => [0x75DA_8010, 0x97A0_EAAC, 0x8666_6341],
        };
        for (reg, v) in [0x82C, 0x830, 0x838].into_iter().zip(v) {
            b.w32(reg, v).await;
        }
        for up in [0, 0x200] {
            b.field(0xCB0 + up, 0xFF_FFFF, if outside { 0x70_5770 } else { 0x74_5774 }).await;
            b.field(0xCB4 + up, 0xFF00, 0x57).await;
            if outside {
                b.m32(0xCB8 + up, 0x10, 0).await;
            }
            b.m32(0xCBC + up, 0xC3F, 0).await;
            b.field(0xCA0 + up, 0xFFFF, if both { 0xA501 } else { 0xA500 }).await;
        }
    }

    pub async fn leave(&mut self, b: &Bus) {
        b.m8(MSR, 3, 0).await;
        b.w16(RXFLTMAP2, 0).await;
        b.w32(RCR, RCR_IDLE).await;
        b.w8(TXPAUSE, 0).await;
        b.w8(0x51B, 9).await;
        self.set_gain(b, 0x20).await;
        self.tell(b, 1, 0).await;
    }

    pub async fn join(&mut self, b: &Bus, p: &Peer) {
        let channel = b.want.get().map_or(0, |g| g.channel);
        if self.calibrated != channel {
            self.calibrate(b, channel).await;
        }
        b.m8(MSR, 3, 2).await;
        b.put(0x618, &p.bssid).await;
        let bits = super::rate_bits(p);
        let old = bits & 0xFF0 == 0;
        // The rates of its answers.
        b.m32(RRSR, 0xF_FFFF, (bits & 0x15F).max(1)).await;
        let slot = if p.short_slot { 9 } else { 20 };
        b.w8(0x51B, slot).await;
        b.w32(0x508, 0xA400 | 10 + 3 * slot).await;
        b.w16(RXFLTMAP2, 0xFFFF).await;
        b.w16(0x554, p.interval as u32).await;
        b.w32(RCR, RCR_JOINED).await;
        b.w8(TXPAUSE, 0).await;
        self.tell(b, 0x101, 0).await;
        // Its program chooses the rates, of those both have.
        let bits = if p.ht { bits & 0xFF015 } else if old { bits } else { bits & 0xFF5 };
        self.tell(b, 0x4000_0040 | kind(p) << 16, bits).await;
    }

    pub async fn care(&mut self, b: &Bus) {
        if let Some(loud) = b.loud.get() {
            self.tell(b, 0x42 | (loud as u32) << 24, 0).await;
            // Deaf to what is much weaker than the access point.
            let gain = (loud as u32).saturating_sub(10).clamp(if matches!(self.model, Model::R22c | Model::R12a) { 0x20 } else { 0x1C }, 0x2A);
            if gain.abs_diff(self.gain) >= 3 {
                self.set_gain(b, gain).await;
            }
        }
        // What was measured since the last time, and the next one.
        let warm = self.rf_read(b, 0, 0x42).await;
        let warm = if self.c() { warm >> 1 } else { warm >> 10 } & 0x3F;
        if self.c() {
            for v in [1, 0, 1] {
                self.rf_field(b, 0, 0x42, 1 << 19, v).await;
            }
        } else {
            self.rf_field(b, 0, 0x42, 0x3_0000, 3).await;
        }
        if self.warm == 0 {
            self.warm = warm;
        } else if warm != 0 && warm.abs_diff(self.warm) >= 8 {
            self.warm = warm;
            self.calibrate(b, self.calibrated).await;
        }
    }
}

/// Which rates the program may choose from: its name for 802.11n with one
/// stream, g and b.
fn kind(p: &Peer) -> u32 {
    if p.ht {
        3
    } else if super::rate_bits(p) & 0xFF0 != 0 {
        6
    } else {
        8
    }
}

/// The words before a frame, with their sum.
fn fill(d: &mut [u8], w: [u32; 10], whole: bool) {
    d.fill(0);
    for (d, w) in d.chunks_exact_mut(4).zip(w) {
        d.copy_from_slice(&w.to_le_bytes());
    }
    let sum = d[..if whole { HEAD } else { 32 }].chunks_exact(2).fold(0, |s, p| s ^ u16::from_le_bytes([p[0], p[1]]));
    d[28..30].copy_from_slice(&sum.to_le_bytes());
}

pub(super) fn describe(b: &Bus, goal: &Goal, f: &[u8], data: bool, d: &mut [u8]) {
    let group = is_group(&[f[4], 0, 0, 0, 0, 0]) as u32;
    let first = f.len() as u32 | (d.len() as u32) << 16 | group << 24 | 1 << 26;
    let seq = u16::from_le_bytes([f[22], f[23]]) as u32 >> 4;
    let w = match goal.peer.filter(|_| data) {
        Some(p) => {
            // How far down it may go, which later chips know by themselves.
            let down = if b.model.is_first() { 0x1F00 } else { 0 };
            let fastest = if p.ht { MCS0 as u32 + 7 } else { super::rate_bits(&p).ilog2() };
            [first, kind(&p) << 16, 0, 0, fastest | down, 0, 0, 0, 0, seq << 12]
        }
        // Management at the slowest rate, which every station hears; the
        // chip numbers it.
        None => [first | 1 << 31, MANAGEMENT << 8 | 8 << 16, 0, 0x500, 0, 0, 0, 0, 0x8000, 0],
    };
    fill(d, w, b.model == Model::R22c);
}

/// In dBm.
pub(super) fn loudness(b: &Bus, rate: u8, s: &[u8]) -> Option<i32> {
    if s.len() < 32 {
        return None;
    }
    if b.model.is_first() {
        return first::loudness(b, rate, s);
    }
    let of = |v: u8| v as i32 - 110;
    Some(match b.model {
        Model::R21c if rate < 4 => {
            const LOW: [i32; 8] = [22, 8, -6, -22, -31, -40, -46, -52];
            const HIGH: [i32; 16] = [10, 6, 2, -2, -6, -10, -14, -17, -20, -24, -28, -31, -34, -37, -40, -44];
            let amplifier = (s[13] >> 5 | s[14] >> 7 << 3) as usize;
            // The wiring 0 has another one.
            let first = if b.high_power.get() { *LOW.get(amplifier)? } else { HIGH[amplifier] };
            first - 2 * (s[13] & 0x1F) as i32
        }
        Model::R21c => of(s[1]),
        Model::R22b if rate < 4 => of(s[1]),
        Model::R22c if rate < 4 => of(s[1]).max(of(s[16])),
        _ => of(s[1]).max(of(s[2])),
    })
}

#[cfg(test)]
pub mod tests;
