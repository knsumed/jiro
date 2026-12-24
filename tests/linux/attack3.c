/* M21: what 32-bit support opened. Each attack must end only its own
   program (or fail), and leave arcane running. Prints "attack3: ok". The
   selectors are arcane's (Linux's differ): on Linux this test fails. MIT. */
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

/* Runs f in a child: did it end by itself (0) or was it ended (1)? */
static int ended(void (*f)(void)) {
    pid_t c = fork();
    if (c == 0) {
        f();
        _exit(0);
    }
    int st;
    waitpid(c, &st, 0);
    return !(WIFEXITED(st) && WEXITSTATUS(st) == 0);
}

/* The i386 gate, from a 64-bit program. */
static void int80(void) {
    __asm__ volatile("mov $20, %%eax; int $0x80" ::: "rax", "memory");
}

/* Compatibility mode by hand, then `syscall` there (jinxed's CSTAR). */
static void compat_syscall(void) {
    __asm__ volatile(
        "lea 1f(%%rip), %%rax\n"
        "pushq $0x3b\n"
        "pushq %%rax\n"
        "lretq\n"
        ".code32\n"
        "1: syscall\n"
        "ud2\n"
        ".code64\n" ::: "rax", "rcx", "r11", "memory");
}

/* The thread data selector with no thread data behind it. */
static void empty_tls(void) {
    __asm__ volatile("mov $0x43, %%eax; mov %%eax, %%gs" ::: "rax", "memory");
}

/* Selectors jinxed must load again after a switch: a data one in FS, the
   32-bit code one in GS. The child goes on and exits by itself. */
static void odd_selectors(void) {
    __asm__ volatile("mov $0x3b, %%eax; mov %%eax, %%gs" ::: "rax", "memory");
    for (int i = 0; i < 5; i++)
        usleep(20000);
    unsigned short gs;
    __asm__ volatile("mov %%gs, %0" : "=r"(gs));
    /* glibc and musl keep their thread data in FS: GS is free here. */
    _exit(gs == 0x3b ? 0 : 3);
}

int main(void) {
    int bad = 0;
    if (!ended(int80)) { printf("attack3: int 0x80 from 64-bit code went on\n"); bad = 1; }
    if (!ended(compat_syscall)) { printf("attack3: syscall from 32-bit code went on\n"); bad = 1; }
    if (!ended(empty_tls)) { printf("attack3: empty thread data loaded\n"); bad = 1; }
    if (ended(odd_selectors)) { printf("attack3: selectors lost\n"); bad = 1; }
    printf(bad ? "attack3: failed\n" : "attack3: ok\n");
    return bad;
}
