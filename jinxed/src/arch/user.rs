//! Programs calling jinxed: the syscall entry (`int 0x4A`), and the CPU
//! settings for programs' x87 and SSE registers. Entering ring 3 is in `switch.rs`.

core::arch::global_asm!(
    // int 0x4A: rax = number, rdi, rsi, rdx = arguments; result in rax.
    // Every other register comes back as the program left it, so no kernel
    // value leaks out. From ring 3 the CPU leaves rsp at 8 mod 16; the nine
    // pushes align it for the call. The program's direction flag must not
    // reach kernel code (memcpy uses rep movs), hence cld; iretq restores
    // the program's flags.
    ".global jinxed_syscall_stub",
    "jinxed_syscall_stub:",
    "  cld",
    "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    "  mov rcx, rdx",
    "  mov rdx, rsi",
    "  mov rsi, rdi",
    "  mov rdi, rax",
    "  call jinxed_syscall",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx",
    "  iretq",
);

extern "C" {
    fn jinxed_syscall_stub();
}

/// Sets CR0.NE, so an x87 error in a program is exception 16 (which ends
/// the program) and not the old external signal, which could stop the CPU.
/// And CR0.WP: jinxed too faults on a read-only page, so it can never write
/// one that programs share after a `fork`.
/// Turns SSE on for programs (Linux programs use it everywhere): CR0.MP
/// on, CR0.EM off, CR4.OSFXSR and OSXMMEXCPT on. jinxed itself is built
/// without SSE, so it never touches a program's XMM registers; the
/// scheduler keeps each task's with `fxsave`.
pub fn init() {
    unsafe {
        core::arch::asm!(
            "mov rax, cr0",
            "or rax, 0x10022",
            "and rax, ~4",
            "mov cr0, rax",
            "mov rax, cr4",
            "or rax, 0x600",
            "mov cr4, rax",
            out("rax") _,
            options(nostack),
        );
    }
    jinxed::crypto::aes_gcm::use_cpu();
}

pub fn syscall_stub() -> u64 {
    jinxed_syscall_stub as *const () as u64
}
