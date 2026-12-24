//! OHCI (Open Host Controller Interface 1.0a): endpoint descriptors, each
//! with its queue of transfer descriptors, and what they say after.

use super::hub;
use super::pipe::{pieces, End, Pipe, Transfer};

/// An endpoint descriptor: what it is, the queue's tail and head, the next
/// one. Head equal to tail: nothing to do.
pub type Ed = [u32; 4];
/// A transfer descriptor: flags, buffer, next, the buffer's last byte.
pub type Td = [u32; 4];

/// In `Ed[0]`: the controller leaves it alone.
pub const SKIP: u32 = 1 << 14;
/// In `Ed[2]`: a transfer failed and the queue stopped; and the toggle.
pub const HALTED: u32 = 1;
pub const CARRY: u32 = 2;

/// A page each, a setup and a status.
pub const MAX_TDS: usize = 18;

/// A shorter packet than the buffer is no error.
const ROUND: u32 = 1 << 18;
const NO_INTERRUPT: u32 = 7 << 21;
/// Its toggle is its own (then 0 or 1), not the endpoint's.
const TOGGLE_0: u32 = 2 << 24;
const TOGGLE_1: u32 = 3 << 24;
const NOT_DONE: u32 = 0xF << 28;

/// What endpoint `p` is.
pub fn ed(p: &Pipe) -> u32 {
    let way = match (p.endpoint, p.into) {
        (0, _) => 0, // the transfers say
        (_, false) => 1,
        (_, true) => 2,
    };
    p.addr as u32 & 0x7F | (p.endpoint as u32 & 0xF) << 7 | way << 11 | ((p.speed == hub::LOW) as u32) << 13 | (p.mps & 0x7FF) << 16
}

/// The descriptors of transfer `t`, as `uhci::build`; each points to the
/// next, the last to `place` of the one after it: the tail.
pub fn build(t: &Transfer, place: impl Fn(usize) -> u64, mut put: impl FnMut(usize, Td)) -> usize {
    let mut n = 0;
    let mut add = |flags: u32, at: u64, len: u32| {
        n += 1;
        let (from, last) = if len == 0 { (0, 0) } else { (at as u32, at as u32 + len - 1) };
        put(n - 1, [NOT_DONE | NO_INTERRUPT | flags, from, place(n) as u32, last]);
    };
    let mut into = t.pipe.into;
    if let Some((packet, at)) = t.setup {
        add(TOGGLE_0, at, 8);
        into = packet & 0x80 != 0;
    }
    let way = |into: bool| if into { 2 << 19 } else { 1 << 19 };
    let count = pieces(t.bufs, t.len, 4096).count();
    for (i, (at, len)) in pieces(t.bufs, t.len, 4096).enumerate() {
        // Only the last may be short: after any other, the queue has to
        // stop, or what comes next would go to the wrong place.
        let round = if i + 1 == count { ROUND } else { 0 };
        let toggle = if t.setup.is_some() && i == 0 { TOGGLE_1 } else { 0 };
        add(way(into) | round | toggle, at, len);
    }
    if t.setup.is_some() {
        add(way(!(into && count > 0)) | TOGGLE_1, 0, 0);
    }
    n
}

/// The transfer whose `total` descriptors `get` reads, `head` the head of
/// its endpoint (with the toggle: right once the controller left it): its
/// end, if it came.
pub fn look(t: &Transfer, total: usize, head: impl FnOnce() -> u32, get: impl Fn(usize) -> Td) -> Option<End> {
    const STALL: u32 = 4;
    const SHORT: u32 = 9;
    let data = if t.setup.is_some() { 1..total - 1 } else { 0..total };
    let mut moved = 0;
    for (i, d) in (0..total).map(|i| (i, get(i))) {
        let code = d[0] >> 28;
        if code >= 0xE {
            return None;
        }
        if data.contains(&i) {
            let len = pieces(t.bufs, t.len, 4096).nth(i - data.start)?.1;
            // It says where it stopped, unless every byte went.
            let left = if d[1] == 0 { 0 } else { d[3].wrapping_sub(d[1]).wrapping_add(1).min(len) };
            moved += len - left;
        }
        match code {
            0 => {}
            SHORT => break,
            STALL => return Some(End::Stall),
            _ => return Some(End::Broken),
        }
    }
    // The controller kept the toggle in the head.
    Some(End::Done(moved, head() & CARRY != 0))
}

#[cfg(test)]
mod tests;
