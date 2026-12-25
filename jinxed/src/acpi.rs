//! The few things jinxed takes from the ACPI tables by itself: how to turn
//! the machine off (the PM1 control ports and the `_S5_` sleep types, found
//! by their bytes) and how to reset it, where it tells its events, and
//! which tables have code. `aml` runs that code, `devices` knows from it
//! about the battery, the lid and the buttons.
//!
//! The tables are the firmware's: every length is checked against the
//! table's, every table by its checksum.

pub mod aml;
pub mod devices;
pub mod ec;
pub mod i2c;
pub mod platform;
#[cfg(test)]
mod tests;

/// The machine's memory: `f` on `len` bytes at physical `at`, if they can
/// be read.
pub trait Phys {
    fn peek<R>(&mut self, at: u64, len: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R>;
}

/// A register that resets the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    Port(u16),
    Memory(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Power {
    /// The PM1 control ports (0: none).
    pub pm1a: u16,
    pub pm1b: u16,
    /// SLP_TYP for soft off, for each of the two.
    pub off: Option<(u8, u8)>,
    /// Where `enable` is written to put the chipset in ACPI mode (0: it
    /// always is).
    pub smi_cmd: u16,
    pub enable: u8,
    /// The reset register and what to write there.
    pub reset: Option<(Reset, u8)>,
}

const HEADER: u64 = 36;
/// The longest table read: the largest DSDTs are under 1 MiB.
const TABLE_MAX: u64 = 4 << 20;
const FLAG_RESET: u32 = 1 << 10;
/// Address spaces of a generic address.
const IN_MEMORY: u8 = 0;
const IN_PORTS: u8 = 1;

/// `N` bytes at `at`, or zeros past the table's end: an older table is
/// shorter, and has nothing there.
fn bytes<const N: usize>(t: &[u8], at: usize) -> [u8; N] {
    t.get(at..at + N).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
}

fn u32_at(t: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes(t, at))
}

fn u64_at(t: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes(t, at))
}

fn sums_to_zero(t: &[u8]) -> bool {
    t.iter().fold(0u8, |s, &b| s.wrapping_add(b)) == 0
}

/// A PC's BIOS leaves the RSDP in the first KiB of the EBDA or between
/// 0xE0000 and 1 MiB, on 16 bytes.
pub fn find_rsdp(mem: &mut impl Phys) -> Option<u64> {
    let ebda = mem.peek(0x40E, 2, |b| u16::from_le_bytes(bytes(b, 0)) as u64 * 16)?;
    let ebda = if (0x500..=0xA_0000 - 1024).contains(&ebda) { (ebda, 1024) } else { (0xE_0000, 0) };
    [ebda, (0xE_0000, 0x2_0000)].into_iter().find_map(|(at, len)| {
        let is = |c: &[u8]| c.starts_with(b"RSD PTR ") && c.get(..20).is_some_and(sums_to_zero);
        mem.peek(at, len, |b| (0..b.len()).step_by(16).find(|&i| is(&b[i..])))?.map(|i| at + i as u64)
    })
}

/// `f` on the whole table at `at`, if it is one.
fn table<R>(mem: &mut impl Phys, at: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    let len = mem.peek(at, HEADER, |h| u32_at(h, 4) as u64)?;
    if at == 0 || !(HEADER..=TABLE_MAX).contains(&len) {
        return None;
    }
    mem.peek(at, len, |t| sums_to_zero(t).then(|| f(t)))?
}

/// `f` with the place and the name of each table the RSDP at `rsdp` leads
/// to, but for those only the FADT knows.
fn each<M: Phys>(mem: &mut M, rsdp: u64, mut f: impl FnMut(&mut M, u64, &[u8; 4])) -> Option<()> {
    // The XSDT (ACPI 2 and later) has 64-bit pointers, the RSDT 32-bit ones.
    let (rsdt, xsdt) = mem.peek(rsdp, 36, |b| {
        let ok = b.starts_with(b"RSD PTR ") && b.get(..20).is_some_and(sums_to_zero);
        ok.then(|| (u32_at(b, 16) as u64, if b[15] >= 2 && sums_to_zero(b) { u64_at(b, 24) } else { 0 }))
    })??;
    let count = |t: &[u8], size: usize| (t.len() - HEADER as usize) / size;
    let (root, size, n) = match table(mem, xsdt, |t| count(t, 8)) {
        Some(n) => (xsdt, 8, n),
        None => (rsdt, 4, table(mem, rsdt, |t| count(t, 4))?),
    };
    for i in 0..n.min(256) {
        let entry = HEADER as usize + i * size;
        let Some(at) = table(mem, root, |t| if size == 8 { u64_at(t, entry) } else { u32_at(t, entry) as u64 }) else { break };
        if let Some(name) = table(mem, at, |t| bytes::<4>(t, 0)) {
            f(mem, at, &name);
        }
    }
    Some(())
}

/// What the tables from the RSDP at `rsdp` say; `None` with no FADT.
pub fn read(mem: &mut impl Phys, rsdp: u64) -> Option<Power> {
    let mut power = None;
    let mut dsdt = 0;
    let mut off = None;
    each(mem, rsdp, |mem, at, name| match name {
        b"FACP" => (power, dsdt) = table(mem, at, |t| (Some(fadt(t)), either(t, 40, 140))).unwrap_or((None, 0)),
        b"SSDT" if off.is_none() => off = table(mem, at, soft_off).flatten(),
        _ => {}
    })?;
    let mut power: Power = power?;
    power.off = table(mem, dsdt, soft_off).flatten().or(off);
    Some(power)
}

/// An address the FADT has in two sizes: the long one, if it is there.
fn either(t: &[u8], old: usize, new: usize) -> u64 {
    match u64_at(t, new) {
        0 => u32_at(t, old) as u64,
        x => x,
    }
}

/// An I/O port the FADT has as a number and as a generic address.
fn port(t: &[u8], old: usize, new: usize) -> u16 {
    match (u32_at(t, old), bytes::<1>(t, new)[0]) {
        (0, IN_PORTS) => u16::try_from(u64_at(t, new + 4)).unwrap_or(0),
        (p, _) => u16::try_from(p).unwrap_or(0),
    }
}

/// A block of event registers: as many status bytes as enable bytes after
/// them (0: there is none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub port: u16,
    pub len: u16,
}

/// Where the machine tells that something happened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    pub pm1: [Block; 2],
    pub gpe: [Block; 2],
    /// The number of the second block's first event.
    pub gpe1_base: u16,
    /// The power button is in the PM1 registers, not a device.
    pub button: bool,
    /// The FACS, where the lock shared with the firmware is (0: none).
    pub facs: u64,
    /// The embedded controller's ports, data and command, for a machine
    /// that says them before its code can run.
    pub ec: Option<(u16, u16)>,
}

const FLAG_BUTTON_DEVICE: u32 = 1 << 4;

fn events(t: &[u8]) -> Events {
    let half = |port: u16, len: usize| Block { port, len: if port == 0 { 0 } else { bytes::<1>(t, len)[0] as u16 / 2 } };
    Events {
        pm1: [half(port(t, 56, 148), 88), half(port(t, 60, 160), 88)],
        gpe: [half(port(t, 80, 220), 92), half(port(t, 84, 232), 93)],
        gpe1_base: bytes::<1>(t, 94)[0] as u16,
        button: u32_at(t, 112) & FLAG_BUTTON_DEVICE == 0,
        facs: either(t, 36, 132),
        ec: None,
    }
}

/// The most tables with code taken.
pub const CODE_TABLES: usize = 64;

/// Finds the tables with code, into `code` in the order they are loaded, the
/// DSDT first: how many, and the events.
pub fn find_code(mem: &mut impl Phys, rsdp: u64, code: &mut [u64; CODE_TABLES]) -> Option<(usize, Events)> {
    let (mut found, mut ec) = (None, None);
    let mut n = 1;
    each(mem, rsdp, |mem, at, name| match name {
        b"FACP" => found = table(mem, at, |t| (events(t), either(t, 40, 140))),
        b"SSDT" if n < CODE_TABLES && !code[1..n].contains(&at) => {
            code[n] = at;
            n += 1;
        }
        b"ECDT" => ec = table(mem, at, |t| ec_ports(t)).flatten(),
        _ => {}
    })?;
    let (mut events, dsdt) = found?;
    code[0] = dsdt;
    events.ec = ec;
    Some((n, events))
}

/// The ports an ECDT gives: control and status first, then data.
fn ec_ports(t: &[u8]) -> Option<(u16, u16)> {
    let port = |at: usize| (bytes::<1>(t, at)[0] == IN_PORTS).then(|| u16::try_from(u64_at(t, at + 4)).ok()).flatten();
    Some((port(48)?, port(36)?))
}

/// `f` on the whole table at `at`, if it is a good one with code.
pub fn code_table<R>(mem: &mut impl Phys, at: u64, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    table(mem, at, |t| (t.starts_with(b"DSDT") || t.starts_with(b"SSDT")).then(|| f(t)))?
}

fn fadt(t: &[u8]) -> Power {
    // A generic address: space, width, offset, access, then the address.
    let generic = |at: usize| (bytes::<1>(t, at)[0], u64_at(t, at + 4));
    let value = bytes::<1>(t, 128)[0];
    let reset = match generic(116) {
        _ if u32_at(t, 112) & FLAG_RESET == 0 => None,
        (_, 0) => None,
        (IN_PORTS, p) => u16::try_from(p).ok().map(|p| (Reset::Port(p), value)),
        (IN_MEMORY, a) => Some((Reset::Memory(a), value)),
        _ => None,
    };
    // shortcut: PM1 only, add the sleep control register if a machine with
    // "hardware-reduced" ACPI (some tablets) must turn off.
    Power { pm1a: port(t, 64, 172), pm1b: port(t, 68, 184), off: None, smi_cmd: u16::try_from(u32_at(t, 48)).unwrap_or(0), enable: bytes::<1>(t, 52)[0], reset }
}

/// The two sleep types of the first good `Name (_S5_, Package () {a, b…})`.
fn soft_off(aml: &[u8]) -> Option<(u8, u8)> {
    aml.windows(4).enumerate().filter(|(_, w)| w == b"_S5_").find_map(|(i, _)| {
        // NameOp before it, or before the root's '\'.
        let named = i >= 1 && (aml[i - 1] == 0x08 || (i >= 2 && aml[i - 2..i] == [0x08, b'\\']));
        // PackageOp, its length (1 to 4 bytes, as the first one says), the
        // number of elements.
        let [0x12, lead] = *aml.get(i + 4..i + 6)? else { return None };
        let at = i + 6 + (lead >> 6) as usize;
        let count = *aml.get(at)?;
        let (a, at) = integer(aml, at + 1)?;
        let (b, _) = if count > 1 { integer(aml, at)? } else { (a, at) };
        (named && count > 0).then_some((a, b))
    })
}

/// A small AML integer at `at` (SLP_TYP has 3 bits), and what follows it.
fn integer(aml: &[u8], at: usize) -> Option<(u8, usize)> {
    let (v, next) = match *aml.get(at)? {
        op @ (0 | 1) => (op, at + 1),
        0x0A => (*aml.get(at + 1)?, at + 2),
        0x0B => (*aml.get(at + 1)?, at + 3),
        0x0C => (*aml.get(at + 1)?, at + 5),
        _ => return None,
    };
    Some((v & 7, next))
}
