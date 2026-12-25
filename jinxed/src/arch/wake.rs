//! The CPU through a suspend to RAM: what it forgets, kept in memory; and the
//! way back, from real mode, where the firmware leaves it, to where jinxed
//! was.

use core::arch::x86_64::__cpuid;
use core::ptr::{addr_of, copy_nonoverlapping};

use jinxed::memory::{MemRegion, PAGE, USABLE};

use super::{cr3, gdt, idt, rdmsr, syscall64, user, wrmsr};
use crate::{mmio, process};

const EFER: u32 = 0xC000_0080;
/// EFER: long mode is on. The CPU says it, nobody writes it.
const LMA: u64 = 1 << 10;
const TSC: u32 = 0x10;
/// Where the local APIC is; and that it is on, in its newer way (x2APIC).
const APIC_BASE: u32 = 0x1B;
const APIC_ON: u64 = 1 << 11;
const X2APIC: u64 = 1 << 10;
/// Its registers that let the old interrupt controllers' line through: the
/// task priority, the spurious vector (with "on"), LINT0 and LINT1.
const APIC_REGS: [u64; 4] = [0x80, 0xF0, 0x350, 0x360];

// The code the firmware jumps to, copied to a page below 1 MiB: cs is that
// page, ip 0. It takes the CPU to 64-bit mode in one go, with jinxed's page
// tables, in which that page is where it is.
core::arch::global_asm!(
    r#"
    .section .rodata.wake, "a"
    .balign 16
    .code16
    .global jinxed_wake_code
jinxed_wake_code:
    cli
    cld
    movw %cs, %ax
    movw %ax, %ds
    lgdtl jinxed_wake_gdtr - jinxed_wake_code
    movl jinxed_wake_cr4 - jinxed_wake_code, %eax
    movl %eax, %cr4
    movl jinxed_wake_cr3 - jinxed_wake_code, %eax
    movl %eax, %cr3
    movl $0xC0000080, %ecx
    xorl %edx, %edx
    movl jinxed_wake_efer - jinxed_wake_code, %eax
    wrmsr
    movl jinxed_wake_cr0 - jinxed_wake_code, %eax
    movl %eax, %cr0
    ljmpl *(jinxed_wake_far - jinxed_wake_code)
    .code64
2:
    xorl %eax, %eax
    movl %eax, %ds
    movl %eax, %es
    movl %eax, %ss
    # The firmware's, which jinxed's GDT does not have: the next program to
    # be given its own back would fault.
    movl %eax, %fs
    movl %eax, %gs
    lldt %ax
    movq jinxed_wake_rsp(%rip), %rsp
    jmpq *jinxed_wake_to(%rip)
    .balign 8
    .global jinxed_wake_gdt
jinxed_wake_gdt:
    .quad 0, 0x00AF9A000000FFFF
    .global jinxed_wake_gdtr
jinxed_wake_gdtr:
    .word 15
    .long 0
    .balign 4
    .global jinxed_wake_far
jinxed_wake_far:
    .long 2b - jinxed_wake_code
    .word 8
    .balign 4
    .global jinxed_wake_cr0, jinxed_wake_cr3, jinxed_wake_cr4, jinxed_wake_efer
jinxed_wake_cr0: .long 0
jinxed_wake_cr3: .long 0
jinxed_wake_cr4: .long 0
jinxed_wake_efer: .long 0
    .balign 8
    .global jinxed_wake_rsp, jinxed_wake_to
jinxed_wake_rsp: .quad 0
jinxed_wake_to: .quad 0
    .global jinxed_wake_end
jinxed_wake_end:

    .section .text
    .global jinxed_sleep
# jinxed_sleep(go, rsp: *mut u64) -> 0 if go came back, 1 if the CPU woke
jinxed_sleep:
    pushq %rbp
    pushq %rbx
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    subq $8, %rsp
    movq %rsp, (%rsi)
    callq *%rdi
    xorl %eax, %eax
    jmp 3f
    .global jinxed_awake
jinxed_awake:
    movl $1, %eax
3:
    addq $8, %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    retq
"#,
    options(att_syntax)
);

extern "C" {
    static jinxed_wake_code: u8;
    static jinxed_wake_gdt: u8;
    static jinxed_wake_gdtr: u8;
    static jinxed_wake_far: u8;
    static jinxed_wake_cr0: u8;
    static jinxed_wake_cr3: u8;
    static jinxed_wake_cr4: u8;
    static jinxed_wake_efer: u8;
    static jinxed_wake_rsp: u8;
    static jinxed_wake_to: u8;
    static jinxed_wake_end: u8;
    fn jinxed_awake();
    fn jinxed_sleep(go: extern "C" fn(), rsp: *mut u64) -> u64;
}

/// The page of the code above: one below 1 MiB that is memory, past the boot
/// info (0x5000), below jsh's first stack. The frames jinxed hands out are all
/// above 64 MiB (`linker.ld`), so it is nobody else's, now or later.
pub fn page(ram: &[MemRegion]) -> Option<u64> {
    let over = |r: &MemRegion, at: u64| r.base < at + PAGE && r.base.saturating_add(r.len) > at;
    let all = |r: &MemRegion, at: u64| r.base <= at && r.base.saturating_add(r.len) >= at + PAGE;
    (0x6..0x70).map(|n| n * PAGE).find(|&at| {
        ram.iter().any(|r| r.kind == USABLE && all(r, at)) && !ram.iter().any(|r| r.kind != USABLE && over(r, at))
    })
}

struct Apic {
    base: u64,
    /// Its registers, mapped (0 in the newer way).
    at: u64,
    regs: [u32; APIC_REGS.len()],
}

impl Apic {
    /// None on a CPU without one, or with it off.
    fn save() -> Option<Apic> {
        if __cpuid(1).edx & 1 << 9 == 0 {
            return None;
        }
        // SAFETY: every CPU with a local APIC has this register.
        let base = unsafe { rdmsr(APIC_BASE) };
        if base & APIC_ON == 0 {
            return None;
        }
        let new = base & X2APIC != 0;
        let at = if new { 0 } else { mmio::map(process::frames(), base & 0xF_FFFF_F000, PAGE)? };
        let mut a = Apic { base, at, regs: [0; APIC_REGS.len()] };
        a.regs = APIC_REGS.map(|r| a.reg(r, None));
        Some(a)
    }

    fn reg(&self, r: u64, write: Option<u32>) -> u32 {
        // SAFETY: its registers, in the way it is used now.
        unsafe {
            match (self.at, write) {
                (0, None) => rdmsr(0x800 + r as u32 / 16) as u32,
                (0, Some(v)) => {
                    wrmsr(0x800 + r as u32 / 16, v as u64);
                    0
                }
                (at, None) => ((at + r) as *const u32).read_volatile(),
                (at, Some(v)) => {
                    ((at + r) as *mut u32).write_volatile(v);
                    0
                }
            }
        }
    }

    // shortcut: the I/O APIC is left as the firmware leaves it, when a PC's
    // timer is found not to come back through the old controllers.
    fn restore(&self) {
        // SAFETY: the value it had.
        unsafe { wrmsr(APIC_BASE, self.base) };
        for (&r, v) in APIC_REGS.iter().zip(self.regs) {
            self.reg(r, Some(v));
        }
    }
}

/// Runs `go`, which puts the machine to sleep, with `page` (`page`) ready for
/// the firmware to jump to. True once the machine woke, the CPU as it was;
/// false if `go` came back: it does not sleep.
// The memory types (MTRR) are the firmware's to put back, as at boot; the
// x87 and SSE registers are kept by the scheduler, for each task.
pub fn sleep(page: u64, go: extern "C" fn()) -> bool {
    let (cr0, cr4): (u64, u64);
    // SAFETY: only reads them.
    unsafe { core::arch::asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4, options(nomem, nostack)) };
    let has_pat = super::write_combining();
    let (efer, tsc) = unsafe { (rdmsr(EFER), rdmsr(TSC)) };
    let apic = Apic::save();
    // SAFETY: `page` is a page of memory of its own, identity-mapped; the
    // code above fits (asserted), and what is written is inside it.
    let woke = unsafe {
        let code = addr_of!(jinxed_wake_code);
        let len = addr_of!(jinxed_wake_end) as usize - code as usize;
        assert!(len <= PAGE as usize);
        copy_nonoverlapping(code, page as *mut u8, len);
        let to = |label: *const u8| page + (label as u64 - code as u64);
        let put = |label: *const u8, v: u32| (to(label) as *mut u32).write_unaligned(v);
        put(addr_of!(jinxed_wake_gdtr).add(2), to(addr_of!(jinxed_wake_gdt)) as u32);
        let far = to(addr_of!(jinxed_wake_far)) as *mut u32;
        far.write(far.read() + page as u32);
        put(addr_of!(jinxed_wake_cr0), cr0 as u32);
        // jinxed's own tables are below 4 GiB, as all its memory is.
        put(addr_of!(jinxed_wake_cr3), cr3() as u32);
        put(addr_of!(jinxed_wake_cr4), cr4 as u32);
        put(addr_of!(jinxed_wake_efer), (efer & !LMA) as u32);
        (to(addr_of!(jinxed_wake_to)) as *mut u64).write(jinxed_awake as *const () as u64);
        jinxed_sleep(go, to(addr_of!(jinxed_wake_rsp)) as *mut u64) != 0
    };
    if woke {
        gdt::init();
        syscall64::init();
        user::init();
        idt::load();
        if has_pat {
            super::write_combining();
        }
        if let Some(a) = &apic {
            a.restore();
        }
        // The counter goes on from where it was: the time asleep is nobody's.
        // SAFETY: a value it had.
        unsafe { wrmsr(TSC, tsc) };
    }
    woke
}
