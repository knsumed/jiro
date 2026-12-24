; Sets the direction flag, then calls the kernel and exits with it still set.
; jinxed must clear it on every entry (it copies with rep movs).
%include "jx.inc"
start:
    std
    print msg
    print msg
    xor edi, edi
    sys 2           ; exit(0) with DF = 1
msg: db "flags ok", 10
msg_len equ $ - msg
image_end:
