ENTRY(_start)
SECTIONS {
    /* jinxed lives at 64 MiB, where arcane-boot puts it: 16 MiB at most of
       code and data (tools/build.sh), and 8 MiB of zeros. Lower are the
       programs that can't be moved (WINDOW in src/memory/mod.rs), and UEFI
       firmware has memory it never gives back: QEMU's from 8 to 9 MiB,
       and to 26 MiB when it was built for Secure Boot. The frame
       allocator starts above jinxed. The boot info is at 0x5000,
       the first page tables at 0x80000, and the first stack runs down from
       0x80000. */
    . = 0x4000000;
    /* First a jump over the header (jmp +14), "JINXED" and where it is linked:
       arcane-boot for UEFI (jinxed_head) starts no jinxed made for elsewhere. */
    .text : { SHORT(0x0EEB) SHORT(0x494A) LONG(0x4445584E) QUAD(0x4000000) KEEP(*(.text.start)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    __image_end = .;
    .bss : {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        __bss_end = .;
    }
    /* JINXED_BSS_MAX in boot/efi/src/lib.rs. */
    ASSERT(__bss_end - __image_end <= 0x800000, "jinxed has more than 8 MiB of zeroed data")
    /DISCARD/ : { *(.eh_frame*) *(.comment) }
}
