//! Linux programs on jiro: the parts that need no hardware.
//!
//! jiro is not Linux, but it can run programs built for Linux (x86_64,
//! static PIE, as `musl-gcc -static-pie`, or dynamically linked against musl or Rust's musl target makes
//! them). kiro reads the ELF image, builds the start stack Linux programs
//! expect and answers their system calls with jiro's files, clock and
//! screen. This module holds the pure pieces, tested on the host; the
//! loader, the system calls and the faults are in `lx.rs` (kiro binary).

pub mod abi;
pub mod elf;
pub mod fds;
pub mod pending;
pub mod signal;
pub mod stack;
pub mod vma;

#[cfg(test)]
mod tests;

pub const PAGE: u64 = 4096;
/// Where a program's image goes (its address 0). kiro keeps the first GiB.
pub const BASE: u64 = 0x4000_0000;
/// Most bytes an image may span.
pub const IMAGE_MAX: u64 = 1 << 30;
/// Most bytes `brk` may add after the image.
pub const BRK_MAX: u64 = 1 << 30;
/// Where the loader of a dynamically linked program goes (`ld.so`).
pub const INTERP_BASE: u64 = 0x8_0000_0000;
/// Where `mmap` puts things.
pub const MMAP_BASE: u64 = 0x10_0000_0000;
pub const MMAP_END: u64 = 0x70_0000_0000;
/// The top of the stack, and its most size.
pub const STACK_TOP: u64 = 0x7F_FFFF_F000;
pub const STACK_SIZE: u64 = 8 << 20;
/// Most pages of memory one Linux program may hold (2 GiB).
pub const MAX_PAGES: u64 = 512 * 1024;

pub fn page_down(a: u64) -> u64 {
    a & !(PAGE - 1)
}

pub fn page_up(a: u64) -> Option<u64> {
    a.checked_add(PAGE - 1).map(page_down)
}
