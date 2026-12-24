ENTRY(_start)
SECTIONS {
    /* jinxed lives in [1 MiB, 5 MiB): the frame allocator starts above it
       (FRAME_FLOOR in src/main.rs), and arcane-boot loads it at 1 MiB. The
       boot info is at 0x5000, the first page tables at 0x80000, and the
       first stack runs down from 0x80000. */
    . = 0x100000;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    ASSERT(__bss_end <= 0x500000, "jinxed reaches 5 MiB")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
