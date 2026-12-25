//! What every way into jinxed does first with what the program had: pieces of
//! the stubs in `syscall64`, `user`, `irq` and `idt`.

/// The program's direction flag off (memcpy uses `rep movs`), and its AC,
/// which would leave programs' memory open to jinxed all along (SMAP).
/// By the flags and not `clac`: older CPUs have it too. `syscall` clears both by
/// itself (FMASK).
macro_rules! clean_flags {
    () => {
        "pushfq\n and dword ptr [rsp], 0xFFFBFBFF\n popfq"
    };
}

/// Nothing of the program's in the registers, once they are saved: what jinxed
/// runs ahead of itself, by a wrong guess, has none of its values to look up
/// (Spectre). r8 to r15:
macro_rules! clean_high {
    () => {
        "xor r8d, r8d\n xor r9d, r9d\n xor r10d, r10d\n xor r11d, r11d\n xor r12d, r12d\n xor r13d, r13d\n xor r14d, r14d\n xor r15d, r15d"
    };
}

/// And the others, but for rdi and rsp.
macro_rules! clean_low {
    () => {
        "xor eax, eax\n xor ebx, ebx\n xor ecx, ecx\n xor edx, edx\n xor esi, esi\n xor ebp, ebp"
    };
}
