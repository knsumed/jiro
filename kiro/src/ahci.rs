//! SATA disks behind AHCI controllers (PCI class 01:06:01): the ports
//! with a disk, up to `MAX_DISKS`. Polled, one command at a time (slot 0),
//! one sector at a time through the port's own page
//! (`kiro::storage::ahci`).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use kiro::memory::frames::FrameAllocator;
use kiro::memory::{device_memory_ok, MemRegion, PAGE};
use kiro::storage::ahci::*;
use kiro::storage::{ata_identity, model_str, sectors32, SECTOR};

use crate::arch::outb;
use crate::{mmio, pci};

/// Polls of 1 µs before giving up: a command or a port stop (1 s).
const TIMEOUT_US: u32 = 1_000_000;

/// SATA disks kiro uses at most (`sata0` to `sata3`).
pub const MAX_DISKS: usize = 4;

/// A disk that let a command run past its time limit: kiro no longer
/// knows what the port does with its page, so the disk is not used again.
static FAILED: [AtomicBool; MAX_DISKS] = [const { AtomicBool::new(false) }; MAX_DISKS];

#[derive(Clone, Copy)]
pub struct Ahci {
    /// The port's registers (kernel address).
    port: u64,
    /// The port's page (identity-mapped frame).
    page: u64,
    /// Which of kiro's SATA disks (0 to MAX_DISKS - 1).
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

/// Waits until `f()` is true; false after the time limit.
fn wait(f: impl Fn() -> bool) -> bool {
    for _ in 0..TIMEOUT_US {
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
    if !wait(|| rd(p + P_CMD) & CMD_CR == 0) {
        return false;
    }
    wr(p + P_CMD, rd(p + P_CMD) & !CMD_FRE);
    wait(|| rd(p + P_CMD) & CMD_FR == 0)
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
                Ok(disk) => {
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
        let mut disk = Ahci { port, page, index, sectors: 0, model: [b' '; 40] };
        if !disk.start() {
            return Err(NoDisk::Stuck);
        }
        match disk.command(IDENTIFY, 0, false) {
            Ok(()) => {}
            Err(_) if FAILED[index as usize].swap(false, Relaxed) => return Err(NoDisk::Stuck),
            Err(_) => return Err(NoDisk::Skip),
        }
        let mut words = [0u16; 256];
        let buf = (page + PAGE_BUF) as *const u16;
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

    /// Stops the port, gives it kiro's page, and starts it again.
    fn start(&self) -> bool {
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
        if !wait(|| rd(p + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            return false;
        }
        wr(p + P_CMD, rd(p + P_CMD) | CMD_ST);
        true
    }

    /// Sends `command` on one sector at `lba` (the page's buffer), and
    /// waits until the disk is done. A command past its time limit, or a
    /// port that cannot be put back in order, leaves the disk unused.
    fn command(&self, command: u8, lba: u64, write: bool) -> Result<(), IoError> {
        let failed = &FAILED[self.index as usize];
        if failed.load(Relaxed) {
            return Err(IoError);
        }
        let p = self.port;
        if !wait(|| rd(p + P_TFD) & (TFD_BSY | TFD_DRQ) == 0) {
            failed.store(true, Relaxed);
            return Err(IoError);
        }
        let table = self.page + PAGE_TABLE;
        let data = command != FLUSH_CACHE_EXT;
        let count = if command == READ_DMA_EXT || command == WRITE_DMA_EXT { 1 } else { 0 };
        let fis = h2d_fis(command, lba, count);
        let mut h = header(write, table);
        if !data {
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
            let pp = (table + 0x80) as *mut u32;
            for (i, v) in prd(self.page + PAGE_BUF, SECTOR as u32).iter().enumerate() {
                write_volatile(pp.add(i), *v);
            }
        }
        wr(p + P_IS, u32::MAX);
        wr(p + P_CI, 1);
        if !wait(|| rd(p + P_CI) & 1 == 0 || rd(p + P_IS) & IS_TFES != 0) {
            failed.store(true, Relaxed);
            stop(p);
            return Err(IoError);
        }
        if rd(p + P_IS) & IS_TFES != 0 || rd(p + P_TFD) & TFD_ERR != 0 {
            // Put the port back in order for the next command.
            if !self.start() {
                failed.store(true, Relaxed);
            }
            return Err(IoError);
        }
        // The bytes moved: a sector, or the page holds an older one.
        if data && unsafe { read_volatile(hp.add(1)) } != SECTOR as u32 {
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

    pub fn read(&self, lba: u32, buf: &mut [u8; SECTOR]) -> Result<(), IoError> {
        if lba >= self.sectors {
            return Err(IoError);
        }
        self.command(READ_DMA_EXT, lba as u64, false)?;
        unsafe { core::ptr::copy_nonoverlapping((self.page + PAGE_BUF) as *const u8, buf.as_mut_ptr(), SECTOR) };
        Ok(())
    }

    pub fn write(&self, lba: u32, buf: &[u8; SECTOR]) -> Result<(), IoError> {
        if lba >= self.sectors {
            return Err(IoError);
        }
        unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), (self.page + PAGE_BUF) as *mut u8, SECTOR) };
        self.command(WRITE_DMA_EXT, lba as u64, true)
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.command(FLUSH_CACHE_EXT, 0, false)
    }
}
