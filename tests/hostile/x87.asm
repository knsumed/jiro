; Puts a number in the x87 registers, sleeps while another program starts
; (and resets the x87 unit for itself), then checks the number is still there:
; each program has x87 registers of its own.
%include "jx.inc"
start:
    push 12345
    fild qword [rsp]
    mov edi, 2000
    sys 10          ; sleep(2000)
    fistp qword [rsp]
    pop rax
    cmp rax, 12345
    jne bad
    print good
    xor edi, edi
    sys 2
bad:
    print lost
    mov edi, 1
    sys 2
good: db "x87 kept", 10
good_len equ $ - good
lost: db "x87 lost", 10
lost_len equ $ - lost
image_end:
