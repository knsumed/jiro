//! NVMe disks, from the NVMe base (2.0) and NVM command set (1.0)
//! specifications: the controller's registers (BAR 0), the commands jinxed
//! sends, the completions it reads, and what drives them (`Ctrl`): an admin
//! queue pair and one I/O queue pair, polled, one command at a time, through
//! one buffer.

use core::ptr::{read_volatile, write_volatile};

use super::health::{self, Health};
use super::{model_str, runs, wide, MAX_RUN, SECTOR};
use crate::device::Regs;

#[cfg(test)]
mod tests;

pub const CAP: u64 = 0x00;
pub const CC: u64 = 0x14;
pub const CSTS: u64 = 0x1C;
pub const AQA: u64 = 0x24;
pub const ASQ: u64 = 0x28;
pub const ACQ: u64 = 0x30;
pub const CSTS_RDY: u32 = 1 << 0;
pub const CSTS_CFS: u32 = 1 << 1;
/// CC: enabled, NVM commands, round robin, 64-byte submissions, 16-byte
/// completions; the size of its pages goes beside.
pub const CC_ENABLE: u32 = 1 | 6 << 16 | 4 << 20;

pub const ADMIN_CREATE_SQ: u8 = 0x01;
pub const ADMIN_CREATE_CQ: u8 = 0x05;
pub const ADMIN_LOG: u8 = 0x02;
pub const ADMIN_IDENTIFY: u8 = 0x06;
pub const IO_FLUSH: u8 = 0x00;
pub const IO_WRITE: u8 = 0x01;
pub const IO_READ: u8 = 0x02;
pub const IO_DATASET: u8 = 0x09;

/// Entries in each of jinxed's queues, unless the controller takes fewer.
pub const QUEUE: u16 = 16;

/// What CAP says: the most entries a queue may have, the doorbells'
/// stride (4 << DSTRD bytes), the time the controller may take to get
/// ready (in 500 ms), and whether it takes NVM commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub max_entries: u32,
    pub stride: u32,
    pub timeout: u32,
    pub nvm: bool,
    /// The smallest memory page it takes, in bytes.
    pub page: u64,
}

pub fn caps(cap: u64) -> Caps {
    Caps {
        max_entries: (cap & 0xFFFF) as u32 + 1,
        stride: ((cap >> 32) & 0xF) as u32,
        timeout: ((cap >> 24) & 0xFF) as u32,
        nvm: cap >> 37 & 1 != 0,
        page: 4096 << ((cap >> 48) & 0xF),
    }
}

/// The register offset of queue `queue`'s doorbell: the submission
/// tail, or the completion head.
pub fn doorbell(stride: u32, queue: u16, completion: bool) -> u64 {
    0x1000 + (2 * queue as u64 + completion as u64) * (4u64 << stride)
}

/// The registers jinxed writes, up to the I/O queue's completion doorbell.
pub fn regs_len(stride: u32) -> u64 {
    doorbell(stride, 1, true) + 4
}

/// A submission queue entry.
pub type Sqe = [u32; 16];

fn sqe(opcode: u8, nsid: u32, prp: u64) -> Sqe {
    let mut e = [0u32; 16];
    e[0] = opcode as u32;
    e[1] = nsid;
    e[6] = prp as u32;
    e[7] = (prp >> 32) as u32;
    e
}

/// IDENTIFY: `cns` 1 the controller, 0 namespace `nsid`, 2 the namespaces
/// after `nsid`; 4 KiB to `prp`.
pub fn identify(cns: u8, nsid: u32, prp: u64) -> Sqe {
    let mut e = sqe(ADMIN_IDENTIFY, nsid, prp);
    e[10] = cns as u32;
    e
}

/// Creates I/O completion queue `qid` of `entries` at `prp`, polled.
pub fn create_cq(qid: u16, entries: u16, prp: u64) -> Sqe {
    let mut e = sqe(ADMIN_CREATE_CQ, 0, prp);
    e[10] = (entries as u32 - 1) << 16 | qid as u32;
    e[11] = 1; // physically contiguous, no interrupts
    e
}

/// Creates I/O submission queue `qid` of `entries` at `prp`, whose
/// completions go to queue `cq`.
pub fn create_sq(qid: u16, entries: u16, prp: u64, cq: u16) -> Sqe {
    let mut e = sqe(ADMIN_CREATE_SQ, 0, prp);
    e[10] = (entries as u32 - 1) << 16 | qid as u32;
    e[11] = (cq as u32) << 16 | 1;
    e
}

/// The first 512 bytes of log page `log` (2: the disk's health) to `prp`.
pub fn log(log: u8, prp: u64) -> Sqe {
    let mut e = sqe(ADMIN_LOG, u32::MAX, prp);
    e[10] = log as u32 | (512 / 4 - 1) << 16;
    e
}

/// Frees the blocks of the one range at `prp` (`range`).
pub fn deallocate(nsid: u32, prp: u64) -> Sqe {
    let mut e = sqe(IO_DATASET, nsid, prp);
    e[11] = 1 << 2;
    e
}

pub fn range(lba: u64, n: u32) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[4..8].copy_from_slice(&n.to_le_bytes());
    r[8..].copy_from_slice(&lba.to_le_bytes());
    r
}

/// Whether the controller takes `deallocate` (ONCS, from IDENTIFY
/// CONTROLLER).
pub fn deallocates(page: &[u8; 4096]) -> bool {
    page[520] & 1 << 2 != 0
}

pub fn flush(nsid: u32) -> Sqe {
    sqe(IO_FLUSH, nsid, 0)
}

/// A completion's command id and status, if its phase bit is `phase`
/// (the controller wrote it this time round the queue).
pub fn cqe_done(dw3: u32, phase: bool) -> Option<(u16, u16)> {
    let p = dw3 >> 16 & 1 != 0;
    (p == phase).then_some((dw3 as u16, (dw3 >> 17) as u16))
}

/// The model, bytes 24-63 of IDENTIFY CONTROLLER.
pub fn ctrl_model(page: &[u8; 4096]) -> [u8; 40] {
    let mut m = [b' '; 40];
    for (d, &s) in m.iter_mut().zip(&page[24..64]) {
        *d = super::printable(s);
    }
    m
}

/// The numbers of the namespaces there are, from IDENTIFY's list of them.
pub fn active(page: &[u8; 4096]) -> impl Iterator<Item = u32> + '_ {
    page.as_chunks().0.iter().map(|&b| u32::from_le_bytes(b)).take_while(|&n| n != 0)
}

/// A namespace: a disk of its own, of blocks jinxed takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ns {
    pub id: u32,
    pub sectors: u64,
    /// The size of its blocks (`wide::shift`).
    pub shift: u8,
    /// Bytes of metadata that go with each block, and whether they come
    /// right after it (or all after the last block).
    meta: usize,
    inline: bool,
    /// The type of its protection information (0: none), which the
    /// controller makes, checks and may keep to itself.
    protected: u8,
}

/// The most metadata a block may have.
const META_MAX: usize = 128;
/// The bytes of protection information (with a guard of 16 bits).
const PI: usize = 8;

/// The namespace IDENTIFY says `id` is, if the format in use is one jinxed
/// takes; None for other formats, a format past the ones it lists (NLBAF),
/// or a namespace of no blocks. `wide_guard`: the controller also has
/// protection information of other sizes.
pub fn namespace(id: u32, page: &[u8; 4096], wide_guard: bool) -> Option<Ns> {
    let nsze = u64::from_le_bytes(page[0..8].try_into().ok()?);
    let flbas = page[26];
    let index = (flbas & 0xF) as usize | (((flbas >> 5) & 0x3) as usize * 16);
    if index > page[25] as usize || index > 63 {
        return None;
    }
    let f = &page[128 + 4 * index..][..4];
    let meta = u16::from_le_bytes([f[0], f[1]]) as usize;
    let shift = wide::shift(1u32.checked_shl(f[2] as u32)?)?;
    let protected = page[29] & 7;
    // shortcut: protection information with a guard of 32 or 64 bits is not
    // told from the one of 16 and other metadata: that needs IDENTIFY of the
    // NVM command set, add it if a disk formatted so turns up.
    let good = meta <= META_MAX && (protected == 0 || meta == PI || meta > PI && !wide_guard);
    // Metadata that is the protection information only never leaves the
    // controller (PRACT).
    let meta = if protected != 0 && meta == PI { 0 } else { meta };
    let sectors = wide::sectors(nsze, shift);
    (good && sectors > 0).then_some(Ns { id, sectors, shift, meta, inline: flbas & 1 << 4 != 0, protected })
}

/// The bytes jinxed's buffer holds: the most one command moves.
const BUF: usize = MAX_RUN * SECTOR;

impl Ns {
    fn block(&self) -> usize {
        SECTOR << self.shift
    }

    /// The most sectors one command moves, when it may move `bytes`.
    fn most(&self, bytes: usize) -> usize {
        (bytes / (self.block() + self.meta)).max(1) << self.shift
    }

    /// Where in the buffer block `i` of `n` is, and its metadata.
    fn places(&self, i: usize, n: usize) -> (usize, usize) {
        let (b, m) = (self.block(), self.meta);
        if self.inline { (i * (b + m), i * (b + m) + b) } else { (i * b, n * b + i * m) }
    }

    /// Reads (or writes) `n` blocks from sector `lba` on, to (or from) the
    /// buffer at `buf`, of pages of `page` bytes in a row; `list` has the
    /// pages after its first.
    fn rw(&self, write: bool, lba: u64, n: usize, buf: u64, page: u64, list: u64) -> Sqe {
        let lba = lba >> self.shift;
        let mut e = sqe(if write { IO_WRITE } else { IO_READ }, self.id, buf);
        let beside = !self.inline && self.meta > 0;
        let bytes = n * (self.block() + if self.inline { self.meta } else { 0 });
        // The second pointer: the second page, or the list of the pages
        // after the first.
        let second = match (bytes as u64).div_ceil(page) {
            1 => 0,
            2 => buf + page,
            _ => list,
        };
        let meta = if beside { buf + (n * self.block()) as u64 } else { 0 };
        for (i, v) in [(4, meta), (8, second), (10, lba)] {
            e[i] = v as u32;
            e[i + 1] = (v >> 32) as u32;
        }
        e[12] = n as u32 - 1;
        if self.protected != 0 {
            // PRACT, and on a read the guard is checked. Types 1 and 2 want
            // the block's number for a tag.
            e[12] |= 1 << 29 | (!write as u32) << 28;
            e[14] = lba as u32;
        }
        e
    }
}

/// Polls of 1 us before a command is given up, per queue: 5 s, and 30 s
/// for reads, writes and flushes, which a disk may try again on its own.
const TIMEOUT_US: [u32; 2] = [5_000_000, 30_000_000];
/// The largest of the controller's pages jinxed takes.
const PAGE_MAX: u64 = 65536;

#[derive(Debug)]
pub struct IoError;

/// A controller. `mem` is where its memory is, below: queues of a page each
/// (submission and completion, admin then I/O), the buffer, and the list of
/// the buffer's pages but the first.
pub struct Ctrl<R> {
    regs: R,
    caps: Caps,
    mem: u64,
    /// Where each queue is in turn, admin then I/O: the next submission
    /// slot, the next completion slot and its phase.
    tail: [u16; 2],
    head: [u16; 2],
    phase: [bool; 2],
    cid: u16,
    /// A command ran past its time limit and the controller did not start
    /// again: it may still write to the buffer later, so it is not used
    /// again.
    failed: bool,
    /// The most bytes one command moves.
    most: usize,
    frees: bool,
    wide_guard: bool,
    model: [u8; 40],
}

impl<R: Regs> Ctrl<R> {
    /// Starts a controller. `map` gives so many bytes of its registers, and
    /// `memory` so many frames in a row, identity-mapped and used by nothing
    /// else from then on.
    pub fn detect(mut map: impl FnMut(u64) -> Option<R>, memory: impl FnOnce(u64) -> Option<u64>) -> Option<Ctrl<R>> {
        let regs = map(4096)?;
        let caps = caps(regs.r32(CAP) as u64 | (regs.r32(CAP + 4) as u64) << 32);
        // (All ones: nothing is there.)
        if !caps.nvm || caps.max_entries < 2 || caps.page > PAGE_MAX || regs.r32(CSTS) == u32::MAX {
            return None;
        }
        let regs = map(regs_len(caps.stride))?;
        // As many pages more as the first of its larger ones may be away.
        let at = memory((4 * caps.page + BUF as u64 + 4096 + caps.page - 4096) / 4096)?;
        let mem = at.next_multiple_of(caps.page);
        let mut c = Ctrl {
            regs,
            caps,
            mem,
            tail: [0; 2],
            head: [0; 2],
            phase: [true; 2],
            cid: 0,
            failed: false,
            most: BUF,
            frees: false,
            wide_guard: false,
            model: [b' '; 40],
        };
        for i in 1..BUF as u64 / caps.page {
            // SAFETY: the list's page, after the buffer.
            unsafe { write_volatile((c.list() + 8 * (i - 1)) as *mut u64, c.buf() + i * caps.page) };
        }
        if !c.start() {
            return None;
        }
        c.submit(0, identify(1, 0, c.buf())).ok()?;
        let page = c.page();
        c.model = ctrl_model(page);
        // MDTS: its pages as a power of two, 0 for no limit.
        if page[77] != 0 {
            c.most = (caps.page << page[77].min(16)).min(BUF as u64) as usize;
        }
        c.frees = deallocates(page);
        c.wide_guard = page[97] & 1 << 7 != 0; // CTRATT, ELBAS
        Some(c)
    }

    fn buf(&self) -> u64 {
        self.mem + 4 * self.caps.page
    }

    fn list(&self) -> u64 {
        self.buf() + BUF as u64
    }

    /// The submission (or completion) queue `q`.
    fn queue(&self, q: usize, completion: bool) -> u64 {
        self.mem + (2 * q as u64 + completion as u64) * self.caps.page
    }

    /// The entries of the I/O queue (the admin one always has `QUEUE`).
    fn entries(&self, q: usize) -> u16 {
        if q == 0 { QUEUE } else { self.caps.max_entries.min(QUEUE as u32) as u16 }
    }

    /// The first 4 KiB of the buffer, between two commands.
    fn page(&self) -> &'static [u8; 4096] {
        // SAFETY: jinxed's own memory; no command runs while one looks.
        unsafe { &*(self.buf() as *const [u8; 4096]) }
    }

    fn w64(&self, r: u64, v: u64) {
        self.regs.w32(r, v as u32);
        self.regs.w32(r + 4, (v >> 32) as u32);
    }

    /// Waits for CSTS.RDY to be `ready`; false on a fatal status (a reset
    /// clears one) or the time limit: CAP.TO, in 500 ms, from 1 s to 10 s.
    fn wait_ready(&self, ready: bool) -> bool {
        let mut well = false;
        self.regs.until(self.caps.timeout.clamp(2, 20) * 500_000, || {
            let s = self.regs.r32(CSTS);
            well = s != u32::MAX && (s & CSTS_RDY != 0) == ready && !(ready && s & CSTS_CFS != 0);
            well || s == u32::MAX || ready && s & CSTS_CFS != 0
        });
        well
    }

    /// Resets the controller, and starts it with empty queues: at boot, and
    /// after a command that ran past its time limit.
    fn start(&mut self) -> bool {
        self.regs.w32(CC, 0);
        if !self.wait_ready(false) {
            return false;
        }
        // SAFETY: the queues' own pages; the stopped controller lets go of
        // them.
        unsafe { core::ptr::write_bytes(self.mem as *mut u8, 0, 4 * self.caps.page as usize) };
        (self.tail, self.head, self.phase) = ([0; 2], [0; 2], [true; 2]);
        let n = QUEUE as u32 - 1;
        self.regs.w32(AQA, n << 16 | n);
        self.w64(ASQ, self.queue(0, false));
        self.w64(ACQ, self.queue(0, true));
        self.regs.w32(CC, CC_ENABLE | (self.caps.page.trailing_zeros() - 12) << 7);
        let n = self.entries(1);
        self.wait_ready(true)
            && self.command(0, create_cq(1, n, self.queue(1, true))) == Some(true)
            && self.command(0, create_sq(1, n, self.queue(1, false), 1)) == Some(true)
    }

    /// Runs `e` on queue `q`. A command past its time limit resets the
    /// controller.
    fn submit(&mut self, q: usize, e: Sqe) -> Result<(), IoError> {
        if self.failed {
            return Err(IoError);
        }
        let done = self.command(q, e);
        if done.is_none() {
            self.failed = !self.start();
        }
        if done == Some(true) { Ok(()) } else { Err(IoError) }
    }

    /// Puts `e` in queue `q` with a command id of its own, rings its
    /// doorbell, and waits for its completion: whether it went well; None
    /// past its time limit.
    fn command(&mut self, q: usize, mut e: Sqe) -> Option<bool> {
        self.cid = self.cid.wrapping_add(1);
        let (cid, entries) = (self.cid, self.entries(q));
        e[0] = (e[0] & 0xFFFF) | (cid as u32) << 16;
        // SAFETY: a slot of the queue's own page.
        unsafe { write_volatile((self.queue(q, false) + self.tail[q] as u64 * 64) as *mut Sqe, e) };
        self.tail[q] = (self.tail[q] + 1) % entries;
        self.regs.w32(doorbell(self.caps.stride, q as u16, false), self.tail[q] as u32);
        for _ in 0..TIMEOUT_US[q] {
            // SAFETY: as above.
            let dw3 = unsafe { read_volatile((self.queue(q, true) + self.head[q] as u64 * 16 + 12) as *const u32) };
            let Some((id, status)) = cqe_done(dw3, self.phase[q]) else {
                self.regs.delay(1);
                continue;
            };
            self.head[q] = (self.head[q] + 1) % entries;
            self.phase[q] ^= self.head[q] == 0;
            self.regs.w32(doorbell(self.caps.stride, q as u16, true), self.head[q] as u32);
            if id == cid {
                return Some(status == 0);
            }
        }
        None
    }

    /// Puts its namespaces that jinxed takes in `out`, as many as fit; how
    /// many those are, and how many jinxed does not take.
    pub fn namespaces(&mut self, out: &mut [Option<Ns>]) -> (usize, usize) {
        let mut ids = [0; 32];
        if self.submit(0, identify(2, 0, self.buf())).is_ok() {
            ids.iter_mut().zip(active(self.page())).for_each(|(i, n)| *i = n);
        } else if self.submit(0, identify(1, 0, self.buf())).is_ok() {
            // Before NVMe 1.1 there was no list: all up to a number, or none.
            let last = self.page()[516..520].iter().rev().fold(0, |n, &b| n << 8 | b as u32);
            ids.iter_mut().zip(1..=last).for_each(|(i, n)| *i = n);
        }
        let (mut n, mut other, mut failed) = (0, 0, 0);
        for id in ids.into_iter().take_while(|&i| i != 0) {
            if n == out.len() || failed == 8 {
                break;
            }
            if self.submit(0, identify(0, id, self.buf())).is_err() {
                failed += 1;
                continue;
            }
            match namespace(id, self.page(), self.wide_guard) {
                Some(ns) => {
                    out[n] = Some(ns);
                    n += 1;
                }
                None => other += 1,
            }
        }
        (n, other)
    }

    pub fn model(&self) -> &str {
        model_str(&self.model)
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        if self.frees { u32::MAX } else { 0 }
    }

    pub fn discard(&mut self, ns: &Ns, lba: u64, n: u32) -> Result<(), IoError> {
        // SAFETY: jinxed's own memory, which no command uses now.
        unsafe { write_volatile(self.buf() as *mut [u8; 16], range(lba >> ns.shift, n >> ns.shift)) };
        self.submit(1, deallocate(ns.id, self.buf()))
    }

    pub fn health(&mut self) -> Option<Health> {
        self.submit(0, log(2, self.buf())).ok()?;
        Some(health::nvme(self.page().first_chunk()?))
    }

    /// Reads the sectors from `lba` on into `buf` (whole blocks).
    pub fn read(&mut self, ns: &Ns, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        for (at, part) in runs(ns.sectors, lba, buf.len(), ns.most(self.most)).ok_or(IoError)? {
            let blocks = buf[part].chunks_exact_mut(ns.block());
            let n = blocks.len();
            self.submit(1, ns.rw(false, at, n, self.buf(), self.caps.page, self.list()))?;
            for (i, b) in blocks.enumerate() {
                // SAFETY: block `i` is inside the buffer (`most`).
                unsafe { core::ptr::copy_nonoverlapping((self.buf() as *const u8).add(ns.places(i, n).0), b.as_mut_ptr(), b.len()) };
            }
        }
        Ok(())
    }

    /// Writes `buf` (whole blocks) from `lba` on.
    pub fn write(&mut self, ns: &Ns, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        for (at, part) in runs(ns.sectors, lba, buf.len(), ns.most(self.most)).ok_or(IoError)? {
            let blocks = buf[part].chunks_exact(ns.block());
            let n = blocks.len();
            for (i, b) in blocks.enumerate() {
                let (data, meta) = ns.places(i, n);
                // SAFETY: as in `read`.
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), (self.buf() as *mut u8).add(data), b.len());
                    core::ptr::write_bytes((self.buf() as *mut u8).add(meta), 0, ns.meta);
                }
            }
            self.submit(1, ns.rw(true, at, n, self.buf(), self.caps.page, self.list()))?;
        }
        Ok(())
    }

    pub fn flush(&mut self, ns: &Ns) -> Result<(), IoError> {
        self.submit(1, flush(ns.id))
    }
}
