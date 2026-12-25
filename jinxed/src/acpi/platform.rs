//! What the ACPI tables say of the machine under its devices: its interrupt
//! controllers (MADT), its timers (HPET, the ACPI PM timer), and which old
//! PC parts it may lack (FADT). Written from the ACPI specification 6.5.

use super::{bytes, each, port, table, u32_at, u64_at, Phys};

/// An I/O APIC: its registers, and the number of its first input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoApic {
    pub at: u64,
    pub base: u32,
}

/// Where one of the 16 old interrupts comes in, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub gsi: u32,
    pub low: bool,
    pub level: bool,
}

pub const MAX_IO_APICS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    /// The local APIC's registers (0: no table says).
    pub lapic: u64,
    pub io_apics: [IoApic; MAX_IO_APICS],
    pub irqs: [Route; 16],
    /// The local APIC's input (LINT0 or LINT1) that non-maskable interrupts
    /// come in by, and if it is active low.
    pub nmi: Option<(u8, bool)>,
    /// There are two 8259 as in every old PC: true if no table denies it.
    pub old_pics: bool,
    /// "Hardware-reduced": none of the old parts can be counted on.
    pub reduced: bool,
    /// The HPET's registers (0: no table).
    pub hpet: u64,
    /// The PM timer's port (0: none), and if it counts in 32 bits, not 24.
    pub pm_timer: u16,
    pub pm_timer_32: bool,
}

impl Platform {
    /// A PC whose tables say nothing.
    pub const OLD: Platform = Platform {
        lapic: 0,
        io_apics: [IoApic { at: 0, base: 0 }; MAX_IO_APICS],
        irqs: {
            let mut all = [Route { gsi: 0, low: false, level: false }; 16];
            let mut i = 0;
            while i < 16 {
                all[i].gsi = i as u32;
                i += 1;
            }
            all
        },
        nmi: None,
        old_pics: true,
        reduced: false,
        hpet: 0,
        pm_timer: 0,
        pm_timer_32: false,
    };

    fn madt(&mut self, t: &[u8]) {
        self.lapic = u32_at(t, 36) as u64;
        self.old_pics = u32_at(t, 40) & 1 != 0;
        // MPS INTI flags: polarity in two bits (3: low), then the trigger
        // (3: level). 0 is what the bus does: high and edge for ISA.
        let how = |at: usize| {
            let f = u16::from_le_bytes(bytes(t, at));
            (f & 3 == 3, f >> 2 & 3 == 3)
        };
        let mut n = 0;
        let mut at = 44;
        while let Some(&[kind, len]) = t.get(at..at + 2).and_then(|b| <&[u8; 2]>::try_from(b).ok()) {
            if len < 2 || at + len as usize > t.len() {
                break;
            }
            match (kind, len) {
                (1, 12..) if n < MAX_IO_APICS && u32_at(t, at + 4) != 0 => {
                    self.io_apics[n] = IoApic { at: u32_at(t, at + 4) as u64, base: u32_at(t, at + 8) };
                    n += 1;
                }
                // Bus 0 is ISA, the only one there is.
                (2, 10..) if t[at + 2] == 0 && t[at + 3] < 16 => {
                    let (low, level) = how(at + 8);
                    self.irqs[t[at + 3] as usize] = Route { gsi: u32_at(t, at + 4), low, level };
                }
                // For all CPUs or for one: jinxed runs on the first only, and
                // no machine wires them differently.
                (4, 6..) if t[at + 5] < 2 => self.nmi = Some((t[at + 5], how(at + 3).0)),
                (5, 12..) => self.lapic = u64_at(t, at + 4),
                (10, 12..) if t[at + 8] < 2 => self.nmi = Some((t[at + 8], how(at + 2).0)),
                _ => {}
            }
            at += len as usize;
        }
    }

    fn fadt(&mut self, t: &[u8]) {
        let flags = u32_at(t, 112);
        self.pm_timer = port(t, 76, 208);
        self.pm_timer_32 = flags & 1 << 8 != 0;
        self.reduced = flags & 1 << 20 != 0;
    }
}

/// What the tables from the RSDP at `rsdp` say; what they do not is as in
/// `Platform::OLD`.
pub fn read(mem: &mut impl Phys, rsdp: u64) -> Platform {
    let mut p = Platform::OLD;
    each(mem, rsdp, |mem, at, name| {
        let _ = match name {
            b"APIC" => table(mem, at, |t| p.madt(t)),
            b"FACP" => table(mem, at, |t| p.fadt(t)),
            // Its address is a generic one, in memory.
            b"HPET" => table(mem, at, |t| p.hpet = if bytes::<1>(t, 40)[0] == 0 { u64_at(t, 44) } else { 0 }),
            _ => None,
        };
    });
    p
}

/// `f` with the name, the revision, the length and the maker's name for each
/// table (6 and 8 letters), for a report.
pub fn names(mem: &mut impl Phys, rsdp: u64, mut f: impl FnMut(&[u8; 4], u8, u32, &[u8; 14])) {
    each(mem, rsdp, |mem, at, name| {
        if let Some((rev, len, maker)) = table(mem, at, |t| (bytes::<1>(t, 8)[0], u32_at(t, 4), bytes::<14>(t, 10))) {
            f(name, rev, len, &maker);
        }
    });
}
