; jiro-boot stage 1 — the 512-byte boot sector.
; Loads stage 2 (LBA 1-4) to 0x8000 and kiro (LBA 5-772, 384 KiB) to 0x10000,
; then jumps to stage 2. On a disk error prints "E" and halts.
bits 16
org 0x7C00

KIRO_READS equ 12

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
    call read
    ; kiro: 12 reads of 64 sectors (32 KiB), from segment 0x1000 up.
    mov cx, KIRO_READS
.kiro:
    push cx
    mov si, dap_kiro
    call read
    add word [dap_kiro + 6], 0x800
    add dword [dap_kiro + 8], 64
    pop cx
    loop .kiro

    mov dl, [boot_drive]
    jmp 0x0000:0x8000

; si = disk address packet
read:
    mov ah, 0x42
    mov dl, [boot_drive]
    int 0x13
    jc disk_error
    ret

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
dap_kiro:   db 16, 0
            dw 64, 0x0000, 0x1000
            dq 5

times 510 - ($ - $$) db 0
dw 0xAA55
