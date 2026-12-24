//! UHCI (Universal Host Controller Interface 1.1, Intel): the transfer
//! descriptors in memory, one for each packet, and what they say after.

use super::hub;
use super::pipe::{after, End, Pipe, Transfer};

/// A pointer's lowest bits: nothing there; a queue; go on in this queue
/// before the next.
pub const NONE: u32 = 1;
pub const QUEUE: u32 = 2;
const DEPTH: u32 = 4;

/// The longest transfer's descriptors: 64 KiB in packets of 64 bytes, less
/// at a time in smaller ones (`most`).
pub const MAX_TDS: usize = 1024;

const SETUP: u32 = 0x2D;
const IN: u32 = 0x69;
const OUT: u32 = 0xE1;

const ACTIVE: u32 = 1 << 23;
const STALLED: u32 = 1 << 22;
/// Babble, too many errors, a buffer that did not keep up, bit stuffing.
const ERRORS: u32 = 1 << 21 | 1 << 20 | 1 << 18 | 1 << 17;
const LOW: u32 = 1 << 26;
/// Three tries.
const TRIES: u32 = 3 << 27;
/// Stop at a packet shorter than asked.
const SHORT: u32 = 1 << 29;

/// A transfer descriptor: link, status, token, buffer.
pub type Td = [u32; 4];

/// The most bytes of one transfer on `p`: whole packets.
pub fn most(p: &Pipe) -> u32 {
    let mps = p.mps.clamp(1, 1023);
    (mps * MAX_TDS as u32).min(65536) / mps * mps
}

fn td(p: &Pipe, pid: u32, toggle: bool, at: u64, len: u32, short: bool) -> Td {
    let status = ACTIVE | TRIES | if p.speed == hub::LOW { LOW } else { 0 } | if short { SHORT } else { 0 };
    // The length is one less, and 0 is all ones.
    let n = len.wrapping_sub(1) & 0x7FF;
    let token = pid | (p.addr as u32 & 0x7F) << 8 | (p.endpoint as u32 & 0xF) << 15 | (toggle as u32) << 19 | n << 21;
    [NONE, status, token, at as u32]
}

/// The descriptors of transfer `t`, each given to `put` with its number;
/// `place` says where each is in memory. How many: 0 if they are more than
/// there is room for.
pub fn build(t: &Transfer, place: impl Fn(usize) -> u64, mut put: impl FnMut(usize, Td)) -> usize {
    let p = &t.pipe;
    let mps = p.mps.clamp(1, 1023);
    let control = t.setup.is_some();
    let mut left = t.len.min(t.bufs.len() as u32 * 4096);
    let packets = left.div_ceil(mps) as usize;
    let total = packets + if control { 2 } else { 0 };
    // A packet lies in one page: sizes are powers of 2, or the transfer is
    // in one.
    if total == 0 || total > MAX_TDS || t.bufs.len() > 1 && !mps.is_power_of_two() {
        return 0;
    }
    let mut n = 0;
    let mut add = |mut d: Td| {
        n += 1;
        if n < total {
            d[0] = place(n) as u32 | DEPTH;
        }
        put(n - 1, d);
    };
    let mut into = p.into;
    let mut toggle = t.toggle;
    if let Some((packet, at)) = t.setup {
        add(td(p, SETUP, false, at, 8, false));
        into = packet & 0x80 != 0;
        toggle = true;
    }
    let mut at = 0;
    for _ in 0..packets {
        let len = left.min(mps);
        add(td(p, if into { IN } else { OUT }, toggle, t.bufs[at / 4096] + (at % 4096) as u64, len, into));
        (left, at, toggle) = (left - len, at + len as usize, !toggle);
    }
    if control {
        // The status goes the other way; without data, in.
        add(td(p, if into && packets > 0 { OUT } else { IN }, true, 0, 0, false));
    }
    total
}

/// What a look at a transfer came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Look {
    /// Not done: the descriptors before this one are.
    Wait(usize),
    /// A control transfer's data was short: the controller has to be told
    /// to go on at this one, its last.
    Status(usize),
    End(End),
}

/// The transfer whose `total` descriptors `get` reads, `from` being the
/// first not known to be done.
pub fn look(control: bool, total: usize, from: usize, get: impl Fn(usize) -> Td) -> Look {
    let actual = |d: &Td| (d[1].wrapping_add(1)) & 0x7FF;
    let wanted = |d: &Td| ((d[2] >> 21).wrapping_add(1)) & 0x7FF;
    let mut i = from;
    while i < total {
        let d = get(i);
        if d[1] & ACTIVE != 0 {
            return Look::Wait(i);
        }
        if d[1] & STALLED != 0 {
            // Errors stall it too, after the last try.
            return Look::End(if d[1] & ERRORS != 0 { End::Broken } else { End::Stall });
        }
        let pid = d[2] & 0xFF;
        if pid == IN && actual(&d) < wanted(&d) {
            if control && i + 1 < total {
                return Look::Status(total - 1);
            }
            i += 1;
            break;
        }
        i += 1;
    }
    // The bytes of every packet that went, but the setup and the status.
    let range = if control { 1..i.min(total - 1) } else { 0..i };
    let mut moved = 0;
    for k in range {
        let d = get(k);
        // Those after a short packet never went.
        if d[1] & ACTIVE == 0 {
            moved += actual(&d);
        }
    }
    let toggle = after(get(0)[2] & 1 << 19 != 0, i as u32);
    Look::End(End::Done(moved, toggle))
}


#[cfg(test)]
mod tests;
