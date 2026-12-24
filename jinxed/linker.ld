ENTRY(_start)
SECTIONS {
    /* jinxed lives in [1 MiB, 4 MiB), where arcane-boot loads it, and its zeroed
       data (_start clears it) from 64 MiB, below the frames of the frame
       allocator: what is between is left to programs (WINDOW in
       src/memory/mod.rs). The boot info is at 0x5000, the first page tables
       at 0x80000, and the first stack runs down from 0x80000. */
    . = 0x100000;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    ASSERT(. <= 0x400000, "jinxed reaches 4 MiB")
    . = 0x4000000;
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    ASSERT(__bss_end <= 0x4400000, "jinxed reaches 68 MiB (BSS_END in boot/efi/src/lib.rs)")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
