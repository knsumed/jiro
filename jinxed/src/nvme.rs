//! NVMe disks (PCI class 01:08:02): namespace 1 of the first controller,
//! when its blocks are 512 to 4096 bytes. Polled; an admin queue pair and
//! one I/O queue pair of `QUEUE` entries, one command at a time, up to
//! `MAX_RUN` sectors each, through frames of jinxed's (`jinxed::storage::nvme`).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU8, Ordering::Relaxed};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion, PAGE};
use jinxed::storage::health::{self, Health};
use jinxed::storage::nvme::*;
use jinxed::storage::{model_str, runs, wide, MAX_RUN, SECTOR};

use crate::arch::outb;
use crate::{mmio, pci};

/// Polls of 1 µs before a command is given up, per queue: 5 s, and 30 s
/// for reads, writes and flushes, which a disk may try again on its own.
const TIMEOUT_US: [u32; 2] = [5_000_000, 30_000_000];
const NSID: u32 = 1;

/// Where each queue is in turn: the next submission slot, the next
/// completion slot and its phase (jinxed has one NVMe disk; it is `Copy`, so
/// what changes lives here). Index 0: admin, 1: I/O.
static TAIL: [AtomicU16; 2] = [AtomicU16::new(0), AtomicU16::new(0)];
static HEAD: [AtomicU16; 2] = [AtomicU16::new(0), AtomicU16::new(0)];
static PHASE: [AtomicU8; 2] = [AtomicU8::new(1), AtomicU8::new(1)];
static CID: AtomicU16 = AtomicU16::new(1);
/// A command ran past its time limit and the controller did not start
/// again: it may still write to the buffer later, so the disk is not used
/// again.
static FAILED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct Nvme {
    regs: u64,
    stride: u32,
    /// Submission and completion queues (one page each), admin then I/O.
    sq: [u64; 2],
    cq: [u64; 2],
    /// The frames in a row blocks are read into and written from, and the
    /// page after them with their PRP list.
    buf: u64,
    list: u64,
    /// Most blocks in one command.
    max_run: usize,
    /// How long the controller may take to stop or to be ready, in µs.
    limit: u64,
    sectors: u32,
    /// The size of its blocks (`wide::shift`), and whether it frees them.
    shift: u8,
    frees: bool,
    model: [u8; 40],
}

#[derive(Debug)]
pub struct IoError;

fn delay_us(us: u32) {
    for _ in 0..us {
        unsafe { outb(0x80, 0) };
    }
}

impl Nvme {
    fn rd(&self, r: u64) -> u32 {
        unsafe { read_volatile((self.regs + r) as *const u32) }
    }

    fn rd64(&self, r: u64) -> u64 {
        self.rd(r) as u64 | (self.rd(r + 4) as u64) << 32
    }

    fn wr(&self, r: u64, v: u32) {
        unsafe { write_volatile((self.regs + r) as *mut u32, v) }
    }

    fn wr64(&self, r: u64, v: u64) {
        self.wr(r, v as u32);
        self.wr(r + 4, (v >> 32) as u32);
    }

    /// Waits for CSTS.RDY to be `ready`; false on a fatal status (a reset
    /// clears one) or the time limit.
    fn wait_ready(&self, ready: bool) -> bool {
        for _ in 0..self.limit {
            let s = self.rd(CSTS);
            if s == u32::MAX || (ready && s & CSTS_CFS != 0) {
                return false;
            }
            if (s & CSTS_RDY != 0) == ready {
                return true;
            }
            delay_us(1);
        }
        false
    }

    /// The first NVMe disk jinxed can use.
    pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion]) -> Option<Nvme> {
        let dev = pci::devices().find(|d| d.class() == (0x01, 0x08, 0x02))?;
        let (phys, size) = dev.memory_bar_sized(0)?;
        if size < 0x2000 || !device_memory_ok(ram, phys, size, crate::arch::phys_bits()) {
            return None;
        }
        dev.enable_memory_and_dma();
        let regs = mmio::map(frames, phys, 0x2000)?;
        let mut d = Nvme { regs, stride: 0, sq: [0; 2], cq: [0; 2], buf: 0, list: 0, max_run: 1, limit: 0, sectors: 0, shift: 0, frees: false, model: [b' '; 40] };
        let caps = caps(d.rd64(CAP));
        if !caps.nvm || !caps.page_4k || caps.max_entries < QUEUE as u32 || regs_len(caps.stride) > 0x2000 {
            return None;
        }
        d.stride = caps.stride;
        // CAP.TO is in 500 ms: from 1 s to 10 s.
        d.limit = (caps.timeout.clamp(2, 20) as u64) * 500_000;
        for q in 0..2 {
            d.sq[q] = frames.alloc()?;
            d.cq[q] = frames.alloc()?;
        }
        let pages = ((MAX_RUN * SECTOR) as u64).div_ceil(PAGE);
        d.buf = frames.alloc_contiguous(pages + 1)?;
        d.list = d.buf + pages * PAGE;
        unsafe { write_volatile(d.list as *mut [u64; MAX_RUN / 8 - 1], prp_list(d.buf)) };
        if !d.start() {
            return None;
        }
        d.submit(0, identify(1, 1, 0, d.buf)).ok()?;
        let page = unsafe { &*(d.buf as *const [u8; 4096]) };
        d.model = ctrl_model(page);
        d.max_run = max_run(page);
        d.frees = deallocates(page);
        d.submit(0, identify(2, 0, NSID, d.buf)).ok()?;
        let page = unsafe { &*(d.buf as *const [u8; 4096]) };
        let Some((n, shift)) = ns_blocks(page) else {
            crate::serial::write_str("nvme: namespace 1 has blocks jinxed cannot use\n");
            return None;
        };
        (d.sectors, d.shift) = (wide::sectors(n, shift), shift);
        Some(d)
    }

    /// Resets the controller, and starts it with empty queues: at boot, and
    /// after a command that ran past its time limit.
    fn start(&self) -> bool {
        self.wr(CC, 0);
        if !self.wait_ready(false) {
            return false;
        }
        for q in 0..2 {
            // SAFETY: the queues' own pages; the stopped controller lets go of them.
            unsafe {
                core::ptr::write_bytes(self.sq[q] as *mut u8, 0, PAGE as usize);
                core::ptr::write_bytes(self.cq[q] as *mut u8, 0, PAGE as usize);
            }
            TAIL[q].store(0, Relaxed);
            HEAD[q].store(0, Relaxed);
            PHASE[q].store(1, Relaxed);
        }
        self.wr(AQA, (QUEUE as u32 - 1) << 16 | (QUEUE as u32 - 1));
        self.wr64(ASQ, self.sq[0]);
        self.wr64(ACQ, self.cq[0]);
        self.wr(CC, CC_ENABLE);
        self.wait_ready(true)
            && self.command(0, create_cq(3, 1, QUEUE, self.cq[1])) == Some(true)
            && self.command(0, create_sq(4, 1, QUEUE, self.sq[1], 1)) == Some(true)
    }

    /// Runs `e` on queue `q`. A command past its time limit resets the
    /// controller.
    fn submit(&self, q: usize, e: Sqe) -> Result<(), IoError> {
        if FAILED.load(Relaxed) {
            return Err(IoError);
        }
        let done = self.command(q, e);
        if done.is_none() && !self.start() {
            FAILED.store(true, Relaxed);
        }
        if done == Some(true) { Ok(()) } else { Err(IoError) }
    }

    /// Puts `e` in queue `q` with a command id of its own, rings its
    /// doorbell, and waits for its completion: whether it went well; None
    /// past its time limit.
    fn command(&self, q: usize, mut e: Sqe) -> Option<bool> {
        let cid = CID.fetch_add(1, Relaxed);
        e[0] = (e[0] & 0xFFFF) | (cid as u32) << 16;
        let tail = TAIL[q].load(Relaxed);
        unsafe {
            let at = (self.sq[q] + tail as u64 * 64) as *mut u32;
            for (i, v) in e.iter().enumerate() {
                write_volatile(at.add(i), *v);
            }
        }
        let tail = (tail + 1) % QUEUE;
        TAIL[q].store(tail, Relaxed);
        self.wr(doorbell(self.stride, q as u16, false), tail as u32);
        for _ in 0..TIMEOUT_US[q] {
            let head = HEAD[q].load(Relaxed);
            let phase = PHASE[q].load(Relaxed) != 0;
            let dw3 = (self.cq[q] + head as u64 * 16 + 12) as *const u32;
            match cqe_done(unsafe { read_volatile(dw3) }, phase) {
                Some((id, status)) => {
                    let next = (head + 1) % QUEUE;
                    HEAD[q].store(next, Relaxed);
                    if next == 0 {
                        PHASE[q].store(!phase as u8, Relaxed);
                    }
                    self.wr(doorbell(self.stride, q as u16, true), next as u32);
                    if id == cid {
                        return Some(status == 0);
                    }
                }
                None => delay_us(1),
            }
        }
        None
    }

    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    pub fn shift(&self) -> u8 {
        self.shift
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        if self.frees { u32::MAX } else { 0 }
    }

    pub fn discard(&self, lba: u32, n: u32) -> Result<(), IoError> {
        unsafe { write_volatile(self.buf as *mut [u8; 16], range(lba as u64 >> self.shift, n >> self.shift)) };
        self.submit(1, deallocate(4, NSID, self.buf))
    }

    pub fn health(&self) -> Option<Health> {
        self.submit(0, log(5, 2, self.buf)).ok()?;
        Some(health::nvme(unsafe { &*(self.buf as *const [u8; 512]) }))
    }

    pub fn model(&self) -> &str {
        model_str(&self.model)
    }

    /// Reads the sectors from `lba` on into `buf` (whole sectors).
    pub fn read(&self, lba: u32, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), self.max_run).ok_or(IoError)? {
            let part = &mut buf[part];
            self.submit(1, rw(1, false, NSID, at, part.len() / SECTOR, self.shift, self.buf, self.list))?;
            unsafe { core::ptr::copy_nonoverlapping(self.buf as *const u8, part.as_mut_ptr(), part.len()) };
        }
        Ok(())
    }

    /// Writes `buf` (whole sectors) from `lba` on.
    pub fn write(&self, lba: u32, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(self.sectors, lba, buf.len(), self.max_run).ok_or(IoError)? {
            let part = &buf[part];
            unsafe { core::ptr::copy_nonoverlapping(part.as_ptr(), self.buf as *mut u8, part.len()) };
            self.submit(1, rw(2, true, NSID, at, part.len() / SECTOR, self.shift, self.buf, self.list))?;
        }
        Ok(())
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.submit(1, flush(3, NSID))
    }
}
