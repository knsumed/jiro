//! PCI configuration space, through the legacy ports 0xCF8 / 0xCFC, and for
//! what is behind an Intel VMD through the memory it has for that.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion};
use jinxed::nic::is_wired;
use jinxed::storage::vmd;

use crate::arch::{inl, outl};
use crate::mmio;

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

/// A device function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Device {
    bus: u8,
    slot: u8,
    func: u8,
    /// Behind a VMD: where its registers are mapped. 0: not.
    regs: u64,
}

impl Device {
    /// The one at that `place`.
    pub fn at((bus, slot, func): (u8, u8, u8)) -> Device {
        Device { bus, slot, func, regs: 0 }
    }

    /// An Intel VMD: a bridge of its own kind.
    pub fn is_vmd(&self) -> bool {
        vmd::is(self.vendor_device())
    }

    fn address(&self, offset: u8) -> u32 {
        0x8000_0000 | (self.bus as u32) << 16 | (self.slot as u32) << 11 | (self.func as u32) << 8 | (offset as u32 & 0xFC)
    }

    /// Class, subclass and programming interface.
    pub fn class(&self) -> (u8, u8, u8) {
        let v = self.read(8);
        ((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8)
    }

    /// The memory address in BAR `n` (with the next BAR for a 64-bit
    /// one); None for an I/O BAR or an empty one.
    pub fn memory_bar(&self, n: u8) -> Option<u64> {
        let lo = self.read(0x10 + 4 * n);
        if lo & 1 != 0 {
            return None;
        }
        let hi = if lo & 0b110 == 0b100 { self.read(0x14 + 4 * n) as u64 } else { 0 };
        let base = hi << 32 | (lo & !0xF) as u64;
        (base != 0).then_some(base)
    }

    /// Memory BAR `n` and its size: all ones are written and read back,
    /// with memory decoding off, then the BAR is put back.
    pub fn memory_bar_sized(&self, n: u8) -> Option<(u64, u64)> {
        let base = self.memory_bar(n)?;
        let lo_at = 0x10 + 4 * n;
        let lo = self.read(lo_at);
        let wide = lo & 0b110 == 0b100;
        let command = self.read(4) & 0xFFFF;
        self.write(4, command & !0b10);
        self.write(lo_at, 0xFFFF_FFFF);
        let lo_mask = self.read(lo_at) & !0xF;
        self.write(lo_at, lo);
        let mut mask = 0xFFFF_FFFF_0000_0000 | lo_mask as u64;
        if wide {
            let hi = self.read(lo_at + 4);
            self.write(lo_at + 4, 0xFFFF_FFFF);
            mask = (self.read(lo_at + 4) as u64) << 32 | lo_mask as u64;
            self.write(lo_at + 4, hi);
        }
        self.write(4, command);
        let size = (!mask).wrapping_add(1);
        (lo_mask != 0 && size != 0).then_some((base, size))
    }

    /// Bus, device and function.
    pub fn place(&self) -> (u8, u8, u8) {
        (self.bus, self.slot, self.func)
    }

    /// 0: a device, 1: a bridge to another bus, 2: a CardBus one.
    pub fn kind(&self) -> u32 {
        self.read(0x0C) >> 16 & 0x7F
    }

    /// Whether it is a bridge of the PC's own, to be left as it is.
    pub fn is_bridge(&self) -> bool {
        let (class, (vendor, device)) = (self.class().0, self.vendor_device());
        class == 6 && !is_wired(class, vendor, device)
    }

    /// Whether a driver of jinxed has it: only they let a device reach the
    /// memory (`init`).
    pub fn driven(&self) -> bool {
        self.read(4) & 0b100 != 0
    }

    /// Where its capability `id` is.
    pub fn capability(&self, id: u8) -> Option<u8> {
        if self.read(4) >> 16 & 1 << 4 == 0 {
            return None;
        }
        let mut at = self.read(0x34) as u8 & 0xFC;
        for _ in 0..48 {
            if at < 0x40 {
                return None;
            }
            let v = self.read(at);
            if v as u8 == id {
                return Some(at);
            }
            at = (v >> 8) as u8 & 0xFC;
        }
        None
    }

    /// Full power (D0), with the addresses it had: some lose them.
    fn wake(&self) {
        let Some(at) = self.capability(1).map(|at| at + 4) else { return };
        let state = self.read(at);
        if state & 0b11 == 0 {
            return;
        }
        let kept: [u32; 6] = core::array::from_fn(|i| self.read(0x10 + 4 * i as u8));
        let command = self.read(4) & 0xFFFF;
        self.write(at, state & !0b11);
        crate::arch::clock::delay_us(10_000);
        for (i, v) in kept.into_iter().enumerate() {
            self.write(0x10 + 4 * i as u8, v);
        }
        self.write(4, command);
    }

    /// Its line to the PC stays awake (no ASPM).
    pub fn line_awake(&self) {
        if let Some(at) = self.capability(0x10).map(|at| at + 0x10) {
            // The upper half is flags that a one clears.
            self.write(at, self.read(at) & 0xFFFF & !0b11);
        }
    }

    /// No interrupts by messages (MSI, MSI-X): they would come at vectors the
    /// firmware chose.
    fn quiet_messages(&self) {
        for (id, on) in [(0x05, 1 << 16), (0x11, 1 << 31)] {
            if let Some(at) = self.capability(id) {
                let v = self.read(at);
                if v & on != 0 {
                    self.write(at, v & !on);
                }
            }
        }
    }

    /// Lets the device answer memory and read and write memory itself.
    pub fn enable_memory_and_dma(&self) {
        let command = self.read(4) & 0xFFFF;
        self.write(4, command | 0b110);
    }

    pub fn read(&self, offset: u8) -> u32 {
        if self.regs != 0 {
            // SAFETY: `find_behind` mapped the function's page.
            return unsafe { read_volatile((self.regs + (offset & 0xFC) as u64) as *const u32) };
        }
        unsafe {
            outl(ADDRESS, self.address(offset));
            inl(DATA)
        }
    }

    pub fn write(&self, offset: u8, v: u32) {
        if self.regs != 0 {
            // SAFETY: as in `read`.
            return unsafe { write_volatile((self.regs + (offset & 0xFC) as u64) as *mut u32, v) };
        }
        unsafe {
            outl(ADDRESS, self.address(offset));
            outl(DATA, v);
        }
    }

    pub fn vendor_device(&self) -> (u16, u16) {
        let v = self.read(0);
        (v as u16, (v >> 16) as u16)
    }

    /// The I/O port base in BAR `n`, if it is an I/O BAR.
    pub fn io_bar(&self, n: u8) -> Option<u16> {
        let bar = self.read(0x10 + 4 * n);
        let base = (bar & 0xFFFC) as u16;
        // A base of 0 means the firmware gave it no ports.
        (bar & 1 == 1 && base != 0).then_some(base)
    }

    /// Lets the device answer I/O ports and read and write memory itself.
    pub fn enable_io_and_dma(&self) {
        let command = self.read(4) & 0xFFFF;
        self.write(4, command | 0b101);
    }
}

/// The most functions jinxed knows: a large workstation has about 200.
const MOST: usize = 256;
static mut ALL: ([Device; MOST], usize) = ([Device { bus: 0, slot: 0, func: 0, regs: 0 }; MOST], 0);

/// Every device function, on every bus, as `init` found them.
pub fn devices() -> impl Iterator<Item = Device> {
    // SAFETY: written once, at boot.
    let all = unsafe { &*core::ptr::addr_of!(ALL) };
    all.0[..all.1].iter().copied()
}

/// Finds all there is, once: 256 buses take some 20 ms. And makes the devices
/// as jinxed's drivers want them, for firmware leaves them otherwise: awake,
/// reached through their bridges, and none of them writing to the memory or
/// sending interrupts by itself. Call before any driver.
pub fn init() {
    // SAFETY: at boot, before anything else asks.
    let all = unsafe { &mut *core::ptr::addr_of_mut!(ALL) };
    for d in search().take(MOST) {
        all.0[all.1] = d;
        all.1 += 1;
    }
    devices().for_each(settle);
}

/// As `init` says.
fn settle(d: Device) {
    let command = d.read(4) & 0xFFFF;
    if d.kind() == 1 {
        d.write(4, command | 0b111);
        return;
    }
    d.wake();
    d.quiet_messages();
    // The USB controllers are taken from the firmware first, which plays a
    // keyboard with them; the screen is the firmware's; and host bridges
    // are no device.
    if !matches!(d.class(), (0x0C, 0x03, _) | (0x03, ..)) && !d.is_bridge() {
        d.write(4, command & !0b100);
    }
}

/// The configuration space of a VMD's bus, at that physical address.
struct Behind<'a>(&'a mut FrameAllocator, u64);

impl Behind<'_> {
    fn page(&self, (bus, slot, func): vmd::Place) -> u64 {
        self.1 + ((bus as u64) << 20 | (slot as u64) << 15 | (func as u64) << 12)
    }
}

impl vmd::Config for Behind<'_> {
    fn read(&mut self, at: vmd::Place, offset: u8) -> u32 {
        let page = self.page(at);
        // SAFETY: mapped for it, and inside the BAR (`vmd::set_up` keeps to
        // the buses there are).
        mmio::poke(self.0, page, 0x1000, |v| unsafe { read_volatile((v + offset as u64) as *const u32) }).unwrap_or(!0)
    }

    fn write(&mut self, at: vmd::Place, offset: u8, v: u32) {
        let page = self.page(at);
        // SAFETY: as in `read`.
        mmio::poke(self.0, page, 0x1000, |a| unsafe { write_volatile((a + offset as u64) as *mut u32, v) });
    }
}

/// Adds what is behind Intel's VMDs to `devices`. After `init`, before any
/// driver.
pub fn find_behind(frames: &mut FrameAllocator, ram: &[MemRegion]) {
    use core::fmt::Write;
    for d in devices().filter(Device::is_vmd) {
        // No memory yet: what is behind it may still be at work.
        d.write(4, d.read(4) & 0xFFFF & !0b100);
        let log = &mut crate::serial::Serial;
        let ok = |b: &(u64, u64)| device_memory_ok(ram, b.0, b.1, crate::arch::phys_bits());
        // One bus at least, or what is asked of it is not its own.
        let config = d.memory_bar_sized(0).filter(ok).filter(|c| c.1 >= vmd::BUS);
        let window = d.memory_bar_sized(2).filter(ok);
        let first = vmd::first_bus(d.vendor_device().1, d.read(0x40), d.read(0x44));
        let _ = write!(log, "vmd: {:04x}, registers {config:x?}, addresses {window:x?}, first bus {first:?}: ", d.vendor_device().1);
        let (Some(config), Some(window), Some(first)) = (config, window, first) else {
            let _ = writeln!(log, "left alone, its disks are not seen (no VMD in the firmware's settings shows them, but a Windows on them may then not start)");
            continue;
        };
        d.write(4, d.read(4) & 0xFFFF | 0b10);
        let buses = (config.1 >> 20).min(256 - first as u64).min(255) as u8;
        let mut found = [None; 32];
        let mut n = 0;
        let mut c = Behind(frames, config.0);
        vmd::set_up(&mut c, first, buses, window, |at| {
            if n < found.len() {
                found[n] = Some(at);
                n += 1;
            }
        });
        let mut disks = 0;
        for at in found.into_iter().flatten() {
            let page = c.page(at);
            let Some(regs) = mmio::map(c.0, page, 0x1000) else { break };
            let one = Device { bus: first + at.0, slot: at.1, func: at.2, regs };
            // SAFETY: at boot, before any driver looks at the list.
            let all = unsafe { &mut *addr_of_mut!(ALL) };
            if all.1 == MOST {
                break;
            }
            all.0[all.1] = one;
            all.1 += 1;
            settle(one);
            disks += (one.class().0 == 1) as usize;
        }
        // What is behind it reaches the memory through it.
        d.enable_memory_and_dma();
        let _ = writeln!(log, "{n} functions, {disks} of them for disks");
    }
}

fn search() -> impl Iterator<Item = Device> {
    (0..=255u8).flat_map(|bus| (0..32u8).map(move |slot| (bus, slot))).filter(|&(bus, slot)| {
        Device::at((bus, slot, 0)).vendor_device().0 != 0xFFFF
    }).flat_map(|(bus, slot)| (0..8u8).map(move |func| Device::at((bus, slot, func)))).filter(|d| {
        let first = Device::at((d.bus, d.slot, 0));
        let present = d.vendor_device().0 != 0xFFFF;
        // Functions above 0 exist only on multi-function devices.
        present && (d.func == 0 || first.read(0x0C) >> 16 & 0x80 != 0)
    })
}

/// The first device with this vendor and device id.
pub fn find(vendor: u16, device: u16) -> Option<Device> {
    devices().find(|d| d.vendor_device() == (vendor, device))
}
