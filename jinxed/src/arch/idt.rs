//! Interrupt descriptor table: CPU exceptions 0-31 go to one Rust handler;
//! vectors 32-47 are hardware IRQs, set with `set_handler`; `0x4A` is the
//! syscall gate that programs may call, 0x80 that of i386 Linux programs.

use core::ptr::addr_of;

use lang::key;

/// What the stubs push, lowest address first, followed by what the CPU pushed.
#[repr(C)]
pub struct ExceptionFrame {
    /// r15 first, rax last.
    pub regs: [u64; 15],
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Entry {
    off_lo: u16,
    selector: u16,
    ist: u8,
    attr: u8,
    off_mid: u16,
    off_hi: u32,
    zero: u32,
}

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

const CODE_SELECTOR: u16 = 0x08; // 64-bit code segment set up by arcane-boot
const INTERRUPT_GATE: u8 = 0x8E;
/// Interrupt gate that ring 3 may call with `int`.
const USER_GATE: u8 = 0xEE;

/// All: a device the firmware left on may send any of them.
const VECTORS: usize = 256;

static mut IDT: [Entry; VECTORS] =
    [Entry { off_lo: 0, selector: 0, ist: 0, attr: 0, off_mid: 0, off_hi: 0, zero: 0 }; VECTORS];

extern "C" {
    static jinxed_isr_table: [u64; 32];
}

// Each stub pushes a dummy error code when the CPU does not, then its vector
// number, and jumps to the common path, which saves every register and calls
// `jinxed_exception(frame)`. When that returns (a program's page fault it
// handled, such as memory a Linux program touches the first time), the
// program goes on where it was.
core::arch::global_asm!(
    ".irp n, 0,1,2,3,4,5,6,7,9,15,16,18,19,20,22,23,24,25,26,27,28,31",
    "jinxed_isr_\\n:",
    "  push 0",
    "  push \\n",
    "  jmp jinxed_isr_common",
    ".endr",
    ".irp n, 8,10,11,12,13,14,17,21,29,30",
    "jinxed_isr_\\n:",
    "  push \\n",
    "  jmp jinxed_isr_common",
    ".endr",
    "jinxed_isr_common:",
    "  push rax", "  push rbx", "  push rcx", "  push rdx", "  push rsi", "  push rdi", "  push rbp",
    "  push r8", "  push r9", "  push r10", "  push r11", "  push r12", "  push r13", "  push r14", "  push r15",
    clean_flags!(),
    clean_low!(),
    clean_high!(),
    "  mov rdi, rsp",
    "  mov rbx, rsp",
    "  and rsp, -16",
    "  call jinxed_exception",
    "  mov rsp, rbx",
    "  pop r15", "  pop r14", "  pop r13", "  pop r12", "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rbp", "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rbx", "  pop rax",
    "  add rsp, 16",
    "  iretq",
    ".section .rodata",
    ".balign 8",
    ".global jinxed_isr_table",
    "jinxed_isr_table:",
    ".irp n, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31",
    "  .quad jinxed_isr_\\n",
    ".endr",
    ".text",
);

pub const NAMES: [&str; 32] = [
    key!("divide error"), key!("debug"), key!("non-maskable interrupt"), key!("breakpoint"),
    key!("overflow"), key!("bound range exceeded"), key!("invalid opcode"), key!("device not available"),
    key!("double fault"), key!("coprocessor segment overrun"), key!("invalid TSS"), key!("segment not present"),
    key!("stack-segment fault"), key!("general protection fault"), key!("page fault"), key!("reserved"),
    key!("x87 floating-point error"), key!("alignment check"), key!("machine check"), key!("SIMD floating-point error"),
    key!("virtualization error"), key!("control protection error"), key!("reserved"), key!("reserved"),
    key!("reserved"), key!("reserved"), key!("reserved"), key!("reserved"),
    key!("hypervisor injection"), key!("VMM communication"), key!("security exception"), key!("reserved"),
];

fn gate(handler: u64) -> Entry {
    gate_with(handler, INTERRUPT_GATE)
}

fn gate_with(handler: u64, attr: u8) -> Entry {
    Entry {
        off_lo: handler as u16,
        selector: CODE_SELECTOR,
        ist: 0,
        attr,
        off_mid: (handler >> 16) as u16,
        off_hi: (handler >> 32) as u32,
        zero: 0,
    }
}

/// Routes `vector` (32 and up) to the stub at `handler`; programs may call it.
pub fn set_user_handler(vector: u8, handler: u64) {
    assert!((32..VECTORS).contains(&(vector as usize)));
    unsafe { (*core::ptr::addr_of_mut!(IDT))[vector as usize] = gate_with(handler, USER_GATE) };
}

/// Routes `vector` (32-47) to the stub at `handler`.
pub fn set_handler(vector: u8, handler: u64) {
    assert!((32..VECTORS).contains(&(vector as usize)));
    unsafe { (*core::ptr::addr_of_mut!(IDT))[vector as usize] = gate(handler) };
}

// Any other interrupt: nobody asked for it.
core::arch::global_asm!(
    ".global jinxed_isr_stray",
    "jinxed_isr_stray:",
    "  push rax", "  push rcx", "  push rdx", "  push rsi", "  push rdi",
    "  push r8", "  push r9", "  push r10", "  push r11",
    clean_flags!(),
    "  call jinxed_stray",
    "  pop r11", "  pop r10", "  pop r9", "  pop r8",
    "  pop rdi", "  pop rsi", "  pop rdx", "  pop rcx", "  pop rax",
    "  iretq",
);

extern "C" {
    fn jinxed_isr_stray();
}

#[no_mangle]
extern "C" fn jinxed_stray() {
    // This CPU's own APIC: no lock.
    super::apic::stray();
}

/// Resets the CPU: an exception, with no table to look its gate up in.
pub unsafe fn triple_fault() -> ! {
    let none = Pointer { limit: 0, base: 0 };
    core::arch::asm!("lidt [{}]", "int3", in(reg) &none, options(nostack));
    super::halt()
}

pub fn load() {
    unsafe {
        let idt = &mut *core::ptr::addr_of_mut!(IDT);
        let table = &*addr_of!(jinxed_isr_table);
        for (entry, &handler) in idt.iter_mut().zip(table.iter()) {
            *entry = gate(handler);
        }
        for entry in idt[32..].iter_mut().filter(|e| e.attr == 0) {
            *entry = gate(jinxed_isr_stray as *const () as u64);
        }
        // `int3`, which debuggers put in programs.
        idt[3].attr = USER_GATE;
        // NMI, double fault, machine check: on the IST 1 stack (see gdt.rs).
        for v in [2, 8, 18] {
            idt[v].ist = 1;
        }
    }
    here();
}

/// This CPU uses the table (`load`), which is the same for all.
pub fn here() {
    // SAFETY: the table stays where it is, with every gate set.
    unsafe {
        let ptr = Pointer {
            limit: (core::mem::size_of::<[Entry; VECTORS]>() - 1) as u16,
            base: addr_of!(IDT) as u64,
        };
        core::arch::asm!("lidt [{}]", in(reg) &ptr, options(readonly, nostack));
    }
}
