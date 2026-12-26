//! The way from real mode, where a CPU starts, to jinxed: for the other CPUs
//! (`cpus`), and for the first one after a suspend to RAM, where the firmware
//! leaves it there; with what it forgets, kept in memory.

use core::ptr::{addr_of, copy_nonoverlapping};

use jinxed::memory::paging::{PageTables, NO_EXEC, WRITABLE};
use jinxed::memory::{MemRegion, PAGE, USABLE};

use super::syscall64::EFER;
use super::{apic, fpu, gdt, idt, rdmsr, syscall64, user, wrmsr, TSC};
use crate::process;

/// EFER: long mode is on. The CPU says it, nobody writes it.
const LMA: u64 = 1 << 10;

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
    (0x6..0x70).map(|n| n * PAGE).find(|&at| is_ram(ram, at))
}

fn is_ram(ram: &[MemRegion], at: u64) -> bool {
    let over = |r: &MemRegion| r.base < at + PAGE && r.base.saturating_add(r.len) > at;
    let all = |r: &MemRegion| r.base <= at && r.base.saturating_add(r.len) >= at + PAGE;
    ram.iter().any(|r| r.kind == USABLE && all(r)) && !ram.iter().any(|r| r.kind != USABLE && over(r))
}

/// Before a suspend: SeaBIOS starts the other CPUs at 0x10000 when the
/// machine wakes, and may have put back what was there before they come. One
/// that is late then runs that: it halts, until `cpus::again` starts it.
/// `not`: the page of the code above. As that one, this is nobody else's.
pub fn halt_late(ram: &[MemRegion], not: u64) {
    const AT: u64 = 0x10000;
    // cli; hlt; jmp to the hlt
    const HALT: [u8; 4] = [0xFA, 0xF4, 0xEB, 0xFD];
    if AT != not && is_ram(ram, AT) {
        // SAFETY: memory, identity-mapped, that jinxed uses for nothing.
        unsafe { (AT as *mut [u8; 4]).write_volatile(HALT) };
    }
}

/// Makes `page` (`page`) ready for a CPU to start in real mode at its first
/// byte: it goes to `to` on the stack `rsp`, with jinxed's page tables and
/// this CPU's settings.
///
/// # Safety
/// `page` must be a page of memory of its own, identity-mapped; no CPU may be
/// on its way through it.
pub unsafe fn prepare(page: u64, to: u64, rsp: u64) {
    let (cr0, cr4): (u64, u64);
    core::arch::asm!("mov {}, cr0", "mov {}, cr4", out(reg) cr0, out(reg) cr4, options(nomem, nostack));
    // The code above fits (asserted), and what is written is inside it.
    let code = addr_of!(jinxed_wake_code);
    let len = addr_of!(jinxed_wake_end) as usize - code as usize;
    assert!(len <= PAGE as usize);
    copy_nonoverlapping(code, page as *mut u8, len);
    let at = |label: *const u8| place(page, label);
    let put = |label: *const u8, v: u32| (at(label) as *mut u32).write_unaligned(v);
    put(addr_of!(jinxed_wake_gdtr).add(2), at(addr_of!(jinxed_wake_gdt)) as u32);
    let far = at(addr_of!(jinxed_wake_far)) as *mut u32;
    far.write(far.read() + page as u32);
    put(addr_of!(jinxed_wake_cr0), cr0 as u32);
    // jinxed's own tables are below 4 GiB, as all its memory is.
    put(addr_of!(jinxed_wake_cr3), process::kernel_root() as u32);
    put(addr_of!(jinxed_wake_cr4), cr4 as u32);
    put(addr_of!(jinxed_wake_efer), (rdmsr(EFER) & !LMA) as u32);
    (at(addr_of!(jinxed_wake_to)) as *mut u64).write(to);
    (at(addr_of!(jinxed_wake_rsp)) as *mut u64).write(rsp);
}

/// Where a word of the code above is in its copy in `page`.
fn place(page: u64, label: *const u8) -> u64 {
    page + (label as u64 - addr_of!(jinxed_wake_code) as u64)
}

/// Can the page of the code above be run (`flags`: 0) or not (NO_EXEC)?
/// It is the one page of jinxed's that is written and run.
pub fn run_page(page: u64, flags: u64) {
    PageTables::from_root(process::kernel_root()).set_flags(&mut process::Identity, page, WRITABLE | flags);
    super::invlpg(page);
}

/// Runs `go`, which puts the machine to sleep, with `page` (`page`) ready for
/// the firmware to jump to. True once the machine woke, the CPU as it was;
/// false if `go` came back: it does not sleep.
// The memory types (MTRR) are the firmware's to put back, as at boot; the
// scheduler has every other task's x87, SSE and AVX registers.
pub fn sleep(page: u64, go: extern "C" fn()) -> bool {
    let has_pat = super::write_combining();
    // SAFETY: every x86-64 CPU has it.
    let tsc = unsafe { rdmsr(TSC) };
    let apic = apic::save();
    let registers = fpu::now();
    // SAFETY: `page` is a page of memory of its own, identity-mapped, and the
    // other CPUs are stopped.
    let woke = unsafe {
        prepare(page, jinxed_awake as *const () as u64, 0);
        run_page(page, 0);
        let woke = jinxed_sleep(go, place(page, addr_of!(jinxed_wake_rsp)) as *mut u64) != 0;
        run_page(page, NO_EXEC);
        woke
    };
    if woke {
        gdt::init(0);
        syscall64::init();
        user::init();
        // SAFETY: what `now` wrote, with the same ones turned on again.
        unsafe { fpu::load(registers.0.as_ptr()) };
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
