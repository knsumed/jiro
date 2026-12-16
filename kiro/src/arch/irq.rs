//! Hardware interrupts. Keyboard: scancodes go into a small queue read by
//! jsh's task. Timer: the clock of the scheduler. Spurious IRQs 7 and 15
//! are ignored.

use core::ptr::addr_of_mut;

use super::{inb, pic};

const QUEUE_SIZE: usize = 64;

static mut QUEUE: [u8; QUEUE_SIZE] = [0; QUEUE_SIZE];
static mut HEAD: usize = 0; // next byte to read
static mut TAIL: usize = 0; // next free slot

// Saves the caller-saved registers, calls the Rust handler, returns with iretq.
// At entry rsp is 8 mod 16; nine pushes make it 16-byte aligned for the call.
core::arch::global_asm!(
    ".global kiro_irq_keyboard_stub",
    "kiro_irq_keyboard_stub:",
    "  push rax", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    "  cld", // a program may have set the direction flag
    "  call kiro_irq_keyboard",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rax",
    "  iretq",
);

// The timer stub is the same, and also gives the handler the interrupted
// frame (rip, cs, ...) so that it knows whether a program was running.
core::arch::global_asm!(
    ".global kiro_irq_timer_stub",
    "kiro_irq_timer_stub:",
    "  push rax", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    "  cld",
    "  lea rdi, [rsp + 72]",
    "  call kiro_irq_timer",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rax",
    "  iretq",
    "",
    // Spurious IRQ 7: no end of interrupt. Spurious IRQ 15: only the master's.
    ".global kiro_irq_spurious_master",
    "kiro_irq_spurious_master:",
    "  iretq",
    ".global kiro_irq_spurious_slave",
    "kiro_irq_spurious_slave:",
    "  push rax",
    "  mov al, 0x20",
    "  out 0x20, al",
    "  pop rax",
    "  iretq",
);

extern "C" {
    fn kiro_irq_keyboard_stub();
    fn kiro_irq_timer_stub();
    fn kiro_irq_spurious_master();
    fn kiro_irq_spurious_slave();
}

pub fn keyboard_stub() -> u64 {
    kiro_irq_keyboard_stub as *const () as u64
}

pub fn timer_stub() -> u64 {
    kiro_irq_timer_stub as *const () as u64
}

pub fn spurious_stubs() -> (u64, u64) {
    (kiro_irq_spurious_master as *const () as u64, kiro_irq_spurious_slave as *const () as u64)
}

#[no_mangle]
extern "C" fn kiro_irq_timer(frame: *const u64) {
    pic::eoi();
    // SAFETY: the stub passes the CPU's interrupt frame: rip, then cs.
    let cs = unsafe { *frame.add(1) };
    crate::sched::on_tick(cs & 3 == 3);
}

#[no_mangle]
extern "C" fn kiro_irq_keyboard() {
    // Runs with interrupts off (interrupt gate).
    unsafe {
        let scancode = inb(0x60);
        let next = (TAIL + 1) % QUEUE_SIZE;
        if next != HEAD {
            (*addr_of_mut!(QUEUE))[TAIL] = scancode;
            TAIL = next;
        } // queue full: drop the byte
    }
    pic::eoi();
    crate::sched::wake_key();
}

/// True when a scancode is waiting. Call with interrupts off.
pub fn has_scancode() -> bool {
    unsafe { HEAD != TAIL }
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

/// Sleeps until the next interrupt, then returns with interrupts off again.
pub fn wait() {
    // `sti` takes effect after `hlt` starts, so no interrupt is missed in between.
    // Not `nomem`: the handlers change the task table meanwhile.
    unsafe { core::arch::asm!("sti; hlt; cli", options(nostack)) };
}
