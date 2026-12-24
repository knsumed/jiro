//! Hubs, and what a device's descriptors say it is: what does not touch
//! the hardware. A device behind hubs is reached through its route string
//! (one port number a tier, 4 bits each) from a root port; a low or full
//! speed device behind a high-speed hub talks through that hub's
//! transaction translator (TT).

/// xHCI's default speed ids.
pub const FULL: u32 = 1;
pub const LOW: u32 = 2;
pub const HIGH: u32 = 3;
pub const SUPER: u32 = 4;

/// Tiers of hubs a route string holds.
pub const MAX_DEPTH: u32 = 5;
/// Ports a route string can name on one hub.
pub const MAX_PORTS: u8 = 15;

/// What a device is, from its first interface jinxed knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Keyboard,
    Mouse,
    Hub,
    /// A USB disk or stick: SCSI commands over bulk endpoints.
    Storage,
}

/// An interface jinxed uses; its interrupt IN endpoint (number, packet size,
/// interval); its bulk IN and OUT endpoints (number, packet size).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub class: Class,
    pub number: u8,
    pub endpoint: Option<(u8, u32, u8)>,
    pub bulk_in: Option<(u8, u32)>,
    pub bulk_out: Option<(u8, u32)>,
}

impl Interface {
    /// A disk with no pipes of the bulk-only transport (`usb::uas`).
    pub const DISK: Interface = Interface { class: Class::Storage, number: 0, endpoint: None, bulk_in: None, bulk_out: None };
}

/// The configuration descriptor `desc` (with its interfaces and
/// endpoints): its value, and the first boot keyboard, boot mouse or hub
/// interface with its interrupt IN endpoint.
pub fn interface(desc: &[u8]) -> Option<(u8, Interface)> {
    if desc.len() < 9 || desc[1] != 2 {
        return None;
    }
    let total = (desc[2] as usize | (desc[3] as usize) << 8).min(desc.len());
    let config = desc[5];
    let mut found: Option<Interface> = None;
    let mut at = 0;
    while at + 2 <= total {
        let len = desc[at] as usize;
        if len < 2 || at + len > total {
            break;
        }
        match desc[at + 1] {
            4 if len >= 9 && found.is_none() => {
                let class = match (desc[at + 5], desc[at + 6], desc[at + 7]) {
                    (3, 1, 1) => Some(Class::Keyboard),
                    (3, 1, 2) => Some(Class::Mouse),
                    (9, _, _) => Some(Class::Hub),
                    // Mass storage, SCSI commands, bulk-only transport.
                    (8, 6, 0x50) => Some(Class::Storage),
                    _ => None,
                };
                found = class.map(|class| Interface { class, number: desc[at + 2], endpoint: None, bulk_in: None, bulk_out: None });
            }
            // A later interface ends the one found's endpoints.
            4 if len >= 9 => break,
            5 if len >= 7 => {
                if let Some(f) = found.as_mut() {
                    let (addr, kind) = (desc[at + 2], desc[at + 3] & 3);
                    let (num, into) = (addr & 0xF, addr & 0x80 != 0);
                    let mps = (desc[at + 4] as u32 | (desc[at + 5] as u32) << 8) & 0x7FF;
                    // Never endpoint 0, the control one.
                    match (num, kind, into) {
                        (0, _, _) => {}
                        (_, 3, true) if f.endpoint.is_none() => f.endpoint = Some((num, mps, desc[at + 6])),
                        (_, 2, true) if f.bulk_in.is_none() => f.bulk_in = Some((num, mps)),
                        (_, 2, false) if f.bulk_out.is_none() => f.bulk_out = Some((num, mps)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        at += len;
    }
    found.map(|f| (config, f))
}

/// The speed of the device on a hub's port, from the port's status.
pub fn port_speed(status: u16) -> u32 {
    if status & 1 << 9 != 0 {
        LOW
    } else if status & 1 << 10 != 0 {
        HIGH
    } else {
        FULL
    }
}

/// The route string of port `port` of a hub whose own route is `parent`
/// and which is `depth` tiers below the root (0: on a root port). None
/// past the tiers or the ports a route string holds.
pub fn route(parent: u32, depth: u32, port: u8) -> Option<u32> {
    (depth < MAX_DEPTH && (1..=MAX_PORTS).contains(&port)).then(|| parent | (port as u32) << (4 * depth))
}

/// The TT a device on port `port` of a hub talks through: (hub slot, hub
/// port), or (0, 0) for none. A low or full speed device behind a
/// high-speed hub uses that hub's; behind a slower hub, the one that hub
/// uses.
pub fn tt(child: u32, hub_speed: u32, hub_slot: u8, port: u8, hub_tt: (u8, u8)) -> (u8, u8) {
    match child {
        LOW | FULL if hub_speed == HIGH => (hub_slot, port),
        LOW | FULL => hub_tt,
        _ => (0, 0),
    }
}

/// What a hub descriptor says: its ports (at most `MAX_PORTS` used), how
/// long its ports take to get power (ms), and its TT think time (0-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HubInfo {
    pub ports: u8,
    pub power_ms: u32,
    pub think: u32,
}

pub fn hub_info(d: &[u8]) -> Option<HubInfo> {
    if d.len() < 7 || d[0] < 7 || d[1] != 0x29 {
        return None;
    }
    let chars = d[3] as u32 | (d[4] as u32) << 8;
    Some(HubInfo { ports: d[2].min(MAX_PORTS), power_ms: d[5] as u32 * 2, think: (chars >> 5) & 3 })
}

// Hub class requests (USB 2.0, 11.24).
pub const PORT_ENABLE: u16 = 1;
pub const PORT_RESET: u16 = 4;
pub const PORT_POWER: u16 = 8;
pub const C_PORT_CONNECTION: u16 = 16;
pub const C_PORT_RESET: u16 = 20;
/// wPortStatus bits.
pub const CONNECTED: u16 = 1 << 0;
pub const ENABLED: u16 = 1 << 1;
pub const RESETTING: u16 = 1 << 4;
