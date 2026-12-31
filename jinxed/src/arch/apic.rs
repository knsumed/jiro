//! The CPU's own interrupt controller and timer (local APIC, by its memory
//! or its newer registers, x2APIC), and the I/O APICs, where the interrupts
//! of the chipset come in. PCs of today have them beside the 8259 and the
//! 8254, or instead: `intr` chooses. With several CPUs each has one, by which
//! they call each other (`cpus`). Written from Intel's manual (volume 3,
//! chapter 11) and the 82093AA's datasheet.

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use jinxed::acpi::platform::{Platform, Route};
use jinxed::memory::PAGE;

use super::{clock, rdmsr, wrmsr};
use crate::{mmio, process};

/// Where it is; and that it is on, in its newer way (x2APIC).
const APIC_BASE: u32 = 0x1B;
const APIC_ON: u64 = 1 << 11;
const X2APIC: u64 = 1 << 10;
const BASE: u64 = 0xF_FFFF_F000;

const ID: u64 = 0x20;
const TPR: u64 = 0x80;
const EOI: u64 = 0xB0;
const SPURIOUS: u64 = 0xF0;
const ISR: u64 = 0x100;
const CMCI: u64 = 0x2F0;
/// Calls to other CPUs: what, and (in its older way) to whom.
const ICR: u64 = 0x300;
const ICR_TO: u64 = 0x310;
const PENDING: u32 = 1 << 12;
const TIMER: u64 = 0x320;
const THERMAL: u64 = 0x330;
const PERF: u64 = 0x340;
const LINT0: u64 = 0x350;
const LINT1: u64 = 0x360;
const ERROR: u64 = 0x370;
const INITIAL: u64 = 0x380;
const COUNT: u64 = 0x390;
const DIVIDE: u64 = 0x3E0;

const MASKED: u32 = 1 << 16;
const NMI: u32 = 4 << 8;
const EXT_INT: u32 = 7 << 8;
const PERIODIC: u32 = 1 << 17;
const ACTIVE_LOW: u32 = 1 << 13;
const LEVEL: u32 = 1 << 15;
/// By 16.
const SLOWER: u32 = 3;
/// The vector of interrupts that came to nothing; its handler (`idt`) sends
/// no end of interrupt.
const NOTHING: u32 = 0xFF;

/// Its registers: mapped here, or by `rdmsr` (0).
#[derive(Clone, Copy)]
struct Regs(u64);

static mut REGS: Option<Regs> = None;
/// `APIC_BASE` of the first CPU.
static FIRST_BASE: AtomicU64 = AtomicU64::new(0);

fn regs() -> Option<Regs> {
    // SAFETY: jinxed runs one thing at a time; written with interrupts off,
    // before the other CPUs run, which have theirs at the same place.
    unsafe { REGS }
}

impl Regs {
    fn rd(self, r: u64) -> u32 {
        // SAFETY: its registers, in the way it is used now.
        unsafe { if self.0 == 0 { rdmsr(0x800 + r as u32 / 16) as u32 } else { ((self.0 + r) as *const u32).read_volatile() } }
    }

    fn wr(self, r: u64, v: u32) {
        // SAFETY: as above.
        unsafe { if self.0 == 0 { wrmsr(0x800 + r as u32 / 16, v as u64) } else { ((self.0 + r) as *mut u32).write_volatile(v) } }
    }

    /// Whether an interrupt it gave waits for its end.
    fn in_service(self) -> bool {
        (0..8).any(|i| self.rd(ISR + 16 * i) != 0)
    }
}

/// Finds it as the firmware left it. `on`: turns it on if it is not (a BIOS
/// may leave it off).
fn find(on: bool) -> Option<Regs> {
    // SAFETY: every x86-64 CPU has this register.
    let mut base = unsafe { rdmsr(APIC_BASE) };
    if base & APIC_ON == 0 {
        if !on {
            return None;
        }
        base |= APIC_ON;
        // SAFETY: only turns it on, where it is.
        unsafe { wrmsr(APIC_BASE, base) };
    }
    let r = if base & X2APIC != 0 { Regs(0) } else { Regs(mmio::map(process::frames(), base & BASE, PAGE)?) };
    // SAFETY: as `regs`.
    unsafe { REGS = Some(r) };
    FIRST_BASE.store(base, Relaxed);
    Some(r)
}

/// At boot, before any interrupt is let through: what the firmware used it
/// for (its own timer, mostly) comes no more, and nothing is left half done.
/// The lines of the old controllers stay as they are.
pub fn quiet() {
    if let Some(r) = find(false) {
        calm(r);
    }
}

fn calm(r: Regs) {
    // The version says how many entries it has; CMCI is the seventh.
    let last = r.rd(0x30) >> 16 & 0xFF;
    for (lvt, there) in [(TIMER, true), (ERROR, last >= 3), (PERF, last >= 4), (THERMAL, last >= 5), (CMCI, last >= 6)] {
        // One the firmware gets itself (SMI) keeps the machine cool: left.
        if there && r.rd(lvt) >> 8 & 7 != 2 {
            r.wr(lvt, r.rd(lvt) | MASKED);
        }
    }
    r.wr(INITIAL, 0);
    for _ in 0..256 {
        if !r.in_service() {
            break;
        }
        r.wr(EOI, 0);
    }
}

pub fn eoi() {
    if let Some(r) = regs() {
        r.wr(EOI, 0);
    }
}

/// An interrupt jinxed did not ask for: ended if the APIC gave it, as one
/// left open would keep all those below it from the CPU.
pub fn stray() {
    if let Some(r) = regs().filter(|r| r.in_service()) {
        r.wr(EOI, 0);
    }
}

/// Lets `vector` come `hz` times a second from its timer, and nothing from
/// the old controllers any more. False if it does not count.
pub fn start(vector: u8, hz: u32, p: &Platform) -> bool {
    let Some(r) = find(true) else { return false };
    r.wr(SPURIOUS, 0x100 | NOTHING);
    r.wr(TPR, 0);
    r.wr(LINT0, MASKED);
    r.wr(LINT1, MASKED);
    if let Some((pin, low)) = p.nmi {
        r.wr(if pin == 0 { LINT0 } else { LINT1 }, NMI | if low { ACTIVE_LOW } else { 0 });
    }
    r.wr(DIVIDE, SLOWER);
    let turn = (in_10_ms(r) as u64 * 100 / hz as u64) as u32;
    if turn == 0 {
        return false;
    }
    r.wr(TIMER, PERIODIC | vector as u32);
    r.wr(INITIAL, turn);
    true
}

/// How far its timer counts in 10 ms, which is a turn on the other CPUs.
fn in_10_ms(r: Regs) -> u32 {
    r.wr(TIMER, MASKED | NOTHING);
    r.wr(INITIAL, u32::MAX);
    clock::delay_us(10_000);
    u32::MAX - r.rd(COUNT)
}

/// Makes the first CPU one that can be called, whichever controllers give it
/// its interrupts. Its number; None without an APIC.
pub fn callable() -> Option<u32> {
    let r = find(true)?;
    if r.rd(SPURIOUS) & 0x100 == 0 {
        // The old controllers' line comes in through it, and NMIs.
        r.wr(SPURIOUS, 0x100 | NOTHING);
        r.wr(LINT0, EXT_INT);
        r.wr(LINT1, NMI);
    }
    r.wr(TPR, 0);
    Some(if r.0 == 0 { r.rd(ID) } else { r.rd(ID) >> 24 })
}

/// Whether the CPU `id` can be called: the older way has 8 bits for it, all
/// of them set for "everyone".
pub fn reaches(id: u32) -> bool {
    regs().is_some_and(|r| r.0 == 0 || id < 0xFF)
}

/// `what` for the CPU `id`: a vector, or a delivery mode of the manual's.
pub fn send(id: u32, what: u32) {
    let Some(r) = regs() else { return };
    if r.0 == 0 {
        // SAFETY: its register; what was written to memory goes first, which
        // this write alone does not promise.
        unsafe {
            core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags));
            wrmsr(0x800 + ICR as u32 / 16, (id as u64) << 32 | what as u64);
        }
    } else {
        clock::until_us(1000, || r.rd(ICR) & PENDING == 0);
        r.wr(ICR_TO, id << 24);
        r.wr(ICR, what);
    }
}

/// How far a turn is on the timers of the other CPUs, which run at one speed.
static TURN: AtomicU32 = AtomicU32::new(0);

/// On a CPU that starts: its APIC in the way the first CPU's is used, with
/// nothing coming in but calls and, while `turns`, its timer as `vector`.
pub fn join(vector: u8) {
    // SAFETY: as `use_as`; the bit that says "the first CPU" is read only.
    unsafe { use_as(FIRST_BASE.load(Relaxed) & !(1 << 8) | rdmsr(APIC_BASE) & 1 << 8) };
    let Some(r) = regs() else { return };
    calm(r);
    r.wr(SPURIOUS, 0x100 | NOTHING);
    r.wr(TPR, 0);
    r.wr(LINT0, MASKED);
    r.wr(LINT1, MASKED);
    r.wr(DIVIDE, SLOWER);
    if TURN.load(Relaxed) == 0 {
        // One that does not count would leave a program the CPU for good: as
        // slow as can be is better than never.
        TURN.store(in_10_ms(r).max(1), Relaxed);
    }
    r.wr(INITIAL, 0);
    r.wr(TIMER, PERIODIC | vector as u32);
    turns(true);
}

/// The timer of this CPU, not the first: on while it runs tasks.
pub fn turns(on: bool) {
    if let Some(r) = regs() {
        if on {
            // (`ring` had it come once.)
            r.wr(TIMER, r.rd(TIMER) | PERIODIC);
        }
        r.wr(INITIAL, if on { TURN.load(Relaxed) } else { 0 });
    }
}

/// Finds out how fast the timer of the first CPU goes, which has nothing to
/// do while the old one gives the ticks: for `ring`.
pub fn measure() {
    if let Some(r) = regs() {
        r.wr(DIVIDE, SLOWER);
        TURN.store(in_10_ms(r).max(1), Relaxed);
        r.wr(INITIAL, 0);
    }
}

/// This CPU's timer comes as `vector` in `ns`, less than a turn, and once:
/// again and again after so short a time, it would leave the CPU nothing.
/// `turns` gives it back. False if it cannot.
pub fn ring(vector: u8, ns: u64) -> bool {
    let turn = TURN.load(Relaxed) as u64;
    // One that hardly counts is of no use for this.
    let (Some(r), true) = (regs(), turn > 1000) else { return false };
    // (A sleep of the machine clears these.)
    r.wr(DIVIDE, SLOWER);
    r.wr(TIMER, vector as u32);
    r.wr(INITIAL, (turn * ns / 10_000_000).clamp(1, turn) as u32);
    true
}

/// An I/O APIC, mapped.
#[derive(Clone, Copy)]
struct Io {
    at: u64,
    base: u32,
    inputs: u32,
}

static mut IO: [Option<Io>; jinxed::acpi::platform::MAX_IO_APICS] = [None; jinxed::acpi::platform::MAX_IO_APICS];

impl Io {
    fn rd(&self, r: u32) -> u32 {
        // SAFETY: its two registers: which one, and what is in it.
        unsafe {
            (self.at as *mut u32).write_volatile(r);
            ((self.at + 0x10) as *const u32).read_volatile()
        }
    }

    fn wr(&self, r: u32, v: u32) {
        // SAFETY: as above.
        unsafe {
            (self.at as *mut u32).write_volatile(r);
            ((self.at + 0x10) as *mut u32).write_volatile(v);
        }
    }
}

/// Maps the I/O APICs and closes their inputs, but for those the firmware
/// gets itself, and the old controllers' line, by which they may still be
/// needed (`all`: that one too).
pub fn close_inputs(p: &Platform, all: bool) {
    // SAFETY: as `regs`.
    let ios = unsafe { &mut *addr_of_mut!(IO) };
    for (place, io) in ios.iter_mut().zip(p.io_apics).filter(|(_, io)| io.at != 0) {
        let ram = crate::power::ram();
        if !jinxed::memory::device_memory_ok(ram, io.at, 0x20, super::phys_bits()) {
            continue;
        }
        let Some(at) = mmio::map(process::frames(), io.at, 0x20) else { continue };
        let mut found = Io { at, base: io.base, inputs: 0 };
        let version = found.rd(1);
        if version == u32::MAX {
            continue;
        }
        found.inputs = (version >> 16 & 0xFF) + 1;
        for i in 0..found.inputs {
            let v = found.rd(0x10 + 2 * i);
            if !matches!(v & 7 << 8, 0x200 | NMI) && (all || v & 7 << 8 != EXT_INT) {
                found.wr(0x10 + 2 * i, v | MASKED);
            }
        }
        *place = Some(found);
    }
}

/// Sends the interrupt that comes in by `route` to this CPU as `vector`.
/// Whether an I/O APIC has it.
pub fn open_input(route: Route, vector: u8) -> bool {
    // SAFETY: as `regs`.
    let ios = unsafe { &*addr_of_mut!(IO) };
    let Some(io) = ios.iter().flatten().find(|io| (io.base..io.base.saturating_add(io.inputs)).contains(&route.gsi)) else { return false };
    let Some(r) = regs() else { return false };
    // The CPU jinxed started on; a number past 8 bits needs more than an I/O
    // APIC has, and no PC's first CPU has one.
    let cpu = if r.0 == 0 { r.rd(ID) } else { r.rd(ID) >> 24 };
    let at = 0x10 + 2 * (route.gsi - io.base);
    io.wr(at + 1, cpu << 24);
    io.wr(at, vector as u32 | if route.low { ACTIVE_LOW } else { 0 } | if route.level { LEVEL } else { 0 });
    true
}

/// Through a sleep: the way it is used, and the registers that let the old
/// controllers' line through.
pub struct Saved {
    base: u64,
    regs: [u32; KEPT.len()],
}

const KEPT: [u64; 4] = [TPR, SPURIOUS, LINT0, LINT1];

/// None if it is off.
pub fn save() -> Option<Saved> {
    let r = find(false)?;
    // SAFETY: as `find`.
    Some(Saved { base: unsafe { rdmsr(APIC_BASE) }, regs: KEPT.map(|k| r.rd(k)) })
}

/// Uses it as `base` says. From the newer way to the older one goes only
/// through "off", and from "off" to the newer one through the older.
///
/// # Safety
/// `base` must be what a firmware set, at its usual place.
unsafe fn use_as(base: u64) {
    let now = rdmsr(APIC_BASE);
    if now & X2APIC != 0 && base & X2APIC == 0 {
        wrmsr(APIC_BASE, base & !APIC_ON);
    }
    if now & X2APIC == 0 && base & X2APIC != 0 {
        wrmsr(APIC_BASE, base & !X2APIC);
    }
    wrmsr(APIC_BASE, base);
}

impl Saved {
    pub fn restore(&self) {
        // SAFETY: the value it had.
        unsafe { use_as(self.base) };
        if let Some(r) = find(false) {
            KEPT.iter().zip(self.regs).for_each(|(&k, v)| r.wr(k, v));
        }
    }
}
