//! Random bytes, for salts and for TLS keys: SHA-256 of a pool, the CPU's
//! RDRAND (when it has one that works), the time stamp counter, the clocks
//! and a counter, so that two calls never give the same bytes.
//!
//! The pool: interrupts stir their time stamp counter into it (the timer,
//! the keyboard, the mouse, and frames from the network). Keys need more
//! than a clock an attacker can guess: `strong` says whether there is a
//! working RDRAND, or else enough outside events (keys, mouse moves,
//! frames) in the pool.

use core::arch::asm;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

use jinxed::sha256::Sha256;

use crate::{rtc, sched};

static CALLS: AtomicU64 = AtomicU64::new(0);

/// The pool: 32 words, stirred in turn.
static mut POOL: [u64; 32] = [0; 32];
static mut AT: usize = 0;
/// Outside events stirred in (not the timer).
static OUTSIDE: AtomicU64 = AtomicU64::new(0);
/// Outside events needed for keys when there is no RDRAND.
const ENOUGH: u64 = 256;

/// RDRAND: 0 not tried yet, 1 works, 2 missing or broken.
static RDRAND: AtomicU8 = AtomicU8::new(0);

/// Stirs the time of an event, and `x` (what came with it), into the pool.
/// `outside`: a key, the mouse or the network, not the timer. Called with
/// interrupts off.
pub fn stir(x: u64, outside: bool) {
    // SAFETY: interrupts are off, so nothing else touches the pool now.
    unsafe {
        let pool = &mut *addr_of_mut!(POOL);
        let at = &mut *addr_of_mut!(AT);
        let w = &mut pool[*at % 32];
        *w = w.rotate_left(13) ^ tsc() ^ x.rotate_left(29);
        *at = at.wrapping_add(1);
    }
    if outside {
        OUTSIDE.fetch_add(1, Ordering::Relaxed);
    }
}

/// True if random bytes are good enough for keys: RDRAND works, or the pool
/// has had enough outside events.
pub fn strong() -> bool {
    rdrand_works() || OUTSIDE.load(Ordering::Relaxed) >= ENOUGH
}

/// Tries RDRAND once: present, and its values neither stuck (some CPUs give
/// all ones after a firmware bug) nor repeating.
fn rdrand_works() -> bool {
    match RDRAND.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    let mut ok = has_rdrand();
    let mut last = 0u64;
    for i in 0..16 {
        match ok.then(rdrand).flatten() {
            Some(v) if v != 0 && v != u64::MAX && (i == 0 || v != last) => last = v,
            _ => ok = false,
        }
    }
    RDRAND.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
    ok
}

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

pub fn tsc() -> u64 {
    // SAFETY: RDTSC is in every x86_64 CPU.
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn bytes(out: &mut [u8]) {
    let cpu_random = rdrand_works();
    // Once: that clock is slow to read.
    let t = rtc::now();
    for (i, chunk) in out.chunks_mut(32).enumerate() {
        let mut h = Sha256::new();
        // SAFETY: syscalls and jinxed run with interrupts off; the pool is
        // only read here, copied first.
        let pool = unsafe { *addr_of_mut!(POOL) };
        for w in pool {
            h.update(&w.to_le_bytes());
        }
        h.update(&CALLS.fetch_add(1, Ordering::Relaxed).to_le_bytes());
        h.update(&(i as u64).to_le_bytes());
        h.update(&tsc().to_le_bytes());
        h.update(&sched::now_ms().to_le_bytes());
        h.update(&t.time());
        h.update(&t.date());
        if cpu_random {
            for _ in 0..4 {
                match rdrand() {
                    Some(v) => h.update(&v.to_le_bytes()),
                    // It stopped answering: not trusted again.
                    None => RDRAND.store(2, Ordering::Relaxed),
                }
            }
        }
        h.update(&tsc().to_le_bytes());
        let d = h.finish();
        chunk.copy_from_slice(&d[..chunk.len()]);
        // What was given out is not left to say what comes next: the pool
        // moves on with a hash of it.
        let mut next = Sha256::new();
        next.update(b"arcane rng next");
        next.update(&d);
        let n = next.finish();
        stir(u64::from_le_bytes([n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7]]), false);
    }
}
