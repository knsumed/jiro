//! AC'97 sound in the chipset: Intel's (QEMU `-device AC97` is the first of
//! them) and those that copied it, of SiS, nVidia and AMD. Sound out and the
//! microphone, 48 000 frames a second, 16-bit, left and right.
//!
//! The card plays a ring of 32 buffers of 10 ms each, by itself (DMA). jinxed
//! fills the next ones from the timer, a few buffers ahead of the one it
//! plays, so it needs no interrupt of its own. If jinxed could not keep up,
//! the card stops at the last buffer it was given; the next tick starts it
//! again. The microphone is the same the other way round, and goes only
//! while a program listens.
//!
//! What the kinds do differently is after OpenBSD's auich.c, whose notice is:
//!
//! Copyright (c) 2000,2001 Michael Shalayeff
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
//! IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
//! OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
//! IN NO EVENT SHALL THE AUTHOR OR HIS RELATIVES BE LIABLE FOR ANY DIRECT,
//! INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
//! (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//! SERVICES; LOSS OF MIND, USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
//! HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT,
//! STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING
//! IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF
//! THE POSSIBILITY OF SUCH DAMAGE.

use crate::device::Regs;

#[cfg(test)]
mod tests;

/// Where a chip's registers are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// In ports, BAR 0 and 1.
    Ports,
    /// In memory, BAR 2 and 3, and in ports too (ICH4 to ICH7). The codec
    /// of some never says that it is ready.
    Memory,
    /// SiS's: in ports, and it counts in bytes.
    Sis,
}

impl Kind {
    /// shortcut: not the 440MX (8086:7195), which reads the wrong memory
    /// unless the caches are kept away from it.
    pub fn of(id: (u16, u16)) -> Option<Kind> {
        Some(match id {
            // ICH, ICH0, ICH2, ICH3, 6300ESB, 6321ESB.
            (0x8086, 0x2415 | 0x2425 | 0x2445 | 0x2485 | 0x25A6 | 0x2698) => Kind::Ports,
            (0x8086, 0x24C5 | 0x24D5 | 0x266E | 0x27DE) => Kind::Memory,
            (0x1039, 0x7012) => Kind::Sis,
            // nForce 1 to 4, MCP04, MCP51.
            (0x10DE, 0x01B1 | 0x006A | 0x008A | 0x00DA | 0x00EA | 0x0059 | 0x003A | 0x026B) => Kind::Ports,
            // AMD-768 and 8111.
            (0x1022, 0x7445 | 0x746D) => Kind::Ports,
            _ => return None,
        })
    }
}

const BUFFERS: u8 = 32;
/// Frames in one buffer: 10 ms.
const FRAMES: usize = 480;
const BUFFER_BYTES: u64 = FRAMES as u64 * 4;
/// Buffers given to the card beyond the one it plays.
const AHEAD: u8 = 4;
/// Bytes of one direction: 4 KiB for the list, then the buffers.
pub const BYTES: u64 = 16 * 4096;

// Mixer registers (BAR 0).
const RESET: u64 = 0x00;
const MASTER_VOLUME: u64 = 0x02;
const HEADPHONES: u64 = 0x04;
const PCM_VOLUME: u64 = 0x18;
const RECORD_SELECT: u64 = 0x1A;
const RECORD_GAIN: u64 = 0x1C;
const POWER: u64 = 0x26;
const SURROUND_VOLUME: u64 = 0x38;
const AD_MISC: u64 = 0x76;
const VENDOR: u64 = 0x7C;
// Bus master registers (BAR 1): PCM in, PCM out, then global ones.
const PI: u64 = 0x00;
const PO: u64 = 0x10;
const LIST: u64 = 0x00;
const CURRENT: u64 = 0x04;
const LAST: u64 = 0x05;
/// The other way round on SiS's.
const STATUS: u64 = 0x06;
const SIS_STATUS: u64 = 0x08;
const CONTROL: u64 = 0x0B;
const GLOBAL_CONTROL: u64 = 0x2C;
const GLOBAL_STATUS: u64 = 0x30;
const CODEC_BUSY: u64 = 0x34;
const SIS_OUTPUT: u64 = 0x4C;

const CONTROL_RUN: u8 = 1;
const CONTROL_RESET: u8 = 2;
const STATUS_HALTED: u16 = 1;
const STATUS_CLEAR: u16 = 0b1_1100;
const CODEC_READY: u32 = 1 << 8;

/// Analog Devices' AD1888, AD1980 and AD1985, whose green jack may be wired
/// to what they take for the headphones or the surround pair: that gets the
/// front pair too (HPSEL), and has the surround volume. The BSDs set LOSEL as
/// well, which takes it from the line, where the jack may be.
const AD198X: [u32; 3] = [0x4144_5368, 0x4144_5370, 0x4144_5375];
const AD_HPSEL: u16 = 0x0400;
const AD_LOSEL: u16 = 0x0020;

/// How long the codec may take to wake up, and to take a register; and a
/// ring to stop and to reset; in µs.
const READY_US: u32 = 500_000;
const RESET_US: u32 = 10_000;
const CODEC_US: u32 = 1000;
const RING_US: u32 = 10_000;
/// Ticks the microphone's ring has to stop: 100 ms.
const STOP_TICKS: u8 = 25;

/// What the microphone's ring does. It may be reset only once it has
/// stopped, and the timer does not wait for either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mic {
    Off,
    /// For so many ticks.
    Stops(u8),
    Resets,
    /// It records; the next buffer to read.
    On(u8),
}

pub struct Ac97<R> {
    nabm: R,
    /// Where the status of a ring is.
    status: u64,
    /// Physical (= virtual) address of the buffer list, the buffers after it.
    base: u64,
    /// The next buffer to fill.
    next: u8,
    /// The same as `base` for what is recorded.
    heard: u64,
    mic: Mic,
}

/// The list of 32 buffers at `base`, and the buffers after it.
fn list(base: u64, kind: Kind) {
    let list = base as *mut u32;
    // Samples, or bytes; no flags.
    let len = if kind == Kind::Sis { FRAMES * 4 } else { FRAMES * 2 } as u32;
    for i in 0..BUFFERS as usize {
        // SAFETY: in the memory `Ac97::new` was given.
        unsafe {
            list.add(2 * i).write_volatile((base + 4096 + i as u64 * BUFFER_BYTES) as u32);
            list.add(2 * i + 1).write_volatile(len);
        }
    }
}

impl<R: Regs> Ac97<R> {
    /// Sets the card up: the codec's registers are `nam`, the rings' `nabm`.
    /// `None` if it does not answer.
    ///
    /// # Safety
    /// `base` and `heard` are `BYTES` of zeros each, the card's from now on.
    pub unsafe fn new(nam: R, nabm: R, kind: Kind, base: u64, heard: u64) -> Option<Ac97<R>> {
        if kind == Kind::Sis {
            nabm.w32(SIS_OUTPUT, nabm.r32(SIS_OUTPUT) | 1); // not muted
        }
        nabm.w32(GLOBAL_CONTROL, 0b10); // out of cold reset
        let ready = nabm.until(READY_US, || nabm.r32(GLOBAL_STATUS) & CODEC_READY != 0);
        if !ready && kind != Kind::Memory {
            return None;
        }
        let codec = |at, v| {
            // Reading it takes the codec, writing to the codec gives it back.
            nabm.until(CODEC_US, || nabm.r8(CODEC_BUSY) & 1 == 0);
            nam.w16(at, v);
        };
        let ask = |at| {
            nabm.until(CODEC_US, || nabm.r8(CODEC_BUSY) & 1 == 0);
            nam.r16(at)
        };
        codec(RESET, 0);
        nabm.delay(RESET_US);
        // Its four parts are awake (all ones: no answer yet). One that never
        // says so may work.
        nabm.until(READY_US, || {
            let v = ask(POWER);
            v != 0xFFFF && v & 0xF == 0xF
        });
        let id = (ask(VENDOR) as u32) << 16 | ask(VENDOR + 2) as u32;
        // Is there one at all?
        if !ready && matches!(id, 0 | 0xFFFF_FFFF) {
            return None;
        }
        if AD198X.contains(&id) {
            codec(AD_MISC, ask(AD_MISC) & !AD_LOSEL | AD_HPSEL);
            codec(SURROUND_VOLUME, 0x0000);
        }
        codec(MASTER_VOLUME, 0x0000); // 0 dB, not muted
        codec(HEADPHONES, 0x0000);
        codec(PCM_VOLUME, 0x0808); // 0 dB
        codec(RECORD_SELECT, 0); // the microphone, both sides
        codec(RECORD_GAIN, 0x0808); // +12 dB (for QEMU, 0 is silence)
        let status = if kind == Kind::Sis { SIS_STATUS } else { STATUS };
        // They may still go, after a sleep that was refused.
        nabm.w8(PI + CONTROL, 0);
        nabm.w8(PO + CONTROL, 0);
        nabm.until(RING_US, || nabm.r16(PO + status) & STATUS_HALTED != 0);
        nabm.w8(PO + CONTROL, CONTROL_RESET);
        if !nabm.until(RING_US, || nabm.r8(PO + CONTROL) & CONTROL_RESET == 0) {
            return None;
        }
        list(base, kind);
        list(heard, kind);
        nabm.w32(PO + LIST, base as u32);
        Some(Ac97 { nabm, status, base, next: 0, heard, mic: Mic::Stops(0) })
    }

    /// Every timer tick: `hear` gets what the microphone heard since the
    /// last one, if a program listens.
    pub fn record(&mut self, listen: bool, mut hear: impl FnMut(&[i16])) {
        let r = self.nabm;
        let halted = r.r16(PI + self.status) & STATUS_HALTED != 0;
        let mut next = match self.mic {
            Mic::Stops(n) => {
                self.mic = Mic::Stops(n + 1);
                if halted || n >= STOP_TICKS {
                    r.w16(PI + self.status, STATUS_CLEAR);
                    r.w8(PI + CONTROL, CONTROL_RESET);
                    self.mic = Mic::Resets;
                }
                return;
            }
            Mic::Resets => {
                if r.r8(PI + CONTROL) & CONTROL_RESET == 0 {
                    self.mic = Mic::Off;
                }
                return;
            }
            Mic::Off => {
                if listen {
                    r.w32(PI + LIST, self.heard as u32);
                    r.w8(PI + LAST, BUFFERS - 1);
                    r.w8(PI + CONTROL, CONTROL_RUN);
                    self.mic = Mic::On(0);
                }
                return;
            }
            Mic::On(_) if !listen => {
                r.w8(PI + CONTROL, 0);
                self.mic = Mic::Stops(0);
                return;
            }
            Mic::On(next) => next,
        };
        let current = r.r8(PI + CURRENT) % BUFFERS;
        while next != current {
            hear(buffer(self.heard, next));
            next = (next + 1) % BUFFERS;
        }
        self.mic = Mic::On(next);
        // Up to the one before what it fills now. If it had no more
        // room, it starts again.
        r.w8(PI + LAST, (current + BUFFERS - 1) % BUFFERS);
        if halted {
            r.w16(PI + self.status, STATUS_CLEAR);
            r.w8(PI + CONTROL, CONTROL_RUN);
        }
    }

    /// Fills the buffers the card will play next with `mix`, and keeps it
    /// playing. Called on every timer tick.
    pub fn tick(&mut self, mut mix: impl FnMut(&mut [i16])) {
        let r = self.nabm;
        let status = r.r16(PO + self.status);
        let current = r.r8(PO + CURRENT) % BUFFERS;
        let halted = status & STATUS_HALTED != 0;
        if halted {
            // It played all it had (or never started): go on after it.
            self.next = (current + 1) % BUFFERS;
        }
        while (self.next + BUFFERS - current) % BUFFERS <= AHEAD {
            mix(buffer(self.base, self.next));
            self.next = (self.next + 1) % BUFFERS;
        }
        r.w8(PO + LAST, (self.next + BUFFERS - 1) % BUFFERS);
        if halted {
            r.w16(PO + self.status, STATUS_CLEAR);
            r.w8(PO + CONTROL, CONTROL_RUN);
        }
    }
}

/// Buffer `i` of the ring at `base`.
fn buffer(base: u64, i: u8) -> &'static mut [i16] {
    let at = base + 4096 + i as u64 * BUFFER_BYTES;
    // SAFETY: one of our buffers, which the card does not use now.
    unsafe { core::slice::from_raw_parts_mut(at as *mut i16, FRAMES * 2) }
}
