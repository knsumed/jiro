//! USB: what does not touch the hardware (the xHCI driver is in the bin).

pub mod adapter;
pub mod asix;
pub mod audio;
pub mod bt;
pub mod ehci;
pub mod hid;
pub mod hotplug;
pub mod hub;
pub mod iso;
pub mod moschip;
pub mod msc;
pub mod net;
pub mod ohci;
pub mod pad;
pub mod pipe;
pub mod realtek;
pub mod report;
pub mod ring;
pub mod smsc;
pub mod uas;
pub mod uhci;
pub mod video;

#[cfg(test)]
mod tests;

/// A setup packet: request type, request, value, index, length.
pub fn setup(kind: u8, request: u8, value: u16, index: u16, len: u16) -> u64 {
    kind as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (len as u64) << 48
}

/// Scratchpad buffers jinxed hands a controller at most (one page of
/// pointers).
pub const MAX_SCRATCHPAD: u32 = 512;

/// What a controller's capability registers say, as offsets from its
/// registers' base.
#[derive(Clone, Copy, Debug)]
pub struct Caps {
    pub caplen: u32,
    pub doorbells: u64,
    pub runtime: u64,
    pub slots: u32,
    pub ports: u32,
    pub scratchpad: u32,
}

/// True if every register jinxed touches lies inside the `mapped` bytes,
/// and the controller asks for no more scratchpad than jinxed gives.
pub fn caps_fit(c: Caps, mapped: u64) -> bool {
    let op_end = c.caplen as u64 + 0x400 + 0x10 * c.ports as u64;
    let db_end = c.doorbells.saturating_add(4 * (c.slots as u64 + 1));
    // Interrupter 0 is at runtime + 0x20 and is 0x20 bytes.
    let ir_end = c.runtime.saturating_add(0x40);
    c.caplen >= 0x20
        && c.scratchpad <= MAX_SCRATCHPAD
        && op_end <= mapped
        && db_end <= mapped
        && ir_end <= mapped
}

/// One interrupt IN endpoint's transfer in flight: only the event for that
/// TRB queues the next one, so a controller that reports a transfer twice
/// (some send a second "success" after a short packet) cannot make jinxed
/// queue more than the ring holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct InFlight {
    trb: Option<u64>,
}

impl InFlight {
    /// Records the TRB just queued.
    pub fn queued(&mut self, trb: u64) {
        self.trb = Some(trb);
    }

    /// Nothing was queued, or it ended.
    pub fn none(&self) -> bool {
        self.trb.is_none()
    }

    /// True if an event for `trb` ends the transfer in flight (then none is).
    pub fn ends(&mut self, trb: u64) -> bool {
        if self.trb == Some(trb) {
            self.trb = None;
            return true;
        }
        false
    }
}
