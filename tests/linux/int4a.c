/* A Linux program that calls kiro the way jiro programs do (int 0x4A).
   kiro must end it: jiro's calls are for jiro programs. MIT. */
#include <stdio.h>

int main(void) {
    printf("int4a: calling int 0x4a\n");
    fflush(stdout);
    long rax = 1;
    __asm__ volatile("int $0x4a" : "+a"(rax) : "D"(0), "S"(0) : "rcx", "r11", "memory");
    printf("int4a: kiro answered\n");
    return 0;
}
