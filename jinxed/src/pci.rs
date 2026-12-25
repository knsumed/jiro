//! PCI configuration space, through the legacy ports 0xCF8 / 0xCFC.

use crate::arch::{inl, outl};

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

/// A device function.
#[derive(Clone, Copy)]
pub struct Device {
    bus: u8,
    slot: u8,
    func: u8,
}

impl Device {
    /// Its bus, slot and function.
    pub fn place(&self) -> (u8, u8, u8) {
        (self.bus, self.slot, self.func)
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

/// Every device function, on every bus.
pub fn devices() -> impl Iterator<Item = Device> {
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
