//! The outputs of a PC, from the table its maker left for the graphics
//! driver (the "VBT", in the memory of the OpRegion).

use super::Family;

/// A connector: which port feeds it, and how its screen is asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// 0: A. The Type-C ones start at 3 from Tiger Lake on.
    pub port: u8,
    /// The panel of a laptop.
    pub panel: bool,
    pub dp: bool,
    pub hdmi: bool,
    /// GMBUS' pair of pins; 0: none.
    pub pins: u8,
    /// The AUX channel.
    pub aux: u8,
    /// Which row of the table of levels HDMI uses.
    pub level: u8,
    /// More current for a Skylake's output, if the maker says: HDMI, DP.
    pub boost: (u8, u8),
    /// The most HDMI's clock may be, in kHz.
    pub most: u32,
}

pub const OUTPUTS: usize = 8;

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

pub fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Block `id` of the table: its version, and what is in it.
fn block(vbt: &[u8], id: u8) -> Option<(usize, &[u8])> {
    if vbt.get(..4)? != b"$VBT" {
        return None;
    }
    let bdb = vbt.get(u32_at(vbt, 28)? as usize..)?;
    if bdb.get(..15)? != b"BIOS_DATA_BLOCK" {
        return None;
    }
    let version = u16_at(bdb, 16)?;
    let mut at = u16_at(bdb, 18)?;
    let end = u16_at(bdb, 20)?.min(bdb.len());
    // Each has an id and a length, so it ends.
    while at + 3 <= end {
        let len = u16_at(bdb, at + 1)?;
        let body = bdb.get(at + 3..at + 3 + len)?;
        if bdb[at] == id {
            return Some((version, body));
        }
        at += 3 + len;
    }
    None
}

/// The port of a connector of kind `dvo`.
fn port(family: Family, dvo: u8) -> Option<u8> {
    let letter = match dvo {
        0 | 10 => 0,
        1 | 7 => 1,
        2 | 8 => 2,
        3 | 9 => 3,
        11 | 12 => 4,
        13 | 14 => 5,
        15 | 16 => 6,
        17 | 18 => 7,
        19 | 20 => 8,
        _ => return None,
    };
    Some(match (family, letter) {
        (Family::RocketLake, 2..) => letter + 1,
        (Family::AlderLakeS, 1..) => letter + 2,
        // D and E here are others than the Type-C ones.
        (Family::AlderLakeP, 3 | 4) => letter + 4,
        (Family::AlderLakeP, 5..) => letter - 2,
        _ => letter,
    })
}

/// GMBUS' pins for what the table calls `pin`.
fn pins(family: Family, old_bridge: bool, pin: u8) -> u8 {
    const NONE: &[u8] = &[0];
    let map: &[u8] = match family {
        Family::Skylake if old_bridge => return pin,
        Family::Skylake => &[0, 1, 2, 4, 3],
        Family::RocketLake => &[0, 1, 2, 9, 10],
        Family::AlderLakeS => &[0, 1, 9, 10, 11, 12],
        Family::AlderLakeP => &[0, 1, 2, 9, 10, 11, 12],
        Family::TigerLake => &[0, 1, 2, 3, 9, 10, 11, 12, 13, 14],
        Family::IceLake => &[0, 1, 2, 3, 9, 10, 11, 12],
        Family::JasperLake => &[0, 1, 2, 3, 9],
        Family::Broadwell | Family::Broxton => NONE,
    };
    map.get(pin as usize).copied().unwrap_or(0)
}

/// The AUX channel for what the table calls `aux`; the port's own if it says
/// nothing that is known.
fn aux(family: Family, aux: u8, port: u8) -> u8 {
    let letter = match aux {
        0x40 => 0,
        0x10 => 1,
        0x20 => 2,
        0x30 => 3,
        0x50 => 4,
        0x60 => 5,
        0x70 => 6,
        0x80 => 7,
        0x90 => 8,
        _ => return port,
    };
    match (family, letter) {
        (Family::RocketLake, 2..) => letter + 1,
        (Family::AlderLakeS, 1..) => letter + 2,
        (Family::AlderLakeP, 3 | 4) => letter + 4,
        (Family::AlderLakeP, 5..) => letter - 2,
        _ => letter,
    }
}

/// The outputs named in `vbt`, those with a digital port. `old_bridge`: the
/// south bridge is of before Cannon Lake.
pub fn outputs(vbt: &[u8], family: Family, old_bridge: bool) -> [Option<Output>; OUTPUTS] {
    let mut all = [None; OUTPUTS];
    let Some((version, b)) = block(vbt, 2) else { return all };
    let (size, list) = (b.get(4).copied().unwrap_or(0) as usize, b.get(5..).unwrap_or(&[]));
    // Up to the AUX channel must be there.
    if size < 27 {
        return all;
    }
    let mut n = 0;
    for d in list.chunks_exact(size) {
        let kind = u16::from_le_bytes([d[2], d[3]]);
        let (panel, not_hdmi, tmds, dp) = (kind & 1 << 12 != 0, kind & 1 << 11 != 0, kind & 1 << 4 != 0, kind & 1 << 2 != 0);
        let Some(port) = port(family, d[16]).filter(|_| kind != 0 && n < OUTPUTS) else { continue };
        // The chips before Tiger Lake have no HDMI there, whatever it says.
        let tmds = tmds && (port != 0 || family >= Family::TigerLake);
        let taken = all.iter().flatten().any(|o: &Output| o.port == port);
        if taken || !(tmds || dp) {
            continue;
        }
        // It makes HDMI out of DisplayPort by itself.
        let converter = d[23] & 4 != 0;
        let boost = d.get(37).filter(|_| version >= 196 && d[23] & 8 != 0).map_or((0, 0), |v| (more(v >> 4), more(v & 0xF)));
        all[n] = Some(Output {
            port,
            panel,
            dp: dp || converter,
            hdmi: tmds && !not_hdmi && !panel && !converter,
            pins: pins(family, old_bridge, d[19]),
            aux: aux(family, d[25], port),
            level: match family {
                _ if version >= 158 => d[7] & 0x1F,
                Family::Skylake => 8,
                _ => 6,
            },
            boost,
            most: match d[7] >> 5 {
                1 if version >= 204 => 297_000,
                2 if version >= 204 => 165_000,
                5 if version >= 204 => 300_000,
                // What HDMI 1.4 can do; faster ones scramble their bits.
                _ if family.is_skylake() => 300_000,
                _ => 340_000,
            },
        });
        n += 1;
    }
    all
}

fn more(v: u8) -> u8 {
    [1, 3, 7].get(v as usize).copied().unwrap_or(0)
}
