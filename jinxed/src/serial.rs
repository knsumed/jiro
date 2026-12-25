//! COM1 output (port 0x3F8), used for logs and boot tests. Text is queued
//! and sent as fast as the port takes it, from here and at every tick: a
//! real port is slow, and jinxed must not wait for it. (QEMU's always has
//! room: there everything goes out at once.)

use core::ptr::addr_of_mut;

use jinxed::uart::{Queue, FIFO};

use crate::arch::{inb, outb};

const COM1: u16 = 0x3F8;
/// shortcut: a real port sends 1600 bytes a second (one FIFO a tick), so
/// more than 16 KiB of output at once loses its end; use the port's
/// interrupt if a whole log over a cable matters.
const ROOM: usize = 16 << 10;
static mut WAITING: Queue<ROOM> = Queue::EMPTY;
/// How many bytes the port takes at once (`FIFO`, or 1 without one).
static mut BURST: usize = 1;
/// There is a port. Most PCs of today have none, and then nothing is written.
static mut THERE: bool = false;

pub fn init() {
    unsafe {
        // Its scratch register keeps what is written, if there is one.
        THERE = inb(COM1 + 5) != 0xFF && [0x55, 0xAA].iter().all(|&v| {
            outb(COM1 + 7, v);
            inb(COM1 + 7) == v
        });
        if !THERE {
            return;
        }
        outb(COM1 + 1, 0x00); // no interrupts
        outb(COM1 + 3, 0x80); // DLAB on
        outb(COM1, 0x01); // 115200 baud
        outb(COM1 + 1, 0x00);
        outb(COM1 + 3, 0x03); // 8N1
        outb(COM1 + 2, 0xC7); // FIFO
        outb(COM1 + 4, 0x03);
        // Both bits set: a 16550A, its FIFO on.
        BURST = if inb(COM1 + 2) & 0xC0 == 0xC0 { FIFO } else { 1 };
    }
}

pub fn there() -> bool {
    // SAFETY: as in `drain`.
    unsafe { THERE }
}

/// Sends what the port takes now.
pub fn drain() {
    // SAFETY: one CPU, jinxed code runs with interrupts off.
    unsafe { (*addr_of_mut!(WAITING)).drain(BURST, || inb(COM1 + 5) & 0x20 != 0, |b| outb(COM1, b)) };
}

/// Sends everything, before the machine stops: gives up on a port that
/// takes nothing for about 0.1 s (a status read takes about 1 us).
pub fn flush() {
    let left = || unsafe { (*addr_of_mut!(WAITING)).len() };
    let mut tries = 0;
    while left() > 0 && tries < 100_000 {
        let before = left();
        drain();
        tries = if left() < before { 0 } else { tries + 1 };
    }
}

/// One of jinxed's own messages: kept for the next start, too (`kept`).
pub fn write_str(s: &str) {
    crate::kept::write(s);
    echo(s);
}

/// What programs and jsh show, and what somebody types: not kept.
pub fn echo(s: &str) {
    if !there() {
        return;
    }
    for b in s.bytes() {
        // SAFETY: as in `drain`.
        unsafe {
            if (*addr_of_mut!(WAITING)).len() == ROOM {
                drain();
            }
            (*addr_of_mut!(WAITING)).push(b);
        }
    }
    drain();
}

/// `echo`, for `core::fmt`.
pub struct Echo;

impl core::fmt::Write for Echo {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        echo(s);
        Ok(())
    }
}

/// `write_str`, for `core::fmt`.
pub struct Serial;

impl core::fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        write_str(s);
        Ok(())
    }
}
