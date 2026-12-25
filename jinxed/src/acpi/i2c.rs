//! What the machine's ACPI code says of the input devices on its I2C buses
//! (HID over I2C, 1.0: `PNP0C50`): the address of each, the register its
//! descriptor is in, its interrupt, and the controller its bus is on.

use super::aml::mem::Val;
use super::aml::names::ROOT;
use super::aml::{Host, Machine};
use super::devices::resources;
use crate::i2c::designware::{Family, Timing};

/// Devices looked at.
pub const MAX: usize = 4;

/// The `_DSM` of HID over I2C, 3CDFF6F7-4267-4555-AD05-B30A3D8938DE as it is
/// in memory: function 1 gives the register of the descriptor.
const HID: [u8; 16] = [0xF7, 0xF6, 0xDF, 0x3C, 0x67, 0x42, 0x55, 0x45, 0xAD, 0x05, 0xB3, 0x0A, 0x3D, 0x89, 0x38, 0xDE];

/// Where a controller's registers are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Memory(u64),
    /// In the first BAR of a PCI function: its bus, slot and function where
    /// the address port of configuration space has them.
    Pci(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controller {
    pub node: u32,
    pub place: Place,
    /// What it is, if its name tells; else its PCI id does.
    pub family: Option<Family>,
    /// Its clock counts as the firmware has them, for 100 and 400 kHz.
    pub timing: [Option<Timing>; 2],
}

/// How a device says that it has a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    None,
    /// A pin of the chipset, each of which has its own way: not used.
    Pin,
    /// An input of the I/O APICs.
    Line { gsi: u32, low: bool, level: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub node: u32,
    pub address: u8,
    /// 400 kHz, else 100.
    pub fast: bool,
    pub register: u16,
    pub signal: Signal,
    pub controller: Controller,
}

/// Why jinxed cannot use a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It does not say which bus it is on.
    NoBus,
    /// It does not say where its descriptor is.
    NoRegister,
    /// The bus is not on a controller jinxed knows.
    Unknown,
    /// The firmware uses the bus too, and jinxed cannot ask it for it.
    Shared,
}

impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::NoBus => "it names no bus",
            Why::NoRegister => "it does not say where its descriptor is",
            Why::Unknown => "arcane does not know the controller",
            Why::Shared => "the firmware shares the bus",
        }
    }
}

/// The names of the controllers that have no PCI function.
const NAMES: [(&[&str], Family); 5] = [
    (&["INT33C2", "INT33C3", "INT3432", "INT3433"], Family::Lynx),
    (&["80860F41", "808622C1"], Family::Atom),
    (&["INT3442", "INT3443", "INT3444", "INT3445", "INT3446", "INT3447"], Family::Sunrise),
    (&["AMD0010"], Family::Amd133),
    (&["AMDI0010", "AMDI0510"], Family::Amd150),
];

/// The device `node`, awake.
pub fn input(m: &mut Machine, node: u32, h: &mut impl Host) -> Result<Input, Why> {
    let mut path = [0u8; 64];
    let mut bus = None;
    let mut signal = Signal::None;
    if let Some(crs) = m.child(node, b"_CRS").and_then(|n| m.call(n, &[], h).ok()) {
        for (tag, d) in resources(m.bytes(crs)) {
            match tag {
                0x8E if bus.is_none() => bus = serial(d, &mut path),
                0x8C if signal == Signal::None => signal = Signal::Pin,
                // Edge and low are bits 1 and 2 of a long one, 0 and 3 of a
                // short one, which has a bit for each of 16 lines.
                0x89 if d.len() >= 6 && d[1] > 0 => {
                    signal = Signal::Line { gsi: u32::from_le_bytes(super::bytes(d, 2)), low: d[0] & 4 != 0, level: d[0] & 2 == 0 };
                }
                4 if d.len() >= 2 && d[..2] != [0, 0] => {
                    let flags = d.get(2).copied().unwrap_or(1);
                    signal = Signal::Line { gsi: u16::from_le_bytes([d[0], d[1]]).trailing_zeros(), low: flags & 8 != 0, level: flags & 1 == 0 };
                }
                _ => {}
            }
        }
    }
    let (address, fast, len) = bus.ok_or(Why::NoBus)?;
    let path = core::str::from_utf8(&path[..len]).map_err(|_| Why::NoBus)?;
    let bus = named(m, node, path).ok_or(Why::NoBus)?;
    let controller = controller(m, bus, h)?;
    let register = m.special(node, &HID, 1, h).ok().and_then(|v| m.as_int(v, h));
    let register = register.and_then(|r| u16::try_from(r).ok()).ok_or(Why::NoRegister)?;
    Ok(Input { node, address, fast, register, signal, controller })
}

/// The device a serial bus resource connects to, if it is on I2C: its
/// address, whether it can be fast, and the length of the controller's name,
/// put in `path`.
fn serial(d: &[u8], path: &mut [u8; 64]) -> Option<(u8, bool, usize)> {
    // Kind 1 is I2C; bit 0 of its flags a 10-bit address, which no input
    // device has.
    if d.len() < 15 || d[2] != 1 || d[4] & 1 != 0 {
        return None;
    }
    let address = u16::from_le_bytes([d[13], d[14]]);
    if !(0x08..0x78).contains(&address) {
        return None;
    }
    let name = d.get(9 + u16::from_le_bytes([d[7], d[8]]) as usize..)?;
    let len = name.iter().position(|&b| b == 0)?;
    path.get_mut(..len)?.copy_from_slice(&name[..len]);
    Some((address as u8, u32::from_le_bytes(super::bytes(d, 9)) >= 400_000, len))
}

/// The device `path` means to `node`: from the root, or from the nearest
/// scope that has it.
fn named(m: &Machine, node: u32, path: &str) -> Option<u32> {
    if path.is_empty() {
        return None;
    }
    if path.starts_with('\\') {
        return m.find(path);
    }
    let mut at = node;
    let mut path = path;
    while let Some(up) = path.strip_prefix('^') {
        (at, path) = (if at == ROOT { ROOT } else { m.node(at).parent }, up);
    }
    loop {
        if let Some(n) = m.find_from(at, path) {
            return Some(n);
        }
        if at == ROOT {
            return None;
        }
        at = m.node(at).parent;
    }
}

fn controller(m: &mut Machine, node: u32, h: &mut impl Host) -> Result<Controller, Why> {
    // The Atoms' power controller has a lock on the bus its chip is on.
    if m.child_int(node, b"_SEM", h).unwrap_or(0) != 0 {
        return Err(Why::Shared);
    }
    let family = NAMES.iter().find(|n| m.is(node, n.0, h)).map(|n| n.1);
    let place = match family {
        Some(_) => memory(m, node, h).map(Place::Memory),
        None if m.child(node, b"_ADR").is_some() => m.pci_function(node, h).ok().map(Place::Pci),
        None => None,
    };
    let mut timing = [None; 2];
    for (t, name) in timing.iter_mut().zip([b"SSCN", b"FMCN"]) {
        let v = m.child(node, name).and_then(|n| m.call(n, &[], h).ok()).unwrap_or(Val::None);
        let mut at = |i| m.int_at(v, i, h).and_then(|v| u16::try_from(v).ok()).filter(|&v| i == 2 || v >= 6);
        *t = at(0).zip(at(1)).map(|(high, low)| Timing { high, low, hold: at(2) });
    }
    Ok(Controller { node, place: place.ok_or(Why::Unknown)?, family, timing })
}

/// The first piece of memory a device has.
fn memory(m: &mut Machine, node: u32, h: &mut impl Host) -> Option<u64> {
    let crs = m.child(node, b"_CRS").and_then(|n| m.call(n, &[], h).ok())?;
    let found = resources(m.bytes(crs)).find(|(tag, d)| *tag == 0x86 && d.len() >= 9);
    found.map(|(_, d)| u32::from_le_bytes(super::bytes(d, 1)) as u64).filter(|&at| at != 0)
}

/// Gives the device `node` its power: what it needs for that, then itself.
pub fn power(m: &mut Machine, node: u32, h: &mut impl Host) {
    const MOST: usize = 4;
    let needs = m.child(node, b"_PR0").and_then(|n| m.call(n, &[], h).ok()).unwrap_or(Val::None);
    let mut on = [None; MOST];
    for (i, on) in on.iter_mut().enumerate().take(m.count(needs)) {
        *on = m.node_at(needs, i).and_then(|n| m.child(n, b"_ON_"));
    }
    for n in on.into_iter().flatten().chain(m.child(node, b"_PS0")) {
        let _ = m.call(n, &[], h);
    }
}

#[cfg(test)]
mod tests;
