; An arcane program that uses Linux's `syscall` instruction (write to fd 1,
; then exit 0). jinxed must end it: Linux calls are for Linux programs.
%include "jx.inc"
start:
    mov eax, 1
    mov edi, 1
    lea rsi, [rel said]
    mov edx, said_len
    syscall
    mov eax, 60
    xor edi, edi
    syscall
    print after
    xor edi, edi
    sys 2
said: db "lxcall: jinxed answered a Linux call", 10
said_len equ $ - said
after: db "lxcall: still running", 10
after_len equ $ - after
image_end:
