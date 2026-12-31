//! Hardware interrupts. Keyboard and mouse: their bytes go into small
//! queues read by jsh's task. Timer: the clock of the scheduler. Spurious IRQs 7 and 15
//! are ignored.

use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use jinxed::mouse::pad::SILENT_MS;
use jinxed::mouse::Packet;
use jinxed::ticks;

use super::{clock, inb, intr, pic, pit, ps2mouse};
use crate::cpus;

/// Up to when (the CPU's cycle counter) the ticks are counted. Only the first
/// CPU has them, and it loses some while it waits for jinxed's lock.
static COUNTED: AtomicU64 = AtomicU64::new(0);

/// The machine slept: that time is counted already.
pub fn slept() {
    COUNTED.store(0, Relaxed);
}

/// The same, but never ahead of the counter.
static SEEN: AtomicU64 = AtomicU64::new(0);

/// The ns since the last tick: 0 where the CPU's counter cannot tell.
pub fn since_tick() -> u64 {
    if clock::steady() { ticks::into(SEEN.load(Relaxed), crate::rng::tsc(), clock::khz(), pit::HZ) } else { 0 }
}

const QUEUE_SIZE: usize = 64;

static mut QUEUE: [u8; QUEUE_SIZE] = [0; QUEUE_SIZE];
static mut HEAD: usize = 0; // next byte to read
static mut TAIL: usize = 0; // next free slot
static mut MOUSE: [(u8, bool); QUEUE_SIZE] = [(0, false); QUEUE_SIZE];
static mut MOUSE_HEAD: usize = 0;
static mut MOUSE_TAIL: usize = 0;
static mut PACKETS: [Packet; QUEUE_SIZE] = [Packet::NOTHING; QUEUE_SIZE];
static mut PACKETS_HEAD: usize = 0;
static mut PACKETS_TAIL: usize = 0;

// Saves the caller-saved registers, calls the Rust handler, returns with iretq.
// At entry rsp is 8 mod 16; nine pushes make it 16-byte aligned for the call.
core::arch::global_asm!(
    ".global jinxed_irq_keyboard_stub",
    "jinxed_irq_keyboard_stub:",
    "  push rax", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    clean_flags!(),
    "  call jinxed_irq_keyboard",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rax",
    "  iretq",
);

core::arch::global_asm!(
    ".global jinxed_irq_mouse_stub",
    "jinxed_irq_mouse_stub:",
    "  push rax", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    clean_flags!(),
    "  call jinxed_irq_mouse",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rax",
    "  iretq",
);

// The timer stubs (and the one for calls of other CPUs) save every register, in `Regs` order (r15 lowest), and
// gives the handler them and the interrupted frame: a Linux thread it
// interrupted in user mode may get a signal on its way back. Fifteen
// pushes leave rsp 16-byte aligned for the call.
core::arch::global_asm!(
    ".irp what, timer, turn, call",
    ".global jinxed_irq_\\what\\()_stub",
    "jinxed_irq_\\what\\()_stub:",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    clean_flags!(),
    clean_low!(),
    clean_high!(),
    "  mov rdi, rsp",
    "  call jinxed_irq_\\what",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  iretq",
    ".endr",
    "",
    // Spurious IRQ 7: no end of interrupt. Spurious IRQ 15: only the master's.
    ".global jinxed_irq_spurious_master",
    "jinxed_irq_spurious_master:",
    "  iretq",
    ".global jinxed_irq_spurious_slave",
    "jinxed_irq_spurious_slave:",
    "  push rax",
    "  mov al, 0x20",
    "  out 0x20, al",
    "  pop rax",
    "  iretq",
);

extern "C" {
    fn jinxed_irq_keyboard_stub();
    fn jinxed_irq_timer_stub();
    fn jinxed_irq_turn_stub();
    fn jinxed_irq_call_stub();
    fn jinxed_irq_mouse_stub();
    fn jinxed_irq_spurious_master();
    fn jinxed_irq_spurious_slave();
}

pub fn keyboard_stub() -> u64 {
    jinxed_irq_keyboard_stub as *const () as u64
}

pub fn mouse_stub() -> u64 {
    jinxed_irq_mouse_stub as *const () as u64
}

pub fn timer_stub() -> u64 {
    jinxed_irq_timer_stub as *const () as u64
}

/// The end of a turn, on the CPUs that are not the first.
pub fn turn_stub() -> u64 {
    jinxed_irq_turn_stub as *const () as u64
}

/// Another CPU wants something.
pub fn call_stub() -> u64 {
    jinxed_irq_call_stub as *const () as u64
}

pub fn spurious_stubs() -> (u64, u64) {
    (jinxed_irq_spurious_master as *const () as u64, jinxed_irq_spurious_slave as *const () as u64)
}

#[no_mangle]
extern "C" fn jinxed_irq_timer(regs: &mut crate::arch::syscall64::Regs) {
    intr::eoi(pic::TIMER_IRQ);
    // It came to `rest` or `breathe`, which take the lock next and do it
    // then. To wait for the lock here could take until the next tick, and so
    // on: they would never go on.
    if regs.cs & 3 == 0 && !cpus::mine() {
        DUE.fetch_add(1, Relaxed);
        return;
    }
    let _kernel = cpus::enter();
    crate::rng::stir(0, false);
    #[cfg(feature = "lx-sample")]
    sample(regs.rip, regs.cs);
    let program = regs.cs & 3 == 3;
    // Those that did not come while this one waited for the lock; the first
    // of them did, and waits.
    count(program, (clock::us_since(cpus::came()) * pit::HZ / 1_000_000).max(1));
    if program {
        crate::lx::signal::deliver(regs, None);
    }
}

/// Ticks that came and whose work waits (`jinxed_irq_timer`).
static DUE: AtomicU64 = AtomicU64::new(0);

/// That work, now that the first CPU has the lock.
pub fn due() {
    if cpus::me() == 0 {
        match DUE.swap(0, Relaxed) {
            0 => {}
            came => count(false, came),
        }
    }
}

/// `came`: the ticks as far as the timer tells, which misses those that came
/// while interrupts were off for long.
fn count(from_program: bool, came: u64) {
    let ticks = if clock::steady() {
        let mut last = COUNTED.load(Relaxed);
        let now = crate::rng::tsc();
        let n = ticks::passed(&mut last, now, clock::khz() * 1000 / pit::HZ);
        COUNTED.store(last, Relaxed);
        SEEN.store(last.min(now), Relaxed);
        n
    } else {
        came
    };
    crate::sched::on_tick(from_program, ticks);
}

/// `lx-sample`: now and then, where the running task is (`[task] @rip`,
/// `k` in jinxed), to see what a program that makes no calls is doing.
#[cfg(feature = "lx-sample")]
fn sample(rip: u64, cs: u64) {
    use core::fmt::Write;
    static TICKS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if TICKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed) % 97 == 0 {
        let mode = if cs & 3 == 3 { "" } else { "k" };
        let _ = writeln!(crate::serial::Serial, "[{}] @{}{:#x}", crate::sched::current_id(), mode, rip);
    }
}

/// Queues a keyboard byte (set 1 scancode), from the PS/2 interrupt or
/// from USB. Interrupts must be off. A full queue drops the byte.
pub fn push_scancode(b: u8) {
    crate::rng::stir(b as u64, true);
    unsafe {
        let next = (TAIL + 1) % QUEUE_SIZE;
        if next != HEAD {
            (*addr_of_mut!(QUEUE))[TAIL] = b;
            TAIL = next;
        }
    }
}

/// The same for the bytes of one key, all or none: in a full queue, half a
/// media key would be a letter.
pub fn push_key(bytes: &[u8]) {
    let used = unsafe { (TAIL + QUEUE_SIZE - HEAD) % QUEUE_SIZE };
    if used + bytes.len() < QUEUE_SIZE {
        bytes.iter().for_each(|&b| push_scancode(b));
    }
}

/// Queues what a USB or virtio pointer did, likewise. In a full queue the
/// last one takes it in: a button let go of is never lost.
pub fn push_packet(p: Packet) {
    crate::rng::stir(p.dx as u64 ^ (p.dy as u64) << 16 ^ p.at.map_or(0, |a| (a.0 as u64) << 32 ^ a.1 as u64), true);
    unsafe {
        let next = (PACKETS_TAIL + 1) % QUEUE_SIZE;
        let all = &mut *addr_of_mut!(PACKETS);
        if next != PACKETS_HEAD {
            all[PACKETS_TAIL] = p;
            PACKETS_TAIL = next;
        } else {
            all[(PACKETS_TAIL + QUEUE_SIZE - 1) % QUEUE_SIZE] = p;
        }
    }
}

/// Ticks in a row that found nothing of the mouse. By the ticks that looked,
/// not the time: while interrupts are off, what the mouse has to say waits,
/// and that is no silence.
static QUIET: AtomicU32 = AtomicU32::new(0);

/// Queues a mouse byte (PS/2 packets), likewise, and whether the mouse was
/// silent for a while before it.
pub fn push_mouse_byte(b: u8) {
    let paused = QUIET.swap(0, Relaxed) as u64 * 1000 / pit::HZ > SILENT_MS;
    crate::rng::stir(b as u64, true);
    unsafe {
        let next = (MOUSE_TAIL + 1) % QUEUE_SIZE;
        if next != MOUSE_HEAD {
            (*addr_of_mut!(MOUSE))[MOUSE_TAIL] = (b, paused);
            MOUSE_TAIL = next;
        }
    }
}

/// Takes a key's byte from the controller; false if it has none (or a
/// mouse's: that one is dropped).
fn take_scancode() -> bool {
    // SAFETY: the PS/2 controller's status, then its data.
    let status = unsafe { inb(0x64) };
    if status & 1 == 0 || status == 0xFF {
        return false;
    }
    let b = unsafe { inb(0x60) };
    if status & 0x20 == 0 {
        push_scancode(b);
    }
    true
}

/// A tick: takes what the PS/2 controller holds, if its interrupt did not
/// come (an I/O APIC that the firmware keeps, or an edge that was missed, and
/// then no other comes). Whether there was something.
pub fn look() -> bool {
    /// More than a mouse sends in a tick.
    const MOST: u32 = 16;
    /// Ticks in a row that found a controller full, past which it is a wire
    /// that says so and no controller.
    const NOISE_MAX: u32 = 200;
    static NOISE: AtomicU32 = AtomicU32::new(0);
    if !ps2mouse::there() || NOISE.load(Relaxed) > NOISE_MAX {
        return false;
    }
    QUIET.store(QUIET.load(Relaxed).saturating_add(1), Relaxed);
    let mut n = 0;
    while n < MOST {
        // SAFETY: as in `take_scancode`.
        let status = unsafe { inb(0x64) };
        if status & 1 == 0 || status == 0xFF {
            break;
        }
        let b = unsafe { inb(0x60) };
        if status & 0x20 == 0 { push_scancode(b) } else { push_mouse_byte(b) }
        n += 1;
    }
    NOISE.store(if n == MOST { NOISE.load(Relaxed) + 1 } else { 0 }, Relaxed);
    n > 0
}

/// Takes what was typed before the interrupts were set up: a byte left in
/// the controller keeps its line up, and no key would come any more. Call
/// with interrupts off.
pub fn keys_before() {
    for _ in 0..QUEUE_SIZE {
        if !take_scancode() {
            break;
        }
    }
}

#[no_mangle]
extern "C" fn jinxed_irq_keyboard() {
    // Runs with interrupts off (interrupt gate).
    let _kernel = cpus::enter();
    take_scancode();
    intr::eoi(pic::KEYBOARD_IRQ);
    crate::sched::wake_key();
}

#[no_mangle]
extern "C" fn jinxed_irq_mouse() {
    let _kernel = cpus::enter();
    // Nothing if its byte was taken while a keyboard's answer was waited
    // for.
    if unsafe { inb(0x64) } & 0x21 == 0x21 {
        push_mouse_byte(unsafe { inb(0x60) });
    }
    intr::eoi(pic::MOUSE_IRQ);
    crate::sched::wake_key();
}

/// What a USB or virtio pointer did next, if anything. Call with
/// interrupts off.
pub fn next_packet() -> Option<Packet> {
    unsafe {
        if PACKETS_HEAD == PACKETS_TAIL {
            return None;
        }
        let p = (*addr_of_mut!(PACKETS))[PACKETS_HEAD];
        PACKETS_HEAD = (PACKETS_HEAD + 1) % QUEUE_SIZE;
        Some(p)
    }
}

/// Next byte from the mouse, if any, and whether it came after a silence. Call with interrupts off.
pub fn next_mouse_byte() -> Option<(u8, bool)> {
    unsafe {
        if MOUSE_HEAD == MOUSE_TAIL {
            return None;
        }
        let b = (*addr_of_mut!(MOUSE))[MOUSE_HEAD];
        MOUSE_HEAD = (MOUSE_HEAD + 1) % QUEUE_SIZE;
        Some(b)
    }
}

/// True when a key or something of a mouse is waiting. Call with interrupts off.
pub fn has_input() -> bool {
    unsafe { HEAD != TAIL || MOUSE_HEAD != MOUSE_TAIL || PACKETS_HEAD != PACKETS_TAIL }
}

/// Next scancode, if any. Call with interrupts off.
pub fn next_scancode() -> Option<u8> {
    unsafe {
        if HEAD == TAIL {
            return None;
        }
        let b = (*addr_of_mut!(QUEUE))[HEAD];
        HEAD = (HEAD + 1) % QUEUE_SIZE;
        Some(b)
    }
}

/// Lets the interrupts that wait run, and returns with them off again. jinxed
/// keeps the lock: the clock goes on only if this is the first CPU (`breathe`
/// is for all).
pub fn window() {
    // `sti` takes effect after the `nop`. Not `nomem`: as in `wait`.
    unsafe { core::arch::asm!("sti; nop; cli", options(nostack)) };
}

/// Sleeps until the next interrupt, then returns with interrupts off again.
pub fn wait() {
    // `sti` takes effect after `hlt` starts, so no interrupt is missed in between.
    // Not `nomem`: the handlers change the task table meanwhile.
    unsafe { core::arch::asm!("sti; hlt; cli", options(nostack)) };
}
