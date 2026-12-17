; Puts a value in an SSE register, sleeps while other programs run, then
; checks it: each program has SSE registers of its own.
%include "jx.inc"
start:
    mov rax, 0x1122334455667788
    movq xmm5, rax
    mov edi, 2000
    sys 10          ; sleep(2000)
    movq rax, xmm5
    mov rbx, 0x1122334455667788
    cmp rax, rbx
    jne bad
    print good
    xor edi, edi
    sys 2
bad:
    print lost
    mov edi, 1
    sys 2
good: db "xmm kept", 10
good_len equ $ - good
lost: db "xmm lost", 10
lost_len equ $ - lost
image_end:
