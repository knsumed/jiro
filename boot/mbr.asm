; The boot sector of arcane.iso written to a USB stick, for a BIOS: reads
; boot/iso.asm's 5 KiB (from sector 104, CD sector 26) to 0x7C00.
bits 16
org 0x600
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, 0x7C00
    mov si, 0x7C00
    mov di, 0x600
    mov cx, 256
    cld
    rep movsw
    jmp 0x0000:moved
moved:
    sti
    mov si, dap
    mov ah, 0x42
    int 0x13
    jc error
    jmp 0x0000:0x7C00
error:
    mov ax, 0x0E45              ; "E"
    int 0x10
halt:
    cli
    hlt
    jmp halt
align 4
dap: db 16, 0
     dw 12, 0x7C00, 0x0000
     dq 26 * 4
times 440 - ($ - $$) db 0
