; A .jx v1 header for a hand-written program; the image loads at 0x40000000.
bits 64
org 0x40000000 - 32
header:
    db 'J', 'X', 1, 0
    dd start - image        ; entry
    dd image_end - image    ; image size
    dd 0                    ; zero size
    dd 0                    ; stack size (default)
%ifdef CODE
    dd CODE                 ; code: whole pages, run and read only
%endif
    times 32 - ($ - header) db 0
image:
%macro sys 1
    mov eax, %1
    int 0x4A
%endmacro
%macro print 1
    lea rdi, [rel %1]
    mov rsi, %1_len
    sys 1
%endmacro
