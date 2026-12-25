; Does what its pages forbid (docs/security.md), one thing a program: assembled
; with TRY = 1: runs its stack; 2: runs its data; 3: writes its code;
; 4: runs its heap; 5: a page that is jinxed's.
; First, jinxed must not write its code for it either.
%define CODE 4096
%include "jx.inc"
start:
    lea rdi, [rel room]
    sys 57              ; random(bytes among the code)
    test rax, rax
    jns bad
    lea rdi, [rel room]
    sys 60              ; machine(bytes among the code)
    test rax, rax
    js kept
bad:
    print through
    sys 2
kept:
    print tries
%if TRY = 1
    mov dword [rsp - 64], 0x90C3    ; ret
    lea rax, [rsp - 64]
    call rax
%elif TRY = 2
    call data
%elif TRY = 3
    mov byte [rel tries], 0
%elif TRY = 4
    mov rdi, 4096
    sys 4               ; alloc(4096)
    mov byte [rax], 0xC3
    call rax
%elif TRY = 5
    mov rax, 0x4000000  ; its first page
    call rax
%endif
    print through
    xor edi, edi
    sys 2
tries: db "protect: tries ", '0' + TRY, 10
tries_len equ $ - tries
room: dq 1024
    times 1024 db 0xCC
through: db "protect: went through", 10
through_len equ $ - through
    times 4096 - ($ - image) db 0xCC
data: ret
    times 15 db 0
image_end:
