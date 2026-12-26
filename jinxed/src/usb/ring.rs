//! xHCI rings of TRBs (16 bytes: parameter, status, control). A producer
//! ring (commands, transfers) ends with a link TRB back to its start and
//! flips its cycle bit each time round; the event ring is read while the
//! cycle bit of the next TRB is the one expected.
//!
//! The rings live in memory the controller reads and writes, so every
//! access is volatile.

use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{fence, Ordering};

pub const LEN: usize = 256;
pub const TYPE_NORMAL: u32 = 1;
pub const TYPE_SETUP: u32 = 2;
pub const TYPE_DATA: u32 = 3;
pub const TYPE_STATUS: u32 = 4;
pub const TYPE_ISOCH: u32 = 5;
pub const TYPE_LINK: u32 = 6;
pub const TYPE_ENABLE_SLOT: u32 = 9;
pub const TYPE_ADDRESS_DEVICE: u32 = 11;
pub const TYPE_CONFIGURE_ENDPOINT: u32 = 12;
pub const TYPE_EVALUATE_CONTEXT: u32 = 13;
pub const TYPE_RESET_ENDPOINT: u32 = 14;
pub const TYPE_STOP_ENDPOINT: u32 = 15;
pub const TYPE_SET_TR_DEQUEUE: u32 = 16;
pub const TYPE_TRANSFER_EVENT: u32 = 32;
pub const TYPE_COMMAND_DONE: u32 = 33;
pub const TYPE_PORT_CHANGE: u32 = 34;
/// The next TRB is part of the same transfer.
const CHAIN: u32 = 1 << 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Trb {
    pub param: u64,
    pub status: u32,
    pub control: u32,
}

impl Trb {
    pub fn new(kind: u32, param: u64, status: u32, flags: u32) -> Trb {
        Trb { param, status, control: kind << 10 | flags }
    }

    pub fn kind(&self) -> u32 {
        self.control >> 10 & 0x3F
    }

    /// Completion code of an event.
    pub fn code(&self) -> u32 {
        self.status >> 24
    }

    pub fn slot(&self) -> u32 {
        self.control >> 24
    }

    /// Endpoint (device context index) of a transfer event.
    pub fn endpoint(&self) -> u32 {
        self.control >> 16 & 0x1F
    }
}

/// Gives the controller `trb` at `at`: its cycle bit last, as the controller
/// may look at any time.
///
/// # Safety
/// `at` is a TRB of a ring's own memory that the controller is done with.
pub unsafe fn hand(at: *mut Trb, trb: Trb) {
    addr_of_mut!((*at).param).write_volatile(trb.param);
    addr_of_mut!((*at).status).write_volatile(trb.status);
    fence(Ordering::Release);
    addr_of_mut!((*at).control).write_volatile(trb.control);
}

/// A ring the driver writes: `base` points at `LEN` TRBs, at physical
/// address `phys` (the same in jinxed's identity map).
pub struct Ring {
    base: *mut Trb,
    phys: u64,
    index: usize,
    cycle: bool,
}

impl Ring {
    /// # Safety
    /// `base` holds `LEN` zeroed TRBs for as long as the ring is used.
    pub unsafe fn new(base: *mut Trb, phys: u64) -> Ring {
        let link = Trb::new(TYPE_LINK, phys, 0, 1 << 1); // toggle cycle
        base.add(LEN - 1).write_volatile(link);
        Ring { base, phys, index: 0, cycle: true }
    }

    pub fn phys(&self) -> u64 {
        self.phys
    }

    /// Where the next TRB goes, with the ring's cycle bit in bit 0: what
    /// Set TR Dequeue Pointer gives the controller after a stall, so that
    /// it starts again where jinxed writes next.
    pub fn next(&self) -> u64 {
        (self.phys + (self.index * 16) as u64) | self.cycle as u64
    }

    /// Writes `trb` (its cycle bit set to the ring's) and returns where.
    pub fn push(&mut self, mut trb: Trb) -> u64 {
        trb.control = (trb.control & !1) | self.cycle as u32;
        let at = self.phys + (self.index * 16) as u64;
        unsafe { hand(self.base.add(self.index), trb) };
        self.index += 1;
        if self.index == LEN - 1 {
            // Hand the link TRB over, and go round: part of the transfer
            // it is in the middle of, if it is.
            unsafe {
                let link = self.base.add(LEN - 1);
                let mut l = link.read_volatile();
                l.control = (l.control & !(1 | CHAIN)) | trb.control & CHAIN | self.cycle as u32;
                link.write_volatile(l);
            }
            self.index = 0;
            self.cycle = !self.cycle;
        }
        at
    }
}

/// Bytes in each buffer of a transfer but the last.
pub const PART: u32 = 4096;

/// The TRBs of one transfer of `len` bytes (more than 0) in packets of
/// `mps`, over `bufs`, `PART` bytes in each: an event comes at the last
/// one, or at the one where the device stopped short.
pub fn transfer(bufs: &[u64], len: u32, mps: u32) -> impl Iterator<Item = Trb> + '_ {
    let n = len.div_ceil(PART) as usize;
    bufs.iter().take(n).enumerate().map(move |(i, &buf)| {
        let left = len - i as u32 * PART;
        let after = left.saturating_sub(PART);
        // How much is still to come, for the controller to plan with.
        let packets = after.div_ceil(mps.max(1)).min(31);
        Trb::new(TYPE_NORMAL, buf, left.min(PART) | packets << 17, 1 << 2 | if after > 0 { CHAIN } else { 1 << 5 })
    })
}

/// The event ring: one segment of `len` TRBs the controller writes.
pub struct Events {
    base: *const Trb,
    phys: u64,
    len: usize,
    index: usize,
    cycle: bool,
}

impl Events {
    /// # Safety
    /// `base` holds `len` zeroed TRBs for as long as the ring is used.
    pub unsafe fn new(base: *const Trb, phys: u64, len: usize) -> Events {
        Events { base, phys, len, index: 0, cycle: true }
    }

    /// The next event, if the controller wrote one.
    pub fn next(&mut self) -> Option<Trb> {
        let at = unsafe { self.base.add(self.index) };
        // The cycle bit first, the rest once it is right: the controller may
        // write while this reads, and what was there before would be taken
        // for what it says.
        let control = unsafe { addr_of!((*at).control).read_volatile() };
        if (control & 1 == 1) != self.cycle {
            return None;
        }
        fence(Ordering::Acquire);
        let t = unsafe { at.read_volatile() };
        self.index += 1;
        if self.index == self.len {
            self.index = 0;
            self.cycle = !self.cycle;
        }
        Some(t)
    }

    /// What to write to ERDP: where the driver is, with "busy" cleared.
    pub fn dequeue(&self) -> u64 {
        (self.phys + (self.index * 16) as u64) | 1 << 3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_goes_round_with_the_link() {
        let mut mem = vec![Trb::default(); LEN];
        let mut r = unsafe { Ring::new(mem.as_mut_ptr(), 0x1000) };
        for i in 0..LEN - 1 {
            assert_eq!(r.push(Trb::new(TYPE_NORMAL, i as u64, 0, 0)), 0x1000 + 16 * i as u64);
        }
        assert_eq!(mem[LEN - 1].kind(), TYPE_LINK);
        assert_eq!(mem[LEN - 1].control & 1, 1, "the link is handed over with cycle 1");
        assert_eq!(mem[LEN - 1].param, 0x1000);
        assert_eq!(mem[0].control & 1, 1);
        // Second time round, cycle 0.
        assert_eq!(r.push(Trb::new(TYPE_NORMAL, 7, 0, 0)), 0x1000);
        assert_eq!(mem[0].control & 1, 0);
        assert_eq!(mem[0].param, 7);
    }

    /// A controller that writes while the driver looks: each event is seen
    /// once, whole.
    #[test]
    fn an_event_is_never_half_read() {
        use core::sync::atomic::AtomicU64;
        const N: usize = 4;
        const EVENTS: u64 = 1_000_000;
        let mut mem = vec![Trb::default(); N];
        let base = mem.as_mut_ptr() as u64;
        let taken = AtomicU64::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                for k in 0..EVENTS {
                    while k >= taken.load(Ordering::Acquire) + N as u64 - 1 {
                        std::hint::spin_loop();
                    }
                    let cycle = (k / N as u64 % 2 == 0) as u32;
                    unsafe { hand((base as *mut Trb).add(k as usize % N), Trb { param: k, status: k as u32, control: cycle }) };
                }
            });
            let mut e = unsafe { Events::new(base as *const Trb, 0, N) };
            let mut wrong = 0;
            for k in 0..EVENTS {
                let t = loop {
                    match e.next() {
                        Some(t) => break t,
                        None => std::hint::spin_loop(),
                    }
                };
                wrong += (t.param != k || t.status != k as u32) as u32;
                taken.store(k + 1, Ordering::Release);
            }
            assert_eq!(wrong, 0, "events half read");
        });
    }

    #[test]
    fn a_long_transfer_is_a_chain_and_goes_over_the_link() {
        let bufs = [0x10000, 0x30000, 0x20000];
        let t: Vec<Trb> = transfer(&bufs, 2 * 4096 + 512, 512).collect();
        assert_eq!(t.iter().map(|t| (t.param, t.status & 0x1_FFFF, t.status >> 17)).collect::<Vec<_>>(), [
            (0x10000, 4096, 9),
            (0x30000, 4096, 1),
            (0x20000, 512, 0),
        ]);
        assert!(t[..2].iter().all(|t| t.control & (CHAIN | 1 << 5) == CHAIN), "chained, no event");
        assert_eq!(t[2].control & (CHAIN | 1 << 5), 1 << 5, "the last one ends it");
        assert_eq!(transfer(&bufs, 31, 512).count(), 1);
        assert_eq!(transfer(&bufs, 8192, 512).count(), 2);

        let mut mem = vec![Trb::default(); LEN];
        let mut r = unsafe { Ring::new(mem.as_mut_ptr(), 0x1000) };
        for _ in 0..LEN - 2 {
            r.push(Trb::new(TYPE_NORMAL, 0, 0, 0));
        }
        for t in t {
            r.push(t);
        }
        assert_eq!(mem[LEN - 1].control & (CHAIN | 1), CHAIN | 1, "the link is in the middle of it");
        for _ in 2..LEN - 1 {
            r.push(Trb::new(TYPE_NORMAL, 0, 0, 0));
        }
        assert_eq!(mem[LEN - 1].control & CHAIN, 0, "between two transfers, next time round");
    }

    #[test]
    fn events_are_read_while_the_cycle_matches() {
        let mut mem = vec![Trb::default(); LEN];
        let mut e = unsafe { Events::new(mem.as_ptr(), 0x2000, LEN) };
        assert_eq!(e.next(), None);
        mem[0] = Trb::new(TYPE_COMMAND_DONE, 0, 1 << 24, 1 | 3 << 24);
        let t = e.next().unwrap();
        assert_eq!((t.kind(), t.code(), t.slot()), (TYPE_COMMAND_DONE, 1, 3));
        assert_eq!(e.next(), None);
        assert_eq!(e.dequeue(), 0x2010 | 8);
        for t in mem.iter_mut() {
            t.control |= 1;
        }
        for _ in 1..LEN {
            assert!(e.next().is_some());
        }
        assert_eq!(e.next(), None, "round again: now waits for cycle 0");
        assert_eq!(e.dequeue(), 0x2000 | 8);
    }
}
