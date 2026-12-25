//! ATA disk, PIO mode, 28-bit LBA: the second disk of the first IDE bus
//! (QEMU `-drive ...,index=1`). The first disk is the boot disk. No
//! interrupts: every wait polls the status port, with a time limit.

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::storage::ahci::{SMART, SMART_DATA, SMART_LBA, SMART_LIMITS, SMART_ON, SMART_STATUS, SMART_WELL};
use jinxed::storage::health::{self, Health};
use jinxed::storage::{ata_extras, ata_shift, runs, MAX_RUN, SECTOR};

use super::{inb, insw, inw, outb, outsw};

const DATA: u16 = 0x1F0;
const FEATURE: u16 = 0x1F1;
const COUNT: u16 = 0x1F2;
const LBA_LOW: u16 = 0x1F3;
const LBA_MID: u16 = 0x1F4;
const LBA_HIGH: u16 = 0x1F5;
const DRIVE: u16 = 0x1F6;
const STATUS: u16 = 0x1F7; // read: status, write: command
const CONTROL: u16 = 0x3F6; // read: status without side effects

const SLAVE: u8 = 0xB0;
const SLAVE_LBA: u8 = 0xF0;

const BSY: u8 = 0x80;
const DF: u8 = 0x20;
const DRQ: u8 = 0x08;
const ERR: u8 = 0x01;

const IDENTIFY: u8 = 0xEC;
const READ: u8 = 0x20;
const WRITE: u8 = 0x30;
const FLUSH: u8 = 0xE7;

/// Polls (1 µs each at least) before giving up on the disk: at boot (1 s),
/// and for reads, writes and flushes (30 s, a hard disk tries a weak sector
/// again for several seconds).
const TIMEOUT: u32 = 1_000_000;
const IO_TIMEOUT: u32 = 30_000_000;
const MAX_LBA28: u32 = 1 << 28;

/// The disk did not come back from a reset: it is not used again, or each
/// access would wait for the whole time limit.
static FAILED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct Ata {
    sectors: u32,
    /// The model, as the disk names itself (IDENTIFY words 27-46).
    model: [u8; 40],
    smart: bool,
}

#[derive(Debug)]
pub struct IoError;

fn delay() {
    for _ in 0..4 {
        unsafe { inb(CONTROL) };
    }
}

/// Waits until the disk is not busy; then returns its status.
fn wait_ready(limit: u32) -> Result<u8, IoError> {
    for _ in 0..limit {
        let s = unsafe { inb(STATUS) };
        if s & BSY == 0 {
            return Ok(s);
        }
        // Such a read takes about 1 µs.
        crate::block::WAITED.fetch_add(1, Relaxed);
    }
    Err(IoError)
}

/// `wait_ready` for reads, writes and flushes: a disk past the time limit
/// is reset (with the other disk of its bus, which jinxed does not use).
fn io_ready() -> Result<u8, IoError> {
    if FAILED.load(Relaxed) {
        return Err(IoError);
    }
    wait_ready(IO_TIMEOUT).inspect_err(|_| {
        unsafe { outb(CONTROL, 0x06) };
        (0..10).for_each(|_| delay());
        unsafe { outb(CONTROL, 0x02) };
        // 2 ms at least until the status says something.
        (0..1000).for_each(|_| delay());
        FAILED.store(wait_ready(10 * TIMEOUT).is_err(), Relaxed);
    })
}

/// Whether status `s` says that the disk wants data (DRQ), with no error.
fn wants_data(s: u8) -> Result<(), IoError> {
    if s & (ERR | DF) != 0 || s & DRQ == 0 {
        return Err(IoError);
    }
    Ok(())
}

impl Ata {
    /// Asks the second disk who it is. `None` when it is missing or is not
    /// an ATA disk (a CD drive, say).
    pub fn detect() -> Option<Ata> {
        FAILED.store(false, Relaxed);
        unsafe {
            outb(CONTROL, 0x02); // no interrupts
            outb(DRIVE, SLAVE);
            delay();
            // After a sleep it may still have to start turning.
            if crate::block::WOKEN.load(Relaxed) && inb(STATUS) != 0xFF {
                wait_ready(10 * TIMEOUT).ok()?;
            }
            for port in [COUNT, LBA_LOW, LBA_MID, LBA_HIGH] {
                outb(port, 0);
            }
            outb(STATUS, IDENTIFY);
            delay();
            let s = inb(STATUS);
            if s == 0 || s == 0xFF {
                return None;
            }
            wait_ready(TIMEOUT).ok()?;
            if inb(LBA_MID) != 0 || inb(LBA_HIGH) != 0 {
                return None;
            }
            wants_data(wait_ready(TIMEOUT).ok()?).ok()?;
            let mut words = [0u16; 256];
            for w in words.iter_mut() {
                *w = inw(DATA);
            }
            let sectors = (words[60] as u32 | (words[61] as u32) << 16).min(MAX_LBA28 - 1);
            if sectors == 0 || ata_shift(&words) != Some(0) {
                return None;
            }
            // Two characters a word, the first in the high byte.
            let mut model = [b' '; 40];
            for (i, w) in words[27..47].iter().enumerate() {
                let [hi, lo] = w.to_be_bytes();
                model[2 * i] = if hi.is_ascii_graphic() { hi } else { b' ' };
                model[2 * i + 1] = if lo.is_ascii_graphic() { lo } else { b' ' };
            }
            Some(Ata { sectors, model, smart: ata_extras(&words).1 })
        }
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    /// "QEMU HARDDISK", spaces trimmed (printable ASCII only).
    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model).unwrap_or("").trim()
    }

    /// Starts `cmd` on `n` sectors (1 to `MAX_RUN`) at `lba`, inside the
    /// disk.
    fn command(&self, lba: u32, n: usize, cmd: u8) -> Result<(), IoError> {
        io_ready()?;
        unsafe {
            outb(DRIVE, SLAVE_LBA | ((lba >> 24) & 0x0F) as u8);
            delay();
            outb(COUNT, n as u8);
            outb(LBA_LOW, lba as u8);
            outb(LBA_MID, (lba >> 8) as u8);
            outb(LBA_HIGH, (lba >> 16) as u8);
            outb(STATUS, cmd);
        }
        Ok(())
    }

    /// SMART command `feature`, which reads `n` sectors: 0 or 1.
    fn smart(&self, feature: u8, n: usize) -> Result<[u8; SECTOR], IoError> {
        io_ready()?;
        unsafe { outb(FEATURE, feature) };
        self.command(SMART_LBA as u32, n, SMART)?;
        delay();
        let s = io_ready()?;
        let mut out = [0u8; SECTOR];
        if n > 0 {
            wants_data(s)?;
            unsafe { insw(DATA, &mut out) };
        }
        if s & (ERR | DF) != 0 { Err(IoError) } else { Ok(out) }
    }

    pub fn health(&self) -> Option<Health> {
        if !self.smart {
            return None;
        }
        self.smart(SMART_ON, 0).ok()?;
        self.smart(SMART_STATUS, 0).ok()?;
        let well = unsafe { [inb(LBA_MID), inb(LBA_HIGH)] } == SMART_WELL;
        health::ata(&self.smart(SMART_DATA, 1).ok()?, self.smart(SMART_LIMITS, 1).ok().as_ref(), well)
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors).
    pub fn read(&self, lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            self.command(at as u32, part.len() / SECTOR, READ)?;
            for s in buf[part].as_chunks_mut().0 {
                delay();
                wants_data(io_ready()?)?;
                unsafe { insw(DATA, s) };
            }
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from `lba` on.
    pub fn write(&self, lba: u32, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            self.command(at as u32, part.len() / SECTOR, WRITE)?;
            for s in buf[part].as_chunks().0 {
                delay();
                wants_data(io_ready()?)?;
                unsafe { outsw(DATA, s) };
            }
            delay();
            if io_ready()? & (ERR | DF) != 0 {
                return Err(IoError);
            }
        }
        Ok(())
    }

    /// Asks the disk to put what it holds in its cache on the medium.
    pub fn flush(&self) -> Result<(), IoError> {
        io_ready()?;
        unsafe {
            outb(DRIVE, SLAVE_LBA);
            delay();
            outb(STATUS, FLUSH);
        }
        delay();
        let s = io_ready()?;
        if s & (ERR | DF) != 0 {
            return Err(IoError);
        }
        Ok(())
    }
}
