//! The MT7601U: one antenna, 2.4 GHz, as OpenBSD's if_mtw.c has it. The
//! notices are in `super`.

use super::tables::{BBP01, CHAN01, MAC01, RF01_0, RF01_4, RF01_5};
use super::*;

const PROGRAM: &str = "/arcane/system/firmware/mt7601u.bin.z";
/// Before the program in its file, and at its beginning: what the chip has to
/// run at which interrupt.
const HEADER: usize = 32;
const VECTORS: usize = 64;

/// One of the chip's own registers, unlike the MT7612U's.
const USB: u32 = 0x238;
const USB_ON: u32 = 1 << 23 | 1 << 22;
const USB_JOINS: u32 = 1 << 21;
/// Throws away what is under way.
const USB_CLEAR: u32 = 1 << 19 | 1 << 20 | 1 << 25;

const RADIO: u32 = 0x500;
const BASEBAND: u32 = 0x101C;
const RATE_POWER: u32 = 0x1314;

/// 20 dBm, which every country allows on these channels. That the chip counts
/// in half dB is a guess, from the MT7612U, which does.
const LOUDEST: i32 = 40;

pub struct Chip {
    pub mac: Mac,
    lna: u8,
    crystal: u8,
    /// How loud each channel is to be.
    power: [u8; 14],
    /// How much louder each speed is, four to a word; all ones: as the
    /// tables have it.
    rates: [u32; 5],
    first: bool,
}

impl Chip {
    pub async fn start(b: &Bus) -> Option<Chip> {
        b.at("its registers");
        let v = b.r(0).await;
        b.chip.set(v);
        if !b.sure(v != 0 && v != !0) {
            return None;
        }
        b.at("power on");
        let v = b.r(0x80).await & !(1 << 1) | 1;
        b.w(0x80, v).await;
        b.wait(2000).await;
        b.w(0x80, v | 1 << 1).await;
        b.wait(2000).await;
        let v = b.r(0x38).await | 1 << 31;
        b.w(0x38, v).await;
        b.w(0x38, v | 1 << 30).await;
        if b.r(CFG | WINDOW).await != 1 {
            load(b).await;
        } else {
            // It ran before: nothing of then may still be under way.
            b.m(DMA, 1 << 2 | 1, 0).await;
            b.w(USB, 0).await;
            b.m(MAC_CONTROL, SENDS | HEARS, 0).await;
        }
        b.at("its MAC");
        b.m(USB, 0, USB_ON).await;
        if !b.sure(b.until(MAC_VERSION, 100, |v| v != 0 && v != !0).await) {
            return None;
        }
        b.chip.set(b.last.get().1);
        if b.chip.get() >> 16 != 0x7601 {
            b.fail("not an MT7601");
        }
        let c = Chip::fuses(b).await?;
        c.setup(b).await;
        c.radio(b).await;
        b.good().then_some(c)
    }

    /// What the factory wrote into the chip.
    async fn fuses(b: &Bus) -> Option<Chip> {
        b.at("its memory");
        let mut mac = [0; 6];
        for i in 0..3 {
            mac[2 * i..2 * i + 2].copy_from_slice(&fuse(b, 2 + i as u32).await.to_le_bytes());
        }
        if !proper(b, &mac) {
            return None;
        }
        let config = fuse(b, 0x1B).await & 0xFF;
        if config != 0xFF && config & 1 != 0 {
            // It must be obeyed, and nobody tells where it is read.
            b.fail("it has a switch for its radio that jinxed cannot read");
        }
        let crystal = fuse(b, 0x1D).await as u8;
        let mut power = [0; 14];
        for i in 0..7 {
            let v = fuse(b, 0x29 + i as u32).await.to_le_bytes();
            power[2 * i..2 * i + 2].copy_from_slice(&v.map(|p| if p > 27 { 5 } else { p }));
        }
        let mut rates = [0; 5];
        for (i, r) in rates.iter_mut().enumerate() {
            *r = fuse(b, 0x6F + 2 * i as u32).await as u32 | (fuse(b, 0x70 + 2 * i as u32).await as u32) << 16;
        }
        let lna = fuse(b, 0x22).await as u8;
        let lna = if lna > 0x37 { 0 } else { lna };
        let offset = fuse(b, 0x23).await as u8 as i8;
        let offset = if (-10..=10).contains(&offset) { offset } else { 0 };
        b.gain.set([offset - lna as i8, 0]);
        b.good().then_some(Chip { mac, lna, crystal: if crystal == 0xFF { 0 } else { crystal }, power, rates, first: true })
    }

    /// The MAC, up to the program's word that the radio may go on.
    async fn setup(&self, b: &Bus) {
        b.at("resetting the MAC");
        b.sure(b.until(DMA, 100, |v| v & DMA_BUSY == 0).await);
        b.w(DMA, b.last.get().1 & 0xFF0 | 1 << 6).await;
        b.w(MAC_CONTROL, 3).await;
        b.w(USB, 0).await;
        b.w(MAC_CONTROL, 0).await;
        for (reg, v) in MAC01 {
            b.w(reg as u32, v).await;
        }
        b.sure(b.until(STATUS, 100, |v| v & 3 == 0).await);
        b.address(0x1008, &self.mac, 0xFF << 16).await;
        b.fill(ATTRIBUTES, 256, 1).await;
        b.w(0x1648, 0x0083_0083).await;
        b.m(0x80C, 1 << 4, 0).await;
        // Frames of any length go without asking for the air first.
        b.m(0x1344, 0xFF_FF00, 0x1000 << 8).await;
        b.w(BASEBAND, 0).await;
        b.w(0x7010, 0).await;
        b.fill(ENTRIES, 512, !0).await;
        self.leave(b).await;
        b.m(0x2A4, 0xFF, 0x1E).await;
        // No key of who used it before: the station seals and opens itself.
        b.fill(0x8000, 256, 0).await;
        b.fill(0xAC00, 256, 0).await;
        b.fill(0xA000, 256, 0).await;
        b.fill(0xB000, 2, 0).await;
        b.w(0x1340, 0x583F).await;
        for (i, r) in self.rates.into_iter().enumerate().filter(|r| r.1 != !0) {
            b.w(RATE_POWER + 4 * i as u32, r).await;
        }
        b.w(0x13D4, 0).await;
        b.w(0x13DC, 0).await;
        b.m(0x20, 1 << 18 | 1 << 14, 0).await;
        b.w(USB, USB_ON | USB_JOINS | USB_CLEAR).await;
        b.wait(50_000).await;
        b.m(USB, USB_CLEAR, 0).await;
        b.command(20, &[0x31, 0], false).await;
    }

    async fn radio(&self, b: &Bus) {
        b.at("the baseband");
        bank(b).await;
        for i in 0.. {
            let v = bbp_r(b, 0).await;
            if v != 0 && v != 0xFF {
                break;
            }
            if !b.sure(i < 20) {
                return;
            }
        }
        bbp_r(b, 3).await;
        bbp(b, 3, 0).await;
        bbp_r(b, 105).await;
        bbp(b, 105, 0).await;
        for (reg, v) in BBP01 {
            bbp(b, reg, v).await;
        }
        b.at("measuring the radio");
        bank(b).await;
        rf(b, 0, 12, self.crystal).await;
        rf_r(b, 0, 12).await;
        warmth(b).await;
        rf_r(b, 0, 7).await;
        b.calibrate(1, 0).await;
        b.wait(100_000).await;
        rf_r(b, 0, 7).await;
        rf(b, 0, 4, 0x0A).await;
        rf(b, 0, 4, 0x20).await;
        let v = rf_r(b, 0, 4).await;
        rf(b, 0, 4, v | 0x80).await;
        b.calibrate(9, 0).await;
        level(b).await;
        for (which, how) in [(6, 1), (6, 0), (4, 0), (5, 0)] {
            b.calibrate(which, how).await;
        }
        b.m(0x6C, 1 << 4, 1 << 2).await;
        b.calibrate(8, 0).await;
        level(b).await;
    }

    pub async fn tune(&mut self, b: &Bus, channel: u8) {
        b.at("the channel");
        let Some(i) = (channel as usize).checked_sub(1).filter(|i| *i < 14) else { return b.fail("a channel it has not") };
        if self.first {
            b.m(0x132C, 7, 4).await;
            narrow(b).await;
            for (reg, v) in [(69, 0x12), (91, 0x07), (195, 0x23), (196, 0x17), (195, 0x24), (196, 0x06), (195, 0x81), (196, 0x12), (195, 0x83), (196, 0x17)] {
                bbp(b, reg, v).await;
            }
            rf(b, 5, 8, 0).await;
            b.calibrate(6, 0x1_0001).await;
            for (reg, v) in [(66, 0x14), (195, 0x87), (196, 0x18)] {
                bbp(b, reg, v).await;
            }
        }
        for (k, v) in CHAN01[i].into_iter().enumerate() {
            rf(b, 0, 17 + k as u8, v).await;
        }
        b.m(0x13B0, 0x3F3F, self.loud(b, i).await).await;
        for reg in 62..65 {
            bbp(b, reg, 0x37 - self.lna).await;
        }
        rf(b, 0, 4, 0x0A).await;
        rf(b, 0, 5, 0x20).await;
        let v = rf_r(b, 0, 4).await;
        rf(b, 0, 4, v | 0x80).await;
        narrow(b).await;
        bbp(b, 178, 0xFF).await;
        b.wait(1000).await;
        if core::mem::take(&mut self.first) {
            self.open(b).await;
        }
    }

    /// The power for a channel, so that no speed is louder than allowed.
    async fn loud(&self, b: &Bus, i: usize) -> u32 {
        let mut most = 0;
        for k in 0..5 {
            for v in b.r(RATE_POWER + 4 * k).await.to_le_bytes() {
                // Six bits, with a sign.
                most = most.max(((v << 2) as i8 >> 2) as i32);
            }
        }
        (self.power[i] as i32).min(LOUDEST - most).max(0) as u32
    }

    /// Frames may come and go.
    async fn open(&self, b: &Bus) {
        b.at("opening the pipes");
        b.w(MAC_CONTROL, SENDS).await;
        b.sure(b.until(DMA, 200, |v| v & DMA_BUSY == 0).await);
        b.wait(50).await;
        b.w(DMA, b.last.get().1 | 1 << 2 | 1 | 1 << 6).await;
        b.w(USB, USB_ON | USB_JOINS | 128 | 2 << 8).await;
        // Not what is broken, for others, or only between chips.
        b.w(0x1400, 0x1_7F97).await;
        b.w(MAC_CONTROL, SENDS | HEARS).await;
        b.command(16, &[1, 0], false).await;
    }

    pub async fn join(&mut self, b: &Bus, p: &Peer) {
        b.at("joining");
        b.m(SLOT, 0xFF, if p.short_slot { 9 } else { 20 }).await;
        // What a frame that got lost is tried with next.
        b.w(0x135C, 0xEDCB_A988).await;
        b.w(0x1360, 0x2100).await;
        b.m(ANSWERS, 1 << 4, if p.short_preamble { 1 << 4 } else { 0 }).await;
        // The speeds of answers: 802.11b's only if it knows no other.
        let old = p.rates.r[..p.rates.len.min(12) as usize].iter().all(|r| matches!(r & 0x7F, 2 | 4 | 11 | 22));
        b.w(0x1408, if old { 3 } else { 0x17F }).await;
        b.address(0x1010, &p.bssid, 0).await;
        b.address(ENTRIES + 8 * ENTRY as u32, &p.bssid, 0).await;
        b.m(BEACONS, 0x1F_FFFF, p.interval as u32 * 16 & 0xFFFF | 1 << 16 | 1 << 19 | 1 << 17).await;
        for i in 0..3 {
            b.r(SENT + 4 * i).await;
        }
        b.command(16, &[1, 2], false).await;
    }

    pub async fn leave(&self, b: &Bus) {
        b.m(BEACONS, 1 << 16 | 1 << 19 | 1 << 20, 0).await;
    }
}

async fn load(b: &Bus) {
    b.at("its program");
    let Some(size) = b.finds(PROGRAM).await else { return };
    let mut head = [0; HEADER];
    if !b.file(PROGRAM, 0, &mut head).await {
        return;
    }
    let len = le32(&head, 0) as usize;
    // Its second part, for data, is empty for this chip. What is loaded has to
    // fit below 64 KB, all that the chip takes there.
    if len <= VECTORS || len > 0x1_0000 || le32(&head, 1) != 0 || len + HEADER > size {
        return b.fail("its program's file is damaged");
    }
    b.w(0x9C4, 0).await;
    b.w(0x800, 0).await;
    b.w(USB, USB_ON).await;
    b.opens().await;
    b.w(WRITTEN, 1).await;
    b.w(0x9C4, 0x44).await;
    b.w(0xA6C, 3).await;
    if !b.load(PROGRAM, HEADER + VECTORS, len - VECTORS, VECTORS as u32).await {
        return;
    }
    let mut first = [0; VECTORS];
    if !b.file(PROGRAM, HEADER, &mut first).await {
        return;
    }
    b.io.borrow_mut().b[..VECTORS].copy_from_slice(&first);
    b.ask(Op::Ask((0x40, 1, 0x12, 0), VECTORS)).await;
    b.at("its program does not start");
    b.wait(10_000).await;
    b.sure(b.until(CFG | WINDOW, 10_000, |v| v & 1 != 0 && v != !0).await);
}

/// Two bytes of the chip's own memory; ones where nothing was written.
async fn fuse(b: &Bus, word: u32) -> u16 {
    let at = 2 * word;
    b.m(0x24, 0xC0 | 0x3FF_0000, (at & !15) << 16 | 1 << 30).await;
    if !b.sure(b.until(0x24, 100, |v| v & 1 << 30 == 0).await) || b.last.get().1 & 0x3F == 0x3F {
        return 0xFFFF;
    }
    let v = b.r(0x28 + (at & 0xC)).await;
    (v >> (8 * (at & 2))) as u16
}

async fn rf(b: &Bus, bank: u8, reg: u8, v: u8) {
    b.sure(b.until(RADIO, 100, |v| v >> 31 == 0).await);
    b.w(RADIO, 3 << 30 | (bank as u32) << 14 | (reg as u32) << 8 | v as u32).await;
}

async fn rf_r(b: &Bus, bank: u8, reg: u8) -> u8 {
    b.sure(b.until(RADIO, 100, |v| v >> 31 == 0).await);
    b.w(RADIO, 1 << 31 | (bank as u32) << 14 | (reg as u32) << 8).await;
    b.sure(b.until(RADIO, 100, |v| v >> 31 == 0).await);
    b.last.get().1 as u8
}

async fn bbp(b: &Bus, reg: u8, v: u8) {
    b.sure(b.until(BASEBAND, 100, |v| v & 1 << 17 == 0).await);
    b.w(BASEBAND, 1 << 17 | (reg as u32) << 8 | v as u32).await;
}

async fn bbp_r(b: &Bus, reg: u8) -> u8 {
    b.sure(b.until(BASEBAND, 100, |v| v & 1 << 17 == 0).await);
    b.w(BASEBAND, 1 << 17 | 1 << 16 | (reg as u32) << 8).await;
    b.sure(b.until(BASEBAND, 100, |v| v & 1 << 17 == 0).await);
    b.last.get().1 as u8
}

async fn bank(b: &Bus) {
    for (bank, table) in [(0, &RF01_0[..]), (4, &RF01_4), (5, &RF01_5)] {
        for &(reg, v) in table {
            rf(b, bank, reg, v).await;
        }
    }
}

/// 20 MHz.
async fn narrow(b: &Bus) {
    let v = bbp_r(b, 4).await;
    bbp(b, 4, v & !0x18 | 0x40).await;
}

/// Reads how warm the radio is. Nothing is done with it, but the chip may
/// count on being asked, as the reference does.
async fn warmth(b: &Bus) {
    let set = b.r(0x504).await;
    let how = b.r(0x50C).await;
    b.w(0x504, 0).await;
    b.w(0x50C, 0x10).await;
    b.w(0x504, 0x10).await;
    let v = bbp_r(b, 47).await;
    bbp(b, 47, v & !0x7F | 0x10).await;
    bbp(b, 22, 0x40).await;
    for _ in 0..10 {
        if bbp_r(b, 47).await & 0x10 == 0 {
            bbp_r(b, 47).await;
            bbp(b, 47, 0x90).await;
            bbp(b, 47, 0x94).await;
            bbp_r(b, 49).await;
            break;
        }
    }
    bbp(b, 22, 0).await;
    let v = bbp_r(b, 21).await | 2;
    bbp(b, 21, v).await;
    bbp(b, 21, v & !2).await;
    b.w(0x504, 0).await;
    b.w(0x50C, how).await;
    b.w(0x504, set).await;
}

/// The receiver's zero.
async fn level(b: &Bus) {
    let v = b.r(MAC_CONTROL).await;
    b.w(MAC_CONTROL, HEARS).await;
    for (reg, v) in [(158, 0x8D), (159, 0xFC), (158, 0x8C), (159, 0x4C)] {
        bbp(b, reg, v).await;
    }
    for i in 0.. {
        b.wait(300).await;
        bbp(b, 158, 0x8C).await;
        if bbp_r(b, 159).await == 0x0C || !b.sure(i < 19) {
            break;
        }
    }
    b.w(MAC_CONTROL, 0).await;
    bbp(b, 158, 0x8D).await;
    bbp(b, 159, 0xE0).await;
    b.w(MAC_CONTROL, v).await;
}
