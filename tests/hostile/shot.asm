; Asks for a picture of the screen with no window of its own: only for the
; program the user is in.
%include "jx.inc"
start:
    lea rdi, [rel value]
    sys 55
    cmp rax, -1
    jne bad
    print good
    xor edi, edi
    sys 2
bad:
    print leak
    mov edi, 1
    sys 2
good: db "no picture for it", 10
good_len equ $ - good
leak: db "it has a picture", 10
leak_len equ $ - leak
value: dq 64
    times 64 db 0
image_end:
