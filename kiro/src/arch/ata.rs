//! ATA disk, PIO mode, 28-bit LBA: the second disk of the first IDE bus
//! (QEMU `-drive ...,index=1`). The first disk is the boot disk. No
//! interrupts: every wait polls the status port, with a time limit.

use super::{inb, inw, outb, outw};

const DATA: u16 = 0x1F0;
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

/// Polls before giving up on the disk.
const TIMEOUT: u32 = 1_000_000;
const MAX_LBA28: u32 = 1 << 28;

#[derive(Clone, Copy)]
pub struct Ata {
    sectors: u32,
    /// The model, as the disk names itself (IDENTIFY words 27-46).
    model: [u8; 40],
}

#[derive(Debug)]
pub struct IoError;

fn delay() {
    for _ in 0..4 {
        unsafe { inb(CONTROL) };
    }
}

/// Waits until the disk is not busy; then returns its status.
fn wait_ready() -> Result<u8, IoError> {
    for _ in 0..TIMEOUT {
        let s = unsafe { inb(STATUS) };
        if s & BSY == 0 {
            return Ok(s);
        }
    }
    Err(IoError)
}

/// Waits until the disk wants data (DRQ) or reports an error.
fn wait_data() -> Result<(), IoError> {
    let s = wait_ready()?;
    if s & (ERR | DF) != 0 || s & DRQ == 0 {
        return Err(IoError);
    }
    Ok(())
}

impl Ata {
    /// Asks the second disk who it is. `None` when it is missing or is not
    /// an ATA disk (a CD drive, say).
    pub fn detect() -> Option<Ata> {
        unsafe {
            outb(CONTROL, 0x02); // no interrupts
            outb(DRIVE, SLAVE);
            delay();
            for port in [COUNT, LBA_LOW, LBA_MID, LBA_HIGH] {
                outb(port, 0);
            }
            outb(STATUS, IDENTIFY);
            delay();
            let s = inb(STATUS);
            if s == 0 || s == 0xFF {
                return None;
            }
            wait_ready().ok()?;
            if inb(LBA_MID) != 0 || inb(LBA_HIGH) != 0 {
                return None;
            }
            wait_data().ok()?;
            let mut words = [0u16; 256];
            for w in words.iter_mut() {
                *w = inw(DATA);
            }
            let sectors = (words[60] as u32 | (words[61] as u32) << 16).min(MAX_LBA28 - 1);
            if sectors == 0 {
                return None;
            }
            // Two characters a word, the first in the high byte.
            let mut model = [b' '; 40];
            for (i, w) in words[27..47].iter().enumerate() {
                let [hi, lo] = w.to_be_bytes();
                model[2 * i] = if hi.is_ascii_graphic() { hi } else { b' ' };
                model[2 * i + 1] = if lo.is_ascii_graphic() { lo } else { b' ' };
            }
            Some(Ata { sectors, model })
        }
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    /// "QEMU HARDDISK", spaces trimmed (printable ASCII only).
    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model).unwrap_or("").trim()
    }

    fn command(&self, lba: u32, cmd: u8) -> Result<(), IoError> {
        if lba >= self.sectors {
            return Err(IoError);
        }
        wait_ready()?;
        unsafe {
            outb(DRIVE, SLAVE_LBA | ((lba >> 24) & 0x0F) as u8);
            delay();
            outb(COUNT, 1);
            outb(LBA_LOW, lba as u8);
            outb(LBA_MID, (lba >> 8) as u8);
            outb(LBA_HIGH, (lba >> 16) as u8);
            outb(STATUS, cmd);
        }
        delay();
        wait_data()
    }

    pub fn read(&self, lba: u32, buf: &mut [u8; 512]) -> Result<(), IoError> {
        self.command(lba, READ)?;
        for pair in buf.chunks_exact_mut(2) {
            let w = unsafe { inw(DATA) };
            pair.copy_from_slice(&w.to_le_bytes());
        }
        Ok(())
    }

    pub fn write(&self, lba: u32, buf: &[u8; 512]) -> Result<(), IoError> {
        self.command(lba, WRITE)?;
        for pair in buf.chunks_exact(2) {
            unsafe { outw(DATA, u16::from_le_bytes([pair[0], pair[1]])) };
        }
        let s = wait_ready()?;
        if s & (ERR | DF) != 0 {
            return Err(IoError);
        }
        Ok(())
    }

    /// Asks the disk to put what it holds in its cache on the medium.
    pub fn flush(&self) -> Result<(), IoError> {
        wait_ready()?;
        unsafe {
            outb(DRIVE, SLAVE_LBA);
            delay();
            outb(STATUS, FLUSH);
        }
        delay();
        let s = wait_ready()?;
        if s & (ERR | DF) != 0 {
            return Err(IoError);
        }
        Ok(())
    }
}
