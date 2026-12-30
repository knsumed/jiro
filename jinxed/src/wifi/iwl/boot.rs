//! From a card without power to one whose program runs and knows its
//! channels, and back.

use super::file::Image;
use super::*;

/// What a command tells the card about the PC around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Soc {
    /// A part of the PC's chipset, not a whole card.
    pub(super) inside: bool,
    /// How long the PC may take to answer, as the command has it.
    late: u32,
    /// How long the clock takes to start, and whether that is waited for.
    pub(super) clock: u32,
    slow: bool,
}

const ALONE: Soc = Soc { inside: false, late: 0, clock: 0, slow: false };
const INSIDE: Soc = Soc { inside: true, late: 1, clock: 500, slow: false };
const SLOW: Soc = Soc { inside: true, late: 2, clock: 12_000, slow: true };

/// The name of the card with this PCI number of Intel's, if it is one of
/// these.
pub fn name(id: u16) -> Option<&'static str> {
    Some(match id {
        0x08B1 | 0x08B2 => "Wireless-AC 7260",
        0x08B3 | 0x08B4 => "Wireless-AC 3160",
        0x095A | 0x095B => "Wireless-AC 7265",
        0x3165 | 0x3166 => "Wireless-AC 3165",
        0x24FB => "Wireless-AC 3168",
        0x24F3 | 0x24F4 => "Wireless-AC 8260",
        0x24FD => "Wireless-AC 8265",
        0x2526 => "Wireless-AC 9260",
        0x9DF0 | 0xA370 | 0x31DC => "Wireless-AC 9560",
        0x2723 => "Wi-Fi 6 AX200",
        0x02F0 | 0x06F0 | 0xA0F0 | 0x34F0 | 0x3DF0 | 0x4DF0 | 0x43F0 => "Wi-Fi 6 AX201",
        0x2725 => "Wi-Fi 6E AX210",
        0x2726 | 0x51F0 | 0x51F1 | 0x54F0 | 0x7A70 | 0x7AF0 | 0x7F70 => "Wi-Fi 6E AX211",
        _ => return None,
    })
}

/// What is behind PCI number `id`, by the numbers of the chip and its radio.
pub fn chip(id: u16, rev: u32, rf: u32) -> Option<Chip> {
    let before = match id {
        0x08B1 | 0x08B2 => Some((7, "iwlwifi-7260-17.ucode")),
        0x08B3 | 0x08B4 => Some((7, "iwlwifi-3160-17.ucode")),
        // Its last kind has a program of its own.
        0x095A | 0x095B if rev & 0xFFF0 != 0x210 => Some((7, "iwlwifi-7265-17.ucode")),
        0x095A | 0x095B | 0x3165 | 0x3166 => Some((7, "iwlwifi-7265D-29.ucode")),
        0x24FB => Some((7, "iwlwifi-3168-29.ucode")),
        0x24F3 | 0x24F4 => Some((8, "iwlwifi-8000C-36.ucode")),
        0x24FD => Some((8, "iwlwifi-8265-36.ucode")),
        0x2526 => Some((9, "iwlwifi-9260-th-b0-jf-b0-46.ucode")),
        0x9DF0 | 0xA370 | 0x31DC => Some((9, "iwlwifi-9000-pu-b0-jf-b0-46.ucode")),
        _ => None,
    };
    if let Some((old, program)) = before {
        let soc = Soc { inside: old == 9 && id != 0x2526, clock: if id == 0x31DC { 670 } else if id == 0x2526 { 0 } else { 650 }, ..ALONE };
        return Some(Chip { third: false, old, first: id >> 4 == 0x08B, program, pnvm: "", soc, turns: false, rev, rf });
    }
    // The radio: 9461 to 9560, those of Wi-Fi 6, and of 6E.
    let old = matches!(rf >> 12 & 0xFFF, 0x105 | 0x108);
    let six = matches!(rf >> 12 & 0xFFF, 0x10A | 0x10C);
    let (third, program, pnvm) = match rev >> 4 & 0xFFFF {
        _ if id == 0x2723 => (false, "iwlwifi-cc-a0-77.ucode", ""),
        0x33 if old && rev & 0xC == 8 => (false, "iwlwifi-Qu-c0-jf-b0-77.ucode", ""),
        0x33 if old => (false, "iwlwifi-Qu-b0-jf-b0-77.ucode", ""),
        0x33 if rev & 0xC == 8 => (false, "iwlwifi-Qu-c0-hr-b0-77.ucode", ""),
        0x33 => (false, "iwlwifi-Qu-b0-hr-b0-77.ucode", ""),
        0x35 if old => (false, "iwlwifi-QuZ-a0-jf-b0-77.ucode", ""),
        0x35 => (false, "iwlwifi-QuZ-a0-hr-b0-77.ucode", ""),
        0x37 | 0x43 if old => (true, "iwlwifi-so-a0-jf-b0-77.ucode", ""),
        0x37 | 0x43 if six => (true, "iwlwifi-so-a0-hr-b0-77.ucode", ""),
        // With two radios (AX411).
        0x37 | 0x43 if rf >> 28 & 1 != 0 => (true, "iwlwifi-so-a0-gf4-a0-77.ucode", "iwlwifi-so-a0-gf4-a0.pnvm"),
        0x37 | 0x43 => (true, "iwlwifi-so-a0-gf-a0-77.ucode", "iwlwifi-so-a0-gf-a0.pnvm"),
        0x42 => (true, "iwlwifi-ty-a0-gf-a0-77.ucode", "iwlwifi-ty-a0-gf-a0.pnvm"),
        _ => return None,
    };
    let soc = match id {
        0x34F0 | 0x3DF0 | 0x4DF0 => Soc { late: 3, clock: 1820, ..INSIDE },
        0x43F0 | 0x51F1 | 0x7A70 => SLOW,
        _ if rf >> 28 & 1 != 0 && third && !old && !six => Soc { clock: 12_000, ..ALONE },
        _ if third || id == 0x2723 => ALONE,
        _ => INSIDE,
    };
    Some(Chip { third, old: 0, first: false, program, pnvm, soc, turns: rev >> 4 & 0xFFFF == 0x33 && rf >> 12 & 0xFFF == 0x10C, rev, rf })
}

/// About 250 microseconds, for reads and writes: how long the card may wait
/// for the PC while it starts.
const LATE: u32 = 0x88FA_88FA;

/// Everything the driver looks at: frames both ways, errors, the switch, and
/// that the program runs.
const INTERRUPTS: u32 = 0xAA00_008B;

const POWER_CONFIG: u32 = 0xA0_3458;
const KEPT_ON: u32 = 0xA0_3440;
const START: u32 = 0xA0_5C44;
const CHICK: u32 = 0xA0_5C00;
const DOORBELL: u32 = 0xA0_5C04;

pub(super) fn good_mac(m: &Mac) -> bool {
    *m != [0; 6] && !is_group(m) && *m != [2, 0xCC, 0xAA, 0xFF, 0xEE, 0]
}

impl<H: Host> Card<H> {
    pub(super) fn set(&self, at: u64, bits: u32) {
        self.h.w32(at, self.h.r32(at) | bits);
    }

    fn unset(&self, at: u64, bits: u32) {
        self.h.w32(at, self.h.r32(at) & !bits);
    }

    /// Whether these bits come, `us` microseconds at most.
    pub(super) fn bits(&self, at: u64, bits: u32, us: u32) -> bool {
        self.h.until(us, || self.h.r32(at) & bits == bits)
    }

    /// The registers behind the others: the card is kept awake for them.
    pub(super) fn reach(&self, on: bool) -> bool {
        if !on {
            self.unset(GP, GP_ACCESS);
            return true;
        }
        self.set(GP, GP_ACCESS);
        self.h.delay(2);
        self.h.until(150_000, || self.h.r32(GP) & (GP_AWAKE | GP_ASLEEP) == GP_AWAKE)
    }

    fn mask(&self) -> u32 {
        if self.third() { 0xFF_FFFF } else { 0xF_FFFF }
    }

    fn third(&self) -> bool {
        self.chip.get().is_some_and(|c| c.third)
    }

    pub(super) fn far(&self, at: u32) -> u32 {
        self.h.w32(0x448, at & self.mask() | 3 << 24);
        self.h.r32(0x450)
    }

    pub(super) fn set_far(&self, at: u32, v: u32) {
        self.h.w32(0x444, at & self.mask() | 3 << 24);
        self.h.w32(0x44C, v);
    }

    /// Those of the part that runs the upper half of the program, elsewhere
    /// since the AX210.
    fn upper(&self, at: u32) -> u32 {
        at + if self.third() { 0x30_0000 } else { 0 }
    }

    /// The PC's management engine lets the card go.
    async fn ours(&self) -> Did {
        let ready = || {
            self.set(IF_CONFIG, 1 << 22);
            self.bits(IF_CONFIG, 1 << 22, 50) && {
                self.set(0x088, 0x20);
                true
            }
        };
        if ready() {
            return Ok(());
        }
        self.set(0x250, 1 << 31);
        self.h.delay(1000);
        for _ in 0..10 {
            self.set(IF_CONFIG, 1 << 27);
            // Not `wait`: the address is asked for even if Wi-Fi is off.
            for _ in 0..16 {
                if ready() {
                    return Ok(());
                }
                rest().await;
            }
        }
        Err(Stop::Fault("the PC does not let go of the card"))
    }

    fn reset(&self) {
        self.set(RESET, 1 << 7);
        self.h.delay(5000);
    }

    /// The card's clock.
    pub(super) fn power(&self) -> Did {
        let old = self.chip.get().filter(|c| c.old != 0);
        self.set(0x100, 1 << 23 | if self.old() == 7 { 1 << 29 } else { 0 });
        self.set(0x240, 0xFFFF_0000);
        self.set(IF_CONFIG, 1 << 19);
        self.set(0x03C, 2);
        self.set(GP, 1 << 2);
        if !self.bits(GP, GP_AWAKE, 25_000) {
            return Err(Stop::Fault("its clock does not start"));
        }
        if let Some(chip) = old {
            self.power_old(&chip);
        }
        Ok(())
    }

    fn deaf(&self) {
        self.h.w32(INT_MASK, 0);
        self.h.w32(INT, !0);
        self.h.w32(FH_INT, !0);
    }

    /// The card off, from whatever state it is in.
    pub(super) fn halt(&self) {
        self.awake.set(false);
        self.deaf();
        if self.h.r32(GP) != !0 {
            if self.h.r32(GP) & GP_AWAKE != 0 && self.reach(true) {
                let old = self.chip.get().filter(|c| c.old != 0);
                if let Some(chip) = old {
                    self.silence(&chip);
                }
                let (config, status) = if self.third() { (0xA0_7880, 0xA0_7824) } else { (0xA0_9820, 0xA0_9808) };
                if !matches!(self.old(), 7 | 8) {
                    self.set_far(self.upper(config), 0);
                    self.h.until(10_000, || self.far(self.upper(status)) >> 31 != 0);
                }
            }
            self.reach(false);
            self.set(0x250, 1 << 31);
            self.set(IF_CONFIG, 1 << 27 | 1 << 28);
            self.h.delay(1000);
            self.unset(0x250, 1 << 31);
            self.h.delay(5000);
            self.set(RESET, 1 << 9);
            self.bits(RESET, 1 << 8, 100);
            self.unset(GP, 1 << 2);
            self.reset();
            self.deaf();
        }
        // Nothing of the memory is the card's any more.
        self.h.master(false);
        self.answered.set(true);
        self.joined.set(None);
        self.blocks.iter().for_each(|l| l.set(Blocks { want: None, have: None, asked: 0, told: 0 }));
        self.queue.set(0);
        self.have.set(None);
        self.goal.set(None);
        self.left.set(false);
        self.guarded.set(false);
        self.event.set(0);
        self.tally.set(Tally::NONE);
    }

    /// The card from nothing until it is not wanted any more, or fails.
    pub(super) async fn life(&self) -> Did {
        self.first().await?;
        self.check()?;
        let Some(chip) = self.chip.get() else { return Err(Stop::Unknown) };
        let image;
        if chip.old != 0 {
            image = self.load_old(&chip).await?;
            self.begin_old(&chip, &image, 0).await?;
            self.learn(&chip, &image).await?;
            self.halt();
            self.raise(&chip).await?;
            self.begin_old(&chip, &image, 1).await?;
            self.settle_old(&chip, &image).await?;
        } else {
            image = self.load(&chip).await?;
            self.begin(&chip, &image).await?;
            if chip.third {
                self.pnvm(&chip).await?;
            }
            self.settle(&chip, &image).await?;
        }
        self.state.set(State::Works);
        self.lives.set(self.lives.get() + 1);
        self.work(&image).await
    }

    /// Who it is: this needs no program.
    async fn first(&self) -> Did {
        if self.h.r32(HW_REV) == !0 {
            return Err(Stop::Fault("it does not answer"));
        }
        if self.mem.get() == 0 {
            self.mem.set(self.h.pages(PAGES).ok_or(Stop::Fault("no memory"))?);
        }
        let rev = self.h.r32(HW_REV);
        // The first ones have it in the other order.
        let rev = if chip(self.id, rev, 0).is_some_and(|c| c.old == 7) { rev & 0xFFFF } else { rev & 0xFFF0 | (rev << 2 & 0xC) };
        let rf = self.h.r32(RF_ID);
        if self.chip.get().is_none() {
            self.h.say(format_args!("{}, chip {:x}, radio {:x}", name(self.id).unwrap_or("?"), rev, rf));
        }
        self.chip.set(chip(self.id, rev, rf));
        let Some(chip) = self.chip.get() else {
            self.h.say(format_args!("a chip or a radio there is no driver for"));
            return Err(Stop::Unknown);
        };
        self.raise(&chip).await?;
        if chip.old >= 8 {
            // The third step of a chip says so elsewhere.
            self.set_far(0xA0_3030, self.far(0xA0_3030) | 1 << 31);
            if self.far(0xA2_00B0) >> 24 & 0xF == 3 {
                self.chip.set(Some(Chip { rev: chip.rev & !0xC | 2 << 2, ..chip }));
            }
        }
        if chip.old != 0 {
            // Its address is known once its program ran.
            self.reach(false);
            return Ok(());
        }
        // What the PC's maker chose goes before what the card came with.
        let mac = [0x388, 0x380].into_iter().map(|at| {
            let (a, b) = (self.h.r32(at).to_be_bytes(), self.h.r32(at + 4).to_be_bytes());
            [a[0], a[1], a[2], a[3], b[2], b[3]]
        });
        let mac = mac.into_iter().find(good_mac);
        self.reach(false);
        self.mac.set(mac.ok_or(Stop::Fault("its address is not one"))?);
        Ok(())
    }

    /// From whatever state it is in to one with a clock, and nothing else.
    async fn raise(&self, chip: &Chip) -> Did {
        self.ours().await?;
        if !chip.third && matches!(chip.old, 0 | 9) {
            let kept = self.far(KEPT_ON);
            if kept != 0xA5A5_A5A0 && kept & 1 << 12 != 0 {
                if self.far(if chip.old == 9 { 0xA0_4CE0 } else { 0xA0_4D00 }) & 1 << 12 != 0 {
                    return Err(Stop::Fault("it keeps its state through resets"));
                }
                self.set_far(KEPT_ON, kept & !(1 << 12));
            }
        }
        self.reset();
        if !chip.third && chip.old == 0 && chip.soc.inside {
            self.set(GP, 1 << 2);
            self.h.delay(20);
            if !self.bits(GP, GP_AWAKE, 25_000) || !self.reach(true) {
                return Err(Stop::Fault("its clock does not start"));
            }
            self.set_far(POWER_CONFIG, self.far(POWER_CONFIG) | 1 << 10);
            self.h.delay(20);
            self.set_far(POWER_CONFIG, self.far(POWER_CONFIG) | 3);
            self.h.delay(20);
            self.set_far(POWER_CONFIG, self.far(POWER_CONFIG) & !(1 << 10));
            self.reach(false);
            self.reset();
        }
        self.power()?;
        if !self.reach(true) {
            return Err(Stop::Fault("it does not wake"));
        }
        // Interrupts as an old card has them; none is let through.
        if !matches!(chip.old, 7 | 8) {
            self.set_far(self.upper(CHICK), 1 << 24);
        }
        Ok(())
    }

    pub(super) fn ready_to_load(&self) {
        self.deaf();
        self.h.w32(0x05C, 2);
        self.h.w32(0x05C, 4);
        self.h.w32(INT, !0);
        // None of them reaches the PC, but the card shows them.
        self.h.w32(INT_MASK, INTERRUPTS);
    }

    /// Tells the card what it is made of.
    pub(super) fn describe_radio(&self, chip: &Chip, r: u32) {
        let v = (chip.rev >> 2 & 3) << 2 | chip.rev & 3 | (r & 3) << 10 | (r >> 2 & 3) << 14 | (r >> 4 & 3) << 12;
        self.h.w32(IF_CONFIG, self.h.r32(IF_CONFIG) & !0xFF0F | v);
    }

    /// The rings, from their start.
    pub(super) fn fresh(&self) {
        clear(self.at(RX_USED), ((COMMAND - RX_USED) * PAGE) as usize);
        clear(self.at(QUEUE), ((CONTEXT - QUEUE) * PAGE) as usize);
        if self.old() != 0 {
            clear(self.at(LOADER), (LOADER_PAGES * PAGE) as usize);
        }
        for c in [&self.commands, &self.head, &self.tail] {
            c.set(0);
        }
        self.rx.set(0);
        self.came.set(0);
        self.answered.set(true);
    }

    /// Gives the card its program, which then says that it runs.
    async fn begin(&self, chip: &Chip, image: &Image) -> Did {
        self.ready_to_load();
        self.power()?;
        if !chip.third {
            self.describe_radio(chip, image.radio);
        }
        self.h.w8(COALESCING, 0x40);
        self.set(0x0A8, 0x800F_FFFF);
        self.fresh();
        self.fill();
        let context = self.at(CONTEXT);
        let word = |at: u64, v: u32| put(at, &v.to_le_bytes());
        let long = |at: u64, v: u64| put(at, &v.to_le_bytes());
        let rev = self.h.r32(HW_REV) & 0xFFFF;
        // The frames are only reached from here on.
        self.h.master(true);
        if chip.third {
            let scratch = self.at(SCRATCH);
            word(scratch, rev);
            word(scratch + 4, 1660 / 4);
            // Buffers of 4 KiB, descriptors of 256 bytes.
            word(scratch + 8, 1 << 16 | 1 << 17 | 0xC_0000 | if chip.soc == SLOW { 2 } else { 0 });
            long(scratch + 48, self.at(RX_FREE));
            clear(context, 104);
            clear(self.at(INFO), PAGE as usize);
            long(context + 8, self.at(INFO));
            long(context + 16, self.at(RX_STATUS));
            long(context + 24, self.at(INFO) + PAGE / 2);
            long(context + 32, self.at(INFO) + PAGE * 3 / 4);
            long(context + 52, self.at(COMMANDS));
            long(context + 60, self.at(RX_USED));
            // Rings of 256 and 512.
            put(context + 68, &[5, 0, 9, 0]);
            long(context + 88, scratch);
            word(context + 96, 1660);
            fence(Ordering::SeqCst);
            for (at, v) in [(0x118, context), (0x120, self.at(LOADER))] {
                self.h.w32(at, v as u32);
                self.h.w32(at + 4, (v >> 32) as u32);
            }
            self.h.w32(0x128, image.loader);
            self.set(0x000, 2);
        } else {
            word(context, rev);
            word(context + 4, 1792 / 4);
            // Long descriptors, 512 buffers, of 4 KiB.
            word(context + 8, 1 << 8 | 9 << 4 | 4 << 9);
            for (at, page) in [(24, RX_FREE), (32, RX_USED), (40, RX_STATUS), (48, COMMANDS)] {
                long(context + at, self.at(page));
            }
            put(context + 56, &[5]);
            fence(Ordering::SeqCst);
            self.h.w32(0x040, context as u32);
            self.h.w32(0x044, (context >> 32) as u32);
        }
        if !self.reach(true) {
            return Err(Stop::Fault("it does not wake"));
        }
        if !chip.soc.inside {
            self.h.w32(0x0D4, LATE);
        } else if !chip.third {
            self.set_far(0xA0_348C, 0xF);
            self.set_far(0xA0_3480, LATE);
        }
        self.awake.set(true);
        self.set_far(self.upper(START), 1);
        self.runs().await
    }

    /// Until the program says so.
    pub(super) async fn runs(&self) -> Did {
        if !self.come(C_ALIVE, PATIENCE).await? {
            self.tables();
            return Err(Stop::Fault("its program does not start"));
        }
        let a = self.alive.borrow();
        self.h.say(format_args!("its program runs, {}.{}, status {:x}", le32(&*a, 4).unwrap_or(0), le32(&*a, 8).unwrap_or(0), le16(&*a, 0).unwrap_or(0)));
        if le16(&*a, 0) != Some(0xCAFE) {
            return Err(Stop::Fault("its program is not well"));
        }
        Ok(())
    }

    /// The part of the PC maker's data that is for this card, if there is
    /// one: the program goes on with or without.
    async fn pnvm(&self, chip: &Chip) -> Did {
        let sku: [u32; 3] = {
            let a = self.alive.borrow();
            core::array::from_fn(|i| le32(&*a, 116 + 4 * i).unwrap_or(0))
        };
        if sku == [0; 3] {
            return Ok(());
        }
        let found = if chip.pnvm.is_empty() { None } else { self.load_pnvm(chip, sku).await? };
        if let Some((at, len)) = found {
            put(self.at(SCRATCH) + 16, &at.to_le_bytes());
            put(self.at(SCRATCH) + 24, &len.to_le_bytes());
        }
        self.h.say(format_args!("data for its radio: {} bytes", found.map_or(0, |f| f.1)));
        fence(Ordering::SeqCst);
        self.set_far(self.upper(DOORBELL), 1 << 20);
        if !self.come(C_PNVM, PATIENCE).await? {
            return Err(Stop::Fault("it does not take the data for its radio"));
        }
        Ok(())
    }

    /// Asks the program what the card can do, and tells it how to work.
    async fn settle(&self, chip: &Chip, image: &Image) -> Did {
        self.ask(INIT, &2u32.to_le_bytes()).await?;
        self.ask(NVM_DONE, &[0; 4]).await?;
        if !self.come(C_INIT, PATIENCE).await? {
            return Err(Stop::Fault("it does not get ready"));
        }
        self.ask(NVM, &[0; 4]).await?;
        let word = |i| self.word(i).unwrap_or(0);
        let (kinds, own) = (word(8), (word(12) as u8, word(16) as u8));
        let regions = word(20) != 0;
        self.told_antennas(image.radio, own);
        // 5 GHz is not of every card.
        let bands = if kinds & 2 != 0 { !0 } else { (1 << 14) - 1 };
        self.map(28, bands);
        let (send, hear) = self.antennas.get();
        self.ask(ANTENNAS, &(send as u32).to_le_bytes()).await?;
        if chip.turns {
            let mut b = Body::new();
            b.words(&[image.radio, image.calibration.0, image.calibration.1]).zeros(16);
            self.ask(PHY_CONFIG, b.get()).await?;
        }
        // Bluetooth on the same card gets its turns.
        self.ask(BLUETOOTH, &[3, 0, 0, 0, 0, 0, 0, 0]).await?;
        let s = chip.soc;
        let flags = if s.inside { s.late << 2 | (s.slow as u32) << 1 } else { 1 };
        self.ask(SOC, Body::new().words(&[flags, s.clock]).get()).await?;
        if self.h.ltr() {
            self.ask(LTR, Body::new().words(&[1]).zeros(28).get()).await?;
        }
        // The program itself slows down when it is hot.
        self.ask(HEAT, &[0; 20]).await?;
        self.ask(POWER, &[0; 4]).await?;
        if regions {
            // The rules of the country the card thinks it is in.
            let mut b = Body::new();
            b.put(b"ZZ").put(&[0x10]).zeros(25);
            self.ask(COUNTRY, b.get()).await?;
            if word(16) as usize <= CHANNELS.len() * 4 && word(16) as usize >= 14 {
                self.map(20, bands);
            }
        }
        self.ask(SCAN_CONFIG, Body::new().zeros(4).words(&[send as u32, hear as u32]).get()).await?;
        self.ask(BEACONS, &[0; 60]).await?;
        self.reach(false);
        self.told_ready()
    }

    /// The antennas both the program and the card's own memory know.
    pub(super) fn told_antennas(&self, radio: u32, own: (u8, u8)) {
        let both = |file: u32, own: u8| match file as u8 & 0xF & if own == 0 { 0xF } else { own } {
            0 => 1,
            a => a,
        };
        self.antennas.set((both(radio >> 16, own.0), both(radio >> 20, own.1)));
    }

    pub(super) fn told_ready(&self) -> Did {
        let (send, hear) = self.antennas.get();
        let (there, asks) = self.channels.get();
        self.h.say(format_args!("ready, {} channels ({} of 5 GHz), asks on {}, antennas {:x} {:x}", there.count_ones(), (there >> 14).count_ones(), asks.count_ones(), send, hear));
        if there == 0 {
            return Err(Stop::Fault("it has no channel"));
        }
        Ok(())
    }

    /// The flags of the channels, in the last answer from `at` on.
    fn map(&self, at: usize, bands: u64) {
        let (mut there, mut asks) = (0, 0);
        for i in 0..CHANNELS.len() {
            let f = self.word(at + 4 * i).unwrap_or(0);
            there |= ((f & 1) as u64) << i;
            asks |= ((f >> 3 & f & 1) as u64) << i;
        }
        self.channels.set((there & bands, asks & bands));
    }

    /// Where its program stopped, for the log.
    pub(super) fn tables(&self) {
        let (lower, upper) = {
            let a = self.alive.borrow();
            (le32(&*a, 20).unwrap_or(0), le32(&*a, if self.old() == 0 { 108 } else { 60 }).unwrap_or(0))
        };
        if !self.reach(true) {
            return;
        }
        for (name, at) in [("lower", lower), ("upper", upper)].into_iter().filter(|t| t.1 >= 0x40_0000) {
            self.h.w32(0x40C, at);
            let t: [u32; 10] = core::array::from_fn(|_| self.h.r32(0x41C));
            if t[0] != 0 {
                self.h.say(format_args!("{} half: error {:x} at {:x} {:x}, data {:x} {:x} {:x}", name, t[1], t[3], t[4], t[6], t[7], t[8]));
            }
        }
    }
}
