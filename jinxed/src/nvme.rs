//! NVMe disks (PCI class 01:08:02, or behind an Intel SATA controller set to
//! "RST"): the namespaces of the PC's controllers
//! (`jinxed::storage::nvme`, which drives them), up to `MAX_DISKS`.

use core::ptr::addr_of_mut;

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion};
use jinxed::storage::health::Health;
use jinxed::storage::nvme::{Ctrl, IoError, Ns};
use jinxed::storage::vmd;

use crate::regs::Regs;
use crate::{mmio, pci};

/// Disks jinxed uses, on all controllers.
pub const MAX_DISKS: usize = 4;

/// The controllers in use (the disks are `Copy`, so what changes lives
/// here).
static mut CTRLS: [Option<Ctrl<Regs>>; MAX_DISKS] = [const { None }; MAX_DISKS];

/// The sector where Intel's RAID signs, at the largest size.
static mut LAST: [u8; 4096] = [0; 4096];

/// One namespace.
#[derive(Clone, Copy)]
pub struct Nvme {
    ctrl: u8,
    index: u8,
    ns: Ns,
}

impl Nvme {
    /// Starts the controllers and puts their disks in `out`.
    pub fn detect(frames: &mut FrameAllocator, ram: &[MemRegion], out: &mut [Option<Nvme>; MAX_DISKS]) {
        // SAFETY: at boot or after a sleep, before any disk is used.
        let ctrls = unsafe { &mut *addr_of_mut!(CTRLS) };
        *ctrls = [const { None }; MAX_DISKS];
        let mut n = 0;
        // Each with whether Intel's RAID may have it.
        let mut all = [None; MAX_DISKS];
        let mut free = all.iter_mut();
        let ok = |b: &(u64, u64)| device_memory_ok(ram, b.0, b.1, crate::arch::phys_bits());
        for dev in pci::devices() {
            match dev.class() {
                (0x01, 0x08, 0x02) => {
                    let Some(bar) = dev.memory_bar_sized(0).filter(ok) else { continue };
                    if let Some(f) = free.next() {
                        *f = Some((dev, bar, dev.behind_vmd()));
                    }
                }
                (0x01, 0x04 | 0x06, _) if dev.vendor_device().0 == 0x8086 && !dev.is_vmd() => {
                    let Some((phys, size)) = dev.memory_bar_sized(5).filter(ok) else { continue };
                    if size < 512 << 10 {
                        continue;
                    }
                    dev.enable_memory_and_dma();
                    let Some(regs) = mmio::map(frames, phys, 0x1000).map(Regs) else { continue };
                    for at in vmd::remapped(size, |at| regs.r32(at)) {
                        if let Some(f) = free.next() {
                            *f = Some((dev, (phys + at, vmd::REMAPPED), true));
                        }
                    }
                }
                _ => {}
            }
        }
        for (i, (dev, (phys, size), raid)) in all.into_iter().flatten().enumerate() {
            dev.enable_memory_and_dma();
            let frames = core::cell::RefCell::new(&mut *frames);
            let map = |len| if len <= size { mmio::map(&mut frames.borrow_mut(), phys, len).map(Regs) } else { None };
            let Some(mut c) = Ctrl::detect(map, |pages| frames.borrow_mut().alloc_contiguous(pages)) else {
                crate::serial::write_str("nvme: a controller jinxed cannot start\n");
                continue;
            };
            let mut found = [None; MAX_DISKS];
            let (_, other) = c.namespaces(&mut found[n..]);
            if other > 0 {
                crate::serial::write_str("nvme: a namespace has blocks jinxed cannot use\n");
            }
            for ns in found.into_iter().flatten() {
                // One disk of several, or with a cache elsewhere: written to
                // alone, all would be lost.
                // SAFETY: one thing at a time, before any disk is used.
                let sector = unsafe { &mut *addr_of_mut!(LAST) };
                if raid && !ns.sectors.checked_sub(2 << ns.shift).is_some_and(|at| c.read(&ns, at, &mut sector[..512 << ns.shift]).is_ok() && !vmd::raid_member(sector)) {
                    crate::serial::write_str("nvme: a disk is part of an Intel RAID or Optane volume, or cannot be read: left alone\n");
                    continue;
                }
                out[n] = Some(Nvme { ctrl: i as u8, index: n as u8, ns });
                n += 1;
            }
            ctrls[i] = Some(c);
        }
    }

    fn with<T>(&self, f: impl FnOnce(&mut Ctrl<Regs>, &Ns) -> Result<T, IoError>) -> Result<T, IoError> {
        // SAFETY: jinxed runs one task at a time and never switches in the
        // middle of a disk call.
        let ctrls = unsafe { &mut *addr_of_mut!(CTRLS) };
        ctrls[self.ctrl as usize].as_mut().ok_or(IoError).and_then(|c| f(c, &self.ns))
    }

    pub fn name(&self) -> &'static str {
        ["nvme0", "nvme1", "nvme2", "nvme3"][self.index as usize]
    }

    pub fn sectors(&self) -> u64 {
        self.ns.sectors
    }

    pub fn shift(&self) -> u8 {
        self.ns.shift
    }

    pub fn model(&self) -> &str {
        // SAFETY: as in `with`; only read once the controller is started.
        let ctrls = unsafe { &*addr_of_mut!(CTRLS) };
        ctrls[self.ctrl as usize].as_ref().map_or("", |c| c.model())
    }

    /// Most sectors one `discard` takes; 0: it frees none.
    pub fn frees(&self) -> u32 {
        self.with(|c, _| Ok(c.frees())).unwrap_or(0)
    }

    pub fn discard(&self, lba: u64, n: u32) -> Result<(), IoError> {
        self.with(|c, ns| c.discard(ns, lba, n))
    }

    pub fn health(&self) -> Option<Health> {
        self.with(|c, _| c.health().ok_or(IoError)).ok()
    }

    /// Reads the sectors from `lba` on into `buf` (whole blocks).
    pub fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.with(|c, ns| c.read(ns, lba, buf))
    }

    /// Writes `buf` (whole blocks) from `lba` on.
    pub fn write(&self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        self.with(|c, ns| c.write(ns, lba, buf))
    }

    pub fn flush(&self) -> Result<(), IoError> {
        self.with(|c, ns| c.flush(ns))
    }
}
