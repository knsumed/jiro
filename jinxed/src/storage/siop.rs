//! The SCSI controllers of Symbios, NCR and LSI, 53C810 to 53C895A (QEMU's
//! `lsi53c810` and `lsi53c895a`; most PCI SCSI cards of the 1990s, and the
//! older virtual machines).
//!
//! The controller is a small processor: it runs a program ("SCRIPTS") out of
//! the PC's memory, each instruction of which does one phase of the SCSI bus.
//! jinxed's is written anew for each command, with its addresses, and stops
//! where there is something to decide: a message, all data moved, a disk
//! that let go of the bus and came back. One command at a time.
//!
//! shortcut: 8 bits wide and asynchronous (about 5 MB/s), as every disk
//! understands it; the 53C1010 and 53C1510 are left out. To go faster, ask
//! the disks (WDTR, SDTR) and turn the clock's multiplier on.
//!
//! The registers and how to drive them are after OpenBSD's siop.ss, siop.c,
//! siop_common.c and siopreg.h, whose notice is:
//!
//! Copyright (c) 2000 Manuel Bouyer.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//! notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//! notice, this list of conditions and the following disclaimer in the
//! documentation and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS OR
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
//! OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
//! IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT,
//! INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT
//! NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
//! DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
//! THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
//! (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
//! THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use super::spi::{self, Astray, Bus, Data, Said, COMMAND_US, ID, RESET_US, SETTLE_US};
use crate::device::Regs;

#[cfg(test)]
mod tests;

pub const VENDOR: u16 = 0x1000;
pub const REGS_LEN: u64 = 0x80;

/// What a controller can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    /// The disks it can have, itself with them.
    pub targets: u16,
    /// Its clock, of 40 or 80 MHz, divided for the bus.
    divide: u8,
}

impl Chip {
    pub fn of((vendor, device): (u16, u16), revision: u8) -> Option<Chip> {
        if vendor != VENDOR {
            return None;
        }
        let (targets, divide) = match device {
            // 810, 815, 810AP.
            0x01 | 0x04 | 0x05 => (8, 3),
            0x02 | 0x03 => (16, 3), // 820; 825 and 825A
            0x06 => (8, 5), // 860
            // 875, which had 80 MHz before it had a multiplier; 875J.
            0x0F if revision < 2 => (16, 5),
            0x0F | 0x8F => (16, 3),
            // 896, 895, 885, 895A.
            0x0B | 0x0C | 0x0D | 0x12 => (16, 3),
            _ => return None,
        };
        Some(Chip { targets, divide })
    }
}

// Registers.
const SCNTL0: u64 = 0x00;
const SCNTL1: u64 = 0x01;
const SCNTL3: u64 = 0x03;
const SCID: u64 = 0x04;
const SXFER: u64 = 0x05;
const SSID: u64 = 0x0A;
const DSTAT: u64 = 0x0C;
const SSTAT0: u64 = 0x0D;
const ISTAT: u64 = 0x14;
const CTEST3: u64 = 0x1B;
const DFIFO: u64 = 0x20;
const DBC: u64 = 0x24;
const DSP: u64 = 0x2C;
const DSPS: u64 = 0x30;
const DIEN: u64 = 0x39;
const DCNTL: u64 = 0x3B;
const SIEN0: u64 = 0x40;
const SIEN1: u64 = 0x41;
const SIST0: u64 = 0x42;
const STIME0: u64 = 0x48;
const RESPID0: u64 = 0x4A;
const STEST1: u64 = 0x4D;
const STEST2: u64 = 0x4E;
const STEST3: u64 = 0x4F;

const ABORT: u8 = 0x80;
const RESET_CHIP: u8 = 0x40;
const RESET_BUS: u8 = 0x08;
const SCRIPT_SAID: u8 = 0x04;
const CLEAR_FIFO: u8 = 0x04;
/// STEST3: the lines are driven high too; drops what waits at the bus.
const DRIVE_HIGH: u8 = 0x80;
const CLEAR_BUS_FIFO: u8 = 0x02;
/// ISTAT: the bus, or the program, has something to say.
const BUS_SAID: u8 = 0x02;
const DMA_SAID: u8 = 0x01;
/// SIST0 and SIST1 as one: not the phase the program expected; nobody
/// answered to be selected.
const MISMATCH: u16 = 0x80;
const NOBODY: u16 = 0x0400;
/// What makes the controller say something: all but "done", "selected" and
/// "reselected", and nobody answered; of the program, all. The others are
/// noted in the same registers all the same, and are there with the next.
const BUS_NEWS: u16 = 0x048F;
const DMA_NEWS: u8 = 0x7D;

/// How long the controller may take to stop its program, and to empty its
/// buffer, in µs.
const ABORT_US: u32 = 10_000;
const FIFO_US: u32 = 1000;

// The memory shared with it: the program, then these.
const MSG_OUT: u64 = 0x200;
const MSG_IN: u64 = 0x204;
const STATUS: u64 = 0x208;
const SPARE: u64 = 0x20C;
const CDB: u64 = 0x210;

// Phases of the bus.
const DATA_OUT: u32 = 0;
const DATA_IN: u32 = 1;
const COMMAND: u32 = 2;
const STATUS_IN: u32 = 3;
const TO_DISK: u32 = 6;
const FROM_DISK: u32 = 7;

/// Moves `n` bytes in `phase`.
const fn mov(phase: u32, n: u32) -> u32 {
    0x0800_0000 | phase << 24 | n
}
/// Waits for a phase, and goes on elsewhere if it is `phase`.
const fn when(phase: u32) -> u32 {
    0x800B_0000 | phase << 24
}
const JUMP: u32 = 0x8008_0000;
/// Stops, with a number for jinxed.
const STOP: u32 = 0x9808_0000;
const SELECT: u32 = 0x4100_0000;
const WAIT_GONE: u32 = 0x4800_0000;
const WAIT_BACK: u32 = 0x5000_0000;
/// ATN: "I have a message for you".
const SET_ATN: u32 = 0x5800_0008;
const CLEAR_ATN: u32 = 0x6000_0008;
const CLEAR_ACK: u32 = 0x6000_0040;
/// SCNTL2 without its bit 7: that the disk leaves is no error now.
const MAY_GO: u32 = 0x7C02_7F00;

// Why the program stopped.
const MOVED: u32 = 1;
const MESSAGE: u32 = 2;
const GONE: u32 = 3;
const BACK: u32 = 4;
const LOST: u32 = 5;

// Where things are in the program, in instructions of 8 bytes.
const PHASES: usize = 1;
const DATA: usize = 8;
const TELL: usize = 10;
const HEAR: usize = 13;
const REFUSE: usize = 15;
const ACCEPT: usize = 16;
const LET_GO: usize = 18;
const LEAVE: usize = 22;
const WRONG_WAY: usize = 27;
const WRONG: usize = 28;
const SEND_COMMAND: usize = 29;
const GET_STATUS: usize = 31;
const LEN: usize = 33;

/// The program for a command of `cdb` bytes to `target`, in the memory at
/// `at`.
fn program(at: u32, target: u16, cdb: u32, write: bool) -> [[u32; 2]; LEN] {
    let to = |i: usize| at + 8 * i as u32;
    let mem = |o: u64| at + o as u32;
    let next = [JUMP, to(PHASES)];
    let (way, other) = if write { (DATA_OUT, DATA_IN) } else { (DATA_IN, DATA_OUT) };
    [
        [SELECT | (target as u32) << 16, to(WRONG)],
        // PHASES: what the disk wants now
        [when(way), to(DATA)],
        [when(other), to(WRONG_WAY)],
        [when(TO_DISK), to(TELL)],
        [when(FROM_DISK), to(HEAR)],
        [when(COMMAND), to(SEND_COMMAND)],
        [when(STATUS_IN), to(GET_STATUS)],
        [STOP, LOST],
        // DATA: as `point` writes it
        [mov(way, 0), 0],
        [STOP, MOVED],
        // TELL
        [mov(TO_DISK, 1), mem(MSG_OUT)],
        [CLEAR_ATN, 0],
        next,
        // HEAR: the byte is acknowledged once jinxed has seen it.
        [mov(FROM_DISK, 1), mem(MSG_IN)],
        [STOP, MESSAGE],
        // REFUSE, and ACCEPT
        [SET_ATN, 0],
        [CLEAR_ACK, 0],
        next,
        // LET_GO
        [MAY_GO, 0],
        [CLEAR_ACK, 0],
        [WAIT_GONE, 0],
        [STOP, GONE],
        // LEAVE: waits for it to come back at once, not to miss it (QEMU's
        // disk that fails before that never comes).
        [MAY_GO, 0],
        [CLEAR_ACK, 0],
        [WAIT_GONE, 0],
        [WAIT_BACK, to(WRONG)],
        [STOP, BACK],
        // WRONG_WAY: as with no data left (see `point`), and WRONG
        [mov(other, 1), mem(SPARE)],
        [STOP, LOST],
        // SEND_COMMAND
        [mov(COMMAND, cdb), mem(CDB)],
        next,
        // GET_STATUS
        [mov(STATUS_IN, 1), mem(STATUS)],
        next,
    ]
}

#[derive(Clone, Copy)]
pub struct Siop<R> {
    regs: R,
    mem: R,
    /// Where `mem` is, for the controller.
    at: u32,
    chip: Chip,
}

impl<R: Regs> Siop<R> {
    /// Takes the controller over, whatever it did; `None` if it does not
    /// answer. `mem` is `MEM_LEN` bytes shared with it, at `at`.
    pub fn new(regs: R, chip: Chip, mem: R, at: u32) -> Option<Siop<R>> {
        let c = Siop { regs, mem, at, chip };
        c.reset_chip();
        c.start().then_some(c)
    }
}

impl<R: Regs> spi::Bus for Siop<R> {
    type Mem = R;

    fn mem(&self) -> (R, u32) {
        (self.mem, self.at)
    }

    fn targets(&self) -> u16 {
        self.chip.targets
    }

    fn start(&self) -> bool {
        let r = &self.regs;
        // The program first, then the bus.
        r.w8(ISTAT, ABORT);
        let stopped = r.until(ABORT_US, || r.r8(ISTAT) & (DMA_SAID | BUS_SAID) != 0);
        r.w8(ISTAT, 0);
        let _ = r.r8(DSTAT);
        r.w8(SCNTL1, RESET_BUS);
        r.delay(RESET_US);
        // (QEMU dies if this is done to one with a command on its way.)
        if !stopped {
            self.reset_chip();
        }
        r.w8(SCNTL0, 0xCA); // full arbitration, parity checked
        r.w8(SCNTL1, 0);
        r.w8(SCNTL3, self.chip.divide);
        r.w8(SXFER, 0); // asynchronous
        r.w8(DIEN, DMA_NEWS);
        r.w8(SIEN0, BUS_NEWS as u8);
        r.w8(SIEN1, (BUS_NEWS >> 8) as u8);
        r.w8(STEST1, 0);
        r.w8(STEST2, 0);
        r.w8(STEST3, DRIVE_HIGH);
        r.w8(STIME0, 0x0B); // 100 ms for a disk to answer
        r.w8(SCID, 0x40 | ID as u8); // may be selected again by a disk
        r.w8(RESPID0, 1 << ID);
        // A 53C8xx, not a 53C700; and no interrupts, jinxed looks.
        r.w8(DCNTL, 0x03);
        if r.r8(SCID) != 0x40 | ID as u8 {
            return false;
        }
        self.empty();
        r.delay(SETTLE_US);
        // What the reset had to say is not of the next command.
        let _ = (r.r8(ISTAT), r.r16(SIST0), r.r8(DSTAT));
        true
    }

    fn run(&self, target: u16, lun: u16, cdb: &[u8], mut data: Data, write: bool) -> Result<Option<(u8, u32)>, Astray> {
        let (r, m) = (&self.regs, &self.mem);
        for (i, [a, b]) in program(self.at, target, cdb.len() as u32, write).into_iter().enumerate() {
            m.w32(8 * i as u64, a);
            m.w32(8 * i as u64 + 4, b);
        }
        for (i, b) in cdb.iter().enumerate() {
            m.w8(CDB + i as u64, *b);
        }
        m.w8(MSG_OUT, spi::IDENTIFY | lun as u8);
        self.point(&data, write);
        // One that ends without a status failed.
        m.w8(STATUS, 0xFF);
        let mut done = false;
        let mut messages = spi::Messages::default();
        let mut left = COMMAND_US;
        self.go(0);
        loop {
            // What it has to say: `COMMAND_US` for this, and as many looks
            // for the whole command.
            let (mut dma, mut bus) = (0, 0);
            let said = r.until(COMMAND_US, || {
                left = left.saturating_sub(1);
                let is = r.r8(ISTAT);
                if is & BUS_SAID != 0 {
                    bus = r.r16(SIST0);
                }
                if is & DMA_SAID != 0 {
                    dma = r.r8(DSTAT);
                }
                if is & (BUS_SAID | DMA_SAID) == 0 && left > 0 {
                    r.delay(1);
                    return false;
                }
                true
            });
            // (All ones: the controller itself is gone.)
            if !said || left == 0 || bus == u16::MAX {
                return Err(Astray);
            }
            (bus, dma) = (bus & BUS_NEWS, dma & DMA_NEWS);
            if bus & NOBODY != 0 {
                return Ok(None);
            }
            // (With what the program said: it is the mismatch that counts, as
            // for the BSDs.)
            if bus == MISMATCH && dma & !SCRIPT_SAID == 0 {
                // The disk went on to something else in the middle of a move.
                let moving = r.r32(DSP) == self.at + 8 * (DATA as u32 + 1);
                if dma != 0 && data.now < data.len {
                    // QEMU's goes one instruction further, and what moved is
                    // not known then: the status may come, but no more data.
                    m.w32(8 * PHASES as u64 + 4, self.at + 8 * WRONG as u32);
                }
                if moving && data.now < data.len {
                    data.left(self.not_moved(write))?;
                    self.point(&data, write);
                }
                // (What was read is in memory already.)
                if write || !moving {
                    self.empty();
                }
                self.go(PHASES);
                continue;
            }
            if bus != 0 || dma != SCRIPT_SAID {
                return Err(Astray);
            }
            let next = match r.r32(DSPS) {
                MOVED if data.now < data.len => {
                    data.now = data.len;
                    self.point(&data, write);
                    PHASES
                }
                MESSAGE => {
                    let (byte, inside) = (m.r8(MSG_IN), messages.inside());
                    let said = messages.heard(byte, &mut data).ok_or(Astray)?;
                    if byte == 2 && !inside {
                        // It has the command. (QEMU's wants it again and
                        // again if a read fails now.)
                        // shortcut: a real one that goes back to it is reset
                        // too, until one is seen to.
                        m.w32(8 * (PHASES as u64 + 4) + 4, self.at + 8 * WRONG as u32);
                    }
                    match said {
                        Said::Fine => {
                            self.point(&data, write);
                            ACCEPT
                        }
                        Said::Refuse => {
                            m.w8(MSG_OUT, spi::REJECT);
                            REFUSE
                        }
                        Said::Leaves => LEAVE,
                        Said::Done => {
                            done = true;
                            LET_GO
                        }
                    }
                }
                GONE if done => return Ok(Some((m.r8(STATUS), data.now))),
                BACK if r.r8(SSID) & 0x8F == 0x80 | target as u8 => {
                    // It goes on from what it said to keep.
                    data.back();
                    self.point(&data, write);
                    PHASES
                }
                _ => return Err(Astray),
            };
            self.go(next);
        }
    }
}

impl<R: Regs> Siop<R> {
    fn reset_chip(&self) {
        self.regs.w8(ISTAT, RESET_CHIP);
        self.regs.delay(1000);
        self.regs.w8(ISTAT, 0);
    }

    /// Goes on with the program's instruction `i`.
    fn go(&self, i: usize) {
        self.regs.w32(DSP, self.at + 8 * i as u32);
    }

    /// Tells the program where the rest of the data is. If there is none, it
    /// has a byte to spare: a disk that moves that is wrong, but QEMU's is in
    /// a phase of data for a while without wanting any.
    fn point(&self, data: &Data, write: bool) {
        let rest = data.len - data.now;
        let at = |i: usize| 8 * i as u64;
        let (n, to) = if rest == 0 { (1, self.at + SPARE as u32) } else { (rest, data.at + data.now) };
        self.mem.w32(at(DATA), mov(if write { DATA_OUT } else { DATA_IN }, n));
        self.mem.w32(at(DATA) + 4, to);
    }

    /// The bytes of a move that was cut short which the disk did not get, or
    /// send.
    fn not_moved(&self, write: bool) -> u32 {
        let r = &self.regs;
        let mut rest = r.r32(DBC) & 0xFF_FFFF;
        if write {
            // Those read from memory that wait in the controller. (The larger
            // buffer some have is off, as they start: 7 bits count it.)
            rest += (r.r8(DFIFO) as u32).wrapping_sub(rest) & 0x7F;
            rest += (r.r8(SSTAT0) & 0x60).count_ones();
        }
        rest
    }

    /// Drops what waits in the controller for a move that is over.
    fn empty(&self) {
        let r = &self.regs;
        r.w8(STEST3, DRIVE_HIGH | CLEAR_BUS_FIFO);
        r.w8(CTEST3, r.r8(CTEST3) | CLEAR_FIFO);
        if !r.until(FIFO_US, || r.r8(CTEST3) & CLEAR_FIFO == 0) {
            r.w8(CTEST3, r.r8(CTEST3) & !CLEAR_FIFO);
        }
    }
}
