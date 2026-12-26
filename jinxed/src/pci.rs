//! PCI configuration space, through the legacy ports 0xCF8 / 0xCFC.

use crate::arch::{inl, outl};

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

/// A device function.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Device {
    bus: u8,
    slot: u8,
    func: u8,
}

impl Device {
    /// The one at that `place`.
    pub fn at((bus, slot, func): (u8, u8, u8)) -> Device {
        Device { bus, slot, func }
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
        unsafe {
            outl(ADDRESS, self.address(offset));
            inl(DATA)
        }
    }

    pub fn write(&self, offset: u8, v: u32) {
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
static mut ALL: ([Device; MOST], usize) = ([Device { bus: 0, slot: 0, func: 0 }; MOST], 0);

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
    for d in devices() {
        let command = d.read(4) & 0xFFFF;
        if d.kind() == 1 {
            d.write(4, command | 0b111);
            continue;
        }
        d.wake();
        d.quiet_messages();
        // The USB controllers are taken from the firmware first, which plays a
        // keyboard with them; the screen is the firmware's; and host bridges
        // are no device.
        if !matches!(d.class(), (0x0C, 0x03, _) | (0x03 | 0x06, ..)) {
            d.write(4, command & !0b100);
        }
    }
}

fn search() -> impl Iterator<Item = Device> {
    (0..=255u8).flat_map(|bus| (0..32u8).map(move |slot| (bus, slot))).filter(|&(bus, slot)| {
        Device { bus, slot, func: 0 }.vendor_device().0 != 0xFFFF
    }).flat_map(|(bus, slot)| (0..8u8).map(move |func| Device { bus, slot, func })).filter(|d| {
        let first = Device { bus: d.bus, slot: d.slot, func: 0 };
        let present = d.vendor_device().0 != 0xFFFF;
        // Functions above 0 exist only on multi-function devices.
        present && (d.func == 0 || first.read(0x0C) >> 16 & 0x80 != 0)
    })
}

/// The first device with this vendor and device id.
pub fn find(vendor: u16, device: u16) -> Option<Device> {
    devices().find(|d| d.vendor_device() == (vendor, device))
}
