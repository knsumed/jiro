//! Realtek's gigabit cards (RTL8169, and the RTL8111/8168 and RTL810x of
//! most PCs with no Intel port), and the RTL8139C+, which takes the same
//! descriptors and is what QEMU has to try this with; and the RTL8125 and
//! RTL8126 (2.5 and 5 gigabit). No interrupts: `receive` is called from the
//! timer. The RTL8125 and RTL8126 were tried on the model in the tests only:
//! QEMU has none. How they start is as OpenBSD's rge(4) has it (Kevin Lo's,
//! ISC licence).
//! shortcut: their PHY runs without Realtek's patches, which may not be
//! shipped, nor the tuning that goes with them, so its fastest speed may not
//! hold on some boards; needs their firmware files.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};

use super::realtek::{self, rx_len, Chip, EOR, OWN, WHOLE};
use super::wires;
use crate::device::Regs;
use crate::memory::PAGE;

/// Which multicast groups to take, a bit for each hash.
const GROUPS: u64 = 0x08;
const TX_RING: u64 = 0x20;
const COMMAND: u64 = 0x37;
const RESET: u8 = 1 << 4;
const RX_TX_ON: u8 = 1 << 3 | 1 << 2;
/// Finish the frame there is, and take no other.
const STOP: u8 = 1 << 7;
const INT_MASK: u64 = 0x3C;
const INT_STATUS: u64 = 0x3E;
/// The same on the RTL8125, 32 bits each.
const FAST_MASK: u64 = 0x38;
const FAST_STATUS: u64 = 0x3C;
const TX_CONFIG: u64 = 0x40;
const RX_CONFIG: u64 = 0x44;
/// Config registers are written between `UNLOCK` and 0.
const LOCK: u64 = 0x50;
const UNLOCK: u8 = 0xC0;
/// On the RTL8126: its link may sleep.
const SLEEPS: u64 = 0x34;
const CONFIG2: u64 = 0x53;
const CONFIG5: u64 = 0x56;
const PHY: u64 = 0x60;
/// The 8139C+'s copy of its PHY's status, and the others' own.
const OLD_LINK: u64 = 0x64;
const LINK: u64 = 0x6C;
const POWER: u64 = 0x6F;
const MAC_OCP: u64 = 0xB0;
const PHY_OCP: u64 = 0xB8;
const MCU: u64 = 0xD3;
/// The kinds of descriptor: bit 1, the new one; bit 0, received frames
/// come without their CRC.
const KINDS: u64 = 0xD8;
const RX_MAX: u64 = 0xDA;
const CPLUS: u64 = 0xE0;
const RX_RING: u64 = 0xE4;
const TX_MAX: u64 = 0xEC;
const MISC: u64 = 0xF0;
/// The RTL8125's: which queue a frame goes to, and how many there are.
const SPREAD: u64 = 0x4500;
const QUEUES: u64 = 0x4800;
/// In MISC: nothing is received.
const RX_GATE: u32 = 1 << 19;

const TX_N: usize = 64;
/// The shortest frame: some chips send shorter ones as they are.
const SHORTEST: usize = 60;
const BUF: usize = 2048;

/// A descriptor: the bits and the length, VLAN (none), the buffer.
#[repr(C)]
#[derive(Clone, Copy)]
struct Desc {
    bits: u32,
    vlan: u32,
    addr: u64,
}

pub struct R8169<R> {
    chip: Chip,
    regs: R,
    rx_n: usize,
    rx: u64,
    rx_bufs: u64,
    rx_next: usize,
    tx: u64,
    tx_bufs: u64,
    tx_next: usize,
    mac: [u8; 6],
}

/// The end of a ring of `n` is marked in its last descriptor.
fn end(i: usize, n: usize) -> u32 {
    if i + 1 == n { EOR } else { 0 }
}

impl<R: Regs> R8169<R> {
    fn r8(&self, r: u64) -> u8 {
        self.regs.r8(r)
    }
    fn w8(&self, r: u64, v: u8) {
        self.regs.w8(r, v)
    }
    fn r16(&self, r: u64) -> u16 {
        self.regs.r16(r)
    }
    fn w16(&self, r: u64, v: u16) {
        self.regs.w16(r, v)
    }
    fn r32(&self, r: u64) -> u32 {
        self.regs.r32(r)
    }
    fn w32(&self, r: u64, v: u32) {
        self.regs.w32(r, v)
    }

    fn desc(ring: u64, i: usize) -> *mut Desc {
        (ring + (i * 16) as u64) as *mut Desc
    }

    /// Waits up to 20 ms for `f`.
    fn until(&self, f: impl FnMut() -> bool) -> bool {
        self.regs.until(20_000, f)
    }

    /// Resets the card and starts both rings. `memory` gives so many zeroed
    /// frames in a row, and `bus_master` lets the card reach them, once it
    /// has forgotten the firmware's.
    pub fn start(chip: Chip, regs: R, mut memory: impl FnMut(u64) -> Option<u64>, bus_master: impl FnOnce()) -> Option<R8169<R>> {
        let fast = chip == Chip::R8125;
        let version = if fast || chip == Chip::R8168 { realtek::version(regs.r32(TX_CONFIG)) } else { 0 };
        if fast && !realtek::fast(version) {
            return None;
        }
        let rx_n = if chip == Chip::R8139 { 64 } else { 256 };
        let rx = memory(1)?;
        let rx_bufs = memory((rx_n * BUF) as u64 / PAGE)?;
        let tx = memory(1)?;
        let tx_bufs = memory((TX_N * BUF) as u64 / PAGE)?;
        let c = R8169 { chip, regs, rx_n, rx, rx_bufs, rx_next: 0, tx, tx_bufs, tx_next: 0, mac: core::array::from_fn(|i| regs.r8(i as u64)) };
        if c.mac == [0; 6] || c.mac == [0xFF; 6] {
            return None;
        }
        let late = realtek::late(version);
        if fast {
            c.w32(FAST_MASK, 0);
        } else {
            c.w16(INT_MASK, 0);
        }
        if realtek::kept(version) {
            c.take_back(late);
        }
        c.w8(COMMAND, RESET);
        if !c.until(|| c.r8(COMMAND) & RESET == 0) {
            return None;
        }
        bus_master();
        c.w8(LOCK, UNLOCK);
        if fast {
            c.set_up(version);
        }
        if fast || chip == Chip::R8168 {
            // No sleeping link, which some boards get wrong; and the PHY
            // awake, as Windows may have left it off.
            if realtek::newest(version) {
                c.w8(SLEEPS, c.r8(SLEEPS) & !(1 << 3));
            } else {
                c.w8(CONFIG2, c.r8(CONFIG2) & !(1 << 7));
            }
            c.w8(CONFIG5, c.r8(CONFIG5) & !1);
            c.w8(POWER, c.r8(POWER) | 0xC0);
        }
        if fast {
            c.fast_phy(version);
        } else if chip != Chip::R8139 {
            c.wake_phy(late);
        }

        for i in 0..rx_n {
            let d = Desc { bits: OWN | end(i, rx_n) | BUF as u32, vlan: 0, addr: rx_bufs + (i * BUF) as u64 };
            unsafe { write_volatile(Self::desc(rx, i), d) };
        }
        for i in 0..TX_N {
            let d = Desc { bits: end(i, TX_N), vlan: 0, addr: tx_bufs + (i * BUF) as u64 };
            unsafe { write_volatile(Self::desc(tx, i), d) };
        }
        fence(Ordering::Release);
        // No VLAN or checksums by the card; on the 8139, its new mode.
        let cplus = c.r16(CPLUS) & !(1 << 6 | 1 << 5);
        c.w16(CPLUS, if chip == Chip::R8139 { cplus | 0b11 } else { cplus });
        if chip != Chip::R8139 {
            c.w16(RX_MAX, BUF as u16);
        }
        if !fast && chip != Chip::R8139 {
            c.w8(TX_MAX, if late { 0x27 } else { 0x3F });
        }
        // The high halves first.
        for (r, at) in [(TX_RING, tx), (RX_RING, rx)] {
            c.w32(r + 4, (at >> 32) as u32);
            c.w32(r, at as u32);
        }
        c.w8(LOCK, 0);
        c.w8(COMMAND, RX_TX_ON);
        // These two only once it is on: bursts of any length, and frames
        // for this card and for all. The late ones size their own FIFO, and
        // must not hand frames over before they are whole.
        let (tx_more, rx_more) = if late { (1 << 7, 0b11 << 14 | 1 << 11) } else { (0, 7 << 13) };
        c.w32(TX_CONFIG, 3 << 24 | 7 << 8 | tx_more);
        // Ours, broadcasts and all multicast (IPv6 is found that way).
        c.w32(GROUPS, !0);
        c.w32(GROUPS + 4, !0);
        c.w32(RX_CONFIG, if fast { realtek::fast_rx(version) } else { rx_more | 7 << 8 | 1 << 3 | 1 << 2 | 1 << 1 });
        if late {
            c.w32(MISC, c.r32(MISC) & !RX_GATE);
        }
        Some(c)
    }

    /// Some 8168s may still be in the hands of the firmware, which keeps
    /// them awake for Wake-on-LAN: taken from it as Linux does.
    fn take_back(&self, late: bool) {
        if !late {
            self.w8(MCU, self.r8(MCU) & !(1 << 7));
            return;
        }
        self.w32(MISC, self.r32(MISC) | RX_GATE);
        self.regs.delay(2000);
        if self.chip == Chip::R8125 {
            self.w8(COMMAND, self.r8(COMMAND) | STOP);
            self.regs.delay(200);
        }
        // What it holds of frames is gone.
        self.until(|| self.r8(MCU) & 0x30 == 0x30);
        self.w8(COMMAND, self.r8(COMMAND) & !(RX_TX_ON | STOP));
        self.regs.delay(1000);
        self.w8(MCU, self.r8(MCU) & !(1 << 7));
        const LISTS: u16 = 0xE8DE;
        let ready = || self.until(|| self.r8(MCU) & 1 << 1 != 0);
        self.behind(LISTS, 1 << 14, 0);
        ready();
        if self.chip == Chip::R8125 {
            // When its buffer is empty, and when it is full.
            for (r, v) in [(0xC0AA, 0x07D0), (0xC0A6, 0x0150), (0xC01E, 0x5555)] {
                self.behind(r, 0xFFFF, v);
            }
        } else {
            self.behind(LISTS, 0, 1 << 15);
        }
        ready();
    }

    /// Clears then sets bits of a register behind MAC_OCP.
    fn behind(&self, r: u16, clear: u16, set: u16) {
        let at = (r as u32) << 15;
        self.w32(MAC_OCP, at);
        let v = self.r32(MAC_OCP) as u16 & !clear | set;
        self.w32(MAC_OCP, 1 << 31 | at | v as u32);
    }

    /// What an RTL8125 or RTL8126 needs before it starts.
    fn set_up(&self, version: u32) {
        self.w32(SPREAD, 0);
        self.w16(QUEUES, self.r16(QUEUES) & !(0b111 << 2));
        for (r, clear, set) in realtek::fast_setup(version) {
            self.behind(r, clear, set);
        }
        // Its table of addresses, emptied by an edge.
        self.behind(0xEB54, 0, 1);
        self.regs.delay(1);
        self.behind(0xEB54, 1, 0);
        // Receive descriptors of the old kind there too, and the CRC left
        // on, as `rx_len` has it.
        self.w8(KINDS, self.r8(KINDS) & !0b11);
    }

    fn phy(&self, r: u16) -> u16 {
        self.w32(PHY_OCP, (r as u32) << 15);
        self.until(|| self.r32(PHY_OCP) & 1 << 31 != 0);
        self.r32(PHY_OCP) as u16
    }

    /// Clears then sets bits of the PHY's register `r`: whether it changed.
    fn phy_set(&self, r: u16, clear: u16, set: u16) -> bool {
        let was = self.phy(r);
        let v = was & !clear | set;
        if v != was {
            self.w32(PHY_OCP, 1 << 31 | (r as u32) << 15 | v as u32);
            self.until(|| self.r32(PHY_OCP) & 1 << 31 == 0);
        }
        v != was
    }

    /// The PHY of an RTL8125 or RTL8126: on, offering every speed it has,
    /// which the firmware or Windows may have cut down for Wake-on-LAN.
    fn fast_phy(&self, version: u32) {
        const CONTROL: u16 = 0xA400;
        // Off, or cut off from the cable.
        let off = 1 << 11 | 1 << 10;
        let mut again = self.phy_set(CONTROL, off, 1 << 12);
        self.until(|| self.phy(0xA420) & 0b111 == 3);
        for (r, clear, set) in realtek::fast_phy(version) {
            again |= self.phy_set(r, clear, set);
        }
        // The link stays up if it was, and all was right.
        if again {
            self.phy_set(CONTROL, off, 1 << 12 | 1 << 9);
        }
    }

    /// Turns the PHY on, and has it find the link's speed, if it is not.
    fn wake_phy(&self, late: bool) {
        // Its register 0: where, and how far left the number of it goes.
        let (port, at) = if late { (PHY_OCP, 0xA400 << 15) } else { (PHY, 0) };
        if !late {
            // Its first page, whichever the firmware left.
            self.w32(port, 1 << 31 | 0x1F << 16);
            self.until(|| self.r32(port) & 1 << 31 == 0);
            self.regs.delay(20);
        }
        self.w32(port, at);
        self.until(|| self.r32(port) & 1 << 31 != 0);
        let v = self.r32(port) & 0xFFFF;
        self.regs.delay(20);
        if v & 1 << 11 != 0 || v & 1 << 12 == 0 {
            self.w32(port, 1 << 31 | at | 0x1200);
            self.until(|| self.r32(port) & 1 << 31 == 0);
        }
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn name(&self) -> &'static str {
        self.chip.name()
    }

    pub fn link(&self) -> bool {
        match self.chip {
            Chip::R8139 => wires::link(self.r16(OLD_LINK)),
            _ => self.r8(LINK) & 1 << 1 != 0,
        }
    }

    /// Tells the card there are frames to send.
    fn poke(&self) {
        let (r, v) = self.chip.poll();
        if self.chip == Chip::R8125 {
            self.w16(r, v as u16);
        } else {
            self.w8(r, v);
        }
    }

    /// Hands each frame received since the last call to `f`, at most a
    /// ring of them.
    pub fn receive(&mut self, mut f: impl FnMut(&[u8])) {
        for _ in 0..self.rx_n {
            let (i, p) = (self.rx_next, Self::desc(self.rx, self.rx_next));
            let buf = self.rx_bufs + (i * BUF) as u64;
            let bits = unsafe { read_volatile(p) }.bits;
            if bits & OWN != 0 {
                break;
            }
            // The frame is read only after the card says it is there.
            fence(Ordering::Acquire);
            if let Some(len) = rx_len(self.chip, bits) {
                // SAFETY: our own buffer, `len` within it.
                f(unsafe { core::slice::from_raw_parts(buf as *const u8, len.min(BUF)) });
            }
            fence(Ordering::Release);
            unsafe { write_volatile(p, Desc { bits: OWN | end(i, self.rx_n) | BUF as u32, vlan: 0, addr: buf }) };
            self.rx_next = (i + 1) % self.rx_n;
        }
        // What it had to say of a full ring is over.
        if self.chip == Chip::R8125 {
            self.w32(FAST_STATUS, u32::MAX);
        } else {
            self.w16(INT_STATUS, 0xFFFF);
        }
        // Told of two frames too close, it may have missed the second.
        let last = Self::desc(self.tx, (self.tx_next + TX_N - 1) % TX_N);
        if unsafe { read_volatile(last) }.bits & OWN != 0 {
            self.poke();
        }
    }

    pub fn has_room(&self) -> bool {
        // SAFETY: a descriptor of our own ring.
        unsafe { read_volatile(Self::desc(self.tx, self.tx_next)) }.bits & OWN == 0
    }

    /// Queues one frame; false if the ring is full or it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if !self.has_room() || frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let (i, p) = (self.tx_next, Self::desc(self.tx, self.tx_next));
        let buf = self.tx_bufs + (i * BUF) as u64;
        let len = frame.len().max(SHORTEST);
        // SAFETY: our own buffer, the frame fits; the address is written
        // before the card is given the descriptor.
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buf as *mut u8, frame.len());
            // (Nothing of an older frame after a short one.)
            core::ptr::write_bytes((buf + frame.len() as u64) as *mut u8, 0, len - frame.len());
            (&raw mut (*p).vlan).write_volatile(0);
            (&raw mut (*p).addr).write_volatile(buf);
            fence(Ordering::Release);
            (&raw mut (*p).bits).write_volatile(OWN | WHOLE | end(i, TX_N) | len as u32);
        }
        fence(Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_N;
        self.poke();
        true
    }
}

#[cfg(test)]
mod tests;
