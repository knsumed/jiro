//! Linux programs on arcane: the parts that need no hardware.
//!
//! arcane is not Linux, but it can run programs built for Linux (x86_64,
//! static PIE, as `musl-gcc -static-pie`, or dynamically linked against musl or Rust's musl target makes
//! them). jinxed reads the ELF image, builds the start stack Linux programs
//! expect and answers their system calls with arcane's files, clock and
//! screen. This module holds the pure pieces, tested on the host; the
//! loader, the system calls and the faults are in `lx.rs` (jinxed binary).

use crate::memory::WINDOW;

pub mod abi;
pub mod alsa;
pub mod attrs;
pub mod bpf;
pub mod drm;
pub mod elf;
pub mod fds;
pub mod i386;
pub mod ipc;
pub mod jobs;
pub mod locale;
pub mod locks;
pub mod notify;
pub mod opens;
pub mod pending;
pub mod procfs;
pub mod ptrace;
pub mod signal;
pub mod stack;
pub mod term;
pub mod tty;
pub mod view;
pub mod vma;

#[cfg(test)]
mod tests;

pub const PAGE: u64 = 4096;
/// Where a program's memory starts: jinxed keeps the first GiB, but for
/// `memory::WINDOW`.
pub const USER_LOW: u64 = 0x4000_0000;
/// The end of the program's half: Linux's (47 bits, less a page).
pub const USER_TOP: u64 = 0x7FFF_FFFF_F000;
/// Where a program's image goes (its address 0): where Linux puts PIE
/// programs. What lies between `USER_LOW` and here stays free for programs
/// that place their memory themselves (Wine keeps it for Windows').
pub const BASE: u64 = 0x5555_5555_4000;
/// Most bytes an image may span.
pub const IMAGE_MAX: u64 = 1 << 30;
/// Most bytes `brk` may add after the image.
pub const BRK_MAX: u64 = 1 << 30;
/// Where `mmap` puts things, then the loader of a dynamically linked
/// program (`ld.so`), then the stack: at the top of the lower half, as on
/// Linux (just under the room Wine keeps at 0x7ffffe000000).
pub const MMAP_BASE: u64 = 0x7E00_0000_0000;
pub const MMAP_END: u64 = 0x7F80_0000_0000;
pub const INTERP_BASE: u64 = 0x7F80_0000_0000;
/// The top of the stack, and its most size.
pub const STACK_TOP: u64 = 0x7FFD_FFFF_F000;
pub const STACK_SIZE: u64 = 8 << 20;
/// An i386 program sees only 4 GiB: its own places below that. Its image
/// goes at `BASE32`; `brk` stops where `mmap`'s room starts.
pub const BASE32: u64 = USER_LOW;
pub const MMAP32_BASE: u64 = 0x8000_0000;
pub const MMAP32_END: u64 = 0xF000_0000;
pub const INTERP32_BASE: u64 = 0xF000_0000;
/// Where jinxed puts what it translates for a 32-bit program's calls: one
/// page per task slot, in the program's own memory.
pub const SCRATCH32: u64 = 0xFFE0_0000;
pub const SCRATCH32_END: u64 = 0xFFF0_0000;
pub const STACK32_TOP: u64 = 0xFFE0_0000;
/// The lowest an i386 program's loader may end (its stack is below).
pub const INTERP32_END: u64 = STACK32_TOP - STACK_SIZE;

/// Most bytes in a pipe.
pub const PIPE_MAX: u64 = 64 << 10;

/// Most pages of memory one Linux program may hold (2 GiB).
pub const MAX_PAGES: u64 = 512 * 1024;

/// Is `[addr, addr + len)` somewhere a program may put memory?
pub fn in_user(addr: u64, len: u64) -> bool {
    let within = |start, end| addr >= start && addr.checked_add(len).is_some_and(|e| e <= end);
    within(USER_LOW, USER_TOP) || within(WINDOW.start, WINDOW.end)
}

pub fn page_down(a: u64) -> u64 {
    a & !(PAGE - 1)
}

pub fn page_up(a: u64) -> Option<u64> {
    a.checked_add(PAGE - 1).map(page_down)
}
