//! The 802.11ac chips on PCI Express: RTL8821CE, RTL8822BE and RTL8822CE.
//! Their registers are in memory, frames go through rings of descriptors in
//! the PC's memory. After Linux' rtw88 (pci.c), as `ac`, whose notice is for
//! this too: Copyright(c) 2018-2019  Realtek Corporation, BSD-3-Clause.
//!
//! No interrupts: the rings are looked at once a tick. The memory is the
//! card's for good; before it could be another's, `Host::master` is off.

use core::cell::Cell;
use core::sync::atomic::{fence, Ordering::SeqCst};

use super::{Bus, Model, Op, OUT_MAX};
use crate::device::Regs;

/// By the numbers in their configuration space.
pub fn card(vendor: u16, device: u16) -> Option<Model> {
    match (vendor, device) {
        (0x10EC, 0xB821 | 0xC821) => Some(Model::R21c),
        (0x10EC, 0xB822) => Some(Model::R22b),
        (0x10EC, 0xC822 | 0xC82F) => Some(Model::R22c),
        _ => None,
    }
}

/// A ring for frames out: where its address goes, its length, and its place,
/// where the chip's is 16 bits above ours.
struct Ring {
    base: u64,
    len: u64,
    index: u64,
    /// Where in `MEM` its descriptors are, how many, and the first buffer.
    at: u64,
    n: u16,
    first: u64,
}

const DESCRIPTOR: u64 = 16;
const COMMANDS: Ring = Ring { base: 0x1320, len: 0x1328, index: 0x132C, at: 0x100, n: 8, first: 1 };
const MANAGE: Ring = Ring { base: 0x310, len: 0x380, index: 0x3B0, at: 0x200, n: 16, first: 9 };
const DATA: Ring = Ring { base: 0x328, len: 0x388, index: 0x3A8, at: 0x400, n: 32, first: 25 };
const RINGS: [Ring; 3] = [COMMANDS, MANAGE, DATA];
/// Those not used have to be somewhere too: addresses and lengths.
const IDLE: [(u64, u64); 4] = [(0x318, 0x384), (0x320, 0x386), (0x330, 0x38A), (0x340, 0x38C)];
const IDLE_AT: u64 = 0x600;
/// Frames in: buffers, and the size of each; the longest of 802.11n fits.
const INTO: u16 = 64;
const INTO_AT: u64 = 0x800;
const ROOM: u64 = 8192;
/// The page of descriptors, then buffers out, then in.
const OUT_AT: u64 = 0x1000;
const IN_AT: u64 = OUT_AT + 58 * OUT_MAX as u64;
/// All of it, in bytes: whole pages, below 4 GiB.
pub const MEM: u64 = IN_AT + INTO as u64 * ROOM;

pub struct Card<R> {
    regs: R,
    mem: u64,
    /// Our places in the rings out, and in that of frames in.
    out: [Cell<u16>; 3],
    into: Cell<u16>,
    /// It gave a place that is not one, or is gone.
    pub bad: Cell<bool>,
}

impl<R: Regs> Card<R> {
    /// `mem`: `MEM` bytes of its own, at the address the card sees.
    pub fn new(regs: R, mem: u64) -> Card<R> {
        Card { regs, mem, out: [const { Cell::new(0) }; 3], into: Cell::new(0), bad: Cell::new(false) }
    }

    fn poke(&self, at: u64, b: &[u8]) {
        // SAFETY: the callers' places are inside `MEM`, and where the card
        // does not write.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), (self.mem + at) as *mut u8, b.len()) }
    }

    /// Does what `run` asks for, but for files and waiting, which are the
    /// PC's; `b` is what goes with it.
    pub fn serve(&self, chip: &Bus, op: Op, b: &[u8]) {
        match op {
            Op::Read(reg, n) => {
                let r = reg as u64;
                let v = match n {
                    1 => self.regs.r8(r) as u32,
                    2 => self.regs.r16(r) as u32,
                    _ => self.regs.r32(r),
                };
                chip.done(Some(&v.to_le_bytes()[..(n as usize).min(4)]));
            }
            Op::Write(reg, _) => {
                let r = reg as u64;
                match *b {
                    [a, c] => self.regs.w16(r, u16::from_le_bytes([a, c])),
                    [a, c, d, e] => self.regs.w32(r, u32::from_le_bytes([a, c, d, e])),
                    _ => b.iter().enumerate().for_each(|(i, v)| self.regs.w8(r + i as u64, *v)),
                }
                chip.done(Some(&[]));
            }
            Op::Rings => {
                self.rings();
                chip.done(Some(&[]));
            }
            // For its beacons' page (queue 16), or a command.
            Op::Bulk(_) => {
                let page = b.get(5).is_some_and(|q| q & 31 == 16);
                let ok = if page { self.page(b) } else { self.send(0, b) };
                chip.done(ok.then_some(&[]));
            }
            Op::File(..) | Op::Wait(_) => {}
        }
    }

    /// Tells the card where its rings are; all start again.
    fn rings(&self) {
        let (r, mem) = (self.regs, self.mem as u32);
        for reg in [0xB0, 0xB8, 0x10B8] {
            r.w32(reg, 0);
        }
        r.w8(0x303, r.r8(0x303) | 0xF7);
        self.poke(0, &[0; INTO_AT as usize]);
        for i in 0..INTO {
            self.give(i);
        }
        r.w32(0x308, mem);
        for ring in &RINGS {
            r.w16(ring.len, ring.n);
            r.w32(ring.base, mem + ring.at as u32);
        }
        for (base, len) in IDLE {
            r.w16(len, 8);
            r.w32(base, mem + IDLE_AT as u32);
        }
        r.w16(0x382, INTO);
        r.w32(0x338, mem + INTO_AT as u32);
        r.w32(0x39C, !0);
        r.w32(0x1330, r.r32(0x1330) | 0x1_0100);
        r.w32(0x300, r.r32(0x300) | 0x10_8000);
        self.out.iter().chain([&self.into]).for_each(|c| c.set(0));
    }

    /// Buffer `i` is the card's to write.
    fn give(&self, i: u16) {
        let at = IN_AT + i as u64 * ROOM;
        // A buffer it did not write has a frame of no length.
        self.poke(at, &[0; 4]);
        let mut d = [0; 8];
        d[..2].copy_from_slice(&(ROOM as u16).to_le_bytes());
        d[4..].copy_from_slice(&((self.mem + at) as u32).to_le_bytes());
        self.poke(INTO_AT + 8 * i as u64, &d);
    }

    /// The descriptor at `at` for the `len` bytes in buffer `buf`: 48 before
    /// the frame, and the frame; and all in units of 128.
    fn describe(&self, at: u64, buf: u64, len: usize, more: u16) {
        let from = (self.mem + OUT_AT + buf * OUT_MAX as u64) as u32;
        let mut d = [0; DESCRIPTOR as usize];
        d[..2].copy_from_slice(&(48u16).to_le_bytes());
        d[2..4].copy_from_slice(&(((len - 1) / 128 + 1) as u16 | more).to_le_bytes());
        d[4..8].copy_from_slice(&from.to_le_bytes());
        d[8..10].copy_from_slice(&((len - 48) as u16).to_le_bytes());
        d[12..].copy_from_slice(&(from + 48).to_le_bytes());
        self.poke(at, &d);
    }

    fn page(&self, b: &[u8]) -> bool {
        if b.len() <= 48 || b.len() > OUT_MAX {
            return false;
        }
        // The one before is in the card: `run` waited for that.
        self.poke(OUT_AT, b);
        self.describe(0, 0, b.len(), 0x8000);
        fence(SeqCst);
        self.regs.w8(0x383, self.regs.r8(0x383) | 0x10);
        true
    }

    /// Whether ring `i` takes one more: the card has read those before.
    fn free(&self, i: usize) -> Option<bool> {
        let (ring, ours) = (&RINGS[i], self.out[i].get());
        let read = self.regs.r16(ring.index + 2) & 0xFFF;
        (read < ring.n).then_some((ours + 1) % ring.n != read)
    }

    pub fn has_room(&self) -> bool {
        !self.bad.get() && self.free(1) == Some(true) && self.free(2) == Some(true)
    }

    /// `b` into the ring of commands (0), of management (1) or of data (2).
    pub fn send(&self, i: usize, b: &[u8]) -> bool {
        match self.free(i) {
            Some(true) if b.len() > 48 && b.len() <= OUT_MAX => {}
            Some(_) => return false,
            None => {
                self.bad.set(true);
                return false;
            }
        }
        let (ring, ours) = (&RINGS[i], self.out[i].get());
        let buf = ring.first + ours as u64;
        self.poke(OUT_AT + buf * OUT_MAX as u64, b);
        self.describe(ring.at + DESCRIPTOR * ours as u64, buf, b.len(), 0);
        self.out[i].set((ours + 1) % ring.n);
        fence(SeqCst);
        self.regs.w16(ring.index, self.out[i].get());
        true
    }

    /// What came since: `f` gets the bytes of each buffer.
    pub fn heard(&self, mut f: impl FnMut(&mut [u8])) {
        let theirs = (self.regs.r32(0x3B4) >> 16 & 0xFFF) as u16;
        if theirs >= INTO {
            self.bad.set(true);
            return;
        }
        fence(SeqCst);
        let from = self.into.get();
        while self.into.get() != theirs {
            let i = self.into.get();
            // SAFETY: the card is done with this buffer until `give` and the
            // write of the place below.
            let b = unsafe { core::slice::from_raw_parts_mut((self.mem + IN_AT + i as u64 * ROOM) as *mut u8, ROOM as usize) };
            let w0 = super::le32(b, 0);
            // One frame, with what is before it; behind it are old bytes.
            let len = 24 + (w0 >> 16 & 15) as usize * 8 + (w0 >> 24 & 3) as usize + (w0 & 0x3FFF) as usize;
            f(&mut b[..len.min(ROOM as usize)]);
            self.give(i);
            self.into.set((i + 1) % INTO);
        }
        if from != self.into.get() {
            fence(SeqCst);
            self.regs.w16(0x3B4, self.into.get());
        }
    }
}

#[cfg(test)]
mod tests;
