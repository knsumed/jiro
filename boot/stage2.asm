; jiro-boot stage 2 — loaded at 0x8000.
; Enables A20, builds page tables (identity map of the first 1 GiB with
; 2 MiB pages), switches to 64-bit long mode and jumps to kiro at 0x10000.
bits 16
org 0x8000

PML4 equ 0x80000
PDPT equ 0x81000
PD   equ 0x82000
KIRO equ 0x10000
STACK_TOP equ 0x98000
BOOT_INFO equ 0x5000

stage2:
    mov si, msg
.print:
    lodsb
    test al, al
    jz .printed
    mov ah, 0x0E
    int 0x10
    jmp .print
.printed:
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

    ; A20 through the fast gate (port 0x92).
    in al, 0x92
    or al, 2
    and al, 0xFE
    out 0x92, al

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

msg: db "jiro-boot", 13, 10, 0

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
