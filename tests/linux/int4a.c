/* A Linux program that calls jinxed the way arcane programs do (int 0x4A).
   jinxed must end it: arcane's calls are for arcane programs. MIT. */
#include <stdio.h>

int main(void) {
    printf("int4a: calling int 0x4a\n");
    fflush(stdout);
    long rax = 1;
    __asm__ volatile("int $0x4a" : "+a"(rax) : "D"(0), "S"(0) : "rcx", "r11", "memory");
    printf("int4a: jinxed answered\n");
    return 0;
}
