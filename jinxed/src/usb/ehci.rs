//! EHCI (Enhanced Host Controller Interface 1.0): queue heads and queue
//! element transfer descriptors, with the split transactions that reach
//! full and low speed devices behind a high-speed hub.

use super::hub;
use super::pipe::{after, pieces, End, Pipe, Transfer};

/// A pointer to nothing; to a queue head.
pub const NONE: u32 = 1;
pub const QUEUE: u32 = 2;

/// A queue element: next, next after a short packet, token, five pages;
/// controllers with 64-bit addresses read their high halves after.
pub type Td = [u32; 8];
/// What one takes in memory (32-byte aligned), high halves and all.
pub const TD_SIZE: usize = 64;

/// 16 KiB each, a setup and a status.
pub const MAX_TDS: usize = 6;
const PART: u32 = 4 * 4096;

const ACTIVE: u32 = 1 << 7;
const HALTED: u32 = 1 << 6;
/// A buffer that did not keep up, babble, a split missed. That one of the
/// three tries failed (bit 3) stays after another went well.
const ERRORS: u32 = 0x34;
const TRIES: u32 = 3 << 10;
const TOGGLE: u32 = 1 << 31;

const OUT: u32 = 0;
const IN: u32 = 1 << 8;
const SETUP: u32 = 2 << 8;

/// The first of the ring of queues, for the controller to know it went
/// round.
pub const HEAD: u32 = 1 << 15;

/// A queue head's two words on endpoint `p`; `interrupt` for one asked in
/// the frames it is linked to.
pub fn queue(p: &Pipe, interrupt: bool) -> (u32, u32) {
    let speed = match p.speed {
        hub::LOW => 1,
        hub::FULL => 0,
        _ => 2,
    };
    // The elements have the toggles. A control endpoint of a slower device
    // has to be told apart, for its hub.
    let control = p.endpoint == 0 && p.speed != hub::HIGH;
    let nak = if interrupt || p.speed != hub::HIGH { 0 } else { 4 };
    let what = p.addr as u32 & 0x7F | (p.endpoint as u32 & 0xF) << 8 | speed << 12 | 1 << 14 | (p.mps & 0x7FF) << 16 | (control as u32) << 27 | nak << 28;
    // Asked in the frame's first microframe; the hub has the answer in the
    // third to fifth.
    let when = match (interrupt, p.split()) {
        (false, _) => 0,
        (true, false) => 0x01,
        (true, true) => 0x01 | 0x1C << 8,
    };
    let hub = if p.split() { (p.tt.0 as u32 & 0x7F) << 16 | (p.tt.1 as u32 & 0x7F) << 23 } else { 0 };
    (what, when | hub | 1 << 30)
}

/// The elements of transfer `t`, as `uhci::build`; `stop` is an element
/// that is never active, where a short one goes on.
pub fn build(t: &Transfer, stop: u64, place: impl Fn(usize) -> u64, mut put: impl FnMut(usize, Td)) -> usize {
    let mps = t.pipe.mps.clamp(1, 1024);
    let count = pieces(t.bufs, t.len, PART).count();
    let total = count + if t.setup.is_some() { 2 } else { 0 };
    let mut n = 0;
    let mut add = |pid: u32, toggle: bool, at: u64, len: u32, buf: usize| {
        n += 1;
        let next = if n < total { place(n) as u32 } else { NONE };
        // Short data of a control transfer: its status is next.
        let short = if t.setup.is_some() && n < total { place(total - 1) } else { stop };
        let mut d = [next, short as u32, ACTIVE | TRIES | pid | len << 16 | if toggle { TOGGLE } else { 0 }, at as u32, 0, 0, 0, 0];
        for (k, page) in d[4..].iter_mut().enumerate() {
            *page = t.bufs.get(buf + k + 1).map_or(0, |b| *b as u32);
        }
        put(n - 1, d);
    };
    let mut into = t.pipe.into;
    let mut toggle = t.toggle;
    if let Some((packet, at)) = t.setup {
        add(SETUP, false, at, 8, usize::MAX - 8);
        into = packet & 0x80 != 0;
        toggle = true;
    }
    for (i, (at, len)) in pieces(t.bufs, t.len, PART).enumerate() {
        add(if into { IN } else { OUT }, toggle, at, len, i * 4);
        toggle = after(toggle, len.div_ceil(mps));
    }
    if t.setup.is_some() {
        add(if into && count > 0 { OUT } else { IN }, true, 0, 0, usize::MAX - 8);
    }
    total
}

/// The transfer whose `total` elements `get` reads the tokens of: its end,
/// if it came.
pub fn look(t: &Transfer, total: usize, get: impl Fn(usize) -> u32) -> Option<End> {
    let mps = t.pipe.mps.clamp(1, 1024);
    let control = t.setup.is_some();
    let mut moved = 0;
    let mut toggle = t.toggle;
    let mut i = 0;
    while i < total {
        let token = get(i);
        if token & HALTED != 0 {
            // Refused, unless it is that nothing came three times.
            return Some(if token & ERRORS != 0 || token >> 10 & 3 == 0 { End::Broken } else { End::Stall });
        }
        if token & ACTIVE != 0 {
            return None;
        }
        let data = !control || (1..total - 1).contains(&i);
        if data {
            let len = pieces(t.bufs, t.len, PART).nth(i - control as usize)?.1;
            let left = (token >> 16 & 0x7FFF).min(len);
            moved += len - left;
            // A short packet, or an empty one, is a packet.
            toggle = after(toggle, if left == 0 { len.div_ceil(mps) } else { (len - left) / mps + 1 });
            if left > 0 && token & 0x300 == IN {
                // Short: on to the status, or it is all.
                if !control {
                    break;
                }
                i = total - 1;
                continue;
            }
        }
        i += 1;
    }
    Some(End::Done(moved, toggle))
}

#[cfg(test)]
mod tests;
