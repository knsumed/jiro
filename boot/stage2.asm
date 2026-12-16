; jiro-boot stage 2 — loaded at 0x8000 by stage 1, with dl = the boot drive.
; Enables A20, loads kiro (KIRO_SECTORS sectors from LBA 5) to 1 MiB, reads
; the memory map, builds page tables (identity map of the first 1 GiB with
; 2 MiB pages), switches to 64-bit long mode and jumps to kiro.
;
; The BIOS reads only below 1 MiB, so kiro comes 32 KiB at a time into a
; buffer at 0x10000 and is copied up in "unreal mode": real mode with FS
; keeping the 4 GiB limit of a protected-mode segment.
bits 16
org 0x8000

PML4 equ 0x80000
PDPT equ 0x81000
PD   equ 0x82000
KIRO equ 0x100000
STACK_TOP equ 0x80000
BOOT_INFO equ 0x5000
BUFFER_SEG equ 0x1000
CHUNK equ 64                    ; sectors per read: 32 KiB
%ifndef KIRO_SECTORS            ; given by tools/build.sh, a multiple of CHUNK
%define KIRO_SECTORS 6144
%endif

stage2:
    mov [boot_drive], dl
    mov si, msg
.print:
    lodsb
    test al, al
    jz .printed
    mov ah, 0x0E
    int 0x10
    jmp .print
.printed:
    ; A20 before any use of high memory: first by asking the BIOS, which
    ; knows its own machine, then through the fast gate (port 0x92) for
    ; the BIOSes that do not answer.
    mov ax, 0x2401
    int 0x15
    in al, 0x92
    or al, 2
    and al, 0xFE
    out 0x92, al

    ; kiro, CHUNK sectors at a time, copied from the buffer to 1 MiB up.
    mov edi, KIRO
    mov word [left], KIRO_SECTORS
.load:
    mov si, dap_kiro
    mov ah, 0x42
    mov dl, [boot_drive]
    push edi
    int 0x13
    pop edi
    jc disk_error
    call unreal
    mov esi, BUFFER_SEG * 16
    mov ecx, CHUNK * 512 / 4
.copy:
    mov eax, [fs:esi]
    mov [fs:edi], eax
    add esi, 4
    add edi, 4
    dec ecx
    jnz .copy
    add dword [dap_kiro + 8], CHUNK
    sub word [left], CHUNK
    ja .load

    ; BIOS memory map (E820) -> boot info at 0x5000 for kiro:
    ; [0] magic "JIRO", [4] entry count, [8] entries of 24 bytes (max 64).
    mov dword [BOOT_INFO], 0x4A49524F
    mov dword [BOOT_INFO + 4], 0
    mov dword [BOOT_INFO + 0x800], 0 ; no UEFI block (see kiro/src/bootinfo.rs)
    mov di, BOOT_INFO + 8
    xor ebx, ebx
.e820:
    mov eax, 0xE820
    mov edx, 0x534D4150         ; "SMAP"
    mov ecx, 24
    mov dword [es:di + 20], 1   ; default attrs: entry valid
    int 0x15
    jc .e820_done
    cmp eax, 0x534D4150
    jne .e820_done
    inc dword [BOOT_INFO + 4]
    add di, 24
    cmp dword [BOOT_INFO + 4], 64
    jae .e820_done
    test ebx, ebx
    jnz .e820
.e820_done:
    cli

    ; Zero 3 pages of page tables at 0x80000 (segment 0x8000).
    mov ax, 0x8000
    mov es, ax
    xor di, di
    xor eax, eax
    mov cx, 3 * 4096 / 4
    rep stosd

    ; PML4[0] -> PDPT, PDPT[0] -> PD (present + writable).
    mov dword [es:0x0000], PDPT | 3
    mov dword [es:0x1000], PD | 3
    ; PD[i] -> i * 2 MiB (present + writable + huge).
    mov di, 0x2000
    mov eax, 0x83
    mov cx, 512
.pd:
    mov dword [es:di], eax
    mov dword [es:di + 4], 0
    add eax, 0x200000
    add di, 8
    loop .pd
    xor ax, ax
    mov es, ax

    lgdt [gdt_ptr]

    ; PAE on.
    mov eax, cr4
    or eax, 1 << 5
    mov cr4, eax
    ; Page tables.
    mov eax, PML4
    mov cr3, eax
    ; EFER.LME on.
    mov ecx, 0xC0000080
    rdmsr
    or eax, 1 << 8
    wrmsr
    ; Paging + protection on: enters long mode (compatibility mode).
    mov eax, cr0
    or eax, (1 << 31) | 1
    mov cr0, eax

    jmp 0x08:long_mode

bits 64
long_mode:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov rsp, STACK_TOP
    mov rdi, BOOT_INFO          ; first argument of kiro's _start
    mov rax, KIRO
    jmp rax

bits 16
; FS gets a 4 GiB limit: into protected mode, load it, and back.
unreal:
    cli
    lgdt [gdt_ptr]
    mov eax, cr0
    or al, 1
    mov cr0, eax
    jmp short .pm
.pm:
    mov bx, 0x10
    mov fs, bx
    and al, 0xFE
    mov cr0, eax
    xor bx, bx
    mov fs, bx
    sti
    ret

disk_error:
    mov ah, 0x0E
    mov al, 'E'
    int 0x10
.halt:
    cli
    hlt
    jmp .halt

msg: db "jiro-boot", 13, 10, 0
boot_drive: db 0
left: dw 0

align 4
; size, 0, sectors, offset, segment, lba (qword)
dap_kiro: db 16, 0
          dw CHUNK, 0x0000, BUFFER_SEG
          dq 5

align 8
gdt:
    dq 0                       ; null
    dq 0x00AF9A000000FFFF      ; 0x08: 64-bit code
    dq 0x00CF92000000FFFF      ; 0x10: data
gdt_end:
gdt_ptr:
    dw gdt_end - gdt - 1
    dd gdt

times 2048 - ($ - $$) db 0
