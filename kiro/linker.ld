ENTRY(_start)
SECTIONS {
    /* kiro lives at 32 MiB, where jiro-boot puts it: 16 MiB at most of
       code and data (tools/build.sh), and 8 MiB of zeros. Lower, UEFI
       firmware has memory it never gives back: QEMU's from 8 to 9 MiB,
       and to 26 MiB when it was built for Secure Boot. The frame
       allocator gives out what is around kiro. The boot info is at 0x5000,
       the first page tables at 0x80000, and the first stack runs down from
       0x80000. */
    . = 0x2000000;
    .text : { KEEP(*(.text.start)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    __image_end = .;
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    /* KIRO_BSS_MAX in boot/efi/src/lib.rs. */
    ASSERT(__bss_end - __image_end <= 0x800000, "kiro has more than 8 MiB of zeroed data")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
