; arcane-boot stage 1 — the 512-byte boot sector.
; Loads stage 2 (LBA 1-4) to 0x8000 and jumps to it with dl = the boot
; drive; stage 2 loads jinxed. On a disk error prints "E" and halts.
bits 16
org 0x7C00

start:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, 0x7C00
    sti
    mov [boot_drive], dl

    mov si, dap_stage2
    mov ah, 0x42
    int 0x13
    jc disk_error

    mov dl, [boot_drive]
    jmp 0x0000:0x8000

disk_error:
    mov ah, 0x0E
    mov al, 'E'
    int 0x10
.halt:
    cli
    hlt
    jmp .halt

boot_drive: db 0

align 4
; size, 0, sectors, offset, segment, lba (qword)
dap_stage2: db 16, 0
            dw 4, 0x8000, 0x0000
            dq 1

times 510 - ($ - $$) db 0
dw 0xAA55
