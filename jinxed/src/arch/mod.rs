//! x86_64 primitives used by jinxed.

pub mod apic;
pub mod ata;
pub mod clock;
#[macro_use]
pub mod entry;
pub mod fpu;
pub mod gdt;
pub mod idt;
pub mod intr;
pub mod irq;
pub mod mce;
pub mod pic;
pub mod pit;
pub mod ps2mouse;
pub mod switch;
pub mod syscall64;
pub mod user;
pub mod wake;

pub unsafe fn outb(port: u16, v: u8) {
    core::arch::asm!("out dx, al", in("dx") port, in("al") v, options(nostack));
}

pub unsafe fn inb(port: u16) -> u8 {
    let v: u8;
    core::arch::asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack));
    v
}

pub unsafe fn outw(port: u16, v: u16) {
    core::arch::asm!("out dx, ax", in("dx") port, in("ax") v, options(nostack));
}

pub unsafe fn inw(port: u16) -> u16 {
    let v: u16;
    core::arch::asm!("in ax, dx", out("ax") v, in("dx") port, options(nomem, nostack));
    v
}

/// Fills `buf` from a 16-bit port.
pub unsafe fn insw(port: u16, buf: &mut [u8; 512]) {
    core::arch::asm!("rep insw", in("dx") port, inout("rdi") buf.as_mut_ptr() => _, inout("ecx") 256 => _, options(nostack, preserves_flags));
}

/// Writes `buf` to a 16-bit port.
pub unsafe fn outsw(port: u16, buf: &[u8; 512]) {
    core::arch::asm!("rep outsw", in("dx") port, inout("rsi") buf.as_ptr() => _, inout("ecx") 256 => _, options(nostack, preserves_flags));
}

pub unsafe fn outl(port: u16, v: u32) {
    core::arch::asm!("out dx, eax", in("dx") port, in("eax") v, options(nostack));
}

pub unsafe fn inl(port: u16) -> u32 {
    let v: u32;
    core::arch::asm!("in eax, dx", out("eax") v, in("dx") port, options(nomem, nostack));
    v
}

/// Address that caused the last page fault.
pub fn cr2() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mov {}, cr2", out(reg) v, options(nomem, nostack)) };
    v
}

/// The top-level page table in use.
pub fn cr3() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) v, options(nomem, nostack)) };
    v & !0xFFF
}

/// Switches to the page tables whose top level is at physical `root`.
pub unsafe fn load_cr3(root: u64) {
    // Before: a CPU that is asked to forget them must be found.
    crate::cpus::loaded(root);
    core::arch::asm!("mov cr3, {}", in(reg) root, options(nostack));
}

/// RFLAGS.AC: with SMAP, jinxed may use programs' pages while it is on. (Its
/// other use, faults on unaligned accesses, is off: CR0.AM.)
const AC: u64 = 0x4_0000;

/// Programs' memory may be used from here on, till the end of the call: every
/// way into jinxed starts with it closed, and each task has its own flag.
// By the flags, not `stac`: older CPUs have it too, where it does nothing.
pub fn open_user() {
    // SAFETY: only AC changes.
    unsafe { core::arch::asm!("pushfq", "or dword ptr [rsp], {}", "popfq", const AC) };
}

/// Runs `f`, which uses a program's memory, for a task that may be jinxed's
/// own: closed again after, if it was.
pub fn with_user<R>(f: impl FnOnce() -> R) -> R {
    let before: u64;
    // SAFETY: only reads the flags.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) before) };
    open_user();
    let r = f();
    if before & AC == 0 {
        // SAFETY: only AC changes.
        unsafe { core::arch::asm!("pushfq", "and dword ptr [rsp], {}", "popfq", const !(AC as i32)) };
    }
    r
}

/// SMAP stays off, on every CPU, once `without_smap` was called.
pub static NO_SMAP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Turns SMAP off on this CPU; the others do it when they come here for the
/// same reason. False: it was.
pub fn without_smap() -> bool {
    NO_SMAP.store(true, core::sync::atomic::Ordering::Relaxed);
    const SMAP: u64 = 1 << 21;
    let cr4: u64;
    // SAFETY: only takes a check away.
    unsafe {
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
        if cr4 & SMAP != 0 {
            core::arch::asm!("mov cr4, {}", in(reg) cr4 & !SMAP, options(nostack));
        }
    }
    cr4 & SMAP != 0
}

/// Drops this CPU's translation of the page at `page` in the loaded tables.
pub fn invlpg(page: u64) {
    // SAFETY: the next use reads the tables again.
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) page, options(nostack)) };
}

/// Physical address bits of this CPU (36 if it does not say).
pub fn phys_bits() -> u32 {
    let max = core::arch::x86_64::__cpuid(0x8000_0000).eax;
    if max < 0x8000_0008 {
        return 36;
    }
    (core::arch::x86_64::__cpuid(0x8000_0008).eax & 0xFF).clamp(32, 52)
}

/// The CPU's name, as CPUID gives it ("" if it gives none).
pub fn cpu_brand(out: &mut [u8; 48]) -> &str {
    use core::arch::x86_64::__cpuid;
    let mut leaves = [[0u32; 4]; 3];
    if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
        for (k, l) in leaves.iter_mut().enumerate() {
            let r = __cpuid(0x8000_0002 + k as u32);
            *l = [r.eax, r.ebx, r.ecx, r.edx];
        }
    }
    jinxed::jfetch::brand(&leaves, out)
}

pub fn halt() -> ! {
    loop {
        unsafe { core::arch::asm!("cli; hlt", options(nomem, nostack)) };
    }
}

pub unsafe fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    core::arch::asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack));
    (hi as u64) << 32 | lo as u64
}

pub unsafe fn wrmsr(msr: u32, v: u64) {
    core::arch::asm!("wrmsr", in("ecx") msr, in("eax") v as u32, in("edx") (v >> 32) as u32, options(nostack));
}

/// Makes page table entries with only the write-through bit mean "write
/// combining" (PAT entry 1; no page uses it before). False if this CPU has
/// no PAT.
pub fn write_combining() -> bool {
    const PAT: u32 = 0x277;
    if core::arch::x86_64::__cpuid(1).edx & 1 << 16 == 0 {
        return false;
    }
    // SAFETY: the other entries as at power on; the same tables again, so
    // that no page keeps its old type.
    unsafe {
        wrmsr(PAT, 0x0007_0406_0007_0106);
        load_cr3(cr3());
    }
    true
}

/// Where FS points (programs keep their thread data there).
pub const FS_BASE: u32 = 0xC000_0100;
pub const GS_BASE: u32 = 0xC000_0101;
/// The cycle counter.
pub const TSC: u32 = 0x10;
