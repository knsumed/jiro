; Puts known values in registers, makes a syscall, and checks that they come
; back unchanged: jinxed must not leave its own values in them.
%include "jx.inc"
start:
    mov rcx, 0x1111
    mov rdx, 0x2222
    mov rsi, 0x3333
    mov r8, 0x4444
    mov r9, 0x5555
    mov r10, 0x6666
    mov r11, 0x7777
    mov rbx, 0x8888
    mov rdi, 7
    sys 3           ; print_int(7)
    cmp rcx, 0x1111
    jne bad
    cmp rdx, 0x2222
    jne bad
    cmp rsi, 0x3333
    jne bad
    cmp r8, 0x4444
    jne bad
    cmp r9, 0x5555
    jne bad
    cmp r10, 0x6666
    jne bad
    cmp r11, 0x7777
    jne bad
    cmp rbx, 0x8888
    jne bad
    print good
    xor edi, edi
    sys 2
bad:
    print leak
    mov edi, 1
    sys 2
good: db 10, "registers kept", 10
good_len equ $ - good
leak: db 10, "registers changed", 10
leak_len equ $ - leak
image_end:
