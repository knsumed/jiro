//! A program's x87, SSE, AVX and AVX-512 registers (jinxed itself uses none):
//! turned on as far as the CPU has them, kept and loaded with `xsave` and
//! `xrstor`, or `fxsave` and `fxrstor` where there is no `xsave`.

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use jinxed::xstate::{self, AREA_MAX, LEGACY, X87_SSE};

/// What XCR0 has (0: no `xsave`), and the bytes it takes.
static FEATURES: AtomicU64 = AtomicU64::new(0);
static SIZE: AtomicUsize = AtomicUsize::new(LEGACY);
/// `xsaveopt`: leaves out what did not change since it was loaded.
static OPT: AtomicBool = AtomicBool::new(false);

/// Room for the registers, as the CPU wants it.
#[repr(C, align(64))]
pub struct Area(pub [u8; AREA_MAX]);

/// CR4.OSXSAVE, if this CPU has `xsave`.
pub fn cr4() -> u64 {
    ((__cpuid(1).ecx >> 26 & 1) as u64) << 18
}

/// Turns on what programs can have, once `cr4` is set; again after a sleep.
pub fn init() {
    if cr4() == 0 {
        return;
    }
    let leaf = __cpuid_count(0xD, 0);
    let mut on = xstate::enabled((leaf.edx as u64) << 32 | leaf.eax as u64);
    set(on);
    if __cpuid_count(0xD, 0).ebx as usize > AREA_MAX {
        // No CPU has them elsewhere than the first one did; but if one says so.
        on &= X87_SSE | xstate::AVX;
        set(on);
    }
    FEATURES.store(on, Relaxed);
    SIZE.store((__cpuid_count(0xD, 0).ebx as usize).clamp(LEGACY + 64, AREA_MAX), Relaxed);
    OPT.store(__cpuid_count(0xD, 1).eax & 1 != 0, Relaxed);
}

fn set(xcr0: u64) {
    // SAFETY: bits this CPU has, with CR4.OSXSAVE on.
    unsafe { core::arch::asm!("xsetbv", in("ecx") 0, in("eax") xcr0 as u32, in("edx") (xcr0 >> 32) as u32, options(nostack)) };
}

pub fn features() -> u64 {
    FEATURES.load(Relaxed)
}

pub fn size() -> usize {
    SIZE.load(Relaxed)
}

/// Keeps the running program's registers at `at`, where they were last loaded
/// from: what is there must be as it was.
///
/// # Safety
/// `at`: 64-aligned, `AREA_MAX` bytes, zeros or what `save` or `reset` left.
pub unsafe fn keep(at: *mut u8) {
    if OPT.load(Relaxed) {
        core::arch::asm!("xsaveopt64 [{}]", in(reg) at, in("eax") u32::MAX, in("edx") u32::MAX, options(nostack));
    } else {
        save(at);
    }
}

/// Writes all of them at `at`.
///
/// # Safety
/// As `keep`.
pub unsafe fn save(at: *mut u8) {
    if features() == 0 {
        // Neither waits: a pending x87 error stays with its task.
        core::arch::asm!("fxsave64 [{}]", in(reg) at, options(nostack));
    } else {
        core::arch::asm!("xsave64 [{}]", in(reg) at, in("eax") u32::MAX, in("edx") u32::MAX, options(nostack));
    }
}

/// Loads the registers from `at`.
///
/// # Safety
/// As `save`, or what `xstate::read` gave.
pub unsafe fn load(at: *const u8) {
    if features() == 0 {
        core::arch::asm!("fxrstor64 [{}]", in(reg) at, options(nostack));
    } else {
        core::arch::asm!("xrstor64 [{}]", in(reg) at, in("eax") u32::MAX, in("edx") u32::MAX, options(nostack));
    }
}

/// The registers of a program that starts, at `at`.
///
/// # Safety
/// As `save`.
pub unsafe fn reset(at: *mut u8) {
    xstate::reset(core::slice::from_raw_parts_mut(at, size()));
}

/// The running program's registers now, for a signal frame.
pub fn now() -> Area {
    let mut a = Area([0; AREA_MAX]);
    // SAFETY: room enough, zeroed.
    unsafe { save(a.0.as_mut_ptr()) };
    a
}

/// The bits of MXCSR the CPU has, as it says in an area it wrote.
pub fn mxcsr(area: &[u8]) -> u32 {
    match u32::from_le_bytes([area[28], area[29], area[30], area[31]]) {
        0 => 0xffbf,
        mask => mask,
    }
}

/// The running program goes on with those a signal frame has (`frame`, as many
/// bytes as `xstate::told` said).
pub fn put(frame: &[u8]) {
    let mut a = now();
    let mxcsr = mxcsr(&a.0);
    xstate::read(&mut a.0[..size()], frame, features(), mxcsr);
    // SAFETY: `read` leaves nothing the CPU refuses.
    unsafe { load(a.0.as_ptr()) };
}

/// As when a program starts.
pub fn clean() {
    let mut a = Area([0; AREA_MAX]);
    // SAFETY: room enough, and then what `reset` left.
    unsafe {
        reset(a.0.as_mut_ptr());
        load(a.0.as_ptr());
    }
}
