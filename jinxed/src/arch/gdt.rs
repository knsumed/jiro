//! jinxed's own GDT: kernel and user segments, and the TSS that gives the CPU
//! a kernel stack when a program (ring 3) is interrupted or calls jinxed.
//! Each CPU has its own of both. Where its TSS is in its GDT says which CPU it
//! is: no register that a program could change is needed for that.

use core::ptr::{addr_of, addr_of_mut, null_mut};

use jinxed::acpi::platform::MAX_CPUS;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
/// User code, 32-bit: i386 Linux programs run in compatibility mode.
pub const USER_CODE32: u16 = 0x38 | 3;
/// The thread data segment of the running i386 program (`set_thread_area`).
const TLS_INDEX: usize = jinxed::linux::i386::TLS_ENTRY as usize;
/// The TSS of the first CPU (two entries), then those of the others.
const TSS_INDEX: usize = 10;
const ENTRIES: usize = TSS_INDEX + 2 * MAX_CPUS;

const FAULT_STACK_SIZE: usize = 16 * 1024;

#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

/// Its first page is taken away (`guard`): what goes past the end stops
/// there, not in what is before.
#[repr(C, align(4096))]
struct Stack([u8; 4096 + FAULT_STACK_SIZE]);

#[repr(C, align(16))]
struct Tables {
    gdt: [u64; ENTRIES],
    tss: Tss,
}

static mut FIRST: Tables = Tables {
    gdt: [0; ENTRIES],
    tss: Tss { reserved0: 0, rsp0: 0, rsp1: 0, rsp2: 0, reserved1: 0, ist: [0; 7], reserved2: 0, reserved3: 0, iomap_base: 0 },
};
/// A stack of its own for NMI, double fault and machine check (IST 1): they
/// can come at any instruction, even the first of the `syscall` entry, when
/// rsp is still the program's.
static mut FAULT_STACK: Stack = Stack([0; 4096 + FAULT_STACK_SIZE]);

/// Each CPU's.
static mut TABLES: [*mut Tables; MAX_CPUS] = [null_mut(); MAX_CPUS];

const SEGMENTS: [u64; 9] = [
    0,
    0x00AF_9A00_0000_FFFF, // 0x08 kernel code, 64-bit
    0x00CF_9200_0000_FFFF, // 0x10 kernel data
    0x00CF_F200_0000_FFFF, // 0x18 user data (DPL 3)
    0x00AF_FA00_0000_FFFF, // 0x20 user code, 64-bit (DPL 3)
    0,
    0,
    0x00CF_FA00_0000_FFFF, // 0x38 user code, 32-bit (DPL 3)
    0,                     // 0x40 thread data of the running i386 program
];

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

/// The CPU this runs on (the first one, before `init`).
pub fn cpu() -> usize {
    let tr: u16;
    // SAFETY: only reads the task register. Not `pure`: after a switch it may
    // be another CPU.
    unsafe { core::arch::asm!("str {0:x}", out(reg) tr, options(nomem, nostack, preserves_flags)) };
    (tr as usize / 8).saturating_sub(TSS_INDEX) / 2
}

fn tables(cpu: usize) -> *mut Tables {
    // SAFETY: written before a CPU starts, by `give` or `init`.
    unsafe { (*addr_of!(TABLES))[cpu] }
}

/// `cpu`, which is not the first, will have its tables in the page at `at`,
/// its stack for faults (`FAULT_STACK`) below.
pub fn give(cpu: usize, at: u64) {
    const { assert!(core::mem::size_of::<Tables>() <= jinxed::memory::PAGE as usize) };
    // SAFETY: a page that is that CPU's own, and it does not run now.
    unsafe {
        core::ptr::write_bytes(at as *mut u8, 0, jinxed::memory::PAGE as usize);
        let t = at as *mut Tables;
        (*t).tss.ist[0] = at;
        (*addr_of_mut!(TABLES))[cpu] = t;
    }
}

/// The stack the CPU switches to when ring 3 is interrupted or calls jinxed.
pub fn set_rsp0(top: u64) {
    let me = cpu();
    // SAFETY: this CPU's TSS, only read by it on a ring change.
    unsafe { (*tables(me)).tss.rsp0 = top };
    super::syscall64::set_stack(me, top);
}

/// The page before that stack, not to be mapped.
pub fn guards() -> [u64; 1] {
    [addr_of!(FAULT_STACK) as u64]
}

/// Sets the thread data segment (a ring 3 data descriptor, or 0) to the
/// running task's. A selector already loaded keeps its old base until it
/// is loaded again.
pub fn set_tls(descriptor: u64) {
    // SAFETY: one entry of this CPU's GDT, which only the switch and this
    // use; the CPU reads it when a selector is loaded.
    unsafe { (*tables(cpu())).gdt[TLS_INDEX] = descriptor };
}

/// Loads the GDT, reloads the segment registers and the task register, of
/// CPU `cpu`, on which this runs. The stack for programs is set by the first
/// switch to one.
pub fn init(cpu: usize) {
    unsafe {
        if cpu == 0 {
            (*addr_of_mut!(FIRST)).tss.ist[0] = addr_of!(FAULT_STACK) as u64 + size_of::<Stack>() as u64;
            (*addr_of_mut!(TABLES))[0] = addr_of_mut!(FIRST);
        }
        let t = tables(cpu);
        (*t).tss.iomap_base = core::mem::size_of::<Tss>() as u16;
        let base = addr_of!((*t).tss) as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        let gdt = &mut (*t).gdt;
        gdt[..SEGMENTS.len()].copy_from_slice(&SEGMENTS);
        let at = TSS_INDEX + 2 * cpu;
        gdt[at] = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89 << 40) // present, 64-bit TSS (available)
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        gdt[at + 1] = base >> 32;

        let ptr = Pointer { limit: (core::mem::size_of::<[u64; ENTRIES]>() - 1) as u16, base: gdt.as_ptr() as u64 };
        core::arch::asm!(
            "lgdt [{ptr}]",
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov {tmp:e}, {data}",
            "mov ds, {tmp:e}",
            "mov es, {tmp:e}",
            "mov ss, {tmp:e}",
            "ltr {tss:x}",
            ptr = in(reg) &ptr,
            code = const KERNEL_CODE as u64,
            data = const KERNEL_DATA as u32,
            tss = in(reg) at as u32 * 8,
            tmp = out(reg) _,
        );
    }
}
