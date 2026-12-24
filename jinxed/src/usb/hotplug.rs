//! Devices that come and go after boot: what each slot of the controller
//! holds (where it is, the pages it was given), and what a change on a
//! root port or a hub's port asks for.

/// Slots jinxed uses (the controller is told no more).
pub const MAX_SLOTS: usize = 16;
/// Pages one slot may hold: contexts, rings and buffers (24 of them for a
/// network device's).
pub const MAX_PAGES: usize = 30;

#[derive(Clone, Copy)]
struct Entry {
    /// 0: the slot is free.
    root: u32,
    /// Its route string and tier under the root port.
    route: u32,
    depth: u32,
    pages: [u64; MAX_PAGES],
    n: usize,
}

const FREE: Entry = Entry { root: 0, route: 0, depth: 0, pages: [0; MAX_PAGES], n: 0 };

pub struct Slots {
    e: [Entry; MAX_SLOTS],
}

impl Default for Slots {
    fn default() -> Self {
        Self::new()
    }
}

impl Slots {
    pub const fn new() -> Slots {
        Slots { e: [FREE; MAX_SLOTS] }
    }

    fn entry(&mut self, slot: u32) -> Option<&mut Entry> {
        self.e.get_mut((slot as usize).checked_sub(1)?)
    }

    /// Slot `slot` (1 to `MAX_SLOTS`) is now used, under root port `root`
    /// at `route`, `depth` tiers down. False if it cannot be, or already
    /// is.
    pub fn take(&mut self, slot: u32, root: u32, route: u32, depth: u32) -> bool {
        match self.entry(slot) {
            Some(e) if e.root == 0 && root != 0 => {
                *e = Entry { root, route, depth, ..FREE };
                true
            }
            _ => false,
        }
    }

    /// Page `p` belongs to slot `slot` now. False if the slot is not used
    /// or holds as many pages as it may.
    pub fn page(&mut self, slot: u32, p: u64) -> bool {
        match self.entry(slot) {
            Some(e) if e.root != 0 && e.n < MAX_PAGES => {
                e.pages[e.n] = p;
                e.n += 1;
                true
            }
            _ => false,
        }
    }

    /// A slot used under root port `root`, if there is one.
    pub fn on_root(&self, root: u32) -> Option<u32> {
        (root != 0).then_some(())?;
        self.e.iter().position(|e| e.root == root).map(|i| i as u32 + 1)
    }

    /// A slot used on the port at `route`, `depth` tiers under root port
    /// `root`, or further down behind it, if there is one.
    pub fn under(&self, root: u32, route: u32, depth: u32) -> Option<u32> {
        (root != 0 && (1..=crate::usb::hub::MAX_DEPTH).contains(&depth)).then_some(())?;
        let mask = (1u32 << (4 * depth)) - 1;
        self.e
            .iter()
            .position(|e| e.root == root && e.depth >= depth && e.route & mask == route)
            .map(|i| i as u32 + 1)
    }

    /// Frees slot `slot`: `free` gets each of its pages.
    pub fn release(&mut self, slot: u32, mut free: impl FnMut(u64)) {
        if let Some(e) = self.entry(slot) {
            for &p in &e.pages[..e.n] {
                free(p);
            }
            *e = FREE;
        }
    }
}

// PORTSC bits.
pub const CONNECTED: u32 = 1 << 0;
pub const POWER: u32 = 1 << 9;
/// The change bits, cleared by writing 1 to them.
pub const CHANGES: u32 = 0x7F << 17;
pub const CONNECT_CHANGE: u32 = 1 << 17;
/// Wake bits, kept as they are.
const WAKE: u32 = 0x7 << 25;

/// What to write back to PORTSC `v` to clear its changes, and nothing
/// else: never 1 to the enable bit (that turns the port off) or reset.
pub fn ack(v: u32) -> u32 {
    (v & (POWER | WAKE)) | (v & CHANGES)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Something was plugged in.
    Attach,
    /// What was there is gone.
    Detach,
    /// Unplugged and plugged in again before jinxed looked.
    Again,
}

/// What a root port with PORTSC `v` asks for, given whether jinxed has
/// devices on it.
pub fn action(v: u32, has: bool) -> Action {
    match (v & CONNECTED != 0, has) {
        // Only when something was plugged in: a device jinxed did not take
        // whose link or power changes is not looked at again and again.
        (true, false) if v & CONNECT_CHANGE != 0 => Action::Attach,
        (false, true) => Action::Detach,
        (true, true) if v & CONNECT_CHANGE != 0 => Action::Again,
        _ => Action::Nothing,
    }
}

/// How long (ms) a root port is left alone after `fails` attaches in a row
/// did not work: a device that keeps failing, or plugs itself in again and
/// again, costs a few tries, then less and less often.
pub fn backoff(fails: u32) -> u64 {
    match fails {
        0..=2 => 0,
        n => 1000 << (n - 1).min(8),
    }
}

/// The ports of a hub (1 to `ports`) that its status change report says
/// changed, one bit each (bit 0, the hub itself, and bits past its ports
/// left out).
pub fn hub_changed(report: &[u8], ports: u8) -> u16 {
    let mut bits = report.first().copied().unwrap_or(0) as u16 | (report.get(1).copied().unwrap_or(0) as u16) << 8;
    bits &= !1;
    let all = ((1u32 << (ports.min(crate::usb::hub::MAX_PORTS) as u32 + 1)) - 1) as u16;
    bits & all
}

/// The features to clear for a hub port whose wPortChange is `change`:
/// C_PORT_CONNECTION to C_PORT_RESET (16 to 20), for each bit set.
pub fn hub_acks(change: u16) -> impl Iterator<Item = u16> {
    (0..5u16).filter(move |b| change & 1 << b != 0).map(|b| 16 + b)
}

/// After this long (ms) with nothing plugged into a port, its failures
/// are forgotten.
pub const FORGET_MS: u64 = 60_000;

/// A port's failures in a row after an attach at `now`: none if it took a
/// keyboard, a mouse or a sound card (`light`), else one more, counted from 0 again a
/// minute after its last wait ended (`quiet_until`). A disk counts as a
/// failure: looking at one stops everything for a while, so a stick that
/// plugs itself in again and again backs off too.
pub fn count(fails: u32, quiet_until: u64, now: u64, light: bool) -> u32 {
    if light {
        return 0;
    }
    let base = if now >= quiet_until.saturating_add(FORGET_MS) { 0 } else { fails };
    base.saturating_add(1)
}
