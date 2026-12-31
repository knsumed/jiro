//! AMD's 53C974 ("PCscsi"), the SCSI controller of Tekram's DC-390 and of
//! PCs of the 1990s, also in the 79C974 with a network card (QEMU's
//! `am53c974` and `dc390`). Its bus half is NCR's 53C9x: a command to it
//! does one phase of the bus, then it says what the disk wants next; its
//! other half moves the bytes to and from memory. One command at a time.
//!
//! shortcut: 8 bits wide and asynchronous, as every disk understands it, and
//! disks are not allowed to let go of the bus during a command. To go
//! faster, or with several disks at once, ask them (SDTR) and take them back
//! (reselection).
//!
//! The registers and how to drive them are after OpenBSD's pcscp.c,
//! pcscpreg.h, ncr53c9x.c and ncr53c9xreg.h, whose notices are:
//!
//! Copyright (c) 1997, 1998, 1999 The NetBSD Foundation, Inc.
//! All rights reserved.
//!
//! This code is derived from software contributed to The NetBSD Foundation
//! by Jason R. Thorpe of the Numerical Aerospace Simulation Facility,
//! NASA Ames Research Center; Izumi Tsutsui.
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
//! THIS SOFTWARE IS PROVIDED BY THE NETBSD FOUNDATION, INC. AND CONTRIBUTORS
//! ``AS IS'' AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
//! TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
//! PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE FOUNDATION OR CONTRIBUTORS
//! BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
//! CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
//! SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
//! INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
//! CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
//! ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.
//!
//! Copyright (c) 1996 Charles M. Hannum.  All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions
//! are met:
//! 1. Redistributions of source code must retain the above copyright
//! notice, this list of conditions and the following disclaimer.
//! 2. Redistributions in binary form must reproduce the above copyright
//! notice, this list of conditions and the following disclaimer in the
//! documentation and/or other materials provided with the distribution.
//! 3. All advertising materials mentioning features or use of this software
//! must display the following acknowledgement:
//! This product includes software developed by Charles M. Hannum.
//! 4. The name of the author may not be used to endorse or promote products
//! derived from this software without specific prior written permission.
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
//!
//! Copyright (c) 1994 Peter Galbavy
//! Copyright (c) 1995 Paul Kranenburg
//! All rights reserved.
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
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
//! WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//! DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT,
//! INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
//! (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//! SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT,
//! STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN
//! ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
//! POSSIBILITY OF SUCH DAMAGE.

use super::spi::{self, Astray, Bus, Data, Said, COMMAND_US, ID, RESET_US, SETTLE_US};
use crate::device::Regs;

#[cfg(test)]
mod tests;

/// Also the SCSI half of the 79C974.
pub const VENDOR_DEVICE: (u16, u16) = (0x1022, 0x2020);
/// Its ports.
pub const PORTS: u16 = 0x80;

// Registers of the bus half, 4 bytes apart.
const COUNT_LOW: u64 = 0x00;
const COUNT_MID: u64 = 0x04;
const FIFO: u64 = 0x08;
const COMMAND: u64 = 0x0C;
/// Written: the disk to select, and how long it may take to answer. Read:
/// how the bus is, and what happened (reading this clears both).
const STATUS: u64 = 0x10;
const SELECT_ID: u64 = 0x10;
const HAPPENED: u64 = 0x14;
const TIMEOUT: u64 = 0x14;
const STEP: u64 = 0x18;
const FIFO_COUNT: u64 = 0x1C;
const SYNC_OFFSET: u64 = 0x1C;
const CONFIG1: u64 = 0x20;
const CLOCK: u64 = 0x24;
const CONFIG2: u64 = 0x2C;
const CONFIG3: u64 = 0x30;
const CONFIG4: u64 = 0x34;
const COUNT_HIGH: u64 = 0x38;
// Those of the memory half.
const DMA_COMMAND: u64 = 0x40;
const DMA_COUNT: u64 = 0x44;
const DMA_AT: u64 = 0x48;
const DMA_LEFT: u64 = 0x4C;
const DMA_STATUS: u64 = 0x54;

// Commands; the first bit: by memory, not by the FIFO.
const BY_DMA: u8 = 0x80;
const NOTHING: u8 = 0x00;
const FLUSH: u8 = 0x01;
const RESET_CHIP: u8 = 0x02;
const RESET_BUS: u8 = 0x03;
const MOVE: u8 = 0x10;
const FINISH: u8 = 0x11;
const ACCEPT: u8 = 0x12;
const SET_ATN: u8 = 0x1A;
const CLEAR_ATN: u8 = 0x1B;
const SELECT: u8 = 0x42;

const DMA_IDLE: u32 = 0;
const DMA_BLAST: u32 = 1;
const DMA_ABORT: u32 = 2;
const DMA_START: u32 = 3;
const DMA_TO_MEMORY: u32 = 0x80;
const DMA_DONE: u32 = 0x08;
const DMA_BLASTED: u32 = 0x20;
/// An error, an abort, an abort on PCI.
const DMA_WRONG: u32 = 0x46;

// STATUS: something happened; an error of order or of parity; all of a
// transfer went; the phase of the bus.
const SAID: u8 = 0x80;
const WRONG: u8 = 0x60;
const ALL_WENT: u8 = 0x10;
const PHASE: u8 = 0x07;
// HAPPENED: the bus was reset, or a command made no sense; the disk let go;
// the command is done.
const NO_SENSE: u8 = 0xC0;
const LET_GO: u8 = 0x20;
const DONE: u8 = 0x08;

// The phases of the bus.
const DATA_OUT: u8 = 0;
const DATA_IN: u8 = 1;
const TAKE_COMMAND: u8 = 2;
const STATUS_IN: u8 = 3;
const TO_DISK: u8 = 6;
const FROM_DISK: u8 = 7;
/// A message that means nothing.
const NO_OP: u8 = 8;

/// Parity is checked, and the bus' reset is no news.
const CONFIG1_IS: u8 = 0x50 | ID as u8;
/// How long the memory half may take to end, in µs.
const DMA_US: u32 = 1000;

/// In the shared memory: "for your unit...", then the command.
const TELL: u64 = 0;

/// What the controller does.
enum Doing {
    Selecting,
    Data,
    /// A command or a message goes, or one that came was accepted.
    Telling,
    Hearing,
    /// The status and the last message come.
    Finishing,
    /// The disk will let go of the bus.
    Finished,
}

/// `M`: memory, as `Regs`.
#[derive(Clone, Copy)]
pub struct Esp<R, M> {
    regs: R,
    /// Shared with the controller, `spi::MEM_LEN` bytes and then those of the
    /// commands' data; and where it is, for the controller.
    mem: M,
    at: u32,
}

impl<R: Regs, M: Regs> Esp<R, M> {
    /// Takes the controller over, whatever it did; `None` if it does not
    /// answer.
    pub fn new(regs: R, mem: M, at: u32) -> Option<Esp<R, M>> {
        let c = Esp { regs, mem, at };
        c.start().then_some(c)
    }

    fn go(&self, command: u8) {
        self.regs.w8(COMMAND, command);
    }

    fn waiting(&self) -> u32 {
        (self.regs.r8(FIFO_COUNT) & 0x1F) as u32
    }

    /// Moves the `len` bytes at `at`, with `command`.
    fn by_dma(&self, command: u8, at: u32, len: u32, write: bool) {
        let r = &self.regs;
        let way = if write { 0 } else { DMA_TO_MEMORY };
        r.w32(DMA_COMMAND, DMA_IDLE | way);
        r.w32(DMA_COUNT, len);
        r.w32(DMA_AT, at);
        r.w8(COUNT_LOW, len as u8);
        r.w8(COUNT_MID, (len >> 8) as u8);
        r.w8(COUNT_HIGH, (len >> 16) as u8);
        self.go(NOTHING | BY_DMA); // takes the count
        self.go(command | BY_DMA);
        r.w32(DMA_COMMAND, DMA_START | way);
    }

    /// Ends the transfer of the bytes before `end`: how many did not move.
    fn dma_over(&self, status: u8, end: u32, write: bool) -> Result<u32, Astray> {
        let r = &self.regs;
        let way = if write { 0 } else { DMA_TO_MEMORY };
        let mut seen = 0;
        let mut dma = |bit| {
            seen |= r.r32(DMA_STATUS);
            seen & (bit | DMA_WRONG) != 0
        };
        // What was read from memory but waits in the controller.
        let mut rest = if write { self.waiting() } else { 0 };
        let count = r.r8(COUNT_LOW) as u32 | (r.r8(COUNT_MID) as u32) << 8 | (r.r8(COUNT_HIGH) as u32) << 16;
        // (QEMU's says that all went of the transfer before, too.)
        if status & ALL_WENT != 0 && count == 0 {
            // (QEMU's says so of a disk that sent less, too: then its memory
            // half is not done, and knows better.)
            if !r.until(DMA_US, || dma(DMA_DONE)) {
                rest += r.r32(DMA_LEFT) & 0xFF_FFFF;
            }
        } else {
            rest += count;
            if !write {
                // What waits goes to memory, but for an odd last byte.
                if !r.until(DMA_US, || self.waiting() < 2) {
                    return Err(Astray);
                }
                r.w32(DMA_COMMAND, DMA_BLAST | way);
                // (QEMU's never says that it is done.)
                r.until(DMA_US, || dma(DMA_BLASTED));
                if self.waiting() == 1 {
                    let last = (end - self.at).checked_sub(rest + 1).ok_or(Astray)?;
                    self.mem.w8(last as u64, r.r8(FIFO));
                }
            }
        }
        dma(0);
        r.w32(DMA_COMMAND, DMA_IDLE | way);
        if seen & DMA_WRONG != 0 { Err(Astray) } else { Ok(rest) }
    }
}

impl<R: Regs, M: Regs> Bus for Esp<R, M> {
    type Mem = M;

    fn mem(&self) -> (M, u32) {
        (self.mem, self.at)
    }

    fn targets(&self) -> u16 {
        8
    }

    fn start(&self) -> bool {
        let r = &self.regs;
        r.w32(DMA_COMMAND, DMA_ABORT);
        r.w32(DMA_COMMAND, DMA_IDLE);
        self.go(RESET_CHIP);
        self.go(NOTHING);
        r.delay(500);
        r.w8(CONFIG3, 0x88); // 40 MHz; messages are checked
        r.w8(CONFIG2, 0x48); // SCSI-2, and counts of 24 bits
        r.w8(CONFIG1, CONFIG1_IS);
        r.w8(CLOCK, 0); // 35 to 40 MHz
        r.w8(SYNC_OFFSET, 0); // asynchronous
        r.w8(TIMEOUT, 152); // 250 ms for a disk to answer
        r.w8(CONFIG4, 0x04); // drives the lines high too
        if r.r8(CONFIG1) != CONFIG1_IS {
            return false;
        }
        self.go(RESET_BUS);
        r.delay(RESET_US + SETTLE_US);
        // What the reset had to say is not of the next command.
        let _ = r.r8(HAPPENED);
        true
    }

    fn run(&self, target: u16, lun: u16, cdb: &[u8], mut data: Data, write: bool) -> Result<Option<(u8, u32)>, Astray> {
        let (r, m) = (&self.regs, &self.mem);
        m.w8(TELL, spi::IDENTIFY | lun as u8);
        for (i, b) in cdb.iter().enumerate() {
            m.w8(TELL + 1 + i as u64, *b);
        }
        let (tell, n) = (self.at + TELL as u32, cdb.len() as u32);
        self.go(FLUSH);
        r.w8(SELECT_ID, target as u8);
        r.w8(SYNC_OFFSET, 0);
        // The memory half's work: the end of its bytes, and which way.
        let mut dma = Some((tell + 1 + n, true));
        self.by_dma(SELECT, tell, 1 + n, true);
        let mut doing = Doing::Selecting;
        let mut messages = spi::Messages::default();
        let mut to_say = NO_OP;
        let mut result = 0xFF;
        let mut left = COMMAND_US;
        loop {
            // `COMMAND_US` for this, and as many looks for the whole command.
            let mut status = 0;
            let said = r.until(COMMAND_US, || {
                left = left.saturating_sub(1);
                status = r.r8(STATUS);
                if status & SAID == 0 && left > 0 {
                    r.delay(1);
                    return false;
                }
                true
            });
            // (Read before what happened, which clears them.)
            let step = r.r8(STEP) & 7;
            let happened = r.r8(HAPPENED);
            if !said || left == 0 || status & WRONG != 0 || happened & NO_SENSE != 0 {
                return Err(Astray);
            }
            if happened & LET_GO != 0 {
                r.w32(DMA_COMMAND, DMA_IDLE);
                self.go(FLUSH);
                return match doing {
                    Doing::Selecting => Ok(None),
                    Doing::Finished => Ok(Some((result, data.now))),
                    _ => Err(Astray),
                };
            }
            let rest = match dma.take() {
                Some((end, way)) => self.dma_over(status, end, way)?,
                None => 0,
            };
            // What the disk wants now.
            let phase = status & PHASE;
            match doing {
                Doing::Selecting => match (step, rest) {
                    // The disk took the message and the command.
                    (3 | 4, 0) => {}
                    // It had enough before the command's end.
                    (3, _) if phase == STATUS_IN => {}
                    // It wants no message; or did not take the command yet.
                    (0, _) => self.go(CLEAR_ATN),
                    (2, _) => {}
                    _ => return Err(Astray),
                },
                Doing::Data => data.left(rest)?,
                Doing::Telling if rest == 0 || phase == STATUS_IN => {}
                Doing::Hearing if happened & DONE != 0 && self.waiting() > 0 => {
                    match messages.heard(r.r8(FIFO), &mut data) {
                        Some(Said::Fine) => {}
                        Some(Said::Refuse) => {
                            to_say = spi::REJECT;
                            self.go(SET_ATN);
                        }
                        // It was told not to leave; its end comes with the
                        // status.
                        _ => return Err(Astray),
                    }
                    self.go(ACCEPT);
                    doing = Doing::Telling;
                    continue;
                }
                Doing::Finishing if happened & DONE != 0 && self.waiting() == 2 => {
                    result = r.r8(FIFO);
                    if r.r8(FIFO) != 0 {
                        return Err(Astray);
                    }
                    self.go(ACCEPT);
                    doing = Doing::Finished;
                    continue;
                }
                _ => return Err(Astray),
            }
            // What a disk left of a write would come before its status.
            if phase != DATA_IN {
                self.go(FLUSH);
            }
            doing = match phase {
                DATA_OUT | DATA_IN if write == (phase == DATA_OUT) && data.now < data.len => {
                    dma = Some((data.at + data.len, write));
                    self.by_dma(MOVE, data.at + data.now, data.len - data.now, write);
                    Doing::Data
                }
                TAKE_COMMAND => {
                    dma = Some((tell + 1 + n, true));
                    self.by_dma(MOVE, tell + 1, n, true);
                    Doing::Telling
                }
                STATUS_IN => {
                    self.go(FINISH);
                    Doing::Finishing
                }
                TO_DISK => {
                    m.w8(TELL, core::mem::replace(&mut to_say, NO_OP));
                    dma = Some((tell + 1, true));
                    self.by_dma(MOVE, tell, 1, true);
                    Doing::Telling
                }
                FROM_DISK => {
                    self.go(MOVE);
                    Doing::Hearing
                }
                _ => return Err(Astray),
            };
        }
    }
}
