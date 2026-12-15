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
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
