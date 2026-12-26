//! Switching between tasks, each on its own kernel stack.
//!
//! `jinxed_switch` saves the callee-saved registers and the flags on the
//! current stack, stores the stack pointer, loads another task's and pops
//! its registers. Everything else a task needs (its other registers, where
//! it was in ring 3) is already on its own stack: interrupt and syscall
//! entries push it there.

use super::gdt::{USER_CODE, USER_CODE32, USER_DATA};

core::arch::global_asm!(
    ".global jinxed_switch",
    "jinxed_switch:", // rdi = where to save rsp, rsi = rsp to load
    "  pushfq",
    "  push rbp", "  push rbx", "  push r12", "  push r13", "  push r14", "  push r15",
    "  mov qword ptr [rdi], rsp",
    "  mov rsp, rsi",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop rbx", "  pop rbp",
    "  popfq",
    "  ret",
    "",
    // A new task's first switch lands here, with rsp on the iretq frame
    // that starts the program. No kernel value may reach it. jinxed's lock is
    // given back, as at every way out.
    ".global jinxed_task_start",
    "jinxed_task_start:",
    "  sub rsp, 8",
    "  call jinxed_unlock",
    "  add rsp, 8",
    "  fninit",
    "  xor eax, eax", "  xor ebx, ebx", "  xor ecx, ecx", "  xor edx, edx",
    "  xor esi, esi", "  xor edi, edi", "  xor ebp, ebp",
    "  xor r8d, r8d", "  xor r9d, r9d", "  xor r10d, r10d", "  xor r11d, r11d",
    "  xor r12d, r12d", "  xor r13d, r13d", "  xor r14d, r14d", "  xor r15d, r15d",
    "  iretq",
    "",
    // A copy of a program (a thread or a fork) starts here, with rsp on
    // the `Regs` it starts with.
    ".global jinxed_fork_return",
    "jinxed_fork_return:",
    // Its tracer may want it before its first instruction.
    "  mov rdi, rsp",
    "  call jinxed_linux_born",
    "  call jinxed_unlock",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  iretq",
);

extern "C" {
    fn jinxed_switch(save: *mut u64, load: u64);
    fn jinxed_task_start();
    fn jinxed_fork_return();
}

/// Saves the current task's stack pointer in `*save` and continues on the
/// stack `load`. Returns when some task switches back to `*save`.
///
/// # Safety
/// `load` must come from `switch` or `first_stack`, and interrupts must be off.
pub unsafe fn switch(save: *mut u64, load: u64) {
    jinxed_switch(save, load)
}

/// Prepares the kernel stack (top at `top`, 16-aligned) of a task that has
/// never run, so that switching to it enters ring 3 at `entry` with the
/// stack pointer `user_stack` (in compatibility mode if `compat`: an i386
/// program). Returns the stack pointer to switch to.
///
/// # Safety
/// `top` must be the end of at least 128 writable bytes.
pub unsafe fn first_stack(top: u64, entry: u64, user_stack: u64, compat: bool) -> u64 {
    let words: [u64; 13] = [
        0, 0, 0, 0, 0, 0,              // r15 r14 r13 r12 rbx rbp
        0x2,                           // rflags for jinxed_task_start: interrupts off
        jinxed_task_start as *const () as u64,
        entry,                         // iretq: rip
        if compat { USER_CODE32 } else { USER_CODE } as u64, // cs
        0x202,                         //        rflags: interrupts on
        user_stack,                    //        rsp
        USER_DATA as u64,              //        ss
    ];
    let rsp = top - 8 * words.len() as u64;
    core::ptr::copy_nonoverlapping(words.as_ptr(), rsp as *mut u64, words.len());
    rsp
}

/// Prepares a stack (top at `top`, 16-aligned) on which `f` starts. Returns
/// the stack pointer to switch to.
///
/// # Safety
/// `top` must be the end of at least 128 writable bytes.
pub unsafe fn stack_for(top: u64, f: fn() -> !) -> u64 {
    // The last word is where `f` would go back to: it never does.
    let words: [u64; 9] = [0, 0, 0, 0, 0, 0, 0x2, f as usize as u64, 0];
    let rsp = top - 8 * words.len() as u64;
    core::ptr::copy_nonoverlapping(words.as_ptr(), rsp as *mut u64, words.len());
    rsp
}

/// Prepares the kernel stack (top at `top`, 16-aligned) of a task that
/// starts as a copy of a program at a system call: it goes back to ring 3
/// with the registers `regs`. Returns the stack pointer to switch to.
///
/// # Safety
/// `top` must be the end of at least 256 writable bytes.
pub unsafe fn fork_stack(top: u64, regs: &super::syscall64::Regs) -> u64 {
    const N: usize = core::mem::size_of::<super::syscall64::Regs>() / 8;
    let frame = top - 8 * N as u64;
    core::ptr::copy_nonoverlapping(regs as *const _ as *const u64, frame as *mut u64, N);
    let words: [u64; 8] = [0, 0, 0, 0, 0, 0, 0x2, jinxed_fork_return as *const () as u64];
    let rsp = frame - 8 * words.len() as u64;
    core::ptr::copy_nonoverlapping(words.as_ptr(), rsp as *mut u64, words.len());
    rsp
}
