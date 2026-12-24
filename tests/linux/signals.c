// Signals a program catches when it faults, as Firefox's JavaScript engine
// uses them (WebAssembly traps on ud2, guard pages): SIGILL and SIGSEGV
// handlers that change the registers and go on, the FPU state kept, an
// alternate stack, siglongjmp out of a handler, the signal mask, and what
// is not caught (default, blocked, SA_RESETHAND, a forged rt_sigreturn).
// Prints "signals: ok" if all is well; works the same on Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <ucontext.h>
#include <unistd.h>

static int bad;
static void fail(const char *what) {
    printf("signals: %s failed (errno %d)\n", what, errno);
    bad = 1;
}

static volatile int ills;
static volatile uintptr_t ill_addr, ill_rip;
static volatile int ill_masked, usr1_masked;

static void on_ill(int sig, siginfo_t *info, void *p) {
    ucontext_t *uc = p;
    ills++;
    ill_addr = (uintptr_t)info->si_addr;
    ill_rip = uc->uc_mcontext.gregs[REG_RIP];
    sigset_t now;
    sigprocmask(SIG_SETMASK, 0, &now);
    ill_masked = sigismember(&now, SIGILL);
    usr1_masked = sigismember(&now, SIGUSR1);
    // Use the FPU here: the program's own values must come back.
    __asm__ volatile("pcmpeqd %%xmm5, %%xmm5" ::: "xmm5");
    if (sig == SIGILL && info->si_signo == SIGILL) uc->uc_mcontext.gregs[REG_RIP] += 2; // over ud2
}

// ud2 with known values in rbx and xmm5; true if both came back.
static int trap(void) {
    uint64_t rbx = 0x1234567890abcdefULL, x = 0x0102030405060708ULL, rbx2, x2;
    __asm__ volatile(
        "movq %[x], %%xmm5\n"
        "mov %[b], %%rbx\n"
        "ud2\n"
        "mov %%rbx, %[b2]\n"
        "movq %%xmm5, %[x2]\n"
        : [b2] "=r"(rbx2), [x2] "=r"(x2)
        : [b] "r"(rbx), [x] "r"(x)
        : "rbx", "xmm5", "memory");
    return rbx2 == rbx && x2 == x;
}

static char *guard;
static volatile uintptr_t segv_addr;
static volatile int segv_code;

static void on_segv(int sig, siginfo_t *info, void *p) {
    (void)sig;
    (void)p;
    segv_addr = (uintptr_t)info->si_addr;
    segv_code = info->si_code;
    // Let the access through and go back to it.
    mprotect(guard, 4096, PROT_READ | PROT_WRITE);
}

static sigjmp_buf escape;
static char *alt;
static volatile int on_alt;

static void on_segv_jump(int sig, siginfo_t *info, void *p) {
    (void)sig;
    (void)p;
    char here;
    on_alt = &here >= alt && &here < alt + 65536;
    segv_addr = (uintptr_t)info->si_addr;
    segv_code = info->si_code;
    siglongjmp(escape, 1);
}

static void catch(int sig, void (*f)(int, siginfo_t *, void *), int flags) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = f;
    sa.sa_flags = SA_SIGINFO | flags;
    sigemptyset(&sa.sa_mask);
    sigaddset(&sa.sa_mask, SIGUSR1);
    if (sigaction(sig, &sa, 0) != 0) fail("sigaction");
}

// Runs `f` in a child; returns the signal that ended it (0: exited).
static int child(void (*f)(void)) {
    fflush(stdout);
    pid_t p = fork();
    if (p == 0) {
        f();
        _exit(0);
    }
    int st = 0;
    if (p < 0 || waitpid(p, &st, 0) != p) return -1;
    return WIFSIGNALED(st) ? WTERMSIG(st) : 0;
}

static void ud2(void) { __asm__ volatile("ud2"); }

static void blocked(void) {
    catch(SIGILL, on_ill, 0);
    sigset_t s;
    sigemptyset(&s);
    sigaddset(&s, SIGILL);
    sigprocmask(SIG_BLOCK, &s, 0);
    ud2();
}

static void once(void) {
    catch(SIGILL, on_ill, SA_RESETHAND);
    ud2(); // caught, then the default again
    if (ills != 1) _exit(3);
    ud2();
}

// Linux's user code and stack segments (jinxed keeps the program's own,
// whatever the frame says).
#define CSGSFS (0x33ULL | 0x2bULL << 48)

static void forged(void) {
    // An rt_sigreturn frame whose rip is a kernel address.
    static uint64_t frame[128];
    memset(frame, 0, sizeof frame);
    frame[(40 + 16 * 8) / 8] = 0xffff800000001000ULL; // rip
    frame[(40 + 15 * 8) / 8] = (uint64_t)&frame[64];   // rsp
    frame[(40 + 18 * 8) / 8] = CSGSFS;
    __asm__ volatile("mov %0, %%rsp\n mov $15, %%eax\n syscall" ::"r"(frame) : "memory");
}

// Where forged_flags goes on: port I/O works only with IOPL 3.
static void __attribute__((noreturn)) port(void) {
    __asm__ volatile("inb $0x80, %%al" ::: "al");
    _exit(0);
}

static void forged_flags(void) {
    // A frame asking for IOPL 3 and interrupts off: the program goes on
    // without them (the `in` instruction then faults).
    static uint64_t frame[128];
    static uint64_t stack[64] __attribute__((aligned(16)));
    memset(frame, 0, sizeof frame);
    frame[(40 + 17 * 8) / 8] = 0x3000;             // eflags
    frame[(40 + 16 * 8) / 8] = (uint64_t)port;     // rip
    frame[(40 + 15 * 8) / 8] = (uint64_t)&stack[59]; // rsp, as after a call
    frame[(40 + 18 * 8) / 8] = CSGSFS;
    __asm__ volatile("mov %0, %%rsp\n mov $15, %%eax\n syscall" ::"r"(frame) : "memory");
}

static void bad_handler(void) {
    // A handler at a kernel address: the program ends, the system stays.
    uint64_t k[4] = {0x8000000000000000ULL, SA_SIGINFO | 0x04000000, (uint64_t)port, 0};
    syscall(SYS_rt_sigaction, SIGILL, k, 0, 8);
    ud2();
}

static void wild_rsp(void) {
    // A fault with rsp at an address the program has no page at.
    __asm__ volatile("mov $0x300000000000, %rsp\n ud2");
}

static void kernel_rsp(void) {
    // A fault with rsp in the kernel's memory: nothing of it may show.
    __asm__ volatile("mov $0x200000, %rsp\n ud2");
}

int main(void) {
    setvbuf(stdout, 0, _IONBF, 0);
    // A handler that moves rip on, with the registers and FPU kept.
    catch(SIGILL, on_ill, 0);
    if (!trap()) fail("registers after the handler");
    if (ills != 1) fail("SIGILL handler");
    if (ill_addr != ill_rip || ill_addr == 0) fail("SIGILL address");
    if (!ill_masked || !usr1_masked) fail("mask in the handler");
    sigset_t now;
    sigprocmask(SIG_SETMASK, 0, &now);
    if (sigismember(&now, SIGILL) || sigismember(&now, SIGUSR1)) fail("mask after the handler");
    for (int i = 0; i < 100; i++) trap();
    if (ills != 101) fail("many SIGILLs");

    // A guard page the handler opens.
    guard = mmap(0, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (guard == MAP_FAILED) fail("mmap");
    catch(SIGSEGV, on_segv, 0);
    *(volatile int *)(guard + 8) = 42;
    if (*(volatile int *)(guard + 8) != 42) fail("write after SIGSEGV");
    if (segv_addr != (uintptr_t)guard + 8 || segv_code != SEGV_ACCERR) fail("SIGSEGV info");

    // An alternate stack, and siglongjmp out of the handler.
    alt = malloc(65536);
    stack_t ss = {.ss_sp = alt, .ss_size = 65536, .ss_flags = 0}, old;
    if (sigaltstack(&ss, 0) != 0) fail("sigaltstack");
    catch(SIGSEGV, on_segv_jump, SA_ONSTACK);
    char *gone = mmap(0, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    munmap(gone, 4096);
    if (sigsetjmp(escape, 1) == 0) {
        (void)*(volatile char *)gone;
        fail("reading an unmapped page");
    }
    if (!on_alt) fail("handler on the alternate stack");
    if (segv_addr != (uintptr_t)gone || segv_code != SEGV_MAPERR) {
        printf("signals: got %#lx code %d, want %p\n", (unsigned long)segv_addr, segv_code, (void *)gone);
        fail("SIGSEGV unmapped info");
    }
    sigprocmask(SIG_SETMASK, 0, &now);
    if (sigismember(&now, SIGSEGV)) fail("mask after siglongjmp");
    if (sigaltstack(0, &old) != 0 || old.ss_sp != alt || old.ss_flags != 0) fail("sigaltstack old");
    stack_t tiny = {.ss_sp = alt, .ss_size = 100};
    if (sigaltstack(&tiny, 0) == 0 || errno != ENOMEM) fail("sigaltstack too small");

    // What sigaction refuses, and what it gives back.
    struct sigaction sa, prev;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = SIG_IGN;
    if (sigaction(SIGKILL, &sa, 0) == 0 || errno != EINVAL) fail("sigaction SIGKILL");
    if (syscall(SYS_rt_sigaction, 65, 0, &prev, 8) == 0 || errno != EINVAL) fail("sigaction 65");
    if (syscall(SYS_rt_sigaction, SIGILL, 0, &prev, 4) == 0 || errno != EINVAL) fail("sigaction size");
    if (sigaction(SIGILL, 0, &prev) != 0 || prev.sa_sigaction != on_ill) fail("sigaction old");

    // Not caught: the default ends the program, so does a blocked fault.
    signal(SIGILL, SIG_DFL);
    signal(SIGSEGV, SIG_DFL);
    if (child(ud2) != SIGILL) fail("default SIGILL");
    if (child(blocked) != SIGILL) fail("blocked SIGILL");
    ills = 0;
    if (child(once) != SIGILL) fail("SA_RESETHAND");
    if (child(forged) != SIGSEGV) fail("forged rt_sigreturn");
    if (child(forged_flags) != SIGSEGV) fail("forged eflags");
    if (child(bad_handler) <= 0) fail("kernel handler");
    if (child(wild_rsp) <= 0) fail("wild rsp");
    if (child(kernel_rsp) <= 0) fail("kernel rsp");

    if (!bad) printf("signals: ok\n");
    return bad;
}
