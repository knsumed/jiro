ENTRY(_start)
SECTIONS {
    . = 0x10000;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    /* Boot page tables live at 0x80000 and the stack top is 0x98000. */
    ASSERT(__bss_end <= 0x80000, "kiro .bss reaches 0x80000")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
