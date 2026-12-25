//! jrt: what a Rust program needs to run on arcane.
//!
//! A program is a `#![no_std]`, `#![no_main]` binary for
//! `x86_64-unknown-none` (no SSE: jinxed does not keep SSE registers
//! between tasks) linked by `link.ld` at `jx::BASE`, then turned into a
//! `.jx` by `tools/make-jx.py`; `tools/build-apps.sh` does all of it for
//! the crates in `apps/`.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! jrt::entry!(main);
//! fn main(args: &str) -> i64 {
//!     jrt::println!("hello {}", args);
//!     0
//! }
//! ```
//!
//! jrt gives: the entry (`entry!`), the syscalls (`sys`), a global
//! allocator that frees (`heap`), a panic handler (prints "panic: <message>
//! at <file>:<line>" and exits with 101), the window (`window`), the
//! network (`net`) and the sound (`sound`).
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod heap;
pub mod net;
pub mod sound;
pub mod sys;
pub mod window;

/// The exit code of a program that panicked.
pub const PANIC_EXIT: i64 = 101;

/// Makes `main` (a `fn(&str) -> i64`) the program: it gets the arguments,
/// and what it returns is the exit code.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        // jinxed starts the program at its entry with rsp at the top of its
        // stack; the call leaves the stack as functions expect it.
        core::arch::global_asm!(
            ".pushsection .text._start, \"ax\"",
            ".global _start",
            "_start:",
            "  and rsp, -16",
            "  call {start}",
            "  ud2",
            ".popsection",
            start = sym __jrt_start,
        );

        extern "C" fn __jrt_start() -> ! {
            $crate::start($main)
        }
    };
}

/// Runs `main` with the program's arguments, then exits with its result.
pub fn start(main: fn(&str) -> i64) -> ! {
    speak();
    let code = main(sys::args());
    sys::exit(code)
}

/// Takes the language the user chose (`lang`).
pub fn speak() {
    let mut file = alloc::vec::Vec::new();
    sys::read_file("/arcane/system/region.txt", &mut file);
    lang::set(lang::in_region(&file));
}

/// Prints formatted text (no allocation).
#[macro_export]
macro_rules! print {
    ($($t:tt)*) => { $crate::sys::print_fmt(format_args!($($t)*)) };
}

/// Prints formatted text and a new line.
#[macro_export]
macro_rules! println {
    () => { $crate::sys::print("\n") };
    ($($t:tt)*) => { $crate::sys::print_fmt(format_args!("{}\n", format_args!($($t)*))) };
}

// Only on arcane: the host tests of programs link the host's own.
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    use core::fmt::Write;
    // No allocation here: the panic may be "memory allocation failed".
    let mut out = sys::Buffered { buf: [0; 256], n: 0 };
    let _ = write!(out, "panic: {}", info.message());
    if let Some(at) = info.location() {
        let _ = write!(out, " at {}:{}", at.file(), at.line());
    }
    let _ = out.write_str("\n");
    out.flush();
    sys::exit(PANIC_EXIT)
}
