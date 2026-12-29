; What starts arcane.iso on a BIOS: from a CD, which the BIOS reads to 0x7C00
; as a whole (El Torito, no emulation), or from a USB stick, where boot/mbr.asm
; does the same. Stage 2 lies 1 KiB in, at its usual 0x8000.
bits 16
org 0x7C00
    jmp 0x0000:start
start:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, 0x7C00
    sti
    cld
    jmp 0x0000:0x8000
; Where jinxed and the files are (tools/make-iso.py): CD sector and bytes.
times 0x3F0 - ($ - $$) db 0
    dd 0, 0, 0, 0
incbin "build/stage2-iso.bin"
