; arcane-boot stage 2 — loaded at 0x8000 by stage 1, with dl = the boot drive.
; Shows kumi, the boot menu (80x25 text), then enables A20, reads the memory
; map, loads jinxed (JINXED_SECTORS sectors from LBA 5) to 64 MiB, builds page tables (identity map of the first 1 GiB with
; 2 MiB pages), switches to 64-bit long mode and jumps to jinxed.
;
; The BIOS reads only below 1 MiB, so jinxed comes 32 KiB at a time into a
; buffer at 0x10000 and is copied up in "unreal mode": real mode with FS
; keeping the 4 GiB limit of a protected-mode segment.
;
; With ISO defined it is the one of arcane.iso (boot/iso.asm): jinxed and the
; files, which go to memory too, are where the ISO says, on a CD or on a USB
; stick, and the screen is one of the VBE's.
bits 16
org 0x8000

PML4 equ 0x80000
PDPT equ 0x81000
PD   equ 0x82000
JINXED equ 0x4000000              ; jinxed/linker.ld
STACK_TOP equ 0x80000
BOOT_INFO equ 0x5000
BUFFER_SEG equ 0x1000
CHUNK equ 64                    ; sectors per read: 32 KiB
%ifndef JINXED_SECTORS            ; given by tools/build.sh, a multiple of CHUNK
%define JINXED_SECTORS 32768       ; 16 MiB, the most (the count is 16 bits)
%endif
JINXED_END equ JINXED + JINXED_SECTORS * 512 + 0x800000 ; its zeros: 8 MiB at most
%ifdef ISO
WHERE equ 0x7FF0                ; jinxed's CD sector and bytes, the files' too
FILES equ JINXED_END
EXTRA equ BOOT_INFO + 0x800     ; jinxed/src/bootinfo.rs
SCRATCH equ 0x9400              ; what the BIOS answers
MODES equ 0x9600
%endif
; kumi: the countdown (1 to 9 s) and the entry it boots. A settings page
; will change them; constants for now.
WAIT_SECONDS equ 5
DEFAULT_ENTRY equ 0
ENTRIES equ 6
REBOOT equ 5                    ; the last entry; the others are jinxed's options
KUMI equ BOOT_INFO + 0x840      ; "KUMI", option (jinxed/src/bootinfo.rs)
TICKS equ 0x46C                 ; the BIOS timer count, 18.2 a second

stage2:
    mov [boot_drive], dl
    call kumi
    mov si, msg
    call print
    ; A20 before any use of high memory: first by asking the BIOS, which
    ; knows its own machine, then through the fast gate (port 0x92) for
    ; the BIOSes that do not answer.
    mov ax, 0x2401
    int 0x15
    in al, 0x92
    or al, 2
    and al, 0xFE
    out 0x92, al

    ; BIOS memory map (E820) -> boot info at 0x5000 for jinxed:
    ; [0] magic "ARCANE", [4] entry count, [8] entries of 24 bytes (max 64).
    mov dword [BOOT_INFO], 0x4A49524F
    mov dword [BOOT_INFO + 4], 0
    mov dword [BOOT_INFO + 0x800], 0 ; no UEFI block (see jinxed/src/bootinfo.rs)
%ifdef ISO
    mov di, EXTRA
    mov cx, 32
    xor ax, ax
    rep stosw
%endif
    mov dword [KUMI], 0x494D554B
    movzx eax, byte [sel]
    mov [KUMI + 4], eax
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

    ; What is copied where there is no RAM is lost, and the jump to it with no
    ; word: one usable piece of the map must hold jinxed and its zeros.
    mov si, BOOT_INFO + 8
    mov cx, [BOOT_INFO + 4]
    jcxz .no_ram
.piece:
    cmp dword [si + 16], 1
    jne .next_piece
    cmp dword [si + 4], 0
    jne .next_piece
    mov eax, [si]
    cmp eax, JINXED
    ja .next_piece
    mov edx, [si + 12]
    add eax, [si + 8]
    adc edx, 0                  ; edx:eax, its end
    jc .next_piece
    jnz .load_jinxed
%ifdef ISO
    mov ebx, [WHERE + 12]
    add ebx, FILES + 4095
    and ebx, ~4095              ; the end of the files
    cmp eax, ebx
    jae .load_jinxed
%else
    cmp eax, JINXED_END
    jae .load_jinxed
%endif
.next_piece:
    add si, 24
    loop .piece
.no_ram:
    mov si, s_no_ram
    call print
    mov si, s_no_ram
    call serial
    jmp halt

.load_jinxed:
%ifdef ISO
    call files_piece
    mov edi, JINXED
    mov eax, [WHERE]
    mov ecx, [WHERE + 4]
    call load
    mov edi, FILES
    mov eax, [WHERE + 8]
    mov ecx, [WHERE + 12]
    call load
    call screen
%else
    ; jinxed, CHUNK sectors at a time, copied from the buffer to 64 MiB up.
    mov edi, JINXED
    mov word [left], JINXED_SECTORS
.load:
    mov si, dap_jinxed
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
    sti
    add dword [dap_jinxed + 8], CHUNK
    sub word [left], CHUNK
    ja .load
%endif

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
    mov rdi, BOOT_INFO          ; first argument of jinxed's _start
    mov rax, JINXED
    jmp rax

bits 16
%ifdef ISO
; The piece of memory at si, of the map, has jinxed and the files: what is after
; jinxed is told as the files' and as another piece.
files_piece:
    mov ebx, [si]
    add ebx, [si + 8]
    mov edx, [si + 12]
    adc edx, 0                  ; edx:ebx, its end
    mov eax, FILES
    sub eax, [si]
    mov [si + 8], eax
    mov dword [si + 12], 0
    mov ax, [BOOT_INFO + 4]
    cmp ax, 62                  ; (64 at most)
    jbe .room
    mov ax, 62
.room:
    imul di, ax, 24
    add di, BOOT_INFO + 8
    add ax, 2
    mov [BOOT_INFO + 4], ax
    mov eax, [WHERE + 12]
    add eax, 4095
    and eax, ~4095
    mov dword [di], FILES
    mov dword [di + 4], 0
    mov [di + 8], eax
    mov dword [di + 12], 0
    mov dword [di + 16], 0x4A   ; IMAGE (jinxed/src/memory/mod.rs)
    mov dword [di + 20], 1
    add eax, FILES
    mov [di + 24], eax
    mov dword [di + 28], 0
    sub ebx, eax
    sbb edx, 0
    mov [di + 32], ebx
    mov [di + 36], edx
    mov dword [di + 40], 1
    mov dword [di + 44], 1
    mov dword [EXTRA], 0x3258494A
    mov dword [EXTRA + 4], 2    ; files, no screen yet
    mov dword [EXTRA + 32], FILES
    mov eax, [WHERE + 12]
    mov [EXTRA + 40], eax
    ret

; ecx bytes from CD sector eax to edi. A stick has 4 sectors for each of a CD.
load:
    push eax
    push ecx
    push edi
    mov ah, 0x48
    mov dl, [boot_drive]
    mov si, SCRATCH
    mov word [si], 0x1E
    mov word [si + 0x18], 0
    int 0x13
    pop edi
    pop ecx
    pop eax
    mov word [step], CHUNK / 4
    cmp word [SCRATCH + 0x18], 512
    jne .cd
    shl eax, 2
    mov word [step], CHUNK
.cd:
    mov [dap_jinxed + 8], eax
.next:
    mov byte [tries], 3
.again:
    push ecx
    push edi
    mov ax, [step]              ; a BIOS writes there how many it read
    mov [dap_jinxed + 2], ax
    mov si, dap_jinxed
    mov ah, 0x42
    mov dl, [boot_drive]
    int 0x13
    pop edi
    pop ecx
    jnc .read
    dec byte [tries]
    jnz .again
    jmp disk_error
.read:
    push ecx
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
    sti
    pop ecx
    movzx eax, word [step]
    add [dap_jinxed + 8], eax
    sub ecx, CHUNK * 512
    ja .next
    ret

; The first of [sizes] that the VBE has with 32 bits a pixel, in one piece of
; memory. None: jinxed finds a screen itself, or stays in text.
screen:
    mov word [size], sizes
.size:
    mov di, SCRATCH
    mov dword [di], 0x32454256  ; "VBE2"
    mov ax, 0x4F00
    int 0x10
    cmp ax, 0x004F
    jne .none
    lfs bx, [SCRATCH + 14]      ; the list of modes
.mode:
    mov cx, [fs:bx]
    cmp cx, 0xFFFF
    je .smaller
    add bx, 2
    push bx
    push fs
    push cx
    mov di, MODES
    mov ax, 0x4F01
    int 0x10
    pop cx
    pop fs
    pop bx
    cmp ax, 0x004F
    jne .mode
    mov si, [size]
    mov al, [MODES]
    and al, 0x91                ; there, graphics, one piece
    cmp al, 0x91
    jne .mode
    cmp byte [MODES + 25], 32
    jne .mode
    mov eax, [si]
    cmp eax, [MODES + 18]
    jne .mode
    mov al, [MODES + 32]        ; where red is
    test al, al
    jz .good
    cmp al, 16
    jne .mode
.good:
    mov bx, cx
    or bx, 0x4000
    mov ax, 0x4F02
    int 0x10
    cmp ax, 0x004F
    jne .smaller
    mov eax, [MODES + 40]
    mov [EXTRA + 8], eax
    movzx eax, word [MODES + 18]
    mov [EXTRA + 16], eax
    movzx eax, word [MODES + 20]
    mov [EXTRA + 20], eax
    movzx eax, word [MODES + 16]
    shr eax, 2
    mov [EXTRA + 24], eax
    cmp byte [MODES + 32], 0
    sete byte [EXTRA + 28]
    or byte [EXTRA + 4], 1
    ret
.smaller:
    add word [size], 4
    cmp word [size], sizes_end
    jb .size
.none:
    ret
%endif

; FS gets a 4 GiB limit: into protected mode, load it, and back. No interrupts
; from then on: a BIOS's may take the limit away.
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
    ret

disk_error:
    mov ah, 0x0E
    mov al, 'E'
    int 0x10
halt:
    cli
    hlt
    jmp halt

; Writes si (ending in 0) on the screen.
print:
    lodsb
    test al, al
    jz .done
    mov ah, 0x0E
    int 0x10
    jmp print
.done:
    ret

; kumi, the boot menu (docs/mockups/kumi.html in 80x25 text): the entries,
; the chosen one in light red, a countdown that any key stops, Up, Down and
; Enter. Leaves the entry in [sel]; "reboot" does not come back. Tells
; COM1 what it shows and what was chosen.
kumi:
    mov si, s_menu
    call serial
    mov ah, 3                   ; keep the cursor's shape, then hide it
    xor bh, bh
    int 0x10
    mov [cursor], cx
    mov ah, 1
    mov cx, 0x2000
    int 0x10
    push es
    mov ax, 0xB800
    mov es, ax
    call clear
    mov di, (2 * 80 + 3) * 2
    mov ah, 0x0F
    mov si, s_kumi
    call put
    mov ah, 0x08
    call put                    ; s_version follows s_kumi
    mov di, (13 * 80 + 6) * 2
    call put                    ; s_keys
    mov di, (23 * 80 + 1) * 2
    mov ah, 0x0F
    call put                    ; "more "
    mov ah, 0x09
    call put                    ; "T"
    mov ah, 0x0C
    call put                    ; "o"
    mov ah, 0x0F
    call put                    ; " come"
    call draw_list
    call draw_count
.wait:
    mov ah, 1
    int 0x16
    jnz .key
    cmp byte [ticking], 0
    je .idle
    mov ax, [TICKS]
    cmp ax, [last_tick]
    je .idle
    mov [last_tick], ax
    inc byte [ticks]
    cmp byte [ticks], 18
    jb .idle
    mov byte [ticks], 0
    dec byte [seconds]
    jz .default
    call draw_count
.idle:
    hlt                         ; until the timer or a key
    jmp .wait
.key:
    xor ah, ah
    int 0x16
    cmp al, 13
    je .chosen
    mov byte [ticking], 0
    cmp ah, 0x48                ; Up
    jne .down
    dec byte [sel]
    jns .moved
    mov byte [sel], ENTRIES - 1
    jmp .moved
.down:
    cmp ah, 0x50                ; Down
    jne .stopped
    inc byte [sel]
    cmp byte [sel], ENTRIES
    jb .moved
    mov byte [sel], 0
.moved:
    call draw_list
.stopped:
    call draw_count
    jmp .wait
.default:
    mov byte [sel], DEFAULT_ENTRY
.chosen:
    mov si, s_boot
    call serial
    call entry
    call serial
    mov si, s_crlf
    call serial
    call clear
    pop es
    mov ah, 1
    mov cx, [cursor]
    int 0x10
    mov ah, 2
    xor bh, bh
    xor dx, dx
    int 0x10
    cmp byte [sel], REBOOT
    jne .done
    mov al, 0xFE                ; reset through the keyboard controller
    out 0x64, al
    jmp 0xFFFF:0x0000
.done:
    ret

; The entries, the chosen one in light red.
draw_list:
    xor bx, bx
.next:
    mov ax, bx
    add ax, 5
    imul di, ax, 80
    add di, 6
    shl di, 1
    mov ah, 0x07
    cmp bl, [sel]
    jne .put
    mov ah, 0x0C
.put:
    push bx
    shl bx, 1
    mov si, [entries + bx]
    pop bx
    call put
    inc bx
    cmp bx, ENTRIES
    jb .next
    ret

; "arcane boots in 5 s", or "countdown stopped".
draw_count:
    mov di, (12 * 80 + 6) * 2
    mov ax, 0x0720
    mov cx, 40
    rep stosw
    mov di, (12 * 80 + 6) * 2
    mov ah, 0x08
    mov si, s_stopped
    cmp byte [ticking], 0
    je put
    mov si, [entries + DEFAULT_ENTRY * 2]
    call put
    mov si, s_in
    call put
    mov al, [seconds]
    add al, '0'
    stosw
    mov si, s_s
    jmp put

; The name of entry [sel] in si.
entry:
    movzx bx, byte [sel]
    shl bx, 1
    mov si, [entries + bx]
    ret

; Writes si (ending in 0) at es:di in colour ah; si ends past the 0.
put:
    lodsb
    test al, al
    jz .done
    stosw
    jmp put
.done:
    ret

clear:
    xor di, di
    mov ax, 0x0720
    mov cx, 80 * 25
    rep stosw
    ret

; Writes si (ending in 0) to COM1.
serial:
    lodsb
    test al, al
    jz .done
    mov bl, al
    mov dx, 0x3FD
    mov cx, 0xFFFF
.ready:
    in al, dx
    test al, 0x20
    loopz .ready
    mov dx, 0x3F8
    mov al, bl
    out dx, al
    jmp serial
.done:
    ret

entries: dw e_arcane, e_text, e_safe, e_check, e_report, e_reboot
e_arcane: db "arcane", 0
e_text: db "arcane (text mode)", 0
e_safe: db "arcane (safe mode)", 0
e_check: db "check the disk", 0
e_report: db "hardware report", 0
e_reboot: db "reboot", 0
s_kumi: db "kumi", 0
s_version: db " ", 0xFA, " arcane-boot 0.1", 0
s_keys: db 0x18, " ", 0x19, " choose ", 0xFA, " enter boot", 0
s_sig: db "more ", 0, "T", 0, "o", 0, " come", 0
s_in: db " boots in ", 0
s_s: db " s", 0
s_stopped: db "countdown stopped", 0
s_menu: db "kumi: menu", 13, 10, 0
s_boot: db "kumi: ", 0
s_crlf: db 13, 10, 0
sel: db DEFAULT_ENTRY
seconds: db WAIT_SECONDS
ticking: db 1
ticks: db 0
last_tick: dw 0
cursor: dw 0

msg: db "arcane-boot", 13, 10, 0
%ifdef ISO
s_no_ram: db "not enough memory: arcane needs 256 MiB", 13, 10, 0
%else
s_no_ram: db "not enough memory: arcane needs 96 MiB", 13, 10, 0
%endif
boot_drive: db 0
left: dw 0
%ifdef ISO
step: dw 0
size: dw 0
tries: db 0
sizes: dw 1280, 800, 1280, 720, 1366, 768, 1280, 1024, 1024, 768, 800, 600
sizes_end:
%endif

align 4
; size, 0, sectors, offset, segment, lba (qword)
dap_jinxed: db 16, 0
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

%ifdef ISO
times 5120 - ($ - $$) db 0
%else
times 2048 - ($ - $$) db 0
%endif
