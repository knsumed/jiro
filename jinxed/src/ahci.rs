//! SATA disks behind AHCI controllers (PCI class 01:06:01): the ports
//! with a disk, up to `MAX_DISKS`. Polled, one command at a time (slot 0),
//! up to `MAX_RUN` sectors each, through frames of the port's own
//! (`jinxed::storage::ahci`).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::storage::ahci::*;
use jinxed::storage::{ata_identity, model_str, runs, sectors32, MAX_RUN, SECTOR};

use crate::arch::outb;
use crate::{mmio, pci};

/// Polls of 1 µs before giving up: IDENTIFY, or a port stop (1 s).
const TIMEOUT_US: u32 = 1_000_000;
/// The same for a disk that starts turning after a reset (10 s).
const SPIN_UP_US: u32 = 10_000_000;
/// The same for reads, writes and flushes (30 s): a hard disk tries a weak
/// sector again for several seconds, and a cache flush may take that long.
const IO_TIMEOUT_US: u32 = 30_000_000;

/// SATA disks jinxed uses at most (`sata0` to `sata3`).
pub const MAX_DISKS: usize = 4;

/// A disk whose port could not be put back in order after an error: jinxed
/// no longer knows what the port does with its memory, so the disk is not
/// used again.
static FAILED: [AtomicBool; MAX_DISKS] = [const { AtomicBool::new(false) }; MAX_DISKS];

#[derive(Clone, Copy)]
pub struct Ahci {
    /// The port's registers (kernel address).
    port: u64,
    /// The port's page (identity-mapped frame).
    page: u64,
    /// Where sectors are read into and written from: in the page for
    /// IDENTIFY, then `MAX_RUN` sectors of frames in a row.
    buf: u64,
    /// Which of jinxed's SATA disks (0 to MAX_DISKS - 1).
    index: u8,
    sectors: u32,
    model: [u8; 40],
}

#[derive(Debug)]
pub struct IoError;

fn delay_us(us: u32) {
    for _ in 0..us {
        unsafe { outb(0x80, 0) };
    }
}

fn rd(at: u64) -> u32 {
    unsafe { read_volatile(at as *const u32) }
}

fn wr(at: u64, v: u32) {
    unsafe { write_volatile(at as *mut u32, v) }
}

/// Waits until `f()` is true; false after `limit` µs.
fn wait(limit: u32, f: impl Fn() -> bool) -> bool {
    for _ in 0..limit {
        if f() {
            return true;
        }
        delay_us(1);
    }
    false
}

/// Stops the port's command engine and its receiving of FISes; false if
/// it does not stop in time (it may then still write to its page).
fn stop(p: u64) -> bool {
    wr(p + P_CMD, rd(p + P_CMD) & !CMD_ST);
    if !wait(TIMEOUT_US, || rd(p + P_CMD) & CMD_CR == 0) {
        return false;
    }
    wr(p + P_CMD, rd(p + P_CMD) & !CMD_FRE);
    wait(TIMEOUT_US, || rd(p + P_CMD) & CMD_FR == 0)
}

/// Why a port gave no disk.
enum NoDisk {
    /// Not a disk, or a disk that answered wrong: the next port is tried.
    Skip,
    /// The port did not answer in time: the controller is left alone.
    Stuck,
}

impl Ahci {
    /// The SATA disks of the AHCI controllers, into `out`; how many.
    pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion], out: &mut [Option<Ahci>; MAX_DISKS]) -> usize {
        let mut n = 0;
        for dev in pci::devices().filter(|d| d.class() == (0x01, 0x06, 0x01)) {
            if n == MAX_DISKS {
                break;
            }
            n = Self::on(dev, frames, ram, out, n);
        }
        n
    }

    /// Adds the disks of controller `dev` to `out` from `n`; the new count.
    fn on(dev: pci::Device, frames: &mut FrameAllocator, ram: &[MemRegion], out: &mut [Option<Ahci>; MAX_DISKS], mut n: usize) -> usize {
        let Some((phys, size)) = dev.memory_bar_sized(5) else { return n };
        let len = size.min(REGS_LEN);
        if size < PORTS + PORT_LEN || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
            return n;
        }
        dev.enable_memory_and_dma();
        let Some(hba) = mmio::map(frames, phys, len) else { return n };
        wr(hba + GHC, rd(hba + GHC) | GHC_AE);
        let implemented = rd(hba + PI);
        for p in 0..32u64 {
            let port = hba + PORTS + p * PORT_LEN;
            if implemented & (1 << p) == 0 || PORTS + (p + 1) * PORT_LEN > len {
                continue;
            }
            if n == MAX_DISKS {
                break;
            }
            if !port_is_disk(rd(port + P_SSTS), rd(port + P_SIG)) {
                continue;
            }
            let Some(page) = frames.alloc() else { return n };
            unsafe { core::ptr::write_bytes(page as *mut u8, 0, PAGE as usize) };
            match Self::identify(port, page, n as u8) {
                Ok(mut disk) => {
                    let Some(buf) = frames.alloc_contiguous(((MAX_RUN * SECTOR) as u64).div_ceil(PAGE)) else { return n };
                    disk.buf = buf;
                    out[n] = Some(disk);
                    n += 1;
                }
                Err(why) => {
                    // The page goes back only once the port lets go of it.
                    if stop(port) {
                        frames.free(page);
                    }
                    if matches!(why, NoDisk::Stuck) {
                        return n;
                    }
                }
            }
        }
        n
    }

    /// Starts the port on `page` and asks the disk who it is.
    fn identify(port: u64, page: u64, index: u8) -> Result<Ahci, NoDisk> {
        let mut disk = Ahci { port, page, buf: page + PAGE_BUF, index, sectors: 0, model: [b' '; 40] };
        if !disk.start(TIMEOUT_US) {
            return Err(NoDisk::Stuck);
        }
        match disk.command(IDENTIFY, 0, 1, false) {
            Ok(()) => {}
            Err(_) if FAILED[index as usize].swap(false, Relaxed) => return Err(NoDisk::Stuck),
            Err(_) => return Err(NoDisk::Skip),
        }
        let mut words = [0u16; 256];
        let buf = disk.buf as *const u16;
        for (i, w) in words.iter_mut().enumerate() {
            *w = unsafe { read_volatile(buf.add(i)) };
        }
        let (n, model) = ata_identity(&words);
        disk.sectors = sectors32(n);
        disk.model = model;
        if disk.sectors == 0 {
            return Err(NoDisk::Skip);
        }
        Ok(disk)
    }

    /// Stops the port, gives it jinxed's page, and starts it again, once the
    /// disk is ready (`limit` µs at most).
    fn start(&self, limit: u32) -> bool {
        let p = self.port;
        if !stop(p) {
            return false;
        }
        let clb = self.page + PAGE_CLB;
        let fb = self.page + PAGE_FB;
        wr(p + P_CLB, clb as u32);
        wr(p + P_CLBU, (clb >> 32) as u32);
        wr(p + P_FB, fb as u32);
        wr(p + P_FBU, (fb >> 32) as u32);
        wr(p + P_IE, 0);
        wr(p + P_SERR, u32::MAX);
        wr(p + P_IS, u32::MAX);
        wr(p + P_CMD, rd(p + P_CMD) | CMD_FRE);
        if !wait(limit, || rd(p + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            return false;
        }
        wr(p + P_CMD, rd(p + P_CMD) | CMD_ST);
        true
    }

    /// Resets the disk and its link (COMRESET) after a command that ran past
    /// its time limit, and starts the port again. If that does not work, the
    /// disk is not used again.
    fn reset(&self) {
        let p = self.port;
        let back = stop(p) && {
            let c = rd(p + P_SCTL) & !0xF;
            wr(p + P_SCTL, c | 1);
            delay_us(1000);
            wr(p + P_SCTL, c);
            wait(TIMEOUT_US, || rd(p + P_SSTS) & 0xF == 3) && self.start(SPIN_UP_US)
        };
        if !back {
            FAILED[self.index as usize].store(true, Relaxed);
        }
    }

    /// Sends `command` on `n` sectors at `lba` (in the buffer; none for a
    /// flush), and waits until the disk is done. A command past its time
    /// limit resets the disk.
    fn command(&self, command: u8, lba: u64, n: usize, write: bool) -> Result<(), IoError> {
        if FAILED[self.index as usize].load(Relaxed) {
            return Err(IoError);
        }
        let p = self.port;
        let limit = if command == IDENTIFY { TIMEOUT_US } else { IO_TIMEOUT_US };
        if !wait(limit, || rd(p + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            self.reset();
            return Err(IoError);
        }
        let table = self.page + PAGE_TABLE;
        let bytes = (n * SECTOR) as u32;
        let count = if command == IDENTIFY { 0 } else { n as u16 };
        let fis = h2d_fis(command, lba, count);
        let mut h = header(write, table);
        if n == 0 {
            h[0] &= 0xFFFF; // no PRD
        }
        let hp = (self.page + PAGE_CLB) as *mut u32;
        unsafe {
            for (i, v) in h.iter().enumerate() {
                write_volatile(hp.add(i), *v);
            }
            let fp = table as *mut u8;
            core::ptr::write_bytes(fp, 0, 0x90);
            for (i, b) in fis.iter().enumerate() {
                write_volatile(fp.add(i), *b);
            }
            if n > 0 {
                let pp = (table + 0x80) as *mut u32;
                for (i, v) in prd(self.buf, bytes).iter().enumerate() {
                    write_volatile(pp.add(i), *v);
                }
            }
        }
        wr(p + P_IS, u32::MAX);
        wr(p + P_CI, 1);
        if !wait(limit, || rd(p + P_CI) & 1 == 0 || rd(p + P_IS) & IS_TFES != 0) {
            self.reset();
            return Err(IoError);
        }
        if rd(p + P_IS) & IS_TFES != 0 || rd(p + P_TFD) & TFD_ERR != 0 {
            // Put the port back in order for the next command.
            if !self.start(TIMEOUT_US) {
                self.reset();
            }
            return Err(IoError);
        }
        // The bytes moved: all, or the buffer holds older ones.
        if n > 0 && unsafe { read_volatile(hp.add(1)) } != bytes {
            return Err(IoError);
        }
        Ok(())
    }

    /// Its name: "sata0" to "sata3".
    pub fn name(&self) -> &'static str {
        ["sata0", "sata1", "sata2", "sata3"][self.index as usize]
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    pub fn model(&self) -> &str {
        model_str(&self.model)
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors).
    pub fn read(&self, lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &mut buf[part];
            self.command(READ_DMA_EXT, at, part.len() / SECTOR, false)?;
            unsafe { core::ptr::copy_nonoverlapping(self.buf as *const u8, part.as_mut_ptr(), part.len()) };
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from `lba` on.
    pub fn write(&self, lba: u32, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), MAX_RUN).ok_or(IoError)? {
            let part = &buf[part];
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), self.buf as *mut u8, part.len()) };
            self.command(WRITE_DMA_EXT, at, part.len() / SECTOR, true)?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.command(FLUSH_CACHE_EXT, 0, 0, false)
    }
}
