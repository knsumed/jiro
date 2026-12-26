//! The `syscall` instruction: how Linux programs call jinxed.
//!
//! The CPU jumps to `jinxed_linux_entry` in ring 0 with the program's stack
//! still loaded, interrupts off (FMASK) and the return address in rcx. The
//! stub moves to the task's kernel stack, builds the frame an interrupt
//! would have pushed (each CPU has its own first steps, as it has its own
//! stack), saves every register in a `Regs` and calls
//! `jinxed_linux_syscall`. It goes back with `iretq` (never `sysret`), so
//! the frame decides where the program goes on.

use core::ptr::addr_of_mut;

use jinxed::acpi::platform::MAX_CPUS;

use super::gdt::{self, KERNEL_CODE, USER_CODE, USER_CODE32, USER_DATA};
use super::{rdmsr, wrmsr};

pub const EFER: u32 = 0xC000_0080;
const STAR: u32 = 0xC000_0081;
const LSTAR: u32 = 0xC000_0082;
const CSTAR: u32 = 0xC000_0083;
const SYSENTER_CS: u32 = 0x174;
const FMASK: u32 = 0xC000_0084;

/// The registers of a program at a system call or an exception, lowest
/// address first (the order the stubs push them).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Regs {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

/// For each CPU: a place for the program's rsp while the stub changes stacks,
/// and the running task's kernel stack top (as TSS.rsp0). Interrupts are off
/// then.
#[no_mangle]
static mut jinxed_linux_stacks: [[u64; 2]; MAX_CPUS] = [[0; 2]; MAX_CPUS];
/// The size of a CPU's first steps.
const STEPS: u64 = 64;

core::arch::global_asm!(
    ".balign {steps}",
    ".global jinxed_linux_entry",
    "jinxed_linux_entry:",
    ".set jinxed_n, 0",
    ".rept {cpus}",
    "  mov qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n], rsp",
    "  mov rsp, qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n + 8]",
    "  push {ss}",
    "  push qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n]",
    "  jmp 1f",
    "  .balign {steps}",
    "  .set jinxed_n, jinxed_n + 1",
    ".endr",
    "1:",
    "  push r11",
    "  push {cs}",
    "  push rcx",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    clean_low!(),
    clean_high!(),
    "  mov rdi, rsp",
    "  call jinxed_linux_syscall",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  iretq",
    ss = const USER_DATA as u64,
    cs = const USER_CODE as u64,
    cpus = const MAX_CPUS,
    steps = const STEPS,
);

// `syscall` from compatibility mode (AMD CPUs come here, Intel ones fault):
// i386 programs call jinxed with `int 0x80`, so this one only ends the
// program, with its registers saved as above.
core::arch::global_asm!(
    ".balign {steps}",
    ".global jinxed_linux_compat_entry",
    "jinxed_linux_compat_entry:",
    ".set jinxed_n, 0",
    ".rept {cpus}",
    "  mov qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n], rsp",
    "  mov rsp, qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n + 8]",
    "  push {ss}",
    "  push qword ptr [rip + jinxed_linux_stacks + 16 * jinxed_n]",
    "  jmp 1f",
    "  .balign {steps}",
    "  .set jinxed_n, jinxed_n + 1",
    ".endr",
    "1:",
    "  push r11",
    "  push {cs}",
    "  push rcx",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    clean_low!(),
    clean_high!(),
    "  mov rdi, rsp",
    "  call jinxed_linux_compat_syscall",
    "  ud2",
    ss = const USER_DATA as u64,
    cs = const USER_CODE32 as u64,
    cpus = const MAX_CPUS,
    steps = const STEPS,
);

// `int 0x80`: how i386 programs call jinxed. The CPU pushed the interrupt
// frame on the kernel stack (interrupts off); the stub saves every
// register in a `Regs` (fifteen pushes leave rsp 16-byte aligned) and
// calls `jinxed_linux_syscall32`.
core::arch::global_asm!(
    ".global jinxed_linux_int80",
    "jinxed_linux_int80:",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    clean_flags!(),
    clean_low!(),
    clean_high!(),
    "  mov rdi, rsp",
    "  call jinxed_linux_syscall32",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  iretq",
);

extern "C" {
    fn jinxed_linux_entry();
    fn jinxed_linux_compat_entry();
    fn jinxed_linux_int80();
}

/// The `int 0x80` stub.
pub fn int80_stub() -> u64 {
    jinxed_linux_int80 as *const () as u64
}

#[no_mangle]
extern "C" fn jinxed_linux_compat_syscall(r: &mut Regs) -> ! {
    let _kernel = crate::cpus::enter();
    crate::sched::crashed(lang::key!("syscall from 32-bit code"), r.rip, 0)
}

pub fn set_stack(cpu: usize, top: u64) {
    // SAFETY: read by that CPU's stub only, with interrupts off.
    unsafe { (*addr_of_mut!(jinxed_linux_stacks))[cpu][1] = top };
}

/// Turns `syscall` on, for this CPU. Call after the GDT.
pub fn init() {
    unsafe {
        wrmsr(EFER, rdmsr(EFER) | 1);
        // sysret would load CS = base + 16 and SS = base + 8: 0x23 and 0x1b.
        wrmsr(STAR, (0x10u64 << 48) | ((KERNEL_CODE as u64) << 32));
        let steps = STEPS * gdt::cpu() as u64;
        wrmsr(LSTAR, jinxed_linux_entry as *const () as u64 + steps);
        wrmsr(CSTAR, jinxed_linux_compat_entry as *const () as u64 + steps);
        // No sysenter: with a null code selector it faults in the program.
        wrmsr(SYSENTER_CS, 0);
        // Off on entry: TF, IF, DF, IOPL, NT, AC.
        wrmsr(FMASK, 0x4_7700);
    }
}
