ENTRY(_start)
SECTIONS {
    /* jinxed lives at 64 MiB, where arcane-boot puts it: 16 MiB at most of
       code and data (tools/build.sh), and 8 MiB of zeros. Lower are the
       programs that can't be moved (WINDOW in src/memory/mod.rs), and UEFI
       firmware has memory it never gives back: QEMU's from 8 to 9 MiB,
       and to 26 MiB when it was built for Secure Boot. The frame
       allocator starts above jinxed. */
    . = 0x4000000;
    /* First a jump over the header (jmp +22), "JINXED", where it is linked, and
       "OWNSTACK": arcane-boot for UEFI (jinxed_head) starts no jinxed made for
       elsewhere, or that wants a stack from it. */
    .text : { SHORT(0x16EB) SHORT(0x494A) LONG(0x4445584E) QUAD(0x4000000) QUAD(0x4B434154534E574F) KEEP(*(.text.start))
        /* The drawing loops (src/gfx.rs): each of these is in one page, but
           the last, so that no loop runs over the end of one. */
        . = ALIGN(0x1000); *(.text.page_glass)
        . = ALIGN(0x1000); *(.text.page_spread)
        . = ALIGN(0x1000); *(.text.page_gfx)
        . = ALIGN(0x1000); *(.text.page_shadow)
        . = ALIGN(0x1000); *(.text.page_pane)
        *(.text .text.*) }
    /* Each on pages of its own: main.rs lets jinxed run the first, write only
       the last. */
    .rodata : ALIGN(0x1000) { __text_end = .; *(.rodata .rodata.*) }
    .data : ALIGN(0x1000) { __rodata_end = .; *(.data .data.*) }
    __image_end = .;
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    /* The boot stack, then jsh's, over a page left unmapped. */
    .stack (NOLOAD) : ALIGN(0x1000) {
        __stack_guard = .;
        . += 0x1000 + 0x80000;
        __stack_top = .;
    }
    /* JINXED_BSS_MAX in boot/efi/src/lib.rs. */
    ASSERT(__stack_top - __image_end <= 0x800000, "jinxed has more than 8 MiB of zeroed data")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
