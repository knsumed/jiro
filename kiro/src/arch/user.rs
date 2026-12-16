//! Entering a program in ring 3, coming back, and the syscall entry.
//!
//! `kiro_enter_user` saves the kernel's callee-saved registers and stack
//! pointer, then `iretq`s into the program. When the program exits or
//! crashes, `kiro_return_to_kernel` restores that stack, so `enter_user`
//! returns the value given to it.

use super::gdt::{KERNEL_DATA, USER_CODE, USER_DATA};

#[no_mangle]
static mut KIRO_SAVED_RSP: u64 = 0;

core::arch::global_asm!(
    ".global kiro_enter_user",
    "kiro_enter_user:", // rdi = entry, rsi = stack top
    "  push rbx", "  push rbp", "  push r12", "  push r13", "  push r14", "  push r15",
    "  mov qword ptr [rip + {saved}], rsp",
    "  push {udata}", // ss
    "  push rsi",     // rsp
    "  push 0x202",   // rflags: interrupts on
    "  push {ucode}", // cs
    "  push rdi",     // rip
    // A clean x87 state, so nothing passes from one program to the next.
    "  fninit",
    // Leave no kernel values in registers.
    "  xor eax, eax", "  xor ebx, ebx", "  xor ecx, ecx", "  xor edx, edx",
    "  xor esi, esi", "  xor edi, edi", "  xor ebp, ebp",
    "  xor r8d, r8d", "  xor r9d, r9d", "  xor r10d, r10d", "  xor r11d, r11d",
    "  xor r12d, r12d", "  xor r13d, r13d", "  xor r14d, r14d", "  xor r15d, r15d",
    "  iretq",
    "",
    ".global kiro_return_to_kernel",
    "kiro_return_to_kernel:", // rdi = value for kiro_enter_user to return
    "  cld", // the program may have set the direction flag
    "  mov ax, {kdata}",
    "  mov ss, ax", "  mov ds, ax", "  mov es, ax",
    "  mov rsp, qword ptr [rip + {saved}]",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop rbp", "  pop rbx",
    "  mov rax, rdi",
    "  ret",
    "",
    // int 0x4A: rax = number, rdi, rsi, rdx = arguments; result in rax.
    // Every other register comes back as the program left it, so no kernel
    // value leaks out. From ring 3 the CPU leaves rsp at 8 mod 16; the nine
    // pushes align it for the call. The program's direction flag must not
    // reach kernel code (memcpy uses rep movs), hence cld; iretq restores
    // the program's flags.
    ".global kiro_syscall_stub",
    "kiro_syscall_stub:",
    "  cld",
    "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    "  mov rcx, rdx",
    "  mov rdx, rsi",
    "  mov rsi, rdi",
    "  mov rdi, rax",
    "  call kiro_syscall",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx",
    "  iretq",
    saved = sym KIRO_SAVED_RSP,
    udata = const USER_DATA as u64,
    ucode = const USER_CODE as u64,
    kdata = const KERNEL_DATA as u64,
);

extern "C" {
    fn kiro_enter_user(entry: u64, stack_top: u64) -> u64;
    fn kiro_return_to_kernel(value: u64) -> !;
    fn kiro_syscall_stub();
}

/// Sets CR0.NE, so an x87 error in a program is exception 16 (which ends
/// the program) and not the old external signal, which could stop the CPU.
pub fn init() {
    unsafe {
        core::arch::asm!(
            "mov rax, cr0",
            "or rax, 0x20",
            "mov cr0, rax",
            out("rax") _,
            options(nostack),
        );
    }
}

/// Runs the program at `entry` in ring 3 until it exits or crashes.
pub fn enter(entry: u64, stack_top: u64) -> u64 {
    unsafe { kiro_enter_user(entry, stack_top) }
}

/// Ends the running program; `enter` returns `value`.
pub fn leave(value: u64) -> ! {
    unsafe { kiro_return_to_kernel(value) }
}

pub fn syscall_stub() -> u64 {
    kiro_syscall_stub as *const () as u64
}
