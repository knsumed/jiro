; Runs a Linux program apart, as anyone may, but not as the one that answers
; for the desktop to it: arcane's own programs do that, and see the screen.
%include "jx.inc"
start:
    lea rdi, [rel serves]
    sys 39
    cmp rax, -1
    jne bad
    lea rdi, [rel plain]
    sys 39
    cmp rax, -1
    je bad
    print good
    xor edi, edi
    sys 2
bad:
    print wrong
    mov edi, 1
    sys 2
good: db "apart: only without the desktop", 10
good_len equ $ - good
wrong: db "apart: wrong", 10
wrong_len equ $ - wrong
%define ROOT "/arcane/flat/runtime/org.jiro.Platform/25.08/000000000000/files"
serves: dq serves_end - $ - 8
    db "root", 9, ROOT, 10, "bus", 10, "run", 9, "/bin/upper", 10, "arg", 9, "/none", 10
serves_end:
plain: dq plain_end - $ - 8
    db "root", 9, ROOT, 10, "run", 9, "/bin/upper", 10, "arg", 9, "/none", 10
plain_end:
image_end:
