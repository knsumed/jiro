//! The `syscall` instruction: how Linux programs call kiro.
//!
//! The CPU jumps to `kiro_linux_entry` in ring 0 with the program's stack
//! still loaded, interrupts off (FMASK) and the return address in rcx. The
//! stub moves to the task's kernel stack, builds the frame an interrupt
//! would have pushed, saves every register in a `Regs` and calls
//! `kiro_linux_syscall`. It goes back with `iretq` (never `sysret`), so
//! the frame decides where the program goes on.

use core::ptr::addr_of_mut;

use super::gdt::{KERNEL_CODE, USER_CODE, USER_DATA};
use super::{rdmsr, wrmsr};

const EFER: u32 = 0xC000_0080;
const STAR: u32 = 0xC000_0081;
const LSTAR: u32 = 0xC000_0082;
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

/// The running task's kernel stack top (as TSS.rsp0), and a place for the
/// program's rsp while the stub changes stacks. Interrupts are off then.
#[no_mangle]
static mut kiro_linux_kstack: u64 = 0;
#[no_mangle]
static mut kiro_linux_user_rsp: u64 = 0;

core::arch::global_asm!(
    ".global kiro_linux_entry",
    "kiro_linux_entry:",
    "  mov qword ptr [rip + kiro_linux_user_rsp], rsp",
    "  mov rsp, qword ptr [rip + kiro_linux_kstack]",
    "  push {ss}",
    "  push qword ptr [rip + kiro_linux_user_rsp]",
    "  push r11",
    "  push {cs}",
    "  push rcx",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    "  cld",
    "  mov rdi, rsp",
    "  call kiro_linux_syscall",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  iretq",
    ss = const USER_DATA as u64,
    cs = const USER_CODE as u64,
);

extern "C" {
    fn kiro_linux_entry();
}

pub fn set_stack(top: u64) {
    // SAFETY: read by the stub only, with interrupts off.
    unsafe { *addr_of_mut!(kiro_linux_kstack) = top };
}

/// Turns `syscall` on. Call once, after the GDT.
pub fn init() {
    unsafe {
        wrmsr(EFER, rdmsr(EFER) | 1);
        // sysret would load CS = base + 16 and SS = base + 8: 0x23 and 0x1b.
        wrmsr(STAR, (0x10u64 << 48) | ((KERNEL_CODE as u64) << 32));
        wrmsr(LSTAR, kiro_linux_entry as *const () as u64);
        // Off on entry: TF, IF, DF, IOPL, NT, AC.
        wrmsr(FMASK, 0x4_7700);
    }
}
