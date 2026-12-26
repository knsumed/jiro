//! Realtek's chips of 802.11n on USB: RTL8188CU and RTL8192CU, RTL8188EU,
//! RTL8188FTV and RTL8192EU. How they are started and tuned follows OpenBSD's
//! sys/dev/usb/if_urtwn.c and sys/dev/ic/rtwn.c:
//!
//! Copyright (c) 2010 Damien Bergamini <damien.bergamini@free.fr>
//! Copyright (c) 2014 Kevin Lo <kevlo@FreeBSD.org>
//! Copyright (c) 2015 Stefan Sperling <stsp@openbsd.org>
//! Copyright (c) 2015-2016 Andriy Voskoboinyk <avos@FreeBSD.org>
//! Copyright (c) 2016 Nathanial Sloss <nathanialsloss@yahoo.com.au>
//!
//! Permission to use, copy, modify, and distribute this software for any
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
//!
//! Channels are 20 MHz wide; keys stay with the station, so the chip's own
//! encryption is off.

mod tables;

use super::{Bus, Goal, Mac, Model, Peer, Wires, CHUNK, MCS0, RATES};
use crate::wifi::frame::{is_group, QOS_DATA};
use tables::*;

/// Registers, by their makers' names.
const SYS_FUNC_EN: u16 = 0x002;
const APS_FSMCO: u16 = 0x004;
const RSV_CTRL: u16 = 0x01C;
const AFE_XTAL_CTRL: u16 = 0x024;
const AFE_PLL_CTRL: u16 = 0x028;
const MCUFWDL: u16 = 0x080;
const CR: u16 = 0x100;
const MSR: u16 = 0x102;
const TRXDMA_CTRL: u16 = 0x10C;
const HMETFR: u16 = 0x1CC;
const RRSR: u16 = 0x440;
const TXPAUSE: u16 = 0x522;
const BCN_CTRL: u16 = 0x550;
const RCR: u16 = 0x608;
const RXFLTMAP2: u16 = 0x6A4;
const RFMOD: u16 = 0x800;
const TRX_PATHS: u16 = 0xC04;
const TRMUX: u16 = 0xC08;
const AGC_TABLE: u16 = 0xC78;

/// A register that both antennas have, one after the other.
const fn hssi1(chain: usize) -> u16 {
    0x820 + chain as u16 * 8
}
const fn hssi2(chain: usize) -> u16 {
    0x824 + chain as u16 * 8
}
const fn lssi(chain: usize) -> u16 {
    0x840 + chain as u16 * 4
}
const fn rf_oe(chain: usize) -> u16 {
    0x860 + chain as u16 * 4
}
const fn rf_sw(pair: usize) -> u16 {
    0x870 + pair as u16 * 4
}
const fn agc(chain: usize) -> u16 {
    0xC50 + chain as u16 * 8
}

/// What the radio's register for the channel is, and more of the radio's.
const RF_AC: u16 = 0x00;
const RF_IPA: u16 = 0x15;
const RF_CHANNEL: u16 = 0x18;

/// A chip that runs.
pub struct Chip {
    model: Model,
    pub mac: Mac,
    /// Antennas for sending, and for hearing.
    tx: usize,
    rx: usize,
    rom: [u8; 512],
    /// How the board is made, whether it is an RTL8192C with one antenna
    /// less, and an amplifier's setting.
    board: u8,
    one_less: bool,
    amplifier: u8,
    /// The radio's register for the channel, as its table left it.
    channel: [u32; 2],
    /// The box for the next message to its program.
    letter: u8,
    /// The temperature is measured now; the one of the last calibration.
    measures: bool,
    warm: u32,
}

const HIGH_POWER: u8 = 1;
const MINI_CARD: u8 = 2;

/// Power to send with, by chip rate: 4 of 802.11b, 8 of g, 16 of n.
type Powers = [u32; 28];

/// Where the factory wrote nothing: FreeBSD's rtwn (r12a_rom_image.h,
/// r92e_rom_image.h, r88e_rom_image.h) has these for the later chips, 0xFF would
/// be the most a chip can send. `c`: RTL8188CU and 8192CU, whose memory is
/// laid out in another way.
fn known(rom: &mut [u8; 512], c: bool) {
    let mut fill = |at: core::ops::Range<usize>, v| rom[at].iter_mut().filter(|b| **b == 0xFF).for_each(|b| *b = v);
    if c {
        fill(0x5A..0x66, 0x2D);
        fill(0x66..0x6F, 0);
    } else {
        fill(0x10..0x1B, 0x2D);
        fill(0x3A..0x45, 0x2D);
        fill(0xB9..0xBA, 0x20);
    }
}

impl Chip {
    pub fn new(model: Model) -> Chip {
        Chip {
            model,
            mac: [0; 6],
            tx: 1,
            rx: 1,
            rom: [0xFF; 512],
            board: 0,
            one_less: false,
            amplifier: 0xFF,
            channel: [0; 2],
            letter: 0,
            measures: false,
            warm: 0,
        }
    }

    fn is_c(&self) -> bool {
        self.model == Model::R92c
    }

    /// From the power on to a radio that hears channel 1.
    pub async fn start(b: &Bus) -> Option<Chip> {
        let mut c = Chip::new(b.model);
        b.at("its number");
        let cfg = b.r32(0x0F0).await;
        b.chip.set(cfg);
        let mut file = match c.model {
            Model::R88e => "/arcane/system/firmware/rtl8188eufw.bin",
            Model::R88f => "/arcane/system/firmware/rtl8188fufw.bin",
            Model::R92e => "/arcane/system/firmware/rtl8192eu_nic.bin",
            _ => "/arcane/system/firmware/rtl8192cufw_TMSC.bin",
        };
        if c.is_c() {
            if cfg & 0x0080_0000 != 0 {
                b.fail("a test chip");
                return None;
            }
            if cfg & 0x0800_0000 != 0 {
                (c.tx, c.rx) = (2, 2);
                c.one_less = b.r32(0x0EC).await >> 22 & 3 == 1;
                if c.one_less {
                    c.tx = 1;
                }
            }
            // Made by UMC, its first or a later version.
            if cfg & 0x0008_0000 != 0 && c.rx == 1 {
                file = if cfg & 0xF000 == 0 { "/arcane/system/firmware/rtl8192cufw_A.bin" } else { "/arcane/system/firmware/rtl8192cufw_B.bin" };
            }
        } else if c.model == Model::R92e {
            (c.tx, c.rx) = (2, 2);
        }
        // Without its program there is no use in turning it on.
        b.at("its program's file");
        if !b.finds(file).await {
            return None;
        }
        // One left on by an earlier start begins from the same state as one
        // plugged in.
        if c.is_c() && b.r8(MCUFWDL).await & 2 != 0 {
            b.at("the power off");
            c.power_off(b).await;
        }
        b.at("the power on");
        let on = match c.model {
            Model::R88e => c.power_88e(b).await,
            Model::R88f => c.power_88f(b).await,
            Model::R92e => c.power_92e(b).await,
            _ => c.power_92c(b).await,
        };
        if !b.sure(on) {
            return None;
        }
        b.at("the factory's memory");
        c.read_rom(b).await;
        b.at("the memory for frames");
        if !b.sure(c.memory(b).await) {
            return None;
        }
        c.settings(b).await;
        b.at("its program");
        if !c.program(b, file).await {
            b.sure(false);
            return None;
        }
        b.at("the baseband");
        c.mac_table(b).await;
        c.baseband(b).await;
        b.at("the radio's table");
        c.radio(b).await;
        if !c.is_c() {
            b.m16(CR, 0, 0xC0).await;
        }
        b.m32(RFMOD, 0, 0x0300_0000).await;
        // No keys in the chip.
        b.w32(0x670, 0xC000_0000).await;
        // It numbers frames without a class of their own.
        b.w8(0x423, 0xFF).await;
        if c.model == Model::R92e {
            b.m8(0x4C6, 0x08, 0).await;
        }
        b.at("the calibration");
        c.balance(b).await;
        c.oscillator(b).await;
        if c.is_c() {
            // Against the noise of the USB port.
            b.put(0xFE40, &[0xE0]).await;
            b.put(0xFE41, &[0x8D]).await;
            b.put(0xFE42, &[0x80]).await;
            for i in (0..c.rx).filter(|i| c.amplifier & 1 << i == 0) {
                for v in [0x0F406, 0x4F406, 0x8F406, 0xCF406] {
                    c.rf_write(b, i, RF_IPA, v).await;
                }
            }
            if c.amplifier & 0x10 == 0 {
                b.m8(0x016, 0xF0, 0x90).await;
            }
        }
        b.m8(0x040, 0x20, 0).await;
        match c.model {
            Model::R92c => b.w8(0x015, 0xE9).await,
            Model::R92e => b.w8(0x03E, 0).await,
            // It says how each frame was sent.
            Model::R88e => b.m8(0x4EC, 0, 1).await,
            _ => {}
        }
        b.good().then_some(c)
    }

    async fn power_92c(&self, b: &Bus) -> bool {
        if !b.until(APS_FSMCO, 1, 2, 2, 100).await {
            return false;
        }
        b.w8(RSV_CTRL, 0).await;
        b.w8(0x011, 0x2B).await;
        b.wait(100).await;
        if b.r8(0x021).await & 1 == 0 {
            b.m8(0x021, 0, 1).await;
            b.wait(100).await;
            b.m8(0x000, 1, 0).await;
        }
        b.m16(APS_FSMCO, 0, 0x100).await;
        if !b.until(APS_FSMCO, 2, 0x100, 0, 100).await {
            return false;
        }
        b.w16(APS_FSMCO, 0x0812).await;
        b.m16(0x000, 0x200, 0).await;
        b.m8(0x600, 0x40, 0).await;
        if !b.until(0x600, 1, 0x80, 0, 200).await {
            return false;
        }
        b.m16(CR, 0, 0x2FF).await;
        b.w8(0xFE10, 0x19).await;
        b.good()
    }

    async fn power_88e(&self, b: &Bus) -> bool {
        if !b.until(APS_FSMCO, 4, 0x2_0000, 0x2_0000, 200).await {
            return false;
        }
        b.m8(SYS_FUNC_EN, 3, 0).await;
        b.m8(AFE_XTAL_CTRL + 2, 0, 0x80).await;
        b.m16(APS_FSMCO, 0x8000, 0).await;
        b.m16(APS_FSMCO, 0x1800, 0).await;
        b.m16(APS_FSMCO, 0, 0x100).await;
        if !b.until(APS_FSMCO, 2, 0x100, 0, 200).await {
            return false;
        }
        b.m8(0x023, 0x10, 0).await;
        self.engines(b).await
    }

    async fn power_88f(&self, b: &Bus) -> bool {
        b.m16(APS_FSMCO, 0x1800, 0).await;
        b.m8(0x0C4, 0x10, 0).await;
        b.m16(APS_FSMCO, 0x400, 0).await;
        if !b.until(APS_FSMCO, 4, 0x2_0000, 0x2_0000, 200).await {
            return false;
        }
        b.m16(APS_FSMCO, 0x8000, 0).await;
        b.m16(APS_FSMCO, 0x800, 0).await;
        b.m16(APS_FSMCO, 0, 0x100).await;
        if !b.until(APS_FSMCO, 2, 0x100, 0, 200).await {
            return false;
        }
        b.w8(0x027, 0x35).await;
        self.engines(b).await
    }

    async fn power_92e(&self, b: &Bus) -> bool {
        if b.r32(0x0F0).await & 0x0100_0000 != 0 {
            b.w8(0x07C, 0xC3).await;
        } else {
            b.m32(0x014, 0x00F0_0000, 0x0050_0000).await;
            b.w8(0x07C, 0x83).await;
        }
        // Its crystal has 40 MHz.
        b.m8(AFE_PLL_CTRL, 0x04, 0).await;
        b.m32(0x078, 0x380, 0).await;
        b.m8(AFE_PLL_CTRL, 0x40, 0).await;
        b.m32(0x078, 0x0020_0000, 0).await;
        b.m16(APS_FSMCO, 0x8000, 0).await;
        if !b.until(APS_FSMCO, 4, 0x2_0000, 0x2_0000, 200).await {
            return false;
        }
        b.m16(APS_FSMCO, 0x1800, 0).await;
        b.m32(APS_FSMCO, 0, 0x1_0000).await;
        b.m16(APS_FSMCO, 0, 0x100).await;
        if !b.until(APS_FSMCO, 2, 0x100, 0, 200).await {
            return false;
        }
        self.engines(b).await
    }

    /// The parts that move frames, but for the radio's own.
    async fn engines(&self, b: &Bus) -> bool {
        b.w16(CR, 0).await;
        b.m16(CR, 0, 0x63F).await;
        b.good()
    }

    /// The RTL8192C's way down: its next start is as after plugging it in.
    async fn power_off(&mut self, b: &Bus) {
        b.w8(TXPAUSE, 0xFF).await;
        self.rf_write(b, 0, RF_AC, 0).await;
        b.w8(0x600, 0x40).await;
        b.w8(SYS_FUNC_EN, 0x16).await;
        b.w8(SYS_FUNC_EN, 0x14).await;
        b.w8(MCUFWDL, 0).await;
        self.reset_program(b).await;
        b.w8(SYS_FUNC_EN + 1, 0x54).await;
        b.w8(MCUFWDL, 0).await;
        b.w16(0x008, 0x70A3).await;
        b.w8(AFE_PLL_CTRL, 0x80).await;
        b.w16(AFE_XTAL_CTRL, 0x880F).await;
        b.w8(0x000, 0xF9).await;
        b.w16(0x046, 0).await;
        let pins = b.r32(0x044).await & !0xFF00;
        b.w32(0x044, pins | pins << 8 & 0xFF00 | 0x00FF_0000).await;
        b.w8(0x043, 0).await;
        let pins = b.r16(0x042).await & !0xF0;
        b.w16(0x042, pins | (pins & 15) << 4 | 0x780).await;
        b.w16(0x04C, 0x8080).await;
        b.w16(0x008, 0x70A3).await;
        b.w8(0x001, 0x82).await;
        b.w8(0x020, 0x04).await;
        b.m8(0x021, 1, 0).await;
        b.w8(0x011, 0x23).await;
        b.w16(APS_FSMCO, 0x4802).await;
        b.w8(RSV_CTRL, 0x0E).await;
    }

    /// The address, the powers and more, from the factory's memory.
    async fn read_rom(&mut self, b: &Bus) {
        let c = self.is_c();
        if !c {
            b.w8(0x0CF, 0x69).await;
        }
        if matches!(self.model, Model::R92c | Model::R88e) && b.r16(0x000).await & 0x8000 == 0 {
            b.m16(0x000, 0, 0x8000).await;
        }
        b.m16(SYS_FUNC_EN, 0, 0x1000).await;
        b.m16(0x008, 0, 0x22).await;
        if self.model == Model::R88f {
            b.m32(0x034, 0x300, 0).await;
        }
        let mut rom = [0xFF; 512];
        b.fuses(if self.model == Model::R88e { 256 } else { 512 }, !c, &mut rom).await;
        if c {
            self.amplifier = b.fuse(0x1FA).await;
            self.board = rom[0x79] >> 5;
        } else {
            b.w8(0x0CF, 0).await;
        }
        let mac = if c { 0x16 } else { 0xD7 };
        self.mac.copy_from_slice(&rom[mac..mac + 6]);
        known(&mut rom, c);
        self.rom = rom;
    }

    /// The chip's memory for frames is cut in pages: which are for frames
    /// out, by pipe, and which for frames in.
    pub async fn memory(&self, b: &Bus) -> bool {
        // Pages for the pipes high, low and normal, all of them, bytes for
        // frames in.
        let (high, low, normal, all, into) = match self.model {
            Model::R88e => (0, 9, 0, 168, 0x2400),
            Model::R88f => (12, 2, 2, 247, 0x3F80),
            Model::R92e => (16, 16, 16, 248, 0x3FC0),
            Model::R12a => (16, 16, 0, 246, 0x3E80),
            Model::R21a => (8, 8, 0, 247, 0x3E80),
            _ => (12, 2, 2, 248, 0x2800),
        };
        let first_in: u32 = all + 1;
        if matches!(self.model, Model::R88f | Model::R92e) {
            b.m32(0x224, 0, 0x1_0000).await;
            if !b.until(0x224, 4, 0x1_0000, 0, 100).await {
                return false;
            }
        } else {
            // A list: each page names the next, and those after `all` go
            // round.
            let last = if self.model == Model::R88e { 176 } else { 255 };
            for i in 0..=last {
                let next = if i == all { 0xFF } else if i == last { first_in } else { i + 1 };
                b.w32(0x1E0, 1 << 30 | i << 8 | next).await;
                if !b.until(0x1E0, 4, 0xC000_0000, 0, 20).await {
                    return false;
                }
            }
        }
        let Wires::Usb { outs, .. } = b.wires else { return false };
        let (low, normal) = (if outs >= 3 { low } else { 0 }, if outs >= 2 { normal } else { 0 });
        b.w8(0x214, normal).await;
        b.w32(0x200, 1 << 31 | (all - high - low - normal) << 16 | low << 8 | high).await;
        for reg in [0x424, 0x425, 0x45D, 0x114, 0x209] {
            b.w8(reg, first_in).await;
        }
        b.m16(TRXDMA_CTRL, 0xFFF0, [0xFFF0, 0xFAF0, 0xF5B0][(outs as usize).clamp(1, 3) - 1]).await;
        b.w16(0x116, into - 1).await;
        match self.model {
            Model::R92e | Model::R21a => {}
            Model::R88f => b.w8(0x104, 0x22).await,
            Model::R12a => b.w8(0x104, 0x30).await,
            _ => b.w8(0x104, 0x11).await,
        }
        b.good()
    }

    /// What is heard, how frames are sent again, how long to wait between
    /// them, and how the USB port gathers them.
    async fn settings(&self, b: &Bus) {
        b.w8(0x60F, 4).await;
        match self.model {
            Model::R92e => {
                b.w32(0x0B4, !0).await;
                b.w32(0x0BC, !0).await;
                b.w32(0x0B0, 0).await;
                b.w32(0x0B8, 0).await;
            }
            Model::R88e => {
                b.w32(0x0B4, !0).await;
                b.w32(0x0B0, 0x2400_0300).await;
                b.w32(0x0B8, 0xF00).await;
                b.m8(0xFE55, 0, 0x10).await;
            }
            Model::R92c => {
                b.w32(0x124, !0).await;
                b.w32(0x120, !0).await;
            }
            _ => {}
        }
        b.put(0x610, &self.mac).await;
        b.m8(MSR, 3, 0).await;
        // For us or for all, all of management, with a word on how it was
        // heard; what somebody else's frames say is not for us.
        b.w32(RCR, 0x7000_600E).await;
        b.put(0x620, &[0xFF; 4]).await;
        b.put(0x624, &[0xFF; 4]).await;
        b.w16(0x6A0, 0xFFFF).await;
        b.w16(0x6A2, 0).await;
        b.w16(RXFLTMAP2, 0).await;
        b.m32(RRSR, 0xF_FFFF, 0xF_FFF1).await;
        b.w16(0x42A, 0x3030).await;
        self.contention(b, true).await;
        if self.is_c() || self.model == Model::R88f {
            b.w32(0x430, 0).await;
            b.w32(0x434, 0x1008_0404).await;
            b.w32(0x438, 0x0403_0201).await;
            b.w32(0x43C, 0x0807_0605).await;
        }
        b.m8(0x420, 0, 0x80).await;
        b.w8(0x640, 0x40).await;
        self.gather(b).await;
        b.w16(BCN_CTRL, 0x1010).await;
        b.w16(0x540, 0x6404).await;
        if self.model != Model::R88f {
            b.w8(0x558, 5).await;
        }
        b.w8(0x559, 2).await;
        b.w16(0x510, 0x660F).await;
        if self.is_c() {
            b.w32(0x458, 0x9999_7631).await;
            b.w8(0x51A, 0x16).await;
            b.w16(0x4CA, 0x0708).await;
            b.w8(0x55D, 0xFF).await;
        }
    }

    /// The pauses between frames, and how long to wait for one's turn: the
    /// standard's (802.11-2020, table 9-155), as few access points want
    /// others of a single station.
    pub async fn contention(&self, b: &Bus, short_slot: bool) {
        for reg in [0x428, 0x63A, 0x514, 0x516] {
            b.w16(reg, 0x100A).await;
        }
        let answers = if self.model == Model::R88f { (0x0808, 0x0A0A) } else { (0x100A, 0x100A) };
        b.w16(0x63C, answers.0).await;
        b.w16(0x63E, answers.1).await;
        let slot = if short_slot { 9 } else { 20 };
        // Best effort, background, video, voice: slots before a try, and the
        // smallest and the largest wait and the longest turn.
        for (reg, slots, min, max, turn) in [(0x508, 3, 4, 10, 0), (0x50C, 7, 4, 10, 0), (0x504, 2, 3, 4, 94), (0x500, 2, 2, 3, 47)] {
            b.w32(reg, turn << 16 | max << 12 | min << 8 | (slots * slot + 10)).await;
        }
        b.w8(0x5C0, 1).await;
        b.w32(0x5CC, b.now() as u32 ^ u32::from_le_bytes([self.mac[2], self.mac[3], self.mac[4], self.mac[5]])).await;
        b.w8(0x51B, slot).await;
    }

    /// How many frames go in one USB transfer.
    async fn gather(&self, b: &Bus) {
        let (size, time, out) = match self.model {
            Model::R88f => (5, 32, 6),
            Model::R92e => (6, 32, 3),
            Model::R88e => (48, 4, 1),
            _ => (48, 4, 6),
        };
        if matches!(self.model, Model::R88f | Model::R92e) {
            // How long a burst is, by the USB port's speed.
            let fast = matches!(b.wires, Wires::Usb { mps: 512.., .. });
            b.m8(0x290, 0x30, if fast { 0x1E } else { 0x2E }).await;
        }
        if self.model == Model::R88f {
            b.m8(0x4C7, 0, 0x80).await;
            b.w16(0x4CA, 0x0C14).await;
            b.w8(0x456, 0x70).await;
            b.w32(0x458, !0).await;
            b.w8(0x60C, 0x18).await;
            b.w8(0x512, 0).await;
            b.w8(0x420, 0x80).await;
            b.w32(0x460, 0x0308_6666).await;
            b.w8(0x55C, 0x28).await;
            b.w8(0x638, 0x28).await;
            b.m8(RSV_CTRL, 0, 0x60).await;
        }
        b.field(0x208, 0xF0, out).await;
        if matches!(self.model, Model::R88f | Model::R92e) {
            b.w8(0x228, out << 1).await;
        }
        b.m8(TRXDMA_CTRL, 0, 4).await;
        b.w8(0x280, size).await;
        b.w8(if self.is_c() { 0xFE5B } else { 0x281 }, time).await;
        if self.model == Model::R88f {
            b.m8(0x290, 0, 2).await;
        }
        b.m32(0x20C, 0, 0x200).await;
    }

    pub async fn reset_program(&self, b: &Bus) {
        if self.is_c() {
            // It is told to stop by itself, and stopped if it does not.
            b.w8(HMETFR + 3, 0x20).await;
            if !b.until(SYS_FUNC_EN, 2, 0x400, 0, 10).await {
                b.m16(SYS_FUNC_EN, 0x400, 0).await;
            }
            return;
        }
        let bit = if matches!(self.model, Model::R88e | Model::R12a) { 0x0800 } else { 0x0100 };
        let lock = if self.model == Model::R88f { 0 } else { 2 };
        b.m16(RSV_CTRL, bit | lock, 0).await;
        b.m16(SYS_FUNC_EN, 0x400, 0).await;
        b.m16(RSV_CTRL, lock, bit).await;
        b.m16(SYS_FUNC_EN, 0, 0x400).await;
    }

    /// Its program goes to it in pages of 4096 bytes, through a window of
    /// registers, and says when it runs.
    pub async fn program(&self, b: &Bus, file: &'static str) -> bool {
        const PAGE: usize = 4096;
        const LONGEST: usize = 8 * PAGE;
        let mut part = [0u8; CHUNK];
        let mut n = b.file(file, 0, &mut part).await;
        let head = if n >= 32 { u16::from_le_bytes([part[0], part[1]]) >> 4 } else { 0 };
        if !matches!(head, 0x88C | 0x88E | 0x88F | 0x92C | 0x92E | 0x950 | 0x210) {
            if b.good() {
                b.fail("its file is not a program for it");
            }
            return false;
        }
        if b.r8(MCUFWDL).await & 0x80 != 0 {
            b.w8(MCUFWDL, 0).await;
            self.reset_program(b).await;
        }
        if self.model == Model::R88f {
            b.m16(SYS_FUNC_EN, 0, 0x400).await;
        }
        b.m8(MCUFWDL, 0, 1).await;
        b.m32(MCUFWDL, 0x8_0000, 0).await;
        b.m8(MCUFWDL, 0, 4).await;
        b.wait(50).await;
        let most = if self.model == Model::R92e { 254 } else { 196 };
        // The file's place of what is in `part`, and the program's.
        let (mut from, mut at) = (0, 0);
        let mut skip = 32;
        while n > skip && b.good() {
            let mut left = &part[skip..n];
            skip = 0;
            if at + left.len() > LONGEST {
                b.fail("its program is too long");
                return false;
            }
            while !left.is_empty() && b.good() {
                if at % PAGE == 0 {
                    b.field(MCUFWDL, 0x7_0000, (at / PAGE) as u32).await;
                }
                let room = left.len().min(PAGE - at % PAGE);
                // Blocks, then words, then bytes, as the chip wants them.
                let k = if room >= most { most } else if room >= 4 { 4 } else { 1 };
                b.put((0x1000 + at % PAGE) as u16, &left[..k]).await;
                left = &left[k..];
                at += k;
            }
            from += n;
            n = if n == CHUNK { b.file(file, from, &mut part).await } else { 0 };
        }
        if !b.until(MCUFWDL, 4, 4, 4, 100).await {
            return false;
        }
        b.m8(MCUFWDL, 1, 0).await;
        if matches!(self.model, Model::R92c | Model::R88e) {
            b.w8(MCUFWDL + 1, 0).await;
        }
        b.m32(MCUFWDL, 0x40, 2).await;
        if self.is_c() {
            b.m16(SYS_FUNC_EN, 0x400, 0).await;
            b.m16(SYS_FUNC_EN, 0, 0x400).await;
        } else {
            self.reset_program(b).await;
        }
        let runs = b.until(MCUFWDL, 4, 0x40, 0x40, 300).await;
        if self.model == Model::R88f {
            b.w8(HMETFR, 15).await;
        }
        runs
    }

    async fn mac_table(&self, b: &Bus) {
        let t = match self.model {
            Model::R88e => MAC_88E,
            Model::R88f => MAC_88F,
            Model::R92e => MAC_92E,
            _ => MAC_92C,
        };
        for &(reg, v) in t {
            b.w8(reg, v as u32).await;
        }
        if self.model == Model::R88e {
            b.w8(0x4CA, 7).await;
        }
    }

    async fn baseband(&self, b: &Bus) {
        b.m16(SYS_FUNC_EN, 0, 0x2003).await;
        if self.is_c() {
            b.w16(AFE_PLL_CTRL, 0xDB83).await;
        }
        b.w8(0x01F, 7).await;
        b.w8(SYS_FUNC_EN, 0x17).await;
        if self.is_c() {
            b.w8(0x022, 0x0F).await;
            b.w8(0x015, 0xE9).await;
            b.w8(AFE_XTAL_CTRL + 1, 0x80).await;
        }
        let (table, gains) = match (self.model, self.rx, self.board) {
            (Model::R88e, ..) => (BB_88E, AGC_88E),
            (Model::R88f, ..) => (BB_88F, AGC_88F),
            (Model::R92e, ..) => (BB_92E, AGC_92E),
            (_, 1, MINI_CARD) => (BB_8188CE, AGC_8188CU),
            (_, 1, HIGH_POWER) => (BB_8188RU, AGC_8188RU),
            (_, 1, _) => (BB_8188CU, AGC_8188CU),
            (_, _, MINI_CARD) => (BB_8192CE, AGC_8192CU),
            _ => (BB_8192CU, AGC_8192CU),
        };
        for &(reg, v) in table {
            b.w32(reg, v).await;
        }
        if self.one_less {
            b.m32(0x804, 3, 2).await;
            b.m32(0x90C, 0x0030_0033, 0x0020_0022).await;
            b.m32(0xA04, 0xFF00_0000, 0x4500_0000).await;
            b.m32(TRX_PATHS, 0xFF, 0x23).await;
            b.m32(0xC70, 0x30, 0x10).await;
            for reg in [0xE74, 0xE78, 0xE7C, 0xE80, 0xE88] {
                b.m32(reg, 0x0C00_0000, 0x0800_0000).await;
            }
        }
        for &v in gains {
            b.w32(AGC_TABLE, v).await;
        }
        let crystal = self.rom[0xB9] as u32 & 0x3F;
        match self.model {
            Model::R88e | Model::R88f => {
                b.w32(agc(0), 0x6955_3422).await;
                b.w32(agc(0), 0x6955_3420).await;
                b.field(AFE_XTAL_CTRL, 0x007F_F800, crystal | crystal << 6).await;
            }
            Model::R92e => {
                b.w32(agc(0), 0x0004_0022).await;
                b.w32(agc(0), 0x0004_0020).await;
                b.field(0x02C, 0x00FF_F000, crystal | crystal << 6).await;
                b.w32(AFE_XTAL_CTRL, 0x000F_81FB).await;
            }
            _ => {}
        }
        b.high_power.set(b.r32(hssi2(0)).await & 0x200 != 0);
    }

    async fn radio(&mut self, b: &Bus) {
        let table = match (self.model, self.rx, self.board) {
            (Model::R88e, ..) => RF_88E,
            (Model::R88f, ..) => RF_88F,
            (Model::R92e, ..) => RF_92E,
            (_, 1, MINI_CARD) => RF_8188CE,
            (_, 1, HIGH_POWER) => RF_8188RU,
            (_, 1, _) => RF_8188CU,
            _ => RF_92C,
        };
        for (i, t) in table.iter().enumerate().take(self.rx) {
            let env = b.r32(rf_sw(i / 2)).await >> (i % 2 * 16) & 0x10;
            b.m32(rf_oe(i), 0, 0x10_0000).await;
            b.wait(50).await;
            b.m32(rf_oe(i), 0, 0x10).await;
            b.wait(50).await;
            b.m32(hssi2(i), 0x400, 0).await;
            b.wait(50).await;
            b.m32(hssi2(i), 0x800, 0).await;
            b.wait(50).await;
            for &(reg, v) in *t {
                let us = match reg {
                    0xFE | 0xFFE => 50_000,
                    0xFD => 5000,
                    0xFC => 1000,
                    0xFB => 50,
                    0xFA => 5,
                    0xF9 => 1,
                    _ => 0,
                };
                if us > 0 {
                    b.wait(us).await;
                } else {
                    self.rf_write(b, i, reg, v).await;
                }
            }
            b.m32(rf_sw(i / 2), 0x10 << (i % 2 * 16), env << (i % 2 * 16)).await;
            self.channel[i] = self.rf_read(b, i, RF_CHANNEL).await;
        }
        if self.is_c() && self.rx == 1 && b.chip.get() & 0x0008_F000 == 0x0008_0000 {
            self.rf_write(b, 0, 0x1A, 0x30255).await;
            self.rf_write(b, 0, 0x1B, 0x50A00).await;
        }
    }

    async fn rf_write(&self, b: &Bus, chain: usize, reg: u16, v: u32) {
        let e = self.model == Model::R92e;
        if e {
            b.m32(0x818, 0x2_0000, 0).await;
        }
        let reg = if self.is_c() { reg as u32 & 0x3F } else { reg as u32 & 0xFF };
        b.w32(lssi(chain), reg << 20 | v & 0xF_FFFF).await;
        if e {
            b.m32(0x818, 0, 0x2_0000).await;
        }
    }

    async fn rf_read(&self, b: &Bus, chain: usize, reg: u16) -> u32 {
        const EDGE: u32 = 1 << 31;
        let first = b.r32(hssi2(0)).await;
        let own = if chain == 0 { first } else { b.r32(hssi2(chain)).await };
        b.w32(hssi2(0), first & !EDGE).await;
        b.wait(1000).await;
        b.w32(hssi2(chain), own & !0x7F80_0000 | (reg as u32 & 0xFF) << 23 | EDGE).await;
        b.wait(1000).await;
        if self.model != Model::R88e {
            b.w32(hssi2(0), first | EDGE).await;
            b.wait(1000).await;
        }
        let parallel = b.r32(hssi1(chain)).await & 0x100 != 0;
        b.r32(if parallel { 0x8B8 } else { 0x8A0 } + chain as u16 * 4).await & 0xF_FFFF
    }

    // The mixers' two halves are never quite alike. The chip measures by how
    // much, sending to itself, and evens it out.

    /// One try with an antenna: what it measured for sending and for hearing.
    async fn measure(&self, b: &Bus, chain: usize) -> (Option<[u32; 2]>, Option<[u32; 2]>) {
        let t: [u32; 5] = if self.model == Model::R92e {
            [0x1800_8C1C, 0x3800_8C1C, 0x8214_0303, 0x6816_0000, 0x3800_8C1C]
        } else {
            [0x1000_8C1F, 0x1000_8C1F, 0x8214_0102, 0x2816_0202, 0x1000_8C22]
        };
        if chain == 0 {
            b.w32(0xE30, t[0]).await;
            b.w32(0xE34, t[1]).await;
            b.w32(0xE38, t[2]).await;
            if self.tx > 1 {
                b.w32(0xE3C, t[3]).await;
                b.w32(0xE50, t[4]).await;
                b.w32(0xE54, t[4]).await;
                b.w32(0xE58, 0x8214_0102).await;
                b.w32(0xE5C, 0x2816_0202).await;
            } else {
                b.w32(0xE3C, 0x2816_0502).await;
            }
            b.w32(0xE4C, if matches!(self.model, Model::R88e | Model::R92e) { 0x0046_2911 } else { 0x0010_28D1 }).await;
            b.w32(0xE48, 0xF900_0000).await;
            b.w32(0xE48, 0xF800_0000).await;
        } else {
            b.w32(0xE60, 2).await;
            b.w32(0xE60, 0).await;
        }
        b.wait(5000).await;
        let off = chain as u16 * 0x20;
        let state = b.r32(0xEAC).await;
        if state & 1 << (28 + chain * 3) != 0 {
            return (None, None);
        }
        let tx = [b.r32(0xE94 + off).await >> 16 & 0x3FF, b.r32(0xE9C + off).await >> 16 & 0x3FF];
        if tx[0] == 0x142 || tx[1] == 0x042 {
            return (None, None);
        }
        if state & 1 << (27 + chain * 3) != 0 {
            return (Some(tx), None);
        }
        let rx = [b.r32(0xEA4 + off).await >> 16 & 0x3FF, b.r32(0xEAC + off).await >> 16 & 0x3FF];
        (Some(tx), Some(rx).filter(|r| r[0] != 0x132 && r[1] != 0x036))
    }

    async fn balance(&self, b: &Bus) {
        /// The analogue parts' registers, and more that are put back.
        const ADDA: [u16; 16] = [0x85C, 0xE6C, 0xE70, 0xE74, 0xE78, 0xE7C, 0xE80, 0xE84, 0xE88, 0xE8C, 0xED0, 0xED4, 0xED8, 0xEDC, 0xEE0, 0xEEC];
        const MORE: [u16; 9] = [TRX_PATHS, rf_sw(0), rf_sw(1), rf_oe(0), rf_oe(1), TRMUX, 0xB68, 0xB6C, 0xA04];
        const BYTES: [u16; 3] = [TXPAUSE, BCN_CTRL, BCN_CTRL + 1];
        let e = self.model == Model::R92e;
        let on = if e { [0x0FC0_1616; 4] } else { [0x0B1B_25A0, 0x0BDB_25A0, 0x04DB_25A4, 0x0B1B_25A4] };
        let gains = [b.r32(agc(0)).await & 0xFF, b.r32(agc(1)).await & 0xFF];
        let (mut adda, mut more, mut bytes) = ([0; 16], [0; 9], [0; 3]);
        for (v, r) in adda.iter_mut().zip(ADDA).chain(more.iter_mut().zip(MORE)) {
            *v = b.r32(r).await;
        }
        for (v, r) in bytes.iter_mut().zip(BYTES) {
            *v = b.r8(r).await;
        }
        let pins = b.r32(0x040).await;
        let side = b.r32(hssi1(0)).await;
        let mut last = [(None, None); 2];
        let mut found = None;
        for turn in 0..3 {
            for (i, r) in ADDA.into_iter().enumerate() {
                b.w32(r, if self.tx > 1 { on[2] } else if i == 0 { on[0] } else { on[1] }).await;
            }
            if e {
                b.m32(0xA04, 0, 0x0F00_0000).await;
            } else if side & 0x100 == 0 {
                b.w32(hssi1(0), side | 0x100).await;
                b.w32(hssi1(1), side | 0x100).await;
            }
            b.w32(TRX_PATHS, 0x03A0_5600).await;
            b.w32(TRMUX, 0x0008_00E4).await;
            if e {
                b.w32(rf_sw(1), 0x2220_8200).await;
                b.m32(rf_sw(0), 0, 0x0400_0400).await;
                b.m32(rf_oe(0), 0, 0x400).await;
                b.m32(rf_oe(1), 0, 0x400).await;
            } else {
                b.w32(rf_sw(1), 0x2220_4000).await;
                if self.tx > 1 {
                    b.w32(lssi(0), 0x1_0000).await;
                    b.w32(lssi(1), 0x1_0000).await;
                }
                b.w8(TXPAUSE, 0x3F).await;
            }
            b.w8(BCN_CTRL, bytes[1] & !8).await;
            b.w8(BCN_CTRL + 1, bytes[2] & !8).await;
            b.w8(0x040, pins & !0x20).await;
            b.w32(0xB68, 0x0008_0000).await;
            if self.tx > 1 {
                b.w32(0xB6C, 0x0008_0000).await;
            }
            b.w32(0xE28, 0x8080_0000).await;
            b.w32(0xE40, 0x0100_7C00).await;
            b.w32(0xE44, 0x0100_4800).await;
            let mut now = [(None, None); 2];
            for (chain, got) in now.iter_mut().enumerate().take(self.tx) {
                if chain > 0 {
                    b.w32(0xE28, 0).await;
                    b.w32(lssi(0), 0x1_0000).await;
                    b.w32(0xE28, 0x8080_0000).await;
                    for r in ADDA {
                        b.w32(r, on[3]).await;
                    }
                }
                for _ in 0..2 {
                    *got = self.measure(b, chain).await;
                }
            }
            b.w32(0xE28, 0).await;
            if !e {
                b.w32(lssi(0), 0x3_2ED3).await;
                if self.tx > 1 {
                    b.w32(lssi(1), 0x3_2ED3).await;
                }
            }
            // What is right comes out the same twice.
            let close = |a: Option<[u32; 2]>, b: Option<[u32; 2]>| a.zip(b).is_some_and(|(a, b)| a[0].abs_diff(b[0]) <= 5 && a[1].abs_diff(b[1]) <= 5);
            if turn > 0 && (0..self.tx).all(|i| close(last[i].0, now[i].0) && close(last[i].1, now[i].1)) {
                found = Some(now);
                break;
            }
            last = now;
        }
        if !e && side & 0x100 == 0 {
            b.w32(hssi1(0), side).await;
            b.w32(hssi1(1), side).await;
        }
        for (v, r) in adda.into_iter().zip(ADDA) {
            b.w32(r, v).await;
        }
        for (v, r) in bytes.into_iter().zip(BYTES) {
            b.w8(r, v).await;
        }
        b.w32(0x040, pins).await;
        for (v, r) in more.into_iter().zip(MORE) {
            b.w32(r, v).await;
        }
        for (i, g) in gains.into_iter().enumerate() {
            b.m32(agc(i), 0xFF, 0x50).await;
            b.m32(agc(i), 0xFF, g).await;
        }
        b.w32(0xE30, 0x0100_8C00).await;
        b.w32(0xE34, 0x0100_8C00).await;
        for (i, (tx, rx)) in found.into_iter().flatten().enumerate().take(self.tx) {
            if let Some(tx) = tx {
                self.even_out(b, i, tx, rx).await;
            }
        }
    }

    async fn even_out(&self, b: &Bus, chain: usize, tx: [u32; 2], rx: Option<[u32; 2]>) {
        let off = chain as u16 * 8;
        // Ten bits with a sign.
        let signed = |v: u32| (v << 22) as i32 >> 22;
        let scale = (b.r32(0xC80 + off).await >> 22) as i32;
        let (x, y) = (signed(tx[0]) * scale, signed(tx[1]) * scale);
        b.m32(0xC80 + off, 0x3FF, (x >> 8) as u32 & 0x3FF).await;
        b.m32(0xC4C, 1 << 31, (x as u32 >> 7 & 1) << 31).await;
        let y8 = (y >> 8) as u32;
        b.m32(0xC94 + off, 0xF000_0000, (y8 & 0x3C0) << 22).await;
        b.m32(0xC80 + off, 0x003F_0000, (y8 & 0x3F) << 16).await;
        b.m32(0xC4C, 1 << 29, (y as u32 >> 7 & 1) << 29).await;
        let Some(rx) = rx else { return };
        b.m32(0xC14 + off, 0x3FF, rx[0]).await;
        b.m32(0xC14 + off, 0xFC00, (rx[1] & 0x3F) << 10).await;
        if chain == 0 {
            b.m32(0xCA0, 0xF000_0000, (rx[1] & 0x3C0) << 22).await;
        } else {
            b.m32(AGC_TABLE, 0xF000, (rx[1] & 0x3C0) << 6).await;
        }
    }

    /// The oscillator finds its middle.
    async fn oscillator(&self, b: &Bus) {
        let mode = b.r8(0xD03).await;
        let mut ac = [0; 2];
        if mode & 0x70 != 0 {
            b.w8(0xD03, mode & !0x70).await;
            for (i, ac) in ac.iter_mut().enumerate().take(self.rx) {
                *ac = self.rf_read(b, i, RF_AC).await;
                self.rf_write(b, i, RF_AC, *ac & !0x7_0000 | 0x1_0000).await;
            }
        } else {
            b.w8(TXPAUSE, 0xFF).await;
        }
        let v = self.rf_read(b, 0, RF_CHANNEL).await;
        self.rf_write(b, 0, RF_CHANNEL, v | 0x8000).await;
        b.wait(1000).await;
        if mode & 0x70 != 0 {
            b.w8(0xD03, mode).await;
            for (i, ac) in ac.into_iter().enumerate().take(self.rx) {
                self.rf_write(b, i, RF_AC, ac).await;
            }
        } else {
            b.w8(TXPAUSE, 0).await;
        }
    }

    /// How strongly to send on `channel`, by the factory's measurements.
    fn powers(&self, chain: usize, channel: u8) -> Powers {
        let rom = &self.rom;
        let mut p = [0u32; 28];
        let nibble = |v: u8, high: bool| (if high { v >> 4 } else { v & 15 }) as u32;
        // Four bits with a sign.
        let signed = |v: u32| (v as i32) << 28 >> 28;
        if self.is_c() {
            let g = [3, 9, 14].iter().position(|&last| channel <= last).unwrap_or(2);
            // How rules limit it.
            let rules = rom[0x79] & 7;
            let base = if self.rx == 1 && self.board == HIGH_POWER { &POWER_8188RU[0] } else { &POWER_92C[chain] };
            if rules == 0 {
                for i in 0..4 {
                    p[i] = base[i] as u32;
                }
            }
            for i in 4..28 {
                p[i] = match rules {
                    1 => base[g * 28 + i] as u32,
                    2 => 0,
                    3 => (base[i] as u32).min(nibble(rom[0x72 + g], chain == 1)),
                    _ => base[i] as u32,
                };
            }
            let cck = rom[0x5A + chain * 3 + g] as u32;
            let mut n = rom[0x60 + chain * 3 + g] as u32;
            if self.tx > 1 {
                n = n.saturating_sub(nibble(rom[0x66 + g], chain == 1));
            }
            let ofdm = n + nibble(rom[0x6C + g], chain == 1);
            n += nibble(rom[0x69 + g], chain == 1);
            for (i, p) in p.iter_mut().enumerate() {
                *p += if i < 4 { cck } else if i < 12 { ofdm } else { n };
            }
        } else {
            // Each antenna has 42 bytes: 6 powers of 802.11b by group of
            // channels, 5 of n, then by how much others differ.
            let at = 0x10 + 42 * chain;
            let last: &[u8] = if self.model == Model::R88e { &[2, 5, 8, 11, 13] } else { &[2, 5, 8, 11] };
            let g = last.iter().position(|&l| channel <= l).unwrap_or(last.len());
            let cck = rom[at + g] as u32;
            let n = rom[at + 6 + g.min(4)] as i32;
            let diff = rom[at + 11];
            let up = |v: i32| v.max(0) as u32;
            let ofdm = up(n + signed(nibble(diff, false)));
            let n = n + signed(nibble(diff, true));
            for (i, p) in p.iter_mut().enumerate() {
                *p = match i {
                    1 if self.model == Model::R88e => cck.saturating_sub(9),
                    0..=3 => cck,
                    4..=11 => ofdm,
                    12..=19 => up(n),
                    _ if self.model == Model::R92e => up(n + signed(nibble(rom[at + 12], false))),
                    _ => 0,
                };
            }
        }
        p.map(|v| v.min(0x3F))
    }

    async fn set_powers(&self, b: &Bus, channel: u8) {
        for chain in 0..self.tx {
            let p = self.powers(chain, channel);
            let four = |i: usize| p[i] | p[i + 1] << 8 | p[i + 2] << 16 | p[i + 3] << 24;
            if chain == 0 {
                b.m32(0xE08, 0xFF00, p[0] << 8).await;
                b.m32(0x86C, 0xFFFF_FF00, p[1] << 8 | p[2] << 16 | p[3] << 24).await;
            } else {
                b.m32(0x838, 0xFFFF_FF00, p[0] << 8 | p[1] << 16 | p[2] << 24).await;
                b.m32(0x86C, 0xFF, p[3]).await;
            }
            let regs: [u16; 6] = if chain == 0 { [0xE00, 0xE04, 0xE10, 0xE14, 0xE18, 0xE1C] } else { [0x830, 0x834, 0x83C, 0x848, 0x84C, 0x868] };
            for (i, r) in regs.into_iter().enumerate().take(if self.tx > 1 { 6 } else { 4 }) {
                b.w32(r, four(4 + 4 * i)).await;
            }
        }
    }

    pub async fn tune(&mut self, b: &Bus, channel: u8) {
        self.set_powers(b, channel).await;
        match self.model {
            Model::R92e => {
                b.m16(0x668, 0x180, 0).await;
                b.w8(0x483, 0).await;
            }
            Model::R88f => {}
            _ => b.m8(0x603, 0, 4).await,
        }
        b.m32(RFMOD, 1, 0).await;
        b.m32(0x900, 1, 0).await;
        match self.model {
            Model::R92c => b.m32(0x884, 0, 0x400).await,
            Model::R88f => {
                b.m32(RFMOD, 0x7700, 0x5700).await;
                b.m32(0xCE4, 0xC000_0000, 0x3000_0000).await;
                b.m32(0xC10, 0, 0x3000_0000).await;
                b.m32(0x954, 0x0008_0000, 0).await;
                b.m32(0x954, 0x00F0_0000, 0x1_8000).await;
            }
            Model::R92e => b.m32(0xCE4, 0xC000_0000, 0).await,
            _ => {}
        }
        let narrow = if self.is_c() { 0x400 } else { 0xC00 };
        for i in 0..self.rx {
            self.rf_write(b, i, RF_CHANNEL, self.channel[i] & !0xFFF | channel as u32 | narrow).await;
            if self.model == Model::R88f {
                for (reg, v) in [(0x87, 0x65), (0x1C, 0), (0xDF, 0x140), (0x1B, 0x1C6C)] {
                    self.rf_write(b, i, reg, v).await;
                }
            }
        }
    }

    async fn gain(&self, b: &Bus, v: u32) {
        b.m32(agc(0), 0x7F, v).await;
        if self.model != Model::R88e {
            b.m32(agc(1), 0x7F, v).await;
        }
    }

    /// To look around: every access point is heard.
    pub async fn leave(&mut self, b: &Bus) {
        b.m8(MSR, 3, 0).await;
        b.w16(RXFLTMAP2, 0).await;
        b.w8(0x553, 3).await;
        b.m8(BCN_CTRL, 0, 0x10).await;
        b.m32(RCR, 0xC0, 0).await;
        self.gain(b, 0x20).await;
        b.w8(TXPAUSE, 0).await;
        self.contention(b, true).await;
    }

    pub async fn join(&mut self, b: &Bus, p: &Peer) {
        self.gain(b, 0x32).await;
        b.m8(MSR, 3, 2).await;
        b.put(0x618, &p.bssid).await;
        let bits = super::rate_bits(p);
        // The answers' rate: 11 Mbit/s and slower for an access point of
        // 802.11b only.
        let old = bits & 0xFF0 == 0;
        b.w8(0x480, if old { 0 } else { 3 }).await;
        self.contention(b, p.short_slot).await;
        if self.is_c() || self.model == Model::R88f {
            b.m32(RRSR, 0x0080_0000, if p.short_preamble { 0x0080_0000 } else { 0 }).await;
        } else {
            b.m32(0x668, 0x2_0000, if p.short_preamble { 0x2_0000 } else { 0 }).await;
        }
        b.w16(RXFLTMAP2, 0xFFFF).await;
        b.w8(TXPAUSE, 0).await;
        b.w16(0x554, p.interval as u32).await;
        b.m32(RCR, 0, 0xC0).await;
        // The access point's clock.
        b.m8(BCN_CTRL, 0x18, 0).await;
        b.m8(BCN_CTRL, 0, 8).await;
        if self.is_c() {
            // Its program chooses the rates, of those both have.
            let kind = if p.ht { 0 } else if old { 6 } else { 4 };
            let basic = p.rates.r[..(p.rates.len as usize).min(12)].iter().filter(|r| **r & 0x80 != 0);
            let basic = basic.filter_map(|r| RATES.iter().position(|o| *o == r & 0x7F)).fold(0, |b, i| b | 1u32 << i).max(1);
            for (id, rates) in [(4, basic), (0, bits)] {
                let mask = (kind << 28 | rates).to_le_bytes();
                self.tell(b, 6, &[mask[0], mask[1], mask[2], mask[3], id | 0x80]).await;
                b.w8(0x484 + id as u16, rates.ilog2()).await;
            }
        } else {
            b.w8(0x480, (bits & 0x15F).max(1).ilog2()).await;
            b.m32(RRSR, 0xF_FFFF, bits & 0xFFF).await;
        }
    }

    /// A message to its program.
    async fn tell(&mut self, b: &Bus, id: u8, m: &[u8]) {
        let n = self.letter as u16;
        // One it does not take is lost: it only tunes itself by them.
        if !b.until(HMETFR, 1, 1 << n, 0, 20).await {
            return;
        }
        let mut c = [0u8; 8];
        c[0] = id;
        if m.len() > 3 && self.is_c() {
            // What is too long is split: its first two bytes go last.
            c[0] |= 0x80;
            c[1..m.len() - 1].copy_from_slice(&m[2..]);
            c[4..6].copy_from_slice(&m[..2]);
        } else {
            c[1..1 + m.len()].copy_from_slice(m);
        }
        b.put(if self.model == Model::R92e { 0x1F0 + 4 * n } else { 0x088 + 2 * n }, &c[4..6]).await;
        b.put(0x1D0 + 4 * n, &c[..4]).await;
        self.letter = (self.letter + 1) % 4;
    }

    /// Now and then: how loud the access point is, for the rates, and what a
    /// warmer radio needs.
    pub async fn care(&mut self, b: &Bus) {
        if let Some(loud) = b.loud.get() {
            if self.model == Model::R92e {
                self.tell(b, 0x42, &[0, 0, loud, 0]).await;
            } else {
                self.tell(b, 5, &[0, 0, loud]).await;
            }
        }
        let (reg, ask) = if self.model == Model::R92e { (0x42, 0x37CF8) } else { (0x24, 0x60) };
        self.measures = !self.measures;
        if self.measures {
            return self.rf_write(b, 0, reg, ask).await;
        }
        let warm = self.rf_read(b, 0, reg).await & 0x1F;
        if warm == 0 {
            return;
        }
        if self.warm != 0 && warm.abs_diff(self.warm) > 1 {
            self.balance(b).await;
            self.oscillator(b).await;
            self.warm = warm;
        } else if self.warm == 0 {
            self.warm = warm;
        }
    }
}

/// What comes before a frame out: 32 bytes for the first chips, 40 for the
/// later ones.
pub fn describe(b: &Bus, goal: &Goal, f: &[u8], data: bool, d: &mut [u8]) {
    let late = d.len() == 40;
    let e = b.model == Model::R88e;
    let mut w = [0u32; 10];
    w[0] = f.len() as u32 | (d.len() as u32) << 16 | 0x8C00_0000 | if is_group(&[f[4], 0, 0, 0, 0, 0]) { 1 << 24 } else { 0 };
    let old = goal.peer.is_some_and(|p| super::rate_bits(&p) & 0xFF0 == 0);
    let qos = f[0] == QOS_DATA;
    if data {
        let ht = goal.peer.is_some_and(|p| p.ht);
        // Which rates to go down to.
        let kind = match (late, ht, old) {
            (true, true, _) => 3,
            (true, _, true) => 8,
            (true, ..) => 6,
            (_, true, _) => 0,
            (_, _, true) => 6,
            _ => 4,
        };
        let rate = b.pace.borrow().rate() as u32;
        w[1] = kind << 16 | if late || e { 0 } else { 0x40 };
        if late || e {
            // Alone, and a word on how it went.
            w[2] = 0x0009_0000;
        }
        w[5] = 0x0001_FF00;
        let rts = if old { 0 } else { 8 };
        if late {
            w[3] = 0x100;
            w[4] = rts << 24 | rate;
        } else {
            w[4] = rts | if e { 0x100 } else { 0 };
            w[5] |= if e { rate } else if ht { MCS0 as u32 + 7 } else { 11 };
        }
    } else {
        // Management at the slowest rate, which every station hears.
        w[1] = 0x12 << 8 | if late { 8 } else { 6 } << 16;
        if late {
            w[3] = 0x100;
        } else {
            w[4] = 0x100;
        }
    }
    let seq = u16::from_le_bytes([f[22], f[23]]) as u32 >> 4;
    if late {
        w[4] |= 0x1F00;
        w[9] = seq << 12;
        // The chip numbers what has no class.
        w[8] = if qos { 0 } else { 0x8000 };
    } else {
        w[3] = seq << 16 | if qos { 0 } else { 1 << 31 };
        w[4] |= if qos { 0x40 } else { 0x80 };
    }
    for (d, w) in d.chunks_exact_mut(4).zip(w) {
        d.copy_from_slice(&w.to_le_bytes());
    }
    let sum = d[..32].chunks_exact(2).fold(0, |s, p| s ^ u16::from_le_bytes([p[0], p[1]]));
    d[28..30].copy_from_slice(&sum.to_le_bytes());
}

/// How loud a frame was (dBm), by what the baseband says of it.
pub fn loudness(b: &Bus, rate: u8, s: &[u8]) -> Option<i32> {
    if rate > 3 {
        return Some((*s.get(4)? as i32 >> 1 & 0x7F) - 110);
    }
    let v = *s.get(5)? as i32;
    let high = b.high_power.get();
    Some(match b.model {
        Model::R92c => {
            const OFF: [i32; 4] = [16, -12, -26, -46];
            if high { OFF[(v >> 5 & 3) as usize] - ((v & 0x1F) << 1) } else { OFF[(v >> 6 & 3) as usize] - (v & 0x3E) }
        }
        Model::R88f => match v >> 5 {
            7 if v & 0x1F > 27 => -100,
            7 => -46 - 2 * (v & 0x1F),
            5 => -32 - 2 * (v & 0x1F),
            3 => -20 - 2 * (v & 0x1F),
            1 => -6 - 2 * (v & 0x1F),
            _ => return None,
        },
        _ => {
            const OFF: [i32; 8] = [20, 14, 10, -4, -16, -22, -38, -40];
            if v & 0x1F > 27 {
                return Some(-94);
            }
            OFF[(v >> 5) as usize] - ((v & 0x1F) << 1) + if high && v >> 5 == 2 { 6 } else { 0 }
        }
    })
}

/// From dBm to the percentage that the chip's program wants.
pub fn percent(model: Model, rate: u8, dbm: i32) -> i32 {
    let p = (100 + dbm).clamp(0, 100);
    if model != Model::R92c || rate > 3 {
        return p;
    }
    // 802.11b is heard with less gain.
    let p = (p + 6).min(100);
    p - match p {
        ..=14 => 4,
        ..=26 => 8,
        ..=34 => 6,
        ..=42 => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R92E_DEF_TX_PWR_2G and R88E_ROM_CRYSTALCAP_DEF of FreeBSD's rtwn: where
    /// nothing is written, it is not the most that is sent.
    #[test]
    fn a_memory_with_nothing_in_it() {
        for model in [Model::R92c, Model::R88e, Model::R88f, Model::R92e] {
            let mut c = Chip::new(model);
            known(&mut c.rom, model == Model::R92c);
            for (chain, channel) in [(0, 1), (0, 13), (1, 6)] {
                let p = c.powers(chain, channel);
                let more = |i| if c.is_c() { POWER_92C[chain][i] as u32 } else { 0 };
                assert!(p.iter().enumerate().all(|(i, p)| *p <= 0x2D + more(i)), "{model:?} {p:?}");
            }
            if !c.is_c() {
                assert_eq!(c.rom[0xB9], 0x20);
            }
            let mut rom = [0x11; 512];
            known(&mut rom, c.is_c());
            assert_eq!(rom, [0x11; 512], "what is there stays");
        }
    }
}
