//! jinxed's own GDT: kernel and user segments, and the TSS that gives the CPU
//! a kernel stack when a program (ring 3) is interrupted or calls jinxed.

use core::ptr::{addr_of, addr_of_mut};

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18 | 3;
pub const USER_CODE: u16 = 0x20 | 3;
const TSS_SELECTOR: u16 = 0x28;
/// User code, 32-bit: i386 Linux programs run in compatibility mode.
pub const USER_CODE32: u16 = 0x38 | 3;
/// The thread data segment of the running i386 program (`set_thread_area`).
const TLS_INDEX: usize = jinxed::linux::i386::TLS_ENTRY as usize;
const ENTRIES: usize = 9;

const RING0_STACK_SIZE: usize = 16 * 1024;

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
struct Stack([u8; 4096 + RING0_STACK_SIZE]);

static mut TSS: Tss = Tss {
    reserved0: 0,
    rsp0: 0,
    rsp1: 0,
    rsp2: 0,
    reserved1: 0,
    ist: [0; 7],
    reserved2: 0,
    reserved3: 0,
    iomap_base: core::mem::size_of::<Tss>() as u16,
};

static mut RING0_STACK: Stack = Stack([0; 4096 + RING0_STACK_SIZE]);
/// A stack of its own for NMI, double fault and machine check (IST 1): they
/// can come at any instruction, even the first of the `syscall` entry, when
/// rsp is still the program's.
static mut FAULT_STACK: Stack = Stack([0; 4096 + RING0_STACK_SIZE]);

static mut GDT: [u64; ENTRIES] = [
    0,
    0x00AF_9A00_0000_FFFF, // 0x08 kernel code, 64-bit
    0x00CF_9200_0000_FFFF, // 0x10 kernel data
    0x00CF_F200_0000_FFFF, // 0x18 user data (DPL 3)
    0x00AF_FA00_0000_FFFF, // 0x20 user code, 64-bit (DPL 3)
    0,                     // 0x28 TSS, low half
    0,                     //      TSS, high half
    0x00CF_FA00_0000_FFFF, // 0x38 user code, 32-bit (DPL 3)
    0,                     // 0x40 thread data of the running i386 program
];

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

/// The stack the CPU switches to when ring 3 is interrupted or calls jinxed.
pub fn set_rsp0(top: u64) {
    // SAFETY: the TSS is only read by the CPU on a ring change.
    unsafe { (*addr_of_mut!(TSS)).rsp0 = top };
    super::syscall64::set_stack(top);
}

/// The pages before those two stacks, not to be mapped.
pub fn guards() -> [u64; 2] {
    [addr_of!(RING0_STACK) as u64, addr_of!(FAULT_STACK) as u64]
}

/// Sets the thread data segment (a ring 3 data descriptor, or 0) to the
/// running task's. A selector already loaded keeps its old base until it
/// is loaded again.
pub fn set_tls(descriptor: u64) {
    // SAFETY: one entry of jinxed's GDT, which only the switch and this use;
    // the CPU reads it when a selector is loaded.
    unsafe { (*addr_of_mut!(GDT))[TLS_INDEX] = descriptor };
}

/// Loads the GDT, reloads the segment registers and the task register.
pub fn init() {
    unsafe {
        let stack_top = addr_of!(RING0_STACK) as u64 + size_of::<Stack>() as u64;
        (*addr_of_mut!(TSS)).rsp0 = stack_top;
        (*addr_of_mut!(TSS)).ist[0] = addr_of!(FAULT_STACK) as u64 + size_of::<Stack>() as u64;
        super::syscall64::set_stack(stack_top);

        let base = addr_of!(TSS) as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        let gdt = &mut *addr_of_mut!(GDT);
        gdt[5] = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89 << 40) // present, 64-bit TSS (available)
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        gdt[6] = base >> 32;

        let ptr = Pointer { limit: (core::mem::size_of::<[u64; ENTRIES]>() - 1) as u16, base: addr_of!(GDT) as u64 };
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
            "mov {tmp:e}, {tss}",
            "ltr {tmp:x}",
            ptr = in(reg) &ptr,
            code = const KERNEL_CODE as u64,
            data = const KERNEL_DATA as u32,
            tss = const TSS_SELECTOR as u32,
            tmp = out(reg) _,
        );
    }
}
