//! Short waits, with the CPU's cycle counter (TSC), which every x86-64 CPU
//! has and those since 2008 run at one speed. How fast it runs is measured at
//! boot against what the PC has: the HPET, the ACPI PM timer, what CPUID
//! says, the old timer's second channel, or the seconds of the CMOS clock.
//! (Before, a write to port 0x80 stood for a microsecond: on PCs of today it
//! takes from a tenth of one to several.)

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jinxed::acpi::platform::Platform;
use jinxed::memory::frames::FrameAllocator;
use jinxed::memory::{device_memory_ok, MemRegion};
use jinxed::ticks;

use super::{inb, inl, outb, phys_bits};
use crate::mmio;
use crate::rng::tsc;

/// Cycles in a ms. Until it is known, more than most CPUs have: a wait is
/// then too long, not too short.
static KHZ: AtomicU64 = AtomicU64::new(5_000_000);

const PM_HZ: u64 = 3_579_545;
const PIT_HZ: u64 = 1_193_182;
/// Registers of the HPET: its period (upper half), "on", the count.
const HPET_PERIOD: u64 = 0x04;
const HPET_CONFIG: u64 = 0x10;
const HPET_COUNT: u64 = 0xF0;
/// ACPI: no HPET counts slower than this, in femtoseconds.
const PERIOD_MAX: u64 = 100_000_000;

/// The cycles of the CPU until `read`, a counter of `hz` and `bits` bits,
/// went 10 ms on; None if it stands still or makes no sense.
fn once(read: &impl Fn() -> u64, hz: u64, bits: u32) -> Option<u64> {
    let (from, start) = (read(), tsc());
    // Each read takes a tenth of a microsecond at least, by way of a bus.
    for _ in 0..1_000_000 {
        let (now, cycles) = (read(), tsc().wrapping_sub(start));
        let gone = ticks::since(from, now, bits);
        if gone >= hz / 100 {
            return ticks::khz(cycles, gone, hz);
        }
    }
    None
}

fn measure(read: impl Fn() -> u64, hz: u64, bits: u32) -> Option<u64> {
    let first = once(&read, hz, bits);
    // One that stands still is not waited for three times.
    first?;
    ticks::middle([first, once(&read, hz, bits), once(&read, hz, bits)])
}

fn by_hpet(frames: &mut FrameAllocator, ram: &[MemRegion], at: u64) -> Option<u64> {
    if at == 0 || !device_memory_ok(ram, at, 1024, phys_bits()) {
        return None;
    }
    let regs = mmio::map(frames, at, 1024)?;
    // SAFETY: registers of the HPET, mapped, read in 32-bit pieces.
    let rd = |r: u64| unsafe { ((regs + r) as *const u32).read_volatile() };
    let period = rd(HPET_PERIOD) as u64;
    if period == 0 || period > PERIOD_MAX {
        return None;
    }
    // On, if the firmware left it off.
    let config = rd(HPET_CONFIG);
    // SAFETY: as above.
    unsafe { ((regs + HPET_CONFIG) as *mut u32).write_volatile(config | 1) };
    measure(|| rd(HPET_COUNT) as u64, 1_000_000_000_000_000 / period, 32)
}

fn by_pm_timer(p: &Platform) -> Option<u64> {
    if p.pm_timer == 0 {
        return None;
    }
    // SAFETY: the port the ACPI tables give.
    measure(|| unsafe { inl(p.pm_timer) } as u64, PM_HZ, if p.pm_timer_32 { 32 } else { 24 })
}

fn by_cpuid() -> Option<u64> {
    let most = __cpuid(0).eax;
    let l = if most >= 0x15 { __cpuid_count(0x15, 0) } else { return None };
    ticks::khz_told([l.eax, l.ebx, l.ecx], if most >= 0x16 { __cpuid(0x16).eax } else { 0 })
}

/// The second channel of the old timer, which the speaker uses: it counts
/// down once, and port 0x61 says when it is through.
fn by_pit() -> Option<u64> {
    const COUNT: u64 = PIT_HZ / 100;
    // SAFETY: the timer's and the speaker's ports; the speaker stays off.
    unsafe {
        let gate = inb(0x61);
        outb(0x61, gate & !3 | 1);
        outb(0x43, 0xB0); // channel 2, low then high byte, once
        outb(0x42, COUNT as u8);
        outb(0x42, (COUNT >> 8) as u8);
        let start = tsc();
        let done = (0..1_000_000).any(|_| inb(0x61) & 0x20 != 0);
        let cycles = tsc().wrapping_sub(start);
        outb(0x61, gate);
        // Too fast for any CPU: it was "through" at once, there is none.
        if done { ticks::khz(cycles, COUNT, PIT_HZ) } else { None }
    }
}

/// From one second of the CMOS clock to the next: the last resort, as it
/// takes two.
fn by_cmos() -> Option<u64> {
    let second = || crate::rtc::cmos().second;
    let next = || {
        let was = second();
        (0..200_000).any(|_| second() != was).then(tsc)
    };
    let (a, b) = (next()?, next()?);
    ticks::khz(b.wrapping_sub(a), 1, 1)
}

/// At boot: learns how fast the counter runs, and says from what.
pub fn init(frames: &mut FrameAllocator, ram: &[MemRegion], p: &Platform) -> &'static str {
    let ways: [(&str, &mut dyn FnMut() -> Option<u64>); 5] = [
        ("HPET", &mut || by_hpet(frames, ram, p.hpet)),
        ("ACPI timer", &mut || by_pm_timer(p)),
        ("CPUID", &mut by_cpuid),
        ("PIT", &mut by_pit),
        ("CMOS clock", &mut by_cmos),
    ];
    for (name, way) in ways {
        if let Some(khz) = way() {
            KHZ.store(khz, Relaxed);
            return name;
        }
    }
    "nothing: a guess"
}

/// Can the counter tell the time (`ticks::steady`)? Else only the timer's
/// ticks do.
pub fn steady() -> bool {
    // 0: not looked yet; each look costs an exit to a hypervisor.
    static STEADY: AtomicU64 = AtomicU64::new(0);
    if STEADY.load(Relaxed) == 0 {
        let steady = ticks::steady(__cpuid(1).ecx, __cpuid(0x8000_0000).eax, || __cpuid(0x8000_0007).edx);
        STEADY.store(1 + steady as u64, Relaxed);
    }
    STEADY.load(Relaxed) == 2
}

pub fn khz() -> u64 {
    KHZ.load(Relaxed)
}

/// The µs since the counter was at `start`.
pub fn us_since(start: u64) -> u64 {
    (tsc().wrapping_sub(start) as u128 * 1000 / khz() as u128) as u64
}

/// Asks `f` until it holds, for `us` microseconds at most; once more after
/// that, as the firmware may stop the CPU meanwhile. Whether it did.
pub fn until_us(us: u64, mut f: impl FnMut() -> bool) -> bool {
    let start = tsc();
    let cycles = (us as u128 * khz() as u128 / 1000) as u64;
    loop {
        if f() {
            return true;
        }
        if tsc().wrapping_sub(start) >= cycles {
            return f();
        }
        core::hint::spin_loop();
    }
}

pub fn delay_us(us: u32) {
    until_us(us as u64, || false);
}
