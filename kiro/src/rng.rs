//! Random bytes for salts: the CPU's RDRAND when it has one, mixed through
//! SHA-256 with the time stamp counter, the CMOS clock, the timer and a
//! counter, so that two calls never give the same bytes.

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

use kiro::sha256::Sha256;

use crate::{rtc, sched};

static CALLS: AtomicU64 = AtomicU64::new(0);

fn has_rdrand() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & 1 << 30 != 0
}

/// One RDRAND value, retried a few times as Intel advises.
fn rdrand() -> Option<u64> {
    for _ in 0..10 {
        let v: u64;
        let ok: u8;
        // SAFETY: only called when CPUID says RDRAND is there.
        unsafe { asm!("rdrand {v}", "setc {ok}", v = out(reg) v, ok = out(reg_byte) ok, options(nomem, nostack)) };
        if ok == 1 {
            return Some(v);
        }
    }
    None
}

fn tsc() -> u64 {
    // SAFETY: RDTSC is in every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn bytes(out: &mut [u8]) {
    let cpu_random = has_rdrand();
    for (i, chunk) in out.chunks_mut(32).enumerate() {
        let mut h = Sha256::new();
        h.update(&CALLS.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        h.update(&(i as u64).to_le_bytes());
        h.update(&tsc().to_le_bytes());
        h.update(&sched::now_ms().to_le_bytes());
        let t = rtc::now();
        h.update(&t.time());
        h.update(&t.date());
        if cpu_random {
            for _ in 0..4 {
                h.update(&rdrand().unwrap_or(0).to_le_bytes());
            }
        }
        h.update(&tsc().to_le_bytes());
        let d = h.finish();
        chunk.copy_from_slice(&d[..chunk.len()]);
    }
}
