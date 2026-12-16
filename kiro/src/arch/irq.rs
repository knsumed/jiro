//! Keyboard interrupt: scancodes go into a small queue read by the main loop.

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

extern "C" {
    fn kiro_irq_keyboard_stub();
}

pub fn keyboard_stub() -> u64 {
    kiro_irq_keyboard_stub as *const () as u64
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
    unsafe { core::arch::asm!("sti; hlt; cli", options(nomem, nostack)) };
}
