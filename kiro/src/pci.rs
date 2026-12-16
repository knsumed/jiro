//! PCI configuration space, through the legacy ports 0xCF8 / 0xCFC.

use crate::arch::{inl, outl};

const ADDRESS: u16 = 0xCF8;
const DATA: u16 = 0xCFC;

/// A device function on bus 0.
#[derive(Clone, Copy)]
pub struct Device {
    slot: u8,
    func: u8,
}

impl Device {
    fn address(&self, offset: u8) -> u32 {
        0x8000_0000 | (self.slot as u32) << 11 | (self.func as u32) << 8 | (offset as u32 & 0xFC)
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

/// Every device function on bus 0.
pub fn devices() -> impl Iterator<Item = Device> {
    (0..32u8).flat_map(|slot| (0..8u8).map(move |func| Device { slot, func })).filter(|d| {
        let first = Device { slot: d.slot, func: 0 };
        let present = d.vendor_device().0 != 0xFFFF;
        // Functions above 0 exist only on multi-function devices.
        present && (d.func == 0 || first.read(0x0C) >> 16 & 0x80 != 0)
    })
}

/// The first device with this vendor and device id.
pub fn find(vendor: u16, device: u16) -> Option<Device> {
    devices().find(|d| d.vendor_device() == (vendor, device))
}
