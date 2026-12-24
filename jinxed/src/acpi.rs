//! The few things jinxed takes from the ACPI tables: how to turn the machine
//! off (the PM1 control ports and the `_S5_` sleep types) and how to reset
//! it. There is no AML interpreter: `_S5_` is found by its bytes.
//!
//! The tables are the firmware's: every length is checked against the
//! table's, every table by its checksum.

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

/// What the tables from the RSDP at `rsdp` say; `None` with no FADT.
pub fn read(mem: &mut impl Phys, rsdp: u64) -> Option<Power> {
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
    let mut power = None;
    let mut dsdt = 0;
    let mut off = None;
    for i in 0..n.min(256) {
        let entry = HEADER as usize + i * size;
        let Some(at) = table(mem, root, |t| if size == 8 { u64_at(t, entry) } else { u32_at(t, entry) as u64 }) else { break };
        table(mem, at, |t| match &t[..4] {
            b"FACP" => {
                power = Some(fadt(t));
                let x = u64_at(t, 140);
                dsdt = if x != 0 { x } else { u32_at(t, 40) as u64 };
            }
            b"SSDT" if off.is_none() => off = soft_off(t),
            _ => {}
        });
    }
    let mut power: Power = power?;
    power.off = table(mem, dsdt, soft_off).flatten().or(off);
    Some(power)
}

fn fadt(t: &[u8]) -> Power {
    // A generic address: space, width, offset, access, then the address.
    let generic = |at: usize| (bytes::<1>(t, at)[0], u64_at(t, at + 4));
    let port = |old: usize, new: usize| match (u32_at(t, old), generic(new)) {
        (0, (IN_PORTS, p)) => u16::try_from(p).unwrap_or(0),
        (p, _) => u16::try_from(p).unwrap_or(0),
    };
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
    Power { pm1a: port(64, 172), pm1b: port(68, 184), off: None, smi_cmd: u16::try_from(u32_at(t, 48)).unwrap_or(0), enable: bytes::<1>(t, 52)[0], reset }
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
