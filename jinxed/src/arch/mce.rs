//! Machine checks: what the CPU says of errors of its own, the memory's or a
//! bus's. The panic screen shows them; those from before a restart are in the
//! log. (Intel's manual, volume 3, chapter 16; AMD's volume 2, chapter 9.)

use core::arch::x86_64::__cpuid;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::{rdmsr, wrmsr};

const CAPS: u32 = 0x179;
const STATUS: u32 = 0x401;
/// A bank's status: it holds an error, whose address is in the next register.
const VALID: u64 = 1 << 63;
const HAS_ADDRESS: u64 = 1 << 58;

/// The banks: 32 at most have their registers here.
fn banks() -> u32 {
    let both = 1 << 7 | 1 << 14;
    if __cpuid(1).edx & both != both {
        return 0;
    }
    // SAFETY: the CPU says it has these registers.
    (unsafe { rdmsr(CAPS) } as u32 & 0xFF).min(32)
}

/// A line for each error the CPU holds.
pub fn say(out: &mut dyn Write) -> fmt::Result {
    for i in 0..banks() {
        // SAFETY: as in `banks`; the address only where the status says so.
        unsafe {
            let status = rdmsr(STATUS + 4 * i);
            if status & VALID != 0 {
                let at = if status & HAS_ADDRESS != 0 { rdmsr(STATUS + 4 * i + 1) } else { 0 };
                writeln!(out, "machine check, bank {i}: {status:#x} at {at:#x}")?;
            }
        }
    }
    Ok(())
}

/// Says what was there before this start, and forgets it.
pub fn init(log: &mut dyn Write) {
    let _ = say(log);
    for i in 0..banks() {
        // SAFETY: as in `banks`; zero is what they may be written with.
        unsafe { wrmsr(STATUS + 4 * i, 0) };
    }
}

/// Non-maskable interrupts that came, and what the chipset said at the last
/// one (port 0x61, from bit 8).
static NMIS: AtomicU32 = AtomicU32::new(0);
static WHY: AtomicU32 = AtomicU32::new(0);

/// One came: a device's error, or a button some machines have. It may be in
/// the middle of anything (at `rip`), so it is only counted here.
pub fn nmi(rip: u64) {
    // First: this one may stand for one of `found` too, which came before.
    if crate::cpus::stopped() {
        super::halt();
    }
    if crate::cpus::found(rip) {
        return;
    }
    // SAFETY: the chipset's port; reading it changes nothing.
    WHY.store(unsafe { super::inb(0x61) } as u32, Relaxed);
    NMIS.fetch_add(1, Relaxed);
}

/// From the timer: says so if some came. The first ones only.
pub fn tell(out: &mut dyn Write) {
    static TOLD: AtomicU32 = AtomicU32::new(0);
    let (n, told) = (NMIS.load(Relaxed), TOLD.load(Relaxed));
    if n != told && told < 10 {
        TOLD.store(n, Relaxed);
        let _ = writeln!(out, "cpu: {n} non-maskable interrupts, the chipset says {:#x}", WHY.load(Relaxed));
    }
}
