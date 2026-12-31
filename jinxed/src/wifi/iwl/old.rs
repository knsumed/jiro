//! The cards before Wi-Fi 6: 7260 to 3168, 8260 and 8265, 9260 and 9560.
//! The PC copies their program into them piece by piece, and tells the part
//! that sends and the one that receives where the rings lie. The program
//! runs twice: once to measure the radio, then to work. The messages are
//! older ones: what differs of them is here too.
//!
//! Written after OpenBSD's if_iwm.c and if_iwmreg.h, whose notices are those
//! in `iwl.rs`, and:
//!
//! Copyright(c) 2005 - 2014 Intel Corporation. All rights reserved.
//! Copyright(c) 2007 - 2013 Intel Corporation. All rights reserved.
//! Copyright(c) 2013 - 2015 Intel Mobile Communications GmbH
//! Copyright(c) 2016 Intel Deutschland GmbH

use super::air::{rates, SCAN_LEN};
use super::boot::good_mac;
use super::file::{Image, Part, DAMAGED, OTHER};
use super::*;

/// The queue of the frames, that of the card's own questions, and how the
/// first one is served.
const FRAMES_QUEUE: u8 = 5;
const ASKS_QUEUE: u8 = 1;
const ORDINARY: u8 = 1;
/// The station of the card's that asks while it looks around.
const ASKER: u8 = 1;
/// Counted from here: the first frames after a step up in speed.
const TRIAL: u8 = 200;
/// The bytes of a queue's table of lengths.
const TABLE: u64 = 640;

/// Where the lengths lie: the later cards have their loader there.
const TABLES: u64 = LOADER;
/// A page the card uses to keep the memory awake.
const WARM: u64 = SCRATCH;
/// A ring for the queues that get nothing from here.
const SPARE: u64 = COMMANDS + 8;

/// What the first run learns of the radio: parts of a page each.
const LEARNT: u64 = 20;

const COPIED: u32 = 3;
const CLOCK: u32 = 0xA0_4068;
const LINK: u32 = 0x3010;
const SUPPLY: u32 = 0x300C;
const SHARES: u32 = 0xA0_2C10;

const PHY_DB: u16 = 0x6C;
/// What these cards say by themselves.
pub(super) const LEARN: u16 = 0x6B;
pub(super) const LOOKED: u16 = 0x6D;
pub(super) const SIGNAL: u16 = 0xC0;
pub(super) const EVENT_TOLD: u16 = 0x2A;
const QUEUE_ON: u16 = 0x1D;
pub(super) const EVENT: u16 = 0x29;
const SHARE: u16 = 0x2C;
const SPEEDS: u16 = 0x4E;
const FETCH: u16 = id(1, 0x4F);
const OLD_SCAN: u16 = 0x51;
const COOL: u16 = 0x7E;
pub(super) const MEMORY: u16 = 0x88;
const ALL_QUEUES: u16 = id(5, 0);

/// What the programs can do, as far as this driver's messages differ by it:
/// these bits must be as they are here.
const CAN: u128 = 1 << 2 | 1 << 12 | 1 << 37 | 1 << 39 | 1 << 44 | 1 << 48;
const KNOWS: u64 = 1 << 30 | 1 << 32 | 1 << 38 | 1 << 42 | 1 << 58;

fn expected(old: u8) -> (u128, u64) {
    match old {
        9 => (1 << 2 | 1 << 12 | 1 << 37 | 1 << 44 | 1 << 48, 1 << 30 | 1 << 32 | 1 << 38 | 1 << 42),
        8 => (1 << 2 | 1 << 12, 1 << 30 | 1 << 32 | 1 << 38),
        _ => (1 << 12, 0),
    }
}

impl<H: Host> Card<H> {
    /// 7, 8 or 9 for these cards, by their thousands; 0 for later ones.
    pub(super) fn old(&self) -> u8 {
        self.chip.get().map_or(0, |c| c.old)
    }

    /// The card's program, both of its runs, in memory.
    pub(super) async fn load_old(&self, chip: &Chip) -> Did<Image> {
        let name = chip.program;
        self.opens(name)?;
        let mut image = Image::new();
        let (mut can, mut knows) = (0u128, 0u64);
        let (mut at, mut size) = (88, 0);
        while let Some((kind, from, len)) = self.part(name, at)? {
            let mut w = [0; 12];
            if matches!((kind, len), (22, 12) | (23 | 32, 4) | (29 | 30, 8)) {
                self.exact(name, from, &mut w[..len as usize])?;
            }
            let (a, b, c) = (le32(&w, 0).unwrap_or(0), le32(&w, 4).unwrap_or(0), le32(&w, 8).unwrap_or(0));
            match (kind, len) {
                (19 | 20, 5..) => size += (len as u64 - 4).next_multiple_of(PAGE),
                (22, 12) if a == 0 => image.calibration = (b, c),
                (22, 12) if a == 1 => image.measuring = (b, c),
                (23, 4) => image.radio = a,
                (29, 8) if a < 2 => knows |= (b as u64) << (32 * a),
                (30, 8) if a < 4 => can |= (b as u128) << (32 * a),
                (32, 4) => image.fetched = a,
                _ => {}
            }
            at = from + len.next_multiple_of(4);
            if at > 1 << 23 {
                return Err(DAMAGED);
            }
        }
        if (can & CAN, knows & KNOWS) != expected(chip.old) {
            self.h.say(format_args!("{}: it can {:x}, knows {:x}", name, can, knows));
            return Err(OTHER);
        }
        image.regions = can >> 1 & 1 != 0 && can >> 73 & 1 != 0;
        image.heat = can >> 74 & 1 != 0;
        let mut to = self.room(0, size)?;
        let end = to + size;
        let mut n = [0; 2];
        at = 88;
        while let Some((kind, from, len)) = self.part(name, at)? {
            if matches!(kind, 19 | 20) && len > 4 {
                let run = (kind == 19) as usize;
                let len = len - 4;
                if n[run] == image.parts[0].len() || to + len as u64 > end {
                    return Err(DAMAGED);
                }
                let mut where_ = [0; 4];
                self.exact(name, from, &mut where_)?;
                self.lay(name, from + 4, to, len)?;
                image.parts[run][n[run]] = Part { to: u32::from_le_bytes(where_), from: to, len };
                n[run] += 1;
                to += (len as u64).next_multiple_of(PAGE);
                rest().await;
            }
            at = from + len.next_multiple_of(4);
        }
        if n.contains(&0) {
            return Err(DAMAGED);
        }
        self.h.say(format_args!("{} read, {} KiB", name, size >> 10));
        Ok(image)
    }

    /// The program of one of its runs into the card, until it says that it
    /// is there.
    pub(super) async fn begin_old(&self, chip: &Chip, image: &Image, run: usize) -> Did {
        self.ready_to_load();
        self.power()?;
        if !self.reach(true) {
            return Err(Stop::Fault("it does not wake"));
        }
        self.describe_radio(chip, image.radio);
        if chip.old == 7 {
            self.set_far(SUPPLY, self.far(SUPPLY) & !0x300_0000 | 0x40_0000);
        }
        self.fresh();
        self.h.master(true);
        self.awake.set(true);
        self.receive(chip);
        // The part that sends: nothing yet, and where its rings are.
        self.set_far(SHARES, 0);
        self.h.w32(0x197C, (self.at(WARM) >> 4) as u32);
        for q in 0..31 {
            let ring = match q {
                0 => COMMANDS,
                5 => QUEUE,
                _ => SPARE,
            };
            let at = match q {
                0..16 => 0x19D0 + 4 * q,
                16..20 => 0x1BF0 + 4 * (q - 16),
                _ => 0x1B20 + 4 * (q - 20),
            };
            self.h.w32(at, (self.at(ring) >> 8) as u32);
        }
        self.set_far(0xA0_2DA8, self.far(0xA0_2DA8) | 0x4_0001);
        self.set(0x0A8, 0x800F_FFFF);
        self.h.w32(0x05C, 2);
        self.h.w32(0x05C, 4);
        self.h.w32(INT, !0);
        self.give_all(chip, &image.parts[run]).await?;
        self.runs().await?;
        self.schedule(chip);
        self.pages_to_fetch(image, run).await
    }

    /// Where what the card brings goes.
    fn receive(&self, chip: &Chip) {
        for i in 0..self.places() as u64 {
            let page = self.mem.get() + i * PAGE;
            if chip.old == 9 {
                put(self.at(RX_FREE) + 8 * i, &(page | i).to_le_bytes());
            } else {
                put(self.at(RX_FREE) + 4 * i, &((page >> 8) as u32).to_le_bytes());
            }
        }
        fence(Ordering::SeqCst);
        if chip.old == 9 {
            self.set_far(0xA0_9820, 0);
            self.set_far(0xA0_980C, 0);
            for (at, page) in [(0xA0_8000, RX_FREE), (0xA0_8100, RX_USED), (0xA0_8200, RX_STATUS)] {
                self.set_far(at, self.at(page) as u32);
                self.set_far(at + 4, (self.at(page) >> 32) as u32);
            }
            for at in [0xA0_8080, 0xA0_80C0, 0xA0_8180] {
                self.set_far(at, 0);
            }
            // 512 buffers of 4 KiB; what does not fit is dropped.
            self.set_far(0xA0_9820, 0x8794_0000);
            self.set_far(0xA0_9800, 3 | if chip.soc.inside { 0 } else { 0x10 });
            self.set_far(0xA0_980C, 1 << 16 | 1);
        } else {
            self.h.w32(0x1C00, 0);
            self.bits(0x1C44, 1 << 24, 10_000);
            for at in [0x1C08, 0x1C10, 0x1BCC, 0x1BC8] {
                self.h.w32(at, 0);
            }
            self.h.w32(0x1BC4, (self.at(RX_FREE) >> 8) as u32);
            self.h.w32(0x1BC0, (self.at(RX_STATUS) >> 4) as u32);
            // 256 buffers of 4 KiB.
            self.h.w32(0x1C00, 1 << 31 | 8 << 20 | 1 << 12 | 0x11 << 4 | 4);
        }
        self.h.w8(COALESCING, 0x40);
        if chip.first {
            self.set(COALESCING, 1 << 31);
        }
        self.h.w32(self.heard_at(), 8);
    }

    /// The register for how far the ring's buffers are free again.
    pub(super) fn heard_at(&self) -> u64 {
        if matches!(self.old(), 7 | 8) { 0x1BC8 } else { RX_WRITE_AT }
    }

    async fn give_all(&self, chip: &Chip, parts: &[Part]) -> Did {
        // The two halves, each up to what separates it from the rest.
        let mut halves = parts.split(|p| matches!(p.to, 0xFFFF_CCCC | 0xAAAA_BBBB));
        if chip.old == 7 {
            for p in halves.next().unwrap_or(&[]).iter().filter(|p| p.len != 0) {
                self.give(p).await?;
            }
            self.h.w32(RESET, 0);
            return Ok(());
        }
        self.set_far(SUPPLY, 1 << 24);
        for half in 0..2 {
            let mut done = 1;
            for p in halves.next().unwrap_or(&[]).iter().filter(|p| p.len != 0) {
                self.give(p).await?;
                // Each part is told of: 1, 3, 7 and so on.
                self.set(0x1AF0, done << (16 * half));
                done = done << 1 & 0xFFFF | 1;
            }
            self.h.w32(0x1AF0, if half == 0 { 0xFFFF } else { !0 });
        }
        Ok(())
    }

    /// A part of the program into the card's memory.
    async fn give(&self, p: &Part) -> Did {
        let mut at = 0;
        while at < p.len {
            let n = (p.len - at).min(0x2_0000);
            let to = p.to.wrapping_add(at);
            let further = (0x4_0000..0x5_8000).contains(&to);
            if further {
                self.set_far(0xA0_1FF8, self.far(0xA0_1FF8) | 1);
            }
            self.h.w32(FH_INT, COPIED);
            self.h.w32(INT, INT_COPIED);
            self.came.set(self.came.get() & !C_COPIED);
            fence(Ordering::SeqCst);
            self.h.w32(0x1E20, 0);
            self.h.w32(0x19C8, to);
            // Below 4 GiB, all of it.
            self.h.w32(0x1948, (p.from + at as u64) as u32);
            self.h.w32(0x194C, n);
            self.h.w32(0x1E28, 1 << 20 | 1 << 12 | 3);
            self.h.w32(0x1E20, 1 << 31 | 1 << 20);
            // OpenBSD waits for the second, which `hear` may have seen first.
            let done = || self.h.r32(FH_INT) & COPIED != 0 || self.h.r32(INT) & INT_COPIED != 0 || self.came.get() & C_COPIED != 0;
            if !self.h.until(3000, done) && !self.wait(1000, done).await? {
                return Err(Stop::Fault("it does not take its program"));
            }
            if further {
                self.set_far(0xA0_1FF8, self.far(0xA0_1FF8) & !1);
            }
            at += n;
        }
        Ok(())
    }

    /// The part that chooses what is sent next: it knows the commands' queue
    /// from here, the others from the program.
    fn schedule(&self, chip: &Chip) {
        let base = self.far(0xA0_2C00);
        self.h.w32(0x410, base.wrapping_add(0x600));
        for _ in 0..0x208 / 4 {
            self.h.w32(0x418, 0);
        }
        self.set_far(0xA0_2C08, (self.at(TABLES) >> 10) as u32);
        self.set_far(0xA0_2E44, 0);
        self.h.w32(WRITE_AT, 0);
        self.set_far(0xA0_2D0C, 1 << 19);
        self.set_far(0xA0_2E48, self.far(0xA0_2E48) & !1);
        self.set_far(0xA0_2C68, 0);
        self.h.w32(0x410, base.wrapping_add(0x600));
        self.h.w32(0x418, 0);
        self.h.w32(0x418, 64 | 64 << 16);
        // On, of the commands' kind.
        self.set_far(0xA0_2D0C, 0x17F_0000 | 1 << 4 | 1 << 3 | 7);
        self.set_far(0xA0_2E54, self.far(0xA0_2E54) | 1);
        self.set_far(SHARES, 0xFF);
        for channel in 0..8 {
            self.h.w32(0x1D00 + 0x20 * channel, 1 << 31 | 8);
        }
        self.set(0x1E98, 2);
        if chip.old == 7 {
            self.set_far(LINK, self.far(LINK) & !0x800);
        }
    }

    /// The part of the program that stays in the PC's memory.
    async fn pages_to_fetch(&self, image: &Image, run: usize) -> Did {
        let parts = &image.parts[run];
        if run == 0 || image.fetched == 0 {
            return Ok(());
        }
        let rest = parts.iter().position(|p| p.to == 0xAAAA_BBBB).and_then(|i| parts.get(i + 1..i + 3));
        let Some([first, rest]) = rest else { return Err(DAMAGED) };
        let pages = rest.len / PAGE as u32;
        let blocks = pages.div_ceil(8);
        if rest.len != image.fetched || rest.len % PAGE as u32 != 0 || !(1..33).contains(&blocks) || first.len > PAGE as u32 {
            return Err(DAMAGED);
        }
        let mut b = Body::new();
        b.words(&[0x300 | pages - 8 * (blocks - 1), 15, blocks, (first.from >> 12) as u32]);
        for i in 0..32 {
            b.words(&[if i < blocks { (rest.from >> 12) as u32 + 8 * i } else { 0 }]);
        }
        self.ask(FETCH, b.get()).await
    }

    /// The first run: who the card is, and how its radio is today.
    pub(super) async fn learn(&self, chip: &Chip, image: &Image) -> Did {
        let kept = self.room(1, LEARNT * PAGE)?;
        for i in 0..LEARNT {
            clear(kept + i * PAGE, 4);
        }
        if chip.old == 7 {
            self.ask(BLUETOOTH, Body::new().words(&[3, 0x10]).get()).await?;
        }
        self.remember(chip, image).await?;
        self.buffers(false).await?;
        self.ask(ANTENNAS, &(self.antennas.get().0 as u32).to_le_bytes()).await?;
        self.radio_text(chip, image, image.measuring).await?;
        if !self.come(C_INIT, 2 * PATIENCE).await? || self.came.get() & C_LEARNT == 0 {
            return Err(Stop::Fault("it does not measure its radio"));
        }
        self.check()
    }

    async fn radio_text(&self, chip: &Chip, image: &Image, calibration: (u32, u32)) -> Did {
        // One of them has its clock from the PC's chipset.
        let radio = image.radio | if self.id == 0x31DC && chip.old == 9 { 1 << 31 } else { 0 };
        self.ask(PHY_CONFIG, Body::new().words(&[radio, calibration.0, calibration.1]).get()).await
    }

    /// Bytes `at` of a part of the card's own memory; false if it has none.
    async fn own(&self, part: u16, at: usize, to: &mut [u8]) -> Did<bool> {
        let piece = at / 2048 * 2048;
        self.ask(MEMORY, Body::new().half(&[0, part, piece as u16, 2048]).get()).await?;
        let a = self.answer.borrow();
        let a = &a.0[..a.1];
        let good = le16(a, 0) == Some(piece as u16) && le16(a, 6) == Some(0);
        let len = le16(a, 2).unwrap_or(0) as usize;
        let from = a.get(8..).and_then(|a| a.get(..len)).and_then(|a| a.get(at - piece..at - piece + to.len()));
        Ok(from.filter(|_| good).map(|f| to.copy_from_slice(f)).is_some())
    }

    async fn remember(&self, chip: &Chip, image: &Image) -> Did {
        const NONE: Stop = Stop::Fault("its memory is not as it should be");
        let (mut mac, mut kinds, mut flags) = ([0; 6], [0; 4], [0; 102]);
        let mut own = [0xF; 2];
        let there = if chip.old == 7 {
            let place = if self.id == 0x24FB { (8, 0) } else { (1, 64) };
            self.own(0, 42, &mut mac).await?
                && self.own(1, 4, &mut kinds[..2]).await?
                && self.own(place.0, place.1, &mut flags[..78]).await?
        } else {
            let mut radio = [0; 4];
            let there = self.own(12, 0, &mut radio).await? && self.own(12, 4, &mut kinds).await? && self.own(3, 0, &mut flags).await?;
            own = [radio[3] & 0xF, radio[3] >> 4];
            there
        };
        if !there {
            return Err(NONE);
        }
        let mut regions = image.regions;
        if chip.old == 7 {
            for pair in mac.as_chunks_mut::<2>().0 {
                pair.swap(0, 1);
            }
        } else {
            // What the PC's maker chose goes before what the card came with.
            if !self.own(11, 2, &mut mac).await? || !good_mac(&mac) {
                let (a, b) = (self.far(0xA0_3080).to_be_bytes(), self.far(0xA0_3084).to_be_bytes());
                mac = [a[0], a[1], a[2], a[3], b[2], b[3]];
            }
            if chip.old == 8 {
                let (mut version, mut law) = ([0; 2], [0; 2]);
                self.own(1, 0, &mut version).await?;
                let at = if u16::from_le_bytes(version) < 0xE39 { 0x4C7 } else { 0x507 };
                self.own(3, 2 * at, &mut law).await?;
                regions &= law[0] & 7 != 0;
            }
        }
        if !good_mac(&mac) {
            return Err(Stop::Fault("its address is not one"));
        }
        self.mac.set(mac);
        self.lawful.set(regions);
        self.told_antennas(image.radio, (own[0], own[1]));
        self.five.set(kinds[0] & 2 != 0);
        self.ac.set(kinds[0] & 1 << 3 != 0);
        // `IWM_NVM_SKU_CAP_MIMO_DISABLE`.
        self.lone.set(kinds[0] & 1 << 5 != 0);
        self.map_old(|i| le16(&flags, 2 * i).unwrap_or(0), if chip.old == 7 { 39 } else { 51 });
        Ok(())
    }

    /// The flags of `n` channels, in the card's order.
    fn map_old(&self, flags: impl Fn(usize) -> u16, n: usize) {
        let (mut there, mut asks, mut wide) = (0u64, 0u64, (0u64, 0u64));
        for i in 0..n.min(CHANNELS.len()) {
            // The first ones know 68 to 96 and 169 on neither.
            let to = if n == 39 && i >= 22 { i + 8 } else { i };
            let f = flags(i);
            there |= ((f & 1) as u64) << to;
            asks |= ((f >> 3 & f & 1) as u64) << to;
            wide.0 |= ((f >> 9 & 1) as u64) << to;
            wide.1 |= ((f >> 9 & f >> 10 & 1) as u64) << to;
        }
        let bands = if self.five.get() { !0 } else { (1 << 14) - 1 };
        self.channels.set((there & bands, asks & bands));
        self.wide.set(wide);
    }

    /// What the first run learnt: kept as the second one wants it.
    pub(super) fn learnt(&self, b: &[u8]) {
        let (Some(kind), Some(len)) = (le16(b, 0), le16(b, 2)) else { return };
        let group = le16(b, 4).filter(|g| *g < 9).map(|g| g as u64);
        let place = match (kind, group) {
            (1, _) => 0,
            (2, _) => 1,
            (4, Some(g)) => 2 + g,
            (5, Some(g)) => 11 + g,
            _ => return,
        };
        let (kept, pages) = self.room[1].get();
        let len = 4 + len as usize;
        if pages >= LEARNT && len <= b.len() && len <= PAGE as usize - 8 {
            put(kept + place * PAGE, &b[..len]);
            self.came.set(self.came.get() | C_LEARNT);
        }
    }

    /// The second run: tells the card how to work.
    pub(super) async fn settle_old(&self, chip: &Chip, image: &Image) -> Did {
        let (send, hear) = self.antennas.get();
        self.ask(ANTENNAS, &(send as u32).to_le_bytes()).await?;
        let kept = self.room[1].get().0;
        for i in 0..LEARNT {
            // SAFETY: pages of the driver's own, which nothing writes to now.
            let b = unsafe { core::slice::from_raw_parts((kept + i * PAGE) as *const u8, PAGE as usize - 8) };
            let len = 4 + le16(b, 2).unwrap_or(0) as usize;
            if len > 4 && len <= b.len() {
                self.ask(PHY_DB, &b[..len]).await?;
            }
        }
        self.radio_text(chip, image, image.calibration).await?;
        self.ask(BLUETOOTH, Body::new().words(&[3, 0x10]).get()).await?;
        if chip.old == 9 {
            self.ask(SOC, Body::new().words(&[!chip.soc.inside as u32, chip.soc.clock]).get()).await?;
        }
        // Commands go through queue 0.
        self.ask(ALL_QUEUES, &[0; 4]).await?;
        self.queue_on(ASKER, ASKS_QUEUE, 5, 8).await?;
        let mut b = Body::new();
        b.put(&[0, 0, 0xFF, 0xFF]).words(&[4]).zeros(8).put(&[ASKER]).zeros(18).put(&[if chip.old == 7 { 0 } else { 4 }]).zeros(4).words(&[1 << ASKS_QUEUE, 0]);
        self.must(STATION, &b.get()[..self.station_len()], 1).await?;
        self.phy_old(ADD, 1, 1, 20).await?;
        if chip.old == 7 {
            self.ask(COOL, &[0; 4]).await?;
        }
        if self.h.ltr() {
            self.ask(LTR, Body::new().words(&[1]).zeros(28).get()).await?;
        }
        if image.heat {
            self.ask(HEAT, &[0; 20]).await?;
        }
        self.ask(POWER, &[0; 4]).await?;
        if self.lawful.get() {
            self.ask(COUNTRY, Body::new().put(b"ZZ").put(&[0x10]).zeros(25).get()).await?;
            let n = self.word(12).unwrap_or(0) as usize;
            if (14..=CHANNELS.len()).contains(&n) {
                self.map_old(|i| self.word(16 + 4 * i).unwrap_or(0) as u16, n);
            }
        }
        if chip.old != 7 {
            let mut b = Body::new();
            let there = self.channels.get().0;
            let list = (0..CHANNELS.len()).filter(|i| there >> i & 1 != 0);
            b.words(&[0x2_EF09 | (there.count_ones()) << 26, send as u32, hear as u32, 0xFFF_0FFF, 0, 0]);
            b.put(&[10, 110, 44, 90]).put(&self.mac.get()).put(&[ASKER, 0]);
            for i in list {
                b.put(&[CHANNELS[i]]);
            }
            b.len = 36 + 52;
            self.ask(id(1, SCAN_CONFIG), b.get()).await?;
        }
        self.queue_on(0, FRAMES_QUEUE, ORDINARY, 0).await?;
        self.queue.set(FRAMES_QUEUE);
        self.ask(BEACONS, &[0; 44]).await?;
        // shortcut: the first ones stay awake for good, as their registers
        // must be held for each command; let go of them when power matters.
        if chip.old != 7 {
            self.reach(false);
        }
        self.told_ready()
    }

    async fn queue_on(&self, station: u8, queue: u8, kind: u8, tid: u8) -> Did {
        self.h.w32(WRITE_AT, (queue as u32) << 8);
        self.ask(QUEUE_ON, &[0, station, tid, queue, 1, 0, kind, 64, 0, 0, 0, 0]).await
    }

    /// The bytes of the message about a station.
    pub(super) fn station_len(&self) -> usize {
        if self.old() == 7 { 44 } else { 48 }
    }

    /// The channel the card is on, and how wide it is (MHz).
    pub(super) async fn phy_old(&self, action: u32, channel: u8, streams: usize, wide: u8) -> Did {
        let (send, hear) = self.antennas.get();
        let low = (channel <= LAST_2GHZ) as u8;
        let mut b = Body::new();
        b.words(&[0, action, 0, 0]);
        if self.old() == 9 {
            b.words(&[channel as u32]).put(&[low, 0, 0, 0]);
        } else {
            // Where the channel lies in the wide one: below its middle, next
            // to it or further away, or above.
            let place = match channel as i32 - frame::middle(channel, wide).filter(|_| wide > 20).unwrap_or(channel) as i32 {
                -6 => 1,
                2 => 4,
                6 => 5,
                _ => 0,
            };
            b.put(&[low, channel, wide / 40, place]);
        }
        b.words(&[send as u32, (hear as u32) << 1 | (streams as u32) << 10 | (streams as u32) << 12, 0, 0]);
        self.ask(PHY, b.get()).await
    }

    /// The access point's share of the card's time: all of it, or none. The
    /// 9000s see to that themselves.
    pub(super) async fn share(&self, on: bool) -> Did {
        let long = match self.old() {
            7 => 3,
            8 => 4,
            _ => return Ok(()),
        };
        let mut b = Body::new();
        for i in 0..4 {
            b.words(&[if i == 0 { 0 } else { !0 }, if on && i == 0 { 128 } else { 0 }, 0, 0][..long]);
        }
        self.ask(SHARE, b.get()).await
    }

    /// The card stays on the access point's channel for this long, or goes.
    pub(super) async fn event(&self, action: u32, time: u32) -> Did {
        let mut b = Body::new();
        if action == ADD {
            b.words(&[0, action, 0, 0, 500, 0, 1, time]).put(&[1, 0]).half(&[0x803]);
        } else {
            b.words(&[0, action, self.event.get()]).zeros(24);
        }
        self.ask(EVENT, b.get()).await?;
        // `message` kept its number; it refuses a second one while the first
        // still waits.
        if action != ADD {
            self.event.set(0);
        }
        self.check()
    }

    /// The speeds to try for the access point, the best first; the card goes
    /// down the list by itself, and `went` moves its start.
    pub(super) async fn speeds(&self, j: &Joined) -> Did {
        let low = j.channel <= LAST_2GHZ;
        let ant = self.antenna();
        let mut list = [0u32; 20];
        let mut n = 0;
        let mut add = |v: u32| {
            list[n] = v | ant << 14;
            n += 1;
        };
        if j.peer.ht {
            (0..8).rev().for_each(|mcs| add(1 << 8 | mcs));
        }
        let known = rates(&j.peer, low);
        for i in (0..12).rev().filter(|i| known >> i & 1 != 0 && (!j.peer.ht || *i <= 4)) {
            add([0x20A, 0x214, 0x237, 0x26E, 13, 15, 5, 7, 9, 11, 1, 3][i]);
        }
        if !j.peer.ht && known == 0 {
            add(if low { 0x20A } else { 13 });
        }
        let from = (self.pace.get().0 as usize).min(n - 1);
        self.pace.set((from as u8, 0, self.pace.get().2));
        self.paced.set(from as u8);
        let mut b = Body::new();
        b.zeros(6).put(&[ant as u8, 3]).zeros(4).half(&[4000]).put(&[3, 63]).zeros(4);
        for i in 0..16 {
            b.words(&[list[(from + i).min(n - 1)]]);
        }
        self.ask(SPEEDS, b.zeros(4).get()).await
    }

    /// The bit of the antenna for single streams.
    pub(super) fn antenna(&self) -> u32 {
        let send = self.antennas.get().0;
        if self.old() == 9 && send & 2 != 0 { 2 } else { 1 << send.trailing_zeros() }
    }

    /// How a frame went: a slower start after two that needed more tries, a
    /// faster one after a while without any, longer each time that was wrong.
    pub(super) fn went(&self, b: &[u8]) {
        let (Some(again), Some(status)) = (b.get(3), b.get(36)) else { return };
        let (from, good, need) = self.pace.get();
        self.pace.set(if *again > 1 || !matches!(status, 1 | 2) {
            // Just after a step up: that one was too much.
            (from.saturating_add(1).min(15), 0, if good >= TRIAL { need.saturating_mul(2).clamp(20, 160) } else { 10 })
        } else if good == TRIAL + 3 {
            (from, 0, need)
        } else if good < TRIAL && good >= need.max(10) {
            (from.saturating_sub(1), if from != 0 { TRIAL } else { 0 }, need)
        } else {
            (from, good + 1, need)
        });
    }

    /// The card's answer to a frame of its own accord, for these: first the
    /// signal, then the frame.
    pub(super) fn signal(&self, b: &[u8]) {
        let (Some(clock), Some(e)) = (le32(b, 4), b.get(28..31)) else { return };
        let best = e.iter().filter(|e| **e != 0).min().map_or(-100, |e| -(*e.min(&127) as i8));
        self.last_heard.set((best, b[22], clock));
        self.last_speed.set(le32(b, 56).unwrap_or(0));
    }

    /// Where the card listens next, as these want it asked for: the bytes of
    /// the text.
    pub(super) fn scan_old(&self, channel: u8, b: &mut [u8; SCAN_LEN]) -> (u16, usize) {
        let a = self.asked.borrow();
        let (old, low) = (self.old(), channel <= LAST_2GHZ);
        let names = &a.names[..a.n];
        let known = names.iter().any(|n| n.0 != 0);
        let ask = (1u32 << a.n) - 1;
        let away = if self.joined.get().is_some() { 120u32 } else { 0 };
        let mut at = 0;
        let mut put = |v: &[u8]| {
            b[at..at + v.len()].copy_from_slice(v);
            at += v.len();
        };
        // One question without a name, one with, several, or none.
        let kind = |silent, named| match a.n {
            0 => silent,
            1 if known => named,
            _ => 0,
        };
        let ssids = |put: &mut dyn FnMut(&[u8])| {
            for i in 0..20 {
                let n = names.get(i).copied();
                put(&[if n.is_some() { frame::E_SSID } else { 0 }, n.map_or(0, |n| n.0)]);
                put(&n.map_or([0; 32], |n| n.1));
            }
        };
        if old == 7 {
            let (send, hear) = self.antennas.get();
            let hear = hear as u16;
            put(&[0, 0, 0, 0, 1, 10, 110, 44, 90, 0]);
            put(&(1 | hear << 1 | hear << 4 | hear << 7).to_le_bytes());
            for v in [0x89 | kind(2, 4), away, away, low as u32, 1 << 2 | 1 << 6] {
                put(&v.to_le_bytes());
            }
            for _ in 0..2 {
                put(&0x3000u32.to_le_bytes());
                put(&(13 | (1u32 << send.trailing_zeros()) << 14).to_le_bytes());
                put(&[ASKER, 0, 0, 0]);
            }
            ssids(&mut put);
            put(&[2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
            put(&[0, 0, 1, 1, 0, 0, 0, 0]);
            put(&[0, 0, 1, 0, 0, 0, 1, 0]);
            put(&(1 << 28 | ask << 1).to_le_bytes());
            put(&[channel, 0, 1, 0, 0, 0, 0, 0]);
            put(&[0; 39 * 12]);
        } else {
            put(&[0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0]);
            put(&(0x2024 | kind(8, 0x10) as u16).to_le_bytes());
            put(&[0, 0]);
            put(if old == 9 { &[10, 0, 0, 2, 10, 2] } else { &[10, 110, 44, 2, 10, 0] });
            put(&(if away != 0 { 100u16 } else { 300 }).to_le_bytes());
            for v in [away, 0, away, 0, 2] {
                put(&v.to_le_bytes());
            }
            if old == 9 {
                put(&[110, 0, 0, 0]);
            }
            put(&[0, 1, 0, 0]);
            put(&ask.to_le_bytes());
            put(&[channel, 1, 0, 0]);
            put(&[0; 51 * 8]);
            put(&[0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
        // The question: a head with no name, and the rest of the station's.
        let len = a.len as u16;
        for v in [[0, 26], [26, if low { len } else { 0 }], [26, if low { 0 } else { len }], [26 + len, 0]] {
            put(&u16::to_le_bytes(v[0]));
            put(&u16::to_le_bytes(v[1]));
        }
        let mut q = [0; 512];
        let mut w = frame::Writer::new(&mut q, frame::PROBE_REQUEST, 0, &[0xFF; 6], &self.mac.get(), &[0xFF; 6], 0);
        w.element(frame::E_SSID, &[]).put(&a.more[..a.len]);
        put(&q);
        if old != 7 {
            ssids(&mut put);
        }
        (if old == 7 { OLD_SCAN } else { id(1, SCAN) }, at)
    }

    /// What goes before a frame for these: the bytes of the text.
    pub(super) fn before_old(&self, b: &mut Body, at: u64, f: &[u8], h: &Head, slow: bool, rate: u32) {
        let alone = is_group(&h.to);
        let pad = h.len % 4 != 0;
        let flags = (!alone as u32) << 3 | (!slow as u32) << 4 | 1 << 12 | (h.qos.is_none() as u32) << 13 | (pad as u32) << 20;
        b.half(&[f.len() as u16, (pad as u16) << 13]).words(&[flags, 0, rate]).zeros(24);
        b.words(&[!0, (at + 12) as u32]);
        // How often it tries, and how long the other end may sleep.
        b.put(&[0, 3, if slow { 3 } else { 7 }, if h.is_data() { 0 } else { 8 }]).half(&[if h.is_data() { 0 } else { 3 }, 0]);
    }

    /// The length of what is in a queue's descriptor, for the scheduler.
    pub(super) fn length_old(&self, queue: u8, i: u16, len: usize) {
        let at = self.at(TABLES) + queue as u64 * TABLE;
        let n = ((len + 8).div_ceil(4) as u16).to_le_bytes();
        put(at + 2 * i as u64, &n);
        if i < 64 {
            put(at + 512 + 2 * i as u64, &n);
        }
    }

    /// Nothing is sent or received any more.
    pub(super) fn silence(&self, chip: &Chip) {
        self.set_far(SHARES, 0);
        for channel in 0..8 {
            self.h.w32(0x1D00 + 0x20 * channel, 0);
            self.bits(0x1EB0, 1 << (16 + channel), 4000);
        }
        if chip.old != 9 {
            self.h.w32(0x1C00, 0);
            self.bits(0x1C44, 1 << 24, 10_000);
        }
        if chip.old == 7 {
            self.set_far(0x3008, 0x200);
        }
    }

    /// What the clock of the first ones wants besides.
    pub(super) fn power_old(&self, chip: &Chip) {
        if chip.old != 7 || !self.reach(true) {
            return;
        }
        if chip.first {
            // Read twice before it is changed, and after.
            for _ in 0..2 {
                self.far(CLOCK);
            }
            self.set_far(CLOCK, self.far(CLOCK) | 8);
            for _ in 0..2 {
                self.far(CLOCK);
            }
        }
        self.set_far(0x3004, 0x200);
        self.h.delay(20);
        self.set_far(LINK, self.far(LINK) | 0x800);
        self.set_far(0x301C, 1 << 28);
    }
}

const ADD: u32 = 1;
