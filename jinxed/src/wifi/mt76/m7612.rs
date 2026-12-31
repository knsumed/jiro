//! The MT7612U: two antennas, 2.4 and 5 GHz, as Linux' mt76x2u has it. The
//! notices are in `super`.
//! shortcut: channels of 20 MHz and one stream sent, no 802.11ac; when the
//! station can do more.

use super::tables::MAC12;
use super::*;

const PATCH: &str = "/arcane/system/firmware/mt7662_rom_patch.bin.z";
const PROGRAM: &str = "/arcane/system/firmware/mt7662.bin.z";
/// Before the patch in its file, and before the program.
const PATCH_HEADER: usize = 30;
const HEADER: usize = 32;

const POWER: u32 = 0x80;
const PADS: u32 = CFG | 0x130;
const ISLAND: u32 = CFG | 0x148;
const USB: u32 = CFG | 0x9018;
const USB_ON: u32 = 1 << 22 | 1 << 23;
/// What its processor says of itself.
const WORD: u32 = 0x730;
const FILTER: u32 = 0x1400;

// The baseband's registers, in groups.
const CORE: u32 = 0x2000;
const IBI12: u32 = 0x2100 + 4 * 12;
const AGC: u32 = 0x2300;
const TXO4: u32 = 0x2600 + 4 * 4;
const TXBE: u32 = 0x2700;
const RXO: u32 = 0x2900;
const GAIN: u32 = 0x7F00;

/// What its program can measure.
const CAL_R: u32 = 1;
const CAL_WARMTH: u32 = 2;
const CAL_RXDCOC: u32 = 3;
const CAL_RC: u32 = 4;
const CAL_LC: u32 = 6;
const CAL_LOFT: u32 = 7;
const CAL_TXIQ: u32 = 8;
const CAL_TSSI: u32 = 9;
const CAL_TSSI_COMP: u32 = 10;
const CAL_DPD: u32 = 11;
const CAL_RXIQ: u32 = 12;
const CAL_SHAPING: u32 = 15;

/// In half dBm: what every country allows below and above 5725 MHz, 20 and
/// 14 dBm, less 3 dB as both antennas send.
const LOUDEST: i32 = 40 - 6;
const LOUDEST_HIGH: i32 = 28 - 6;

pub struct Chip {
    rom: [u8; 512],
    rev: u32,
    /// The channel it is on is measured, and frames may go on it for long.
    pub whole: bool,
    first: bool,
    channel: u8,
    /// The receiver's gain: as measured, as set, and how much lower it is for
    /// now; and how loud the network was then, 0 to 2.
    begun: [u8; 2],
    gain: [u8; 2],
    lower: u8,
    class: Option<u8>,
    /// It compares what it sends with what it should: it can, it was told to
    /// look, and the amplifier's bends are measured.
    looks: bool,
    looking: bool,
    bends: bool,
}

/// The factory's numbers in 7 bits: whether they count, their sign (set: not
/// below 0), and the rest.
fn signed(v: u8) -> i32 {
    let n = (v & 0x3F) as i32;
    match v >> 6 {
        3 => n,
        2 => -n,
        _ => 0,
    }
}

fn valid(v: u8) -> bool {
    v != 0 && v != 0xFF
}

/// What the factory wrote about one antenna on a channel: how to compare
/// (slope and offset), how loud it was asked to be, and what to add.
struct Path {
    slope: u8,
    offset: u8,
    target: u8,
    more: i32,
}

impl Chip {
    pub async fn start(b: &Bus) -> Option<Chip> {
        b.at("its registers");
        let v = b.r(0).await;
        b.chip.set(v);
        if !matches!(v >> 16, 0x7602 | 0x7612 | 0x7632 | 0x7662) {
            b.fail("not an MT7612");
            return None;
        }
        b.at("its memory");
        let mut rom = [0; 512];
        for i in 0..128 {
            rom[4 * i..4 * i + 4].copy_from_slice(&b.r(ROM | 4 * i as u32).await.to_le_bytes());
        }
        let c = Chip {
            rom,
            rev: v & 0xFFFF,
            whole: false,
            first: true,
            channel: 0,
            begun: [0; 2],
            gain: [0; 2],
            lower: 0,
            class: None,
            looks: false,
            looking: false,
            bends: false,
        };
        if !proper(b, &c.mac()) {
            return None;
        }
        if c.e(0x36) != 0xFFFF && c.e(0x36) & 1 != 0 {
            // It must be obeyed, and nobody tells where it is read.
            b.fail("it has a switch for its radio that jinxed cannot read");
        }
        let kind = c.e(0x34) >> 12 & 3;
        if kind == 2 {
            // The station begins with 2.4 GHz, and no stick is known without.
            b.fail("it is for 5 GHz only");
        }
        b.high.set(kind != 1);
        c.power_on(b).await;
        c.patch(b).await;
        c.load(b).await;
        if !b.good() {
            return None;
        }
        c.setup(b).await;
        c.open(b).await;
        b.good().then_some(c)
    }

    pub fn mac(&self) -> Mac {
        core::array::from_fn(|i| self.rom[4 + i])
    }

    /// Two bytes of what the factory wrote.
    fn e(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.rom[at], self.rom[at + 1]])
    }

    fn is_high(&self) -> bool {
        self.channel > LAST_2GHZ
    }

    /// Whether the amplifier for sending, or for receiving, is outside the
    /// chip.
    fn outside(&self) -> bool {
        self.e(0x34) & (1 << (8 + self.is_high() as u16)) == 0
    }

    fn hears_outside(&self) -> bool {
        self.e(0x36) & (1 << (2 + self.is_high() as u16)) != 0
    }

    /// Whether it can compare its power with what it should be.
    fn compares(&self) -> bool {
        let warmth = self.e(0x54) & 1 << 15 != 0 && self.e(0x36) & 2 != 0;
        !warmth && self.e(0x36) & 1 << 13 != 0
    }

    async fn power_on(&self, b: &Bus) {
        b.at("power on");
        let mut v = b.r(POWER).await & !(1 << 5);
        if v & 1 != 0 {
            b.w(POWER, v | 1 << 2).await;
            b.wait(20).await;
            v &= !(1 << 2);
        }
        b.w(POWER, v).await;
        b.wait(20).await;
        b.m(POWER, 0, 3).await;
        b.wait(20).await;
        b.m(ISLAND, 0, 1).await;
        let up = 1 << 28 | 1 << 12 | 1 << 13;
        // The reference goes on without it, too.
        b.until(ISLAND, 10, |v| v & up == up).await;
        b.m(ISLAND, 0x7F << 16, 0).await;
        b.wait(20).await;
        b.m(ISLAND, 0xF << 24, 0).await;
        b.wait(20).await;
        b.m(ISLAND, 0, 0xF << 24).await;
        b.m(ISLAND, 0xFFF, 0).await;
        b.m(CFG | 0x1204, 1 << 3, 0).await;
        b.m(CFG | POWER, 0, 1).await;
        b.m(CFG | 0x64, 1 << 18, 0).await;
        for shift in [0, 8] {
            b.m(PADS, 0, 1 << shift).await;
            b.wait(20).await;
            b.m(PADS, 0, 0x3A << shift).await;
            b.wait(20).await;
            b.m(PADS, 4 << shift, 0).await;
            b.wait(20).await;
            b.m(PADS, 0, 1 | 1 << 16).await;
            b.wait(1).await;
            b.m(CFG | 0x1C, 0xFF, 0).await;
            b.m(CFG | 0x1C, 0, 0x30).await;
            b.w(CFG | 0x14, 0x484F).await;
            b.wait(1).await;
            b.m(PADS, 0, 1 << 17).await;
            b.wait(200).await;
            b.m(PADS, 1 << 16, 0).await;
            b.wait(100).await;
            b.m(CFG | 0x14C, 0, 1 << 19 | 1 << 20).await;
            b.m(0x530, 0, 0xF).await;
        }
        b.at("its MAC");
        b.sure(b.until(MAC_VERSION, 3000, |v| v != 0 && v != !0).await);
    }

    /// What mends its built-in program.
    async fn patch(&self, b: &Bus) {
        b.at("its patch");
        let (reg, bit) = if self.rev >= 0x22 { (0x708, 1) } else { (WORD, 2) };
        // Others than the MT7612 may share it with their Bluetooth.
        let shared = b.chip.get() >> 16 != 0x7612;
        if shared {
            if !b.sure(b.until(0x7BC, 600, |v| v == 1).await) {
                return;
            }
            if b.r(reg).await & bit != 0 {
                b.w(0x7BC, 1).await;
                return;
            }
        }
        let Some(size) = b.finds(PATCH).await else { return };
        if size <= PATCH_HEADER || size > 0x1_0000 {
            return b.fail("its program's file is damaged");
        }
        self.reset(b).await;
        b.load(PATCH, PATCH_HEADER, size - PATCH_HEADER, 0x9_0000).await;
        // Two words of Bluetooth's language: use it, and start again.
        for words in [&[0x6F, 0xFC, 0x08, 0x01, 0x20, 0x04, 0, 0, 0, 0x09, 0][..], &[0x6F, 0xFC, 0x05, 0x01, 0x07, 0x01, 0, 0x04]] {
            b.io.borrow_mut().b[..words.len()].copy_from_slice(words);
            b.ask(Op::Ask((0x20, 1, 0x12, 0), words.len())).await;
        }
        b.wait(20_000).await;
        b.sure(b.until(reg, 100, |v| v & bit != 0 && v != !0).await);
        if shared {
            b.w(0x7BC, 1).await;
        }
    }

    /// Its processor starts again and takes what `load` sends.
    async fn reset(&self, b: &Bus) {
        b.ask(Op::Ask((0x40, 1, 1, 0), 0)).await;
        b.wait(5000).await;
        b.w(USB, USB_ON | 0x20).await;
        b.opens().await;
        b.w(0x9C4, 0x44).await;
        b.w(0xA6C, 3).await;
    }

    async fn load(&self, b: &Bus) {
        b.at("its program");
        let Some(size) = b.finds(PROGRAM).await else { return };
        let mut head = [0; HEADER];
        if !b.file(PROGRAM, 0, &mut head).await {
            return;
        }
        let (code, data) = (le32(&head, 0) as usize, le32(&head, 1) as usize);
        // The code must end before the patch, 64 KB behind its beginning.
        if code == 0 || code > 0x1_0000 || data > 0x1_0000 || size != HEADER + code + data {
            return b.fail("its program's file is damaged");
        }
        self.reset(b).await;
        let to = if self.rev >= 0x22 { 0x11_0800 } else { 0x11_0000 };
        if !b.load(PROGRAM, HEADER, code, 0x8_0000).await || !b.load(PROGRAM, HEADER + code, data, to).await {
            return;
        }
        b.at("its program does not start");
        b.ask(Op::Ask((0x40, 1, 0x12, 0), 0)).await;
        b.sure(b.until(WORD, 100, |v| v & 1 != 0 && v != !0).await);
        b.m(WORD, 0, 2).await;
        b.w(0x800, 1).await;
        b.sure(b.until(DMA, 100, |v| v & DMA_BUSY == 0).await);
        b.sure(b.until(MAC_VERSION, 3000, |v| v != 0 && v != !0).await);
    }

    async fn setup(&self, b: &Bus) {
        b.at("resetting the MAC");
        // Every frame in a transfer of its own.
        b.m(USB, 1 << 21, 1 << 18 | USB_ON).await;
        b.command(1, &[1, 1], false).await;
        b.command(20, &[0x31, 0], false).await;
        b.w(DMA, 0x30).await;
        b.w(0x408, 0xEFEF_3F1F).await;
        b.w(0x40C, 0xFEBF).await;
        for (reg, v) in MAC12 {
            b.w(reg as u32, v).await;
        }
        for (reg, v) in [(0x1350, 0x1020), (ANSWERS, 0x13), (0x1018, 0x2F00), (0x214, 0x2273), (0x218, 0x2344), (0x21C, 0x34AA)] {
            b.w(reg, v).await;
        }
        b.m(MAC_CONTROL, 3, 0).await;
        if b.chip.get() >> 16 == 0x7612 {
            b.m(0x40, 1, 0).await;
        }
        b.m(0x141C, 0, 0xF000).await;
        b.m(0x13C0, 1 << 31, 0).await;
        self.crystal(b).await;

        let mac = self.mac();
        b.address(0x1008, &mac, 0xFF << 16).await;
        b.address(0x1010, &mac, 3 << 16 | 7 << 18 | 1 << 21).await;
        for i in 0..8 {
            b.w(0x1090 + 8 * i, 0).await;
            b.m(0x1094 + 8 * i, 0xFFFF, 0).await;
        }
        b.sure(b.until(STATUS, 100, |v| v & 3 == 0).await);
        // No station, and no key of who used it before: ours seals and opens
        // by itself.
        b.fill(ATTRIBUTES, 256, 0).await;
        b.fill(ENTRIES, 256, 0).await;
        b.fill(0xB000, 4, 0).await;
        b.fill(0xB3F0, 4, 0).await;
        b.fill(0xAC00, 256, 0).await;
        b.fill(0xB400, 256, 0).await;
        b.m(BEACONS, 1 << 16 | 1 << 19 | 1 << 20, 3 << 17).await;
        b.w(0x108C, 0xFFFF).await;
        b.m(0x2A4, 0xFF, 0x1E).await;
        b.w(0x1340, 0x583F).await;
        let board = 1 << 31 | (self.e(0x34) >> 8) as u32 | (self.e(0x36) as u32 & 0xFF) << 8;
        b.sure(b.command(2, &[2, board], true).await);
        // Two antennas.
        b.m(AGC, 1 << 4, 1 << 3).await;
        b.m(TXBE + 4 * 5, 0, 3).await;
        self.empty(b).await;
    }

    async fn crystal(&self, b: &Bus) {
        let [low, high] = self.e(0x9E).to_le_bytes();
        let more = match low {
            0xFF => 0,
            0..=0x7F => low as i32,
            _ => -((low & 0x7F) as i32),
        };
        let first = [high, self.rom[0x3A]].into_iter().find(|v| valid(*v)).unwrap_or(0x14);
        b.field(CFG | 0x114, 0x7F00, ((first & 0x7F) as i32 + more) as u32 & 0x7F).await;
        b.m(CFG | 0x118, 0, 0x7F00).await;
        b.w(0x504, 0x0600_0000).await;
        b.w(0x50C, 0x0880_0000).await;
        b.wait(5000).await;
        b.w(0x504, 0).await;
        b.field(0x1100, 0xFF00, 0xD).await;
        b.field(SLOT, 0xF00, 1).await;
        b.m(0x80C, 1 << 4, 0).await;
        match self.e(0x42) >> 9 & 3 {
            0 => b.w(0x11C, 0x5C1F_EE80).await,
            1 => b.w(0x11C, 0x5C1F_EED0).await,
            _ => {}
        }
    }

    /// Stops the MAC and waits until nothing is under way. What does not end
    /// in time is left alone, as the reference does.
    async fn empty(&self, b: &Bus) {
        let tries = b.r(0x1344).await;
        b.w(0x1344, tries & !0xFF).await;
        b.m(0x1340, 1 << 20, 0).await;
        b.m(0x1608, 1 << 1, 0).await;
        b.until(USB, 200, |v| v >> 31 == 0).await;
        for (reg, mask) in [(0x438, !0), (0xA30, 0xFF), (0xA34, 0xFF00_FF00)] {
            b.until(reg, 10, |v| v & mask == 0).await;
        }
        b.m(MAC_CONTROL, SENDS | HEARS, 0).await;
        if !b.until(STATUS, 20, |v| v & 1 == 0).await || !b.until(IBI12, 20, |v| v == 0).await {
            for bit in [2, 1] {
                b.m(CORE + 4 * 4, 0, bit).await;
                b.m(CORE + 4 * 4, bit, 0).await;
            }
        }
        for (reg, mask) in [(0x430, 0xFF_0000), (0xA30, !0), (0xA34, !0)] {
            b.until(reg, 500, |v| v & mask == 0).await;
        }
        b.until(STATUS, 20, |v| v & 2 == 0).await;
        b.until(USB, 200, |v| v & 1 << 30 == 0).await;
        b.w(0x1344, tries).await;
    }

    /// Frames may come and go.
    async fn open(&self, b: &Bus) {
        b.at("opening the pipes");
        for i in 0..6 {
            b.r(0x1700 + 4 * i).await;
        }
        for _ in 0..16 {
            b.r(0x1718).await;
        }
        b.w(MAC_CONTROL, SENDS).await;
        b.sure(b.until(DMA, 200, |v| v & DMA_BUSY == 0).await);
        // Not what is broken, for others, or only between chips.
        b.w(FILTER, 0x1_7F97).await;
        b.w(MAC_CONTROL, SENDS | HEARS).await;
        b.sure(b.until(DMA, 50, |v| v & DMA_BUSY == 0).await);
    }

    /// Goes to a channel: `pass` only to listen there a moment.
    pub async fn tune(&mut self, b: &Bus, channel: u8, pass: bool) {
        b.at("the channel");
        self.channel = channel;
        self.whole = false;
        let high = self.is_high();
        if high && !b.high.get() {
            return b.fail("a channel it has not");
        }
        b.m(0x1340, 1 << 20, 0).await;
        b.m(0x1608, 1 << 1, 0).await;
        b.w(MAC_CONTROL, 0).await;
        let tries = b.r(0x1344).await;
        b.w(0x1344, tries & !0xFF).await;
        for reg in [STATUS, IBI12] {
            let mask = if reg == STATUS { 3 } else { !0 };
            b.until(reg, 5, |v| v & mask == 0).await;
        }
        b.w(0x1344, tries).await;

        let (more, gains) = self.receiver(b);
        self.amplifier(b).await;
        self.power(b).await;
        b.m(0x132C, 7, if high { 2 } else { 4 }).await;
        b.m(CORE + 4, 0x18, 0).await;
        b.m(AGC, 0x7000 | 0x300, 1 << 12).await;
        b.m(TXBE, 3, 0).await;
        b.m(0x141C, 0xFFF, 1 << 2 | 2 << 4 | 3 << 6 | 1 << 8).await;
        // With both antennas; the second time with its place among wider ones.
        let first = channel as u32 | (pass as u32) << 8;
        if !b.sure(b.command(30, &[first, 0x0202], true).await) {
            return;
        }
        b.wait(5000).await;
        b.sure(b.command(30, &[first, 0x00E0_0202], true).await);
        b.command(3, &[channel as u32 | 1 << 31, gains], true).await;
        if self.rev >= 0x22 {
            b.m(RXO + 4 * 13, 0, 1 << 10).await;
        }
        if self.first && self.rom[0x138] != 0xFF {
            b.calibrate(CAL_R, 0).await;
        }
        b.calibrate(CAL_RXDCOC, channel as u32).await;
        if self.first {
            b.calibrate(CAL_RC, 0).await;
        }
        self.first = false;
        b.w(AGC + 4 * 61, 0xFF64_A4E2).await;
        b.w(AGC + 4 * 7, 0x0808_1010).await;
        b.w(AGC + 4 * 11, 0x404).await;
        b.w(AGC + 4 * 2, 0x7070).await;
        b.w(0x1340, 0x0410_1B3F).await;
        b.m(TXO4, 0, 1 << 25).await;
        b.m(RXO + 4 * 13, 0, 1 << 8).await;
        if !pass {
            self.measure(b, more).await;
        }
        b.w(MAC_CONTROL, SENDS | HEARS).await;
    }

    /// All that takes long, for a channel where it stays.
    async fn measure(&mut self, b: &Bus, more: [i32; 2]) {
        b.at("measuring the radio");
        let high = self.is_high() as u32;
        if high != 0 {
            b.calibrate(CAL_LC, 0).await;
        }
        for (which, how) in [(CAL_LOFT, high), (CAL_TXIQ, high), (CAL_RXIQ, high), (CAL_WARMTH, 0), (CAL_SHAPING, 0)] {
            b.calibrate(which, how).await;
        }
        for (i, more) in more.into_iter().enumerate() {
            let reg = AGC + 4 * (4 + i as u32);
            let v = (b.r(reg).await >> 16 & 0x3F) as i32 - more / 2;
            b.field(reg, 0x3F << 16, v as u32 & 0x3F).await;
            let reg = AGC + 4 * (8 + i as u32);
            let v = (b.r(reg).await >> 8 & 0x7F) as i32 + more;
            b.field(reg, GAIN, v as u32 & 0x7F).await;
        }
        // It does not listen for others' power alone, but for their frames.
        b.m(0x1350, 0, 1 << 12).await;
        b.m(0x1340, 1 << 20, 0).await;
        b.w(AGC + 4 * 2, 0x7070).await;
        b.m(0x1608, 0, 1 << 1).await;
        b.m(MAC_CONTROL, 0, SENDS).await;
        b.m(ANSWERS, 0, 1).await;
        b.m(0x1328, 0, 0xF | 0xF << 8 | 1 << 16 | 1 << 18).await;
        b.r(0x1140).await;
        for i in 0..2 {
            self.begun[i] = (b.r(AGC + 4 * (8 + i as u32)).await >> 8) as u8 & 0x7F;
        }
        (self.gain, self.class) = (self.begun, None);
        (self.looks, self.looking, self.bends) = (self.compares(), false, false);
        if self.looks {
            b.field(0x13B4, 0x3F, 0x38).await;
            b.field(0x13A8, 0x3F, 0x38).await;
            b.calibrate(CAL_TSSI, high | (self.outside() as u32) << 8).await;
        }
        self.whole = true;
    }

    /// What the receiver adds on this channel: for each antenna, and the
    /// program's word about it. Also what makes dBm of what a frame says.
    fn receiver(&self, b: &Bus) -> ([i32; 2], u32) {
        let c = self.channel;
        let v = match c {
            0..=LAST_2GHZ => self.rom[0xF9],
            _ => self.rom[0xFA + group(c)],
        };
        // Four bits each: the sign (set: not below 0) and the rest.
        let half = |v: u8| if v & 8 != 0 { (v & 7) as i32 } else { -((v & 7) as i32) };
        let more = if valid(v) { [half(v), half(v >> 4)] } else { [0; 2] };
        let or = |v: u8| if valid(v) { v } else { self.rom[0x45] };
        let gains = [self.rom[0x44], self.rom[0x45], or(self.rom[0x49]), or(self.rom[0x4D])];
        let gain = match c {
            _ if self.hears_outside() => 0,
            0..=LAST_2GHZ => gains[0],
            ..=64 => gains[1],
            ..=128 => gains[2],
            _ => gains[3],
        };
        let gain = match gain {
            0xFF => 0,
            0x80.. => (gain & 0x7F) as i32,
            _ => -(gain as i32),
        };
        let at = if self.is_high() { 0x4A } else { 0x46 };
        b.gain.set(core::array::from_fn(|i| {
            let v = self.rom[at + i];
            ((if valid(v) { signed(v) } else { 0 }) - gain).clamp(-128, 127) as i8
        }));
        (more, u32::from_le_bytes(gains))
    }

    async fn amplifier(&self, b: &Bus) {
        let (high, outside) = (self.is_high(), self.outside());
        let (levels, bias, mode) = match (high, outside) {
            (false, true) => ([0x3516_0A00, 0x3516_0A06], [0xEC00; 2], [0x0100_55FF, 0x0055_0055]),
            (false, false) => ([0x3516_0A00, 0x3516_0A06], [0xF400_0200, 0xFA00_0200], [0x0100_55FF, 0x0055_0055]),
            (true, true) => ([0x2F0F_0400, 0x2F0F_0476], [0x0400_0000; 2], [0xFFFF, 0x00FF_00FF]),
            (true, false) => ([0x1B0F_0400, 0x1B0F_0476], [0; 2], [0xFFFF, 0x00FF_00FF]),
        };
        b.w(0x13A8, levels[0]).await;
        b.w(0x13AC, levels[1]).await;
        b.w(0x1228, bias[0]).await;
        b.w(0x122C, bias[1]).await;
        for (i, v) in [mode[0], mode[1], mode[0], mode[1]].into_iter().enumerate() {
            b.w(0x1214 + 4 * i as u32, v).await;
        }
        let (gains, low) = match (high, outside) {
            (false, true) => ([0x3C3C_023C; 2], 0x1818),
            (true, true) => ([0x363C_023C; 2], 0x1818),
            (false, false) => ([0x0F3C_3C3C; 2], 0x606),
            (true, false) => ([0x383C_023C, 0x2428_2E28], 0),
        };
        b.w(0x13A0, gains[0]).await;
        b.w(0x13A4, gains[1]).await;
        b.w(0x13C0, low).await;
        b.w(0x1330, if outside { 0x0010_1101 } else { 0x0010_1001 }).await;
        b.w(0x1334, if outside { 0x0001_1414 } else { 0x0002_1414 }).await;
        b.field(0x1100, 0xFF00, 15).await;
    }

    fn path(&self, chain: usize) -> Path {
        let c = self.channel;
        let (at, more) = if self.is_high() {
            let first = matches!(c, 0..=43 | 52..=57 | 98..=105 | 116..=129 | 149..=156);
            ([0x62, 0x80][chain] + 5 * group(c), if first { 3 } else { 4 })
        } else {
            ([0x56, 0x5C][chain], match c {
                0..=5 => 3,
                6..=10 => 4,
                _ => 5,
            })
        };
        let v = &self.rom[at..at + 6];
        Path { slope: v[0], offset: v[1], target: v[2], more: signed(v[more]) }
    }

    /// How loud each speed is, no louder than allowed: what the two antennas
    /// are set to, and how much each speed is above that.
    fn loudness(&self) -> Option<([u32; 2], [i32; 15])> {
        let paths = [self.path(0), self.path(1)];
        let common = self.rom[if self.is_high() { 0xF8 } else { 0xF7 }];
        let target = if self.compares() || !valid(common) { paths[0].target } else { common };
        if [target, paths[0].target, paths[1].target].iter().any(|t| !(1..=0x3F).contains(t)) {
            return None;
        }
        // Where each speed's own difference is: 802.11b's two, 802.11g's four,
        // 802.11n's eight, one for every two speeds, and 802.11ac's last.
        let slow = if self.is_high() { 0xB2 } else { 0xA2 };
        let at = |i: usize| match i {
            0..=1 => 0xA0 + i,
            2..=5 => slow + i - 2,
            6..=13 => 0xA6 + i - 6,
            _ => 0xBF,
        };
        let limit = if self.channel < 149 { LOUDEST } else { LOUDEST_HIGH };
        let mut speeds = [0; 15];
        for (i, s) in speeds.iter_mut().enumerate() {
            let v = self.rom[at(i)];
            // The reference has none for 802.11ac on 2.4 GHz.
            let own = if valid(v) && (i < 14 || self.is_high()) { signed(v) } else { 0 };
            *s = (target as i32 + own).min(limit);
        }
        // None is 0, or it would not count as the least.
        let mut base = speeds.iter().copied().filter(|s| *s != 0).min().unwrap_or(1);
        let by = base - target as i32;
        let mut set = [0, 1].map(|i| paths[i].target as i32 + paths[i].more + by);
        let least = set[0].min(set[1]);
        if least < 0 {
            base -= least;
            set = set.map(|s| s - least);
        } else if least > 0x2F {
            base -= least - 0x2F;
            set = [0x2F; 2];
        }
        // Six bits, with a sign: what does not fit would come out as its
        // opposite.
        if base - 32 > limit {
            return None;
        }
        let speeds = speeds.map(|s| (s - base).clamp(-32, 31));
        Some((set.map(|s| s.clamp(0, 0x2F) as u32), speeds))
    }

    async fn power(&self, b: &Bus) {
        let Some((set, s)) = self.loudness() else { return b.fail("the factory did not say how loud it is") };
        b.m(0x13B0, 0x3F3F, set[0] | set[1] << 8).await;
        let word = |v: [i32; 4]| u32::from_le_bytes(v.map(|v| v as u8 & 0x3F));
        let [b0, b1, g0, g1, g2, g3, n0, n1, n2, n3, n4, n5, n6, n7, ac] = s;
        for (reg, v) in [
            (0x1314, [b0, b1, g0, g1]),
            (0x1318, [g2, g3, n0, n1]),
            (0x131C, [n2, n3, n4, n5]),
            (0x1320, [n6, n7, n0, n1]),
            (0x1324, [n2, n3, 0, 0]),
            (0x13D4, [g3, ac, n3, ac]),
            (0x13D8, [n7, 0, ac, ac]),
            (0x13DC, [n3, 0, ac, ac]),
        ] {
            b.w(reg, word(v)).await;
        }
    }

    pub async fn join(&mut self, b: &Bus, p: &Peer) {
        b.at("joining");
        let slot = if p.short_slot || self.is_high() { 9 } else { 20 };
        b.field(SLOT, 0xFF, slot).await;
        let pause = b.r(0x1100).await >> 8 & 0xFF;
        b.field(0x1348, 0xFF00, slot + pause).await;
        b.m(ANSWERS, 1 << 4, if p.short_preamble { 1 << 4 } else { 0 }).await;
        b.w(0x1090, le32(&p.bssid, 0)).await;
        b.m(0x1094, 0xFFFF, p.bssid[4] as u32 | (p.bssid[5] as u32) << 8).await;
        // Of the ninth network: the first that is a station's.
        b.w(ATTRIBUTES + 4 * ENTRY as u32, 1 << 11).await;
        b.address(ENTRIES + 8 * ENTRY as u32, &p.bssid, 0).await;
        b.m(0x106C, 1 << ENTRY, 0).await;
        b.m(BEACONS, 0xFFFF, p.interval as u32 * 16 & 0xFFFF).await;
        for i in 0..3 {
            b.r(SENT + 4 * i).await;
        }
    }

    pub async fn leave(&self, b: &Bus) {
        b.w(0x1090, 0).await;
        b.m(0x1094, 0xFFFF, 0).await;
        b.w(ATTRIBUTES + 4 * ENTRY as u32, 0).await;
        b.fill(ENTRIES + 8 * ENTRY as u32, 2, 0).await;
    }

    /// Every second while it is with a network.
    pub async fn care(&mut self, b: &Bus) {
        b.at("looking after the radio");
        self.compare(b).await;
        self.hear(b).await;
    }

    /// Keeps the power where it should be, as the chip gets warm.
    async fn compare(&mut self, b: &Bus) {
        if !self.looks {
            return;
        }
        if !self.looking {
            b.command(31, &[CAL_TSSI_COMP, 1 << 8, 0], true).await;
            self.looking = true;
            return;
        }
        if b.r(CORE + 4 * 34).await & 1 << 4 != 0 {
            return;
        }
        self.looking = false;
        let (p, outside) = ([self.path(0), self.path(1)], self.outside());
        let bytes = [p[0].slope, p[1].slope, p[0].offset, p[1].offset];
        b.command(31, &[CAL_TSSI_COMP, outside as u32 | 2 << 8, u32::from_le_bytes(bytes)], true).await;
        if !outside && !self.bends {
            b.wait(10_000).await;
            b.calibrate(CAL_DPD, self.channel as u32).await;
            self.bends = true;
        }
    }

    /// Fits the receiver to how loud the network is, and how often it takes
    /// noise for a frame.
    async fn hear(&mut self, b: &Bus) {
        let loud = b.loud.get().unwrap_or(-75);
        let class = (loud > -68) as u8 + (loud > -82) as u8;
        let was = self.class.replace(class);
        if was.is_some_and(|w| (w ^ class) & 2 == 0) {
            let noise = b.r(0x1704).await & 0xFFFF;
            let most = if class > 0 { 16 } else { 4 };
            if noise > 800 && self.lower < most {
                self.lower += 2;
            } else if noise < 10 && self.lower > 0 || self.lower >= most && noise < 500 {
                self.lower -= 2;
            } else {
                return;
            }
            return self.gains(b).await;
        }
        let high = self.is_high();
        let less = if self.hears_outside() { 10 } else { 14 };
        b.w(RXO + 4 * 14, 0x0056_0423).await;
        let near = class == 2;
        b.w(RXO + 4 * 18, if near { 0xF000_A990 } else { 0xF000_A991 }).await;
        let (a, c) = match (high, near) {
            (false, _) => (0x1111_1516, 0x2121_262C),
            (true, true) => (0x0808_0808, 0x0808_0808),
            (true, false) => (0x1111_1116, 0x2121_262C),
        };
        if near {
            b.w(AGC + 4 * 35, 0x0808_0808).await;
            b.w(AGC + 4 * 37, 0x0808_0808).await;
        }
        b.w(AGC + 4 * 35, a).await;
        b.w(AGC + 4 * 37, c).await;
        self.gain = self.begun.map(|g| g.wrapping_sub(if near { less } else { 0 }));
        self.lower = if near { 0 } else { less };
        self.gains(b).await;
        b.r(0x1704).await;
    }

    async fn gains(&self, b: &Bus) {
        let v = if self.hears_outside() && !self.is_high() { 0x0F36_00F8 } else { 0x1836_00F8 };
        for (i, g) in self.gain.into_iter().enumerate() {
            let g = g.wrapping_sub(self.lower) as u32 & 0x7F;
            b.w(AGC + 4 * (8 + i as u32), v | g << 8).await;
        }
    }
}

/// Which of the factory's groups a channel of 5 GHz is in; 0 are Japan's.
fn group(c: u8) -> usize {
    match c {
        0..=48 => 1,
        49..=64 => 2,
        65..=114 => 3,
        115..=144 => 4,
        _ => 5,
    }
}
