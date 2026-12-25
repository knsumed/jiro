/* An arcane program: one image at jx::BASE (0x4000_0000), code first, then
   read-only data, data and .bss (the zeroed bytes at the end). Nothing is
   relocated at load time: tools/make-jx.py copies the segments as they
   are and refuses anything dynamic. */
ENTRY(_start)

SECTIONS
{
    . = 0x40000000;
    .text : {
        KEEP(*(.text._start))
        *(.text .text.*)
    }
    /* The code's pages are run and never written: nothing else is on them. */
    .rodata : ALIGN(0x1000) {
        *(.rodata .rodata.*)
    }
    .data : ALIGN(16) {
        *(.data .data.*)
        *(.got .got.*)
    }
    .bss : ALIGN(16) {
        *(.bss .bss.*)
        *(COMMON)
    }
    /DISCARD/ : {
        *(.eh_frame .eh_frame_hdr .note .note.* .comment .interp .dynamic .dynsym .dynstr .hash .gnu.hash)
    }
}
