//! SD card readers and eMMC behind standard controllers on PCI (class
//! 08:05): the card in each slot, looked for at boot and when a card was
//! put in or taken out since (`refresh`). Polled, one command at a time, up
//! to `MAX_RUN` sectors each through frames of the slot's own; what a card
//! is and how it starts is in `jinxed::storage::sd`. And Realtek's readers,
//! which are something else (`jinxed::storage::rtsx`).
//!
//! shortcut: 50 MHz at most (no 1.8 V modes, which need tuning), about 20
//! MB/s: add them when a card reader this slow bothers someone.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{MemRegion, PAGE};
use jinxed::storage::sd::{self, Answer, Card, Cmd, Host};
use jinxed::storage::rtsx::{self, Rtsx};
use jinxed::storage::{runs, MAX_RUN, SECTOR};

use crate::block::IoError;
use crate::pci;
use crate::regs::{delay_us, until, wait, Regs};

pub const MAX_SLOTS: usize = 2;

/// How long a command, and its data or a busy card, may take, in µs.
const COMMAND_US: u32 = 1_000_000;
const DATA_US: u32 = 5_000_000;

const REGS_LEN: u64 = 0x100;
const DMA: u64 = 0x00;
const BLOCK_SIZE: u64 = 0x04;
const BLOCK_COUNT: u64 = 0x06;
const ARGUMENT: u64 = 0x08;
const MODE: u64 = 0x0C;
const COMMAND: u64 = 0x0E;
const RESPONSE: u64 = 0x10;
const PRESENT: u64 = 0x24;
const CONTROL: u64 = 0x28;
const POWER: u64 = 0x29;
const CLOCK: u64 = 0x2C;
const TIMEOUT: u64 = 0x2E;
const RESET: u64 = 0x2F;
const STATUS: u64 = 0x30;
const STATUS_ON: u64 = 0x34;
const SIGNALS: u64 = 0x38;
const CAPS: u64 = 0x40;
const LIST: u64 = 0x58;
const VERSION: u64 = 0xFE;

// Status: a command is done, its data too, a DMA boundary, a card was put
// in or taken out, and any error (the top half says which).
const DONE: u32 = 1 << 0;
const DATA_DONE: u32 = 1 << 1;
const BOUNDARY: u32 = 1 << 3;
const PLUGGED: u32 = 0b11 << 6;
const ERROR: u32 = 1 << 15;

const CARD_THERE: u32 = 1 << 16;
/// Its little switch does not say "do not write".
const WRITABLE: u32 = 1 << 19;

/// Caps: a list of pieces of memory (ADMA2), one piece (SDMA), high speed.
const CAP_LIST: u32 = 1 << 19;
const CAP_DMA: u32 = 1 << 22;
const CAP_FAST: u32 = 1 << 21;
const CAP_8_LINES: u32 = 1 << 18;

struct Slot {
    regs: Regs,
    /// A page with the DMA list, and the buffer.
    list: Regs,
    buf: Regs,
    caps: u32,
    card: Option<Card>,
    /// How many cards were found so far: a card put in later is never taken
    /// for the one before.
    gen: u32,
    /// The slot was looked at since the last card came or went.
    looked: bool,
    /// Soldered in: there is no switch to say it is there.
    fixed: bool,
    /// One of Realtek's: `regs` and `list` are as they have it.
    realtek: Option<Rtsx>,
    dev: pci::Device,
    /// It did not stop when told to and may still write to its buffer: not
    /// used again.
    stuck: bool,
}

/// The registers and the list of accesses of one of Realtek's.
struct Port(Regs, Regs);

impl rtsx::Bus for Port {
    fn r32(&mut self, at: u8) -> u32 {
        self.0.r32(at as u64)
    }
    fn w32(&mut self, at: u8, v: u32) {
        self.0.w32(at as u64, v);
    }
    fn sleep(&mut self, us: u32) {
        delay_us(us);
    }
    fn put(&mut self, i: usize, v: u32) {
        self.1.w32(4 * i as u64, v);
    }
    fn got(&mut self, i: usize) -> u8 {
        self.1.r8(i as u64)
    }
    fn list(&self) -> u32 {
        self.1.0 as u32
    }
}

static mut SLOTS: [Option<Slot>; MAX_SLOTS] = [const { None }; MAX_SLOTS];

fn slots() -> &'static mut [Option<Slot>; MAX_SLOTS] {
    // SAFETY: jinxed runs one thing at a time, and the timer never comes here.
    unsafe { &mut *addr_of_mut!(SLOTS) }
}

/// Finds the controllers, once, at boot.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    let mut n = 0;
    *slots() = [const { None }; MAX_SLOTS];
    for dev in pci::devices().filter(|d| matches!(d.class(), (0x08, 0x05, _))) {
        // Slot information: how many, and the BAR of the first.
        let info = dev.read(0x40) as u8;
        for k in 0..=(info >> 4 & 7) {
            let bar = (info & 7) + k;
            if n == MAX_SLOTS || bar > 5 {
                break;
            }
            dev.enable_memory_and_dma();
            if let Some(s) = Slot::new(&dev, bar, frames, ram) {
                slots()[n] = Some(s);
                n += 1;
            }
        }
    }
    for dev in pci::devices() {
        let Some((chip, bar)) = rtsx::chip(dev.vendor_device()) else { continue };
        // Some 5209 are a standard controller too, in another function: that
        // one is above.
        if dev.class().0 != 0xFF {
            continue;
        }
        if n == MAX_SLOTS {
            break;
        }
        // Not wired as a card reader.
        if dev.read(0x1C) & 0x10 != 0 {
            crate::serial::write_str("rtsx: a chip that says it is no card reader\n");
            continue;
        }
        dev.enable_memory_and_dma();
        // Asked, not heard: no interrupts on its line.
        dev.write(4, dev.read(4) & 0xFFFF | 1 << 10);
        slots()[n] = Slot::realtek(chip, &dev, bar, frames, ram);
        if slots()[n].is_some() {
            n += 1;
        } else {
            crate::serial::write_str("rtsx: a card reader that does not start\n");
        }
    }
    refresh();
}

/// Looks again at the slots where a card was put in or taken out.
pub fn refresh() {
    slots().iter_mut().flatten().for_each(|s| s.refresh());
}

impl Slot {
    fn new(dev: &pci::Device, bar: u8, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Slot> {
        let regs = Regs::map(dev, bar, 0, REGS_LEN, frames, ram)?;
        if !Self::reset(regs, 1) {
            return None;
        }
        let caps = regs.r32(CAPS);
        if caps & (CAP_LIST | CAP_DMA) == 0 {
            return None;
        }
        let list = Regs::frames(frames, 1)?;
        let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
        Some(Slot { regs, list, buf, caps, card: None, gen: 0, looked: false, fixed: caps >> 30 == 1, realtek: None, dev: *dev, stuck: false })
    }

    fn realtek(mut chip: Rtsx, dev: &pci::Device, bar: u8, frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Slot> {
        let regs = Regs::map(dev, bar, 0, REGS_LEN, frames, ram)?;
        let list = Regs::frames(frames, 1)?;
        let buf = Regs::frames(frames, ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE))?;
        // It is told 32 bits of an address.
        if (list.0 | buf.0) >> 32 != 0 {
            return None;
        }
        chip.start(&mut Port(regs, list)).ok()?;
        Some(Slot { regs, list, buf, caps: 0, card: None, gen: 0, looked: false, fixed: false, realtek: Some(chip), dev: *dev, stuck: false })
    }

    fn port(&self) -> Port {
        Port(self.regs, self.list)
    }

    /// Whether a card came or went since it was cleared.
    fn plugged(&self, clear: bool) -> bool {
        if let Some(r) = self.realtek {
            return r.plugged(&mut self.port(), clear);
        }
        let is = self.regs.r32(STATUS) & PLUGGED != 0;
        if is && clear {
            self.regs.w32(STATUS, PLUGGED);
        }
        is
    }

    /// The card's switch says "do not write".
    fn protected(&self) -> bool {
        match self.realtek {
            Some(r) => r.protected(&mut self.port()),
            None => self.regs.r32(PRESENT) & WRITABLE == 0,
        }
    }

    /// Resets all of the controller (1), or its command (2) and data (4)
    /// parts.
    fn reset(regs: Regs, what: u8) -> bool {
        regs.w8(RESET, what);
        until(COMMAND_US, || regs.r8(RESET) & what == 0)
    }

    fn there(&self) -> bool {
        if self.stuck {
            return false;
        }
        if let Some(r) = self.realtek {
            return r.there(&mut self.port());
        }
        self.fixed || self.regs.r32(PRESENT) & CARD_THERE != 0
    }

    fn refresh(&mut self) {
        let plugged = self.plugged(true);
        if (plugged && !self.fixed) || !self.there() {
            self.card = None;
            self.looked = false;
        }
        if self.looked || !self.there() {
            return;
        }
        self.looked = true;
        if plugged {
            // Its contacts settle: the switch may say it again meanwhile.
            delay_us(100_000);
            self.plugged(true);
        }
        if let Some(r) = self.realtek {
            let up = r.power(&mut self.port(), true).is_ok();
            if !up {
                // Half on is no state for a card.
                let _ = r.power(&mut self.port(), false);
            }
            delay_us(20_000);
            self.card = if up { sd::start(self) } else { None };
            self.gen = crate::usbbus::next_gen();
            if self.card.is_none() {
                crate::serial::write_str("rtsx: a card that does not start\n");
            }
            return;
        }
        if !Self::reset(self.regs, 1) {
            return;
        }
        let volts = [(24, 0xE), (25, 0xC), (26, 0xA)].into_iter().find(|v| self.caps & 1 << v.0 != 0).map_or(0xE, |v| v.1);
        self.regs.w8(POWER, volts | 1);
        self.regs.w8(TIMEOUT, 0xE);
        self.regs.w32(STATUS_ON, 0x01FF_00FF | 0x0200_0000);
        self.regs.w32(SIGNALS, 0);
        delay_us(20_000);
        self.card = sd::start(self);
        self.gen = crate::usbbus::next_gen();
        // What starting it made happen is not a card put in.
        self.regs.w32(STATUS, !0);
    }

    /// Sends `c`, with `len` bytes of data through the buffer, read or
    /// written.
    fn command(&mut self, c: Cmd, len: usize, write: bool) -> Result<[u32; 4], ()> {
        if self.stuck {
            return Err(());
        }
        let r = match self.realtek {
            Some(r) => r.command(&mut self.port(), c, (self.buf.0 as u32, len, write)),
            None => self.try_command(c, len, write),
        };
        if r.is_err() {
            let stopped = match self.realtek {
                Some(r) => r.stop(&mut self.port()),
                None => Self::reset(self.regs, 6),
            };
            if self.realtek.is_none() {
                self.regs.w32(STATUS, !PLUGGED);
            }
            if !stopped {
                self.dev.write(4, self.dev.read(4) & 0xFFFF & !0b100);
                self.stuck = true;
                crate::serial::write_str("sd: a card reader that does not stop: not used any more\n");
            }
        }
        r
    }

    fn try_command(&mut self, Cmd(n, arg, answer): Cmd, len: usize, write: bool) -> Result<[u32; 4], ()> {
        let regs = self.regs;
        let busy = answer == Answer::Busy;
        let lines = if len > 0 || busy { 0b11 } else { 0b01 };
        if !until(COMMAND_US, || regs.r32(PRESENT) & lines == 0) {
            return Err(());
        }
        // What was there before; but not that a card came or went.
        regs.w32(STATUS, !PLUGGED);
        let mut mode = 0;
        if len > 0 {
            let (size, count) = if len < SECTOR { (len, 1) } else { (SECTOR, len / SECTOR) };
            let list = self.caps & CAP_LIST != 0;
            regs.w8(CONTROL, regs.r8(CONTROL) & !0x18 | if list { 0x10 } else { 0 });
            if list {
                // Two halves: a length of 65536 is written 0, which some
                // controllers misread.
                let half = (MAX_RUN * SECTOR / 2) as u32;
                let first = (len as u32).min(half);
                let end = if len as u32 > half { 0x21 } else { 0x23 };
                self.list.put(0, &[first << 16 | end, self.buf.0 as u32, (len as u32 - first) << 16 | 0x23, self.buf.0 as u32 + half]);
                regs.put(LIST, &[self.list.0 as u32, (self.list.0 >> 32) as u32]);
            } else {
                regs.w32(DMA, self.buf.0 as u32);
            }
            // DMA boundaries every 512 KiB.
            regs.w16(BLOCK_SIZE, size as u16 | 7 << 12);
            regs.w16(BLOCK_COUNT, count as u16);
            mode = 0b11 | if write { 0 } else { 1 << 4 };
            if count > 1 {
                // Several, and the controller tells the card to stop.
                mode |= 1 << 5 | 1 << 2;
            }
        }
        regs.w32(ARGUMENT, arg);
        let kind = match answer {
            Answer::None => 0,
            Answer::Long => 0x09,
            Answer::Plain => 0x02,
            Answer::Short => 0x1A,
            Answer::Busy => 0x1B,
        };
        regs.w16(MODE, mode);
        regs.w16(COMMAND, (n as u16) << 8 | kind | if len > 0 { 1 << 5 } else { 0 });
        self.done(DONE, COMMAND_US)?;
        let r = regs.words(RESPONSE);
        if len > 0 || busy {
            self.done(DATA_DONE, DATA_US)?;
        }
        if write && len > SECTOR {
            // What the card answered to the controller's own stop, if it is
            // that (state "receiving"): errors of the blocks are told once.
            let stop = regs.r32(RESPONSE + 12);
            if stop >> 9 & 0xF == 6 {
                sd::good([stop, 0, 0, 0])?;
            }
        }
        Ok(r)
    }

    /// Waits for `what`; Err on an error, or once the card is gone.
    fn done(&self, what: u32, us: u32) -> Result<(), ()> {
        let mut polls = 0u32;
        wait(us, || {
            let s = self.regs.r32(STATUS);
            polls += 1;
            if s & ERROR != 0 || (polls.is_multiple_of(1024) && !self.there()) {
                return Some(Err(()));
            }
            if s & BOUNDARY != 0 && s & what == 0 {
                // It stopped at a DMA boundary: go on from there.
                self.regs.w32(STATUS, BOUNDARY);
                self.regs.w32(DMA, self.regs.r32(DMA));
            }
            (s & what != 0).then_some(Ok(()))
        })
        .unwrap_or(Err(()))
    }

    /// Runs `c` on the card, and waits until it can take the next command.
    fn io(&mut self, c: Cmd, len: usize, write: bool) -> Result<(), ()> {
        // Errors it tells of are told once: not again by `status`.
        let r = self.command(c, len, write).and_then(sd::good);
        let status = self.card.ok_or(())?.status();
        if r.is_err() {
            // Whatever it was at: a stop, whose own answer says nothing.
            let _ = self.command(sd::STOP, 0, false);
        }
        let mut last = Err(());
        for _ in 0..DATA_US / 100 {
            last = sd::ready(self.command(status, 0, false)?);
            if last != Ok(false) {
                break;
            }
            delay_us(100);
        }
        r?;
        if last == Ok(true) { Ok(()) } else { Err(()) }
    }
}

impl Host for Slot {
    fn send(&mut self, c: Cmd, out: &mut [u8]) -> Result<[u32; 4], ()> {
        let r = self.command(c, out.len(), false)?;
        for (i, b) in out.iter_mut().enumerate() {
            *b = self.buf.r8(i as u64);
        }
        Ok(r)
    }

    fn clock(&mut self, khz: u32, fast: bool) {
        if let Some(r) = self.realtek {
            // One that does not answer says so at the next command.
            let _ = r.clock(&mut self.port(), khz);
            return;
        }
        let v3 = self.regs.r8(VERSION) >= 2;
        // Its own clock, in MHz. One that does not say: slow rather than
        // too fast.
        let base = match self.caps >> 8 & if v3 { 0xFF } else { 0x3F } {
            0 => 200_000,
            mhz => mhz * 1000,
        };
        let mut n = 0u32;
        while base / (2 * n).max(1) > khz && n < if v3 { 512 } else { 128 } {
            n = (2 * n).max(1);
        }
        self.regs.w16(CLOCK, 0);
        let bits = (n & 0xFF) << 8 | (n >> 8 & 3) << 6;
        self.regs.w16(CLOCK, bits as u16 | 1);
        until(COMMAND_US, || self.regs.r16(CLOCK) & 2 != 0);
        self.regs.w8(CONTROL, self.regs.r8(CONTROL) & !4 | (fast as u8) << 2);
        self.regs.w16(CLOCK, bits as u16 | 0b101);
        // 74 clocks and more before the first command.
        delay_us(1000);
    }

    fn width(&mut self, lines: u8) {
        if let Some(r) = self.realtek {
            let _ = r.width(&mut self.port(), lines);
            return;
        }
        let bits = match lines {
            8 => 1 << 5,
            4 => 1 << 1,
            _ => 0,
        };
        self.regs.w8(CONTROL, self.regs.r8(CONTROL) & !0x22 | bits);
    }

    fn best(&self) -> (u8, bool) {
        if self.realtek.is_some() {
            return (4, true);
        }
        (if self.fixed && self.caps & CAP_8_LINES != 0 { 8 } else { 4 }, self.caps & CAP_FAST != 0)
    }

    fn pause(&mut self, ms: u32) {
        delay_us(ms * 1000);
    }
}

/// A card, for `block`: which one, and what it is.
#[derive(Clone, Copy)]
pub struct Disk {
    slot: u8,
    gen: u32,
    card: Card,
}

/// The cards there now.
pub fn disks() -> impl Iterator<Item = Disk> {
    slots().iter().enumerate().filter_map(|(slot, s)| {
        let s = s.as_ref()?;
        Some(Disk { slot: slot as u8, gen: s.gen, card: s.card? })
    })
}

impl Disk {
    pub fn index(&self) -> usize {
        self.slot as usize
    }

    /// Whether `other` is this very card (not one put in in its place).
    pub fn same(&self, other: &Disk) -> bool {
        self.slot == other.slot && self.gen == other.gen
    }

    pub fn emmc(&self) -> bool {
        self.card.emmc
    }

    pub fn sectors(&self) -> u64 {
        self.card.sectors
    }

    pub fn model(&self) -> &str {
        self.card.name()
    }

    pub fn name(&self) -> &'static str {
        ["sd0", "sd1"][self.slot as usize % MAX_SLOTS]
    }

    fn slot(&self) -> Result<&'static mut Slot, IoError> {
        let s = slots()[self.slot as usize % MAX_SLOTS].as_mut().ok_or(IoError)?;
        let came_or_went = !s.fixed && s.plugged(false);
        if s.card.is_none() || s.gen != self.gen || came_or_went || !s.there() {
            return Err(IoError);
        }
        Ok(s)
    }

    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        let s = self.slot()?;
        for (at, part) in runs(self.card.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &mut buf[part];
            s.io(self.card.rw(false, at as u32, part.len() / SECTOR), part.len(), false).map_err(|_| IoError)?;
            unsafe { core::ptr::copy_nonoverlapping(s.buf.0 as *const u8, part.as_mut_ptr(), part.len()) };
        }
        Ok(())
    }

    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        let s = self.slot()?;
        if !self.card.emmc && s.protected() {
            return Err(IoError);
        }
        for (at, part) in runs(self.card.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &buf[part];
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), s.buf.0 as *mut u8, part.len()) };
            s.io(self.card.rw(true, at as u32, part.len() / SECTOR), part.len(), true).map_err(|_| IoError)?;
        }
        Ok(())
    }

    /// Every write waited until the card had it: cards keep nothing in a
    /// cache unless told to.
    pub fn flush(&self) -> Result<(), IoError> {
        self.slot().map(|_| ())
    }

    /// Most sectors one `discard` takes; 0: it frees none. An SD card's
    /// ERASE is another thing, and slow.
    pub fn frees(&self) -> u32 {
        if self.card.emmc && self.card.frees() { 1 << 16 } else { 0 }
    }

    pub fn discard(&self, lba: u64, n: u32) -> Result<(), IoError> {
        let s = self.slot()?;
        self.card.discard(lba as u32, n).into_iter().try_for_each(|c| s.io(c, 0, false)).map_err(|_| IoError)
    }
}
