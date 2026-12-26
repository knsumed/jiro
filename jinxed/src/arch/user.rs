//! Programs calling jinxed: the syscall entry (`int 0x4A`), and the CPU
//! settings for programs' x87 and SSE registers. Entering ring 3 is in `switch.rs`.

use core::arch::x86_64::{__cpuid, __cpuid_count};

use super::syscall64::EFER;
use super::{fpu, rdmsr, wrmsr};

core::arch::global_asm!(
    // int 0x4A: rax = number, rdi, rsi, rdx = arguments; result in rax.
    // Every other register comes back as the program left it, so no kernel
    // value leaks out. From ring 3 the CPU leaves rsp at 8 mod 16; the
    // pushes and the 8 bytes align it for the call. The program's direction flag must not
    // reach kernel code (memcpy uses rep movs), hence `clean_flags`; iretq
    // restores the program's flags.
    ".global jinxed_syscall_stub",
    "jinxed_syscall_stub:",
    clean_flags!(),
    "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    "  push rbp", "  push r12", "  push r13", "  push r14", "  push r15", "  sub rsp, 8",
    "  mov rcx, rdx",
    "  mov rdx, rsi",
    "  mov rsi, rdi",
    "  mov rdi, rax",
    "  xor eax, eax", "  xor ebx, ebx", "  xor ebp, ebp",
    clean_high!(),
    "  call jinxed_syscall",
    "  add rsp, 8", "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop rbp",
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
/// scheduler keeps each task's (`fpu`, which has AVX too).
/// CR4 has nothing else on but, where the CPU has them, machine checks, SMEP
/// (jinxed runs no page of a program), SMAP (it reads and writes one only
/// between `open_user` and the end of the call) and UMIP (a program is not told
/// where the descriptor tables are: `lx::umip`). What a firmware left on is off.
/// And EFER.NXE: pages can be not to be run.
pub fn init() {
    // PAE, OSFXSR and OSXMMEXCPT.
    let mut on = 0x620u64;
    on |= ((__cpuid(1).edx >> 7 & 1) as u64) << 6;
    if __cpuid(0).eax >= 7 {
        let seven = __cpuid_count(7, 0);
        on |= ((seven.ebx >> 7 & 1) as u64) << 20;
        if !super::NO_SMAP.load(core::sync::atomic::Ordering::Relaxed) {
            on |= ((seven.ebx >> 20 & 1) as u64) << 21;
        }
        on |= ((seven.ecx >> 2 & 1) as u64) << 11;
    }
    on |= fpu::cr4();
    // Before any page table that has the bit is loaded.
    if __cpuid(0x8000_0000).eax >= 0x8000_0001 && __cpuid(0x8000_0001).edx & 1 << 20 != 0 {
        // SAFETY: the CPU has it.
        unsafe { wrmsr(EFER, rdmsr(EFER) | 1 << 11) };
    } else {
        jinxed::memory::paging::without_nx();
    }
    unsafe {
        core::arch::asm!(
            "mov rax, cr0",
            "or rax, 0x10022",
            "and rax, ~0x6004000C", // no EM, TS, AM; the caches on,
            "mov cr0, rax",
            "mov rax, cr4",
            "and rax, 0x1000", // five levels of page tables: not to be changed here
            "or rax, {on}",
            "mov cr4, rax",
            on = in(reg) on,
            out("rax") _,
            options(nostack),
        );
    }
    fpu::init();
    jinxed::crypto::aes_gcm::use_cpu();
}

pub fn syscall_stub() -> u64 {
    jinxed_syscall_stub as *const () as u64
}
