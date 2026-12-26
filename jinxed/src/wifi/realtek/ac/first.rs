//! The first chips of 802.11ac on USB: RTL8811AU and RTL8821AU, RTL8812AU.
//! Their program is loaded like those of 802.11n (`n`), and then talks like
//! the later ones. After Linux' rtw88 (rtw88xxa.c, rtw8812a.c, rtw8821a.c,
//! Copyright(c) 2024 Realtek Corporation), "GPL-2.0 OR BSD-3-Clause", under
//! the second: see ac.rs for its text.
//!
//! Not taken over: evening out the radio's two halves (IQK), which here is
//! the driver's work and not the program's. FreeBSD's rtwn does without too.

use super::super::n;
use super::*;

/// Amplifiers on the board: a bit each for 2.4 GHz hearing and sending, 5 GHz
/// hearing and sending, then what kind each is, as rtw88-tables.py packs it.
fn amplifiers(model: Model, pa: u8, low: u8, high: u8) -> u32 {
    let known = |v: u8| if v == 0xFF { 0 } else { v as u32 };
    let (pa, low, high) = (known(pa), known(low), known(high));
    if model == Model::R21a {
        return low >> 3 & 1 | pa >> 3 & 2 | high >> 1 & 4 | pa << 3 & 8;
    }
    let both = |v: u32, bits: u32| v & bits == bits;
    // Of two radios, two bits or one each.
    let pair = |v: u32| v & 3 | (v >> 4 & 3) << 2;
    let single = |v: u32| v >> 2 & 1 | (v >> 6 & 1) << 2;
    let mut a = 0;
    for (i, (there, kind)) in [(both(low, 0x88), pair(low)), (both(pa, 0x30), single(low)), (both(high, 0x88), pair(high)), (both(pa, 3), single(high))].into_iter().enumerate() {
        if there {
            a |= 1 << i | kind << (4 + 4 * i);
        }
    }
    a
}

impl Chip {
    pub(super) async fn start_first(mut self, b: &Bus) -> Option<Chip> {
        let big = self.model == Model::R12a;
        if !big {
            (self.radios, self.antennas) = (1, 1);
            self.bluetooth = b.r32(0x068).await & 0x4_0000 != 0;
        }
        let file = if big { "/arcane/system/firmware/rtw8812a_fw.bin" } else { "/arcane/system/firmware/rtw8821a_fw.bin" };
        b.at("its program's file");
        if !b.finds(file).await {
            return None;
        }
        b.at("the power on");
        let mut old = n::Chip::new(self.model);
        if !b.sure(self.power_first(b, &old).await) {
            return None;
        }
        b.at("the factory's memory");
        self.read_rom_first(b).await;
        old.mac = self.mac;
        b.at("the memory for frames");
        if !b.sure(old.memory(b).await) {
            return None;
        }
        b.m32(TXDMA_OFFSET_CHK, 0, 0x200).await;
        b.at("its program");
        if !old.program(b, file).await {
            b.sure(false);
            return None;
        }
        b.w8(HMETFR, 15).await;
        b.at("the settings");
        self.table(b, MAC).await;
        self.settings_first(b, &old).await;
        b.at("the baseband");
        b.m8(SYS_FUNC_EN, 0, 4).await;
        b.m8(SYS_FUNC_EN, 0, 3).await;
        b.w8(0x01F, 7).await;
        b.w8(0x076, 7).await;
        self.table(b, BB).await;
        self.table(b, AGC).await;
        b.field(0x02C, if big { 0x7FF8_0000 } else { 0x00FF_F000 }, self.crystal | self.crystal << 6).await;
        b.at("the radio's table");
        for i in 0..self.radios {
            self.table(b, RADIO + i).await;
        }
        self.band(b).await;
        self.last_first(b).await;
        b.good().then_some(self)
    }

    async fn power_first(&self, b: &Bus, old: &n::Chip) -> bool {
        if self.model == Model::R12a {
            for reg in [0x01F, 0x076] {
                b.w8(reg, 5).await;
                b.w8(reg, 7).await;
            }
        }
        if b.r8(MCUFW_CTRL).await & 0x80 != 0 {
            // Its program still runs from an earlier start.
            old.reset_program(b).await;
            b.w8(MCUFW_CTRL, 0).await;
            b.m32(0x8B4, 0, 0x40).await;
            b.m8(SYS_FUNC_EN, 3, 0).await;
            b.w8(0x01F, 0).await;
            b.w16(CR, 0).await;
            b.m8(0x005, 0, 2).await;
            b.until(0x005, 1, 2, 0, 20).await;
            b.m8(0x005, 0, 1).await;
            b.m8(SYS_FUNC_EN + 1, 0x90, 0).await;
            b.m8(SYS_FUNC_EN + 1, 0, 0x90).await;
        }
        if !self.switch(b, if self.model == Model::R12a { ON_8812A } else { ON_8821A }).await {
            return false;
        }
        b.w16(CR, 0).await;
        b.m16(CR, 0, 0x63F).await;
        if self.model == Model::R21a && b.r8(0x0F3).await & 1 != 0 {
            b.m8(0x07C, 0, 0x40).await;
        }
        b.good()
    }

    async fn read_rom_first(&mut self, b: &Bus) {
        b.w8(0x0CF, 0x69).await;
        b.m16(SYS_FUNC_EN, 0, 0x1000).await;
        b.m16(0x008, 0, 0x22).await;
        b.m32(0x034, 0x300, 0).await;
        let mut rom = [0; 512];
        b.fuses(512, true, &mut rom).await;
        let big = self.model == Model::R12a;
        if big {
            // Its number does not tell how many radios it has, but these do:
            // the first that is not 0, or two radios.
            let mut antennas = 0;
            for at in [1019, 1018] {
                let v = b.fuse(at).await;
                for n in [v >> 5, v >> 1 & 7] {
                    antennas = if antennas == 0 { n } else { antennas };
                }
            }
            (self.radios, self.antennas) = if antennas == 1 { (1, 1) } else { (2, 3) };
        }
        b.w8(0x0CF, 0).await;
        let at = if big { 0xD7 } else { 0x107 };
        self.mac.copy_from_slice(&rom[at..at + 6]);
        for i in 0..2 {
            self.power[i].copy_from_slice(&rom[0x10 + 42 * i..][..18]);
        }
        self.crystal = if rom[0xB9] == 0xFF { 0x20 } else { rom[0xB9] as u32 & 0x3F };
        self.swing = if rom[0xC6] == 0xFF { 0 } else { rom[0xC6] };
        self.amplifiers = amplifiers(self.model, rom[0xBC], rom[0xBD], rom[0xBF]);
        self.case = rom[0xC3] & 1;
        if big {
            // It counts its versions from the test chip on.
            self.cut += 1;
            self.bluetooth = rom[0xC1] & 0xE0 == 0x20;
            self.wiring = match (rom[0xCA], self.amplifiers & 15) {
                (0xFF, _) => 0,
                (0x80.., a) if a & 4 == 0 => 4,
                (0x80.., 15) => 3,
                (0x80.., a) if a & 8 != 0 => 0,
                (0x80.., _) => 2,
                (v, a) if v & 0x3F == 4 && a != 0 => 0,
                (v, _) => v & 0x3F,
            };
        }
    }

    async fn settings_first(&self, b: &Bus, old: &n::Chip) {
        let big = self.model == Model::R12a;
        b.w8(0x60F, 4).await;
        b.w32(0x0B0, 0).await;
        b.w32(0x0B8, 0).await;
        b.put(0x610, &self.mac).await;
        b.m8(MSR, 3, 0).await;
        b.w16(0x6A0, 0xFFFF).await;
        b.w16(0x6A2, 0x0400).await;
        b.w16(RXFLTMAP2, 0).await;
        b.w32(0x620, !0).await;
        b.w32(0x624, !0).await;
        b.m32(RRSR, 0xF_FFFF, 0xF_FFF1).await;
        b.w16(0x42A, 0x3030).await;
        old.contention(b, true).await;
        b.w8(0x640, 0x80).await;
        b.field(0x208, 0xF0, if big { 1 } else { 6 }).await;
        if !big {
            b.w8(0x228, 6 << 1).await;
        }
        b.w16(BCN_CTRL, if self.bluetooth { 0x1018 } else { 0x1010 }).await;
        b.m32(0x540, 0xF_FFFF, 0x6404).await;
        b.w8(0x558, 5).await;
        b.w8(0x559, 2).await;
        b.w16(0x510, 0x4413).await;
        b.w8(0x55D, 0xFF).await;
        // How the USB port takes frames in: bursts, by its speed, and several
        // frames at once.
        let Wires::Usb { mps, .. } = b.wires else { return };
        b.w8(0x290, if mps >= 1024 { 0x0E } else if mps >= 512 { 0x1E } else { 0x2E }).await;
        b.w16(0x280, if mps >= 1024 { 0x1A06 } else { 0x2005 }).await;
        b.m8(TXDMA_PQ_MAP, 0, 4).await;
        b.put(0xF050, &[1]).await;
        b.w16(0x288, 0x7400).await;
        b.w8(0x289, 0xF5).await;
        b.w8(0x456, if big { 0x70 } else { 0x5E }).await;
        b.w32(0x458, !0).await;
        b.w8(0x55C, 0x50).await;
        b.w8(0x638, 0x50).await;
        if mps >= 1024 {
            // The port's sleep disturbs 2.4 GHz.
            b.m8(0xF008, 0x18, 0).await;
        }
        b.m8(0x4C7, 0, 0x80).await;
        b.w8(0x60C, 0x18).await;
        b.w8(0x512, 0).await;
        b.w16(0x4CA, 0x1F1F).await;
        if big {
            b.m8(FWHW_TXQ_CTRL, 0x80, 0).await;
        } else {
            b.w8(FWHW_TXQ_CTRL, 0x80).await;
            b.w32(0x460, 0x0308_7777).await;
        }
        b.m8(RSV_CTRL, 0, 0x60).await;
        for (reg, v) in [(0x444, 0x10), (0x448, 0xFFFF_F000), (0x44C, 0x10), (0x450, 0x003F_F000), (0x48C, 0x15), (0x490, 0x003F_F000), (0x494, 0x15), (0x498, 0xFFCF_F000)] {
            b.w32(reg, v).await;
        }
        b.m8(CR, 0, 0xC0).await;
    }

    /// 2.4 GHz: which switches and amplifiers are in its way.
    async fn band(&self, b: &Bus) {
        let big = self.model == Model::R12a;
        if big && self.radios == 1 {
            b.field(0x808, 0xFF, 0x11).await;
            b.field(0x80C, 0xFFFF, 0x1111).await;
            b.m32(0xA04, 0x0C00_0000, 0).await;
            b.field(0x8BC, 0xC000_0060, 4).await;
            b.field(0xE00, 15, 4).await;
            for reg in [0xE90, 0xE60, 0xE64] {
                b.w32(reg, 0).await;
            }
        }
        if !big {
            // The antenna is Wi-Fi's, but for one that Bluetooth has too.
            b.m32(LED_CFG, 0x0080_0000, 0x0100_0000).await;
            if self.bluetooth {
                b.m8(0x790, 0x3F, 5).await;
                b.w8(0x76E, 4 | (self.case as u32) << 3).await;
                b.w8(0x778, 3).await;
                b.m32(GPIO_MUXCFG, 0, 0x20).await;
                b.m8(0x765, 0x18, 0).await;
                // They take turns.
                b.w32(0x6C0, 0x6655_5555).await;
                b.w32(0x6C4, 0x5A5A_5A5A).await;
                b.w32(0x6C8, 0xF0FF_FFFF).await;
            }
            b.w8(0xCB4, if self.bluetooth && self.case == 1 { 0x66 } else { 0x77 }).await;
            b.field(0xCB4, 0x3000_0000, 1).await;
        }
        b.m32(0x808, 0, 0x3000_0000).await;
        if big {
            const OFF: u32 = 0x7777_7777;
            const INVERT: u32 = 0x3FF0_0000;
            match self.wiring {
                5 => {
                    b.w8(0xCB2, 0x77).await;
                    b.w32(0xEB0, OFF).await;
                    b.m8(0xCB7, 1, 0).await;
                    b.m32(0xEB4, INVERT, 0).await;
                }
                1 if self.bluetooth => {
                    b.field(0xCB0, 0xFF_FFFF, 0x77_7777).await;
                    b.w32(0xEB0, OFF).await;
                    b.m32(0xCB4, 0x33F0_0000, 0).await;
                    b.m32(0xEB4, INVERT, 0).await;
                }
                w @ 0..=6 => {
                    let (pins, invert) = match w {
                        3 => (0x5433_7770, 0x010),
                        4 => (OFF, 0x001),
                        6 => (0x0777_2770, 0),
                        _ => (OFF, 0),
                    };
                    for up in [0, 0x200] {
                        b.w32(0xCB0 + up, pins).await;
                        if w == 6 {
                            b.w32(0xCB4 + up, 0x77).await;
                        } else {
                            b.field(0xCB4 + up, INVERT, invert).await;
                        }
                    }
                    if w == 3 {
                        b.field(0x900, 0x303, 1).await;
                    }
                }
                _ => {}
            }
        } else {
            let outside = self.amplifiers & 1 != 0;
            b.m32(0xCB0, 0xF0F0, 0x7070).await;
            b.m32(0xCB4, 1 << 22 | 1 << 20, (outside as u32) << 20).await;
            b.m32(0xCB0, 0x707, if outside { 0x202 } else { 0x707 }).await;
            b.m32(0xC1C, 0xF00, 0).await;
            b.field(0x834, 3, 1).await;
            b.field(0x830, 0x3_E000, 0x17).await;
            b.field(0x830, 0xE, if outside { 4 } else { 2 }).await;
            b.m32(0x82C, 3, 0).await;
        }
        b.field(0x80C, 0xF0, 1).await;
        b.field(0xA04, 0x0F00_0000, 1).await;
        b.m32(RRSR, 0xF_FFFF, 0x15F).await;
        b.m8(0x454, 0x80, 0).await;
        for i in 0..2 {
            let v = [0x200, 0x16A, 0x101, 0x0B6][(self.swing >> (2 * i) & 3) as usize];
            b.field(0xC1C + 0x200 * i as u16, 0xFFE0_0000, v).await;
        }
    }

    async fn last_first(&self, b: &Bus) {
        // No keys in the chip.
        b.w32(0x670, 0xC000_0000).await;
        b.w8(0x423, 0xFF).await;
        b.w32(0x4CC, 0x0201_FFFF).await;
        b.w8(0x652, 0).await;
        if !self.bluetooth {
            b.m8(GPIO_MUXCFG, 0x20, 0).await;
        }
        b.m8(0x4C6, 8, 0).await;
        b.w8(0x421, 0x0F).await;
        b.w8(0x2BF, 1).await;
        b.w16(0x4F0, 0x3DF0).await;
        b.w8(0x070, 0).await;
        b.w8(0x03E, 0).await;
        b.put(0xFE58, &[0]).await;
        b.m32(FWHW_TXQ_CTRL, 0, 0x1000).await;
        b.w8(TXPAUSE, 0).await;
        b.w32(RCR, RCR_IDLE).await;
    }

    pub(super) async fn tune_first(&self, b: &Bus, channel: u8) {
        let big = self.model == Model::R12a;
        b.field(0x860, 0x1FFE_0000, 0x96A).await;
        b.m16(0x668, 0x180, 0).await;
        b.w8(0x483, 0).await;
        b.m32(0x8AC, 0x0030_03C3, 0x0030_0200).await;
        b.m32(0x8C4, 1 << 30, 0).await;
        b.field(0x848, 0x03C0_0000, if self.radios == 2 { 7 } else { 8 }).await;
        if big {
            // The converters' clock, away from the last channels.
            let last = matches!(channel, 13 | 14);
            b.field(0x8AC, 0x300, if last { 3 } else { 2 }).await;
            if self.cut == 2 {
                b.field(0x8AC, 0xC00, 2).await;
                b.field(0x8C4, 1 << 30, last as u32).await;
            }
        }
        for i in 0..self.radios {
            self.rf_field(b, i, 0x18, 0x7_0FFF, 0xC00 | channel as u32).await;
        }
        self.set_powers(b, channel).await;
        for i in 0..self.radios {
            // How loud it begins a frame of 802.11n, in three steps: 10 less,
            // then 8 and 6 less than the one before.
            let last = self.loud(i, 19, channel);
            let v = [10, 18, 24].map(|less| (last - less).max(2) as u32);
            b.field(0xC54 + 0x200 * i as u16, 0xFF_FFFF, v[0] | v[1] << 8 | v[2] << 16).await;
        }
    }

    pub(super) async fn rf_read_first(&self, b: &Bus, radio: usize, reg: u32) -> u32 {
        // The first versions of the RTL8812A answer wrong while they listen.
        let quiet = reg != 0 && self.model == Model::R12a && self.cut != 2;
        if quiet {
            b.m32(0x838, 0, 8).await;
        }
        let parallel = b.r32([0xC00, 0xE00][radio]).await & 4 != 0;
        b.m32(0x8B0, 0xFF, reg).await;
        b.wait(20).await;
        let v = b.r32(if parallel { 0xD04 } else { 0xD08 } + 0x40 * radio as u16).await & 0xF_FFFF;
        if quiet {
            b.m32(0x838, 8, 0).await;
        }
        v
    }
}

pub(super) fn loudness(b: &Bus, rate: u8, s: &[u8]) -> Option<i32> {
    if rate > 3 {
        let of = |v: u8| (v & 0x7F) as i32 - 110;
        return Some(if b.model == Model::R12a { of(s[0]).max(of(s[1])) } else { of(s[0]) });
    }
    let step = 2 * (s[5] & 0x1F) as i32;
    let first = if b.model == Model::R12a { [20, 14, 10, -4, -16, -22, -38, -40] } else { [15, -1, -17, 0, -30, -38, 0, 0] }[(s[5] >> 5) as usize];
    (b.model == Model::R12a || first != 0).then_some(first - step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amplifiers_of_a_board() {
        assert_eq!(amplifiers(Model::R12a, 0xFF, 0xFF, 0xFF), 0, "nothing written");
        // Hearing 2.4 GHz with kinds 1 and 2, sending with kind 1 and 0.
        assert_eq!(amplifiers(Model::R12a, 0x30, 0x88 | 0x21 | 4, 0), 3 | 0b1001 << 4 | 1 << 8);
        assert_eq!(amplifiers(Model::R12a, 0x10, 0x08, 0), 0, "one radio's alone");
        assert_eq!(amplifiers(Model::R21a, 0x11, 0x08, 0x08), 15);
    }

    #[test]
    fn how_loud() {
        let mut s = [0; 32];
        (s[0], s[1], s[5]) = (50, 0x80 | 55, 5 << 5 | 6);
        for (model, cck, ofdm) in [(Model::R12a, -34, -55), (Model::R21a, -50, -60)] {
            let b = Bus::new(model, Wires::Usb { outs: 3, mps: 512 });
            assert_eq!((loudness(&b, 0, &s), loudness(&b, 4, &s)), (Some(cck), Some(ofdm)));
        }
    }
}
