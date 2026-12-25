// What the CPU protects, tried from a program (docs/security.md): memory that
// is not code is not run, code is not written, where things are can't be
// guessed, nothing tells where jinxed's tables are; and the AVX registers are
// the program's own, across other programs and signal handlers.
#define _GNU_SOURCE
#include <cpuid.h>
#include <immintrin.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/mman.h>
#include <sys/personality.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <ucontext.h>
#include <unistd.h>

static int bad;
static void check(int ok, const char *what) {
    if (!ok) printf("protect: wrong: %s\n", what), bad = 1;
}

static sigjmp_buf back;
static volatile int code;
static void *volatile where;
static void caught(int s, siginfo_t *i, void *u) {
    (void)u;
    code = s == SIGSEGV ? i->si_code : -s;
    where = i->si_addr;
    siglongjmp(back, 1);
}

// mov eax, 42; ret
static const unsigned char answer[] = {0xb8, 42, 0, 0, 0, 0xc3};
static unsigned char data[64] __attribute__((aligned(64))) = {0xb8, 42, 0, 0, 0, 0xc3};

// Runs what is at `p`: its answer, or minus the si_code of its SIGSEGV.
static int run(const void *p) {
    code = 0;
    if (sigsetjmp(back, 1)) return where == p ? -code : -1000;
    return ((int (*)(void))(uintptr_t)p)();
}

static int has_nx, has_xsave, has_avx, has_umip;
static uint64_t xcr0;

static uint64_t xgetbv(void) {
    uint32_t a, d;
    __asm__("xgetbv" : "=a"(a), "=d"(d) : "c"(0));
    return (uint64_t)d << 32 | a;
}

static void look(void) {
    unsigned a, b, c, d;
    __cpuid(0x80000001, a, b, c, d);
    has_nx = d >> 20 & 1;
    __cpuid(1, a, b, c, d);
    has_xsave = c >> 27 & 1;
    // (Not AMX, which a program has to ask for.)
    if (has_xsave) xcr0 = xgetbv() & ~0x60000ULL;
    has_avx = has_xsave && (c >> 28 & 1) && (xcr0 & 6) == 6;
    if (__get_cpuid_count(7, 0, &a, &b, &c, &d)) has_umip = c >> 2 & 1;
}

static void no_exec(void) {
    int no = has_nx ? -SEGV_ACCERR : 42;
    unsigned char stack[64];
    memcpy(stack, answer, sizeof answer);
    __asm__ volatile("" : : "r"(stack) : "memory");
    unsigned char *heap = malloc(64);
    memcpy(heap, answer, sizeof answer);
    check(run(data) == no, "its data was run");
    check(run(stack) == no, "its stack was run");
    check(run(heap) == no, "its heap was run");
    check(run(answer) == no, "its constants were run");
    // As a program that makes code does: written, then run, never both.
    unsigned char *jit = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(jit, answer, sizeof answer);
    check(run(jit) == no, "a mapping was run");
    check(!has_nx || run(jit + 4096) == no, "a page never touched was run");
    mprotect(jit, 4096, PROT_READ | PROT_EXEC);
    check(run(jit) == 42, "code it made does not run");
    if (sigsetjmp(back, 1) == 0) {
        *(volatile unsigned char *)jit = 0;
        check(0, "code was written");
    } else {
        check(code == SEGV_ACCERR && where == jit, "si_code of a write to code");
    }
    mprotect(jit, 4096, PROT_READ | PROT_WRITE);
    check(run(jit) == no, "it runs after its right went");
    // A child has the same rights, on pages it shares and on its own copies.
    if (fork() == 0) {
        bad = 0;
        check(run(jit) == no && run(data) == no, "a child ran data");
        data[8] = jit[8] = 1;
        check(run(jit) == no && run(data) == no, "a child ran its copy of data");
        _exit(bad);
    }
    int st;
    wait(&st);
    check(st == 0, "the child");
    // Moved, it keeps them too.
    jit = mremap(jit, 8192, 1 << 20, MREMAP_MAYMOVE);
    check(jit != MAP_FAILED && run(jit) == no, "a moved mapping was run");
    unsigned char *both = mmap(0, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(both, answer, sizeof answer);
    check(run(both) == 42, "what it asked to run and write");
    if (sigsetjmp(back, 1) == 0) {
        *(volatile unsigned char *)(uintptr_t)no_exec = 0xc3;
        check(0, "the program's code was written");
    }
    // glibc asks for its stack to be run this way.
    char *page = (char *)((uintptr_t)stack & -4096);
    check(mprotect(page, 4096, PROT_READ | PROT_WRITE | PROT_EXEC | PROT_GROWSDOWN) == 0, "a stack to be run");
    check(run(stack) == 42, "a stack that may be run");
    check(mprotect(heap - ((uintptr_t)heap & 4095), 4096, PROT_READ | PROT_WRITE | PROT_GROWSDOWN) != 0, "only a stack grows down");
    // Old programs: all that is read is run.
    check(personality(0xffffffff) == 0 && personality(READ_IMPLIES_EXEC) == 0, "personality");
    both = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memcpy(both, answer, sizeof answer);
    check(run(both) == 42, "READ_IMPLIES_EXEC");
    check(personality(0) == READ_IMPLIES_EXEC, "what personality was");
}

// Where the program that runs is: image, stack, mappings, heap.
static void places(uint64_t *p) {
    int here;
    p[0] = (uintptr_t)places;
    p[1] = (uintptr_t)&here;
    p[2] = (uintptr_t)mmap(0, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    p[3] = syscall(SYS_brk, 0);
}

static void again(const char *exe, uint64_t *p, int fixed) {
    int f[2], st;
    if (pipe(f)) return;
    if (fork() == 0) {
        dup2(f[1], 1);
        if (fixed) personality(ADDR_NO_RANDOMIZE);
        execl(exe, "protect", "places", NULL);
        _exit(1);
    }
    close(f[1]);
    check(read(f[0], p, 32) == 32, "places");
    close(f[0]);
    wait(&st);
}

static void random_places(const char *exe) {
    static const char *name[] = {"the image", "the stack", "mmap", "the heap"};
    uint64_t a[4] = {0}, b[4] = {0};
    again(exe, a, 0);
    again(exe, b, 0);
    for (int i = 0; i < 4; i++)
        if (a[i] == b[i]) printf("protect: wrong: %s is where it was (%#lx)\n", name[i], a[i]), bad = 1;
    again(exe, a, 1);
    again(exe, b, 1);
    check(memcmp(a, b, sizeof a) == 0, "ADDR_NO_RANDOMIZE: other places");
}

static void hidden(void) {
    if (!has_umip) return;
    struct __attribute__((packed)) { uint16_t limit; uint64_t base; } gdt = {1, 1}, idt = {1, 1};
    uint32_t msw = 1, tr = 1, ldt = 1;
    __asm__ volatile("sgdt %0" : "=m"(gdt));
    __asm__ volatile("sidt (%0,%1,2)" : : "r"((uintptr_t)&idt - 8), "r"(4L) : "memory");
    __asm__ volatile("smsw %0" : "=r"(msw));
    __asm__ volatile("str %0" : "=r"(tr));
    __asm__ volatile("sldt %0" : "=r"(ldt));
    check(gdt.limit == 0 && gdt.base == 0xfffffffffffe0000, "sgdt");
    check(idt.limit == 0 && idt.base == 0xffffffffffff0000, "sidt");
    check(msw == 0x80050033 && tr == 0x40 && ldt == 0, "smsw, str, sldt");
    // Its answer goes nowhere the program can't write.
    if (sigsetjmp(back, 1) == 0) {
        __asm__ volatile("sgdt (%0)" : : "r"(0xffff800000000000) : "memory");
        check(0, "sgdt wrote in jinxed's memory");
    }
}

// (Not compiled for AVX: gcc would clear the upper halves at the end.)
static void fill(unsigned char v) {
    __m128i x = _mm_set1_epi8(v);
    __asm__ volatile(
        "vinsertf128 $1, %0, %%ymm15, %%ymm15\n vinsertf128 $0, %0, %%ymm15, %%ymm15\n"
        "vmovaps %%ymm15, %%ymm1\n vmovaps %%ymm15, %%ymm7\n vmovaps %%ymm15, %%ymm8"
        : : "x"(x) : "xmm1", "xmm7", "xmm8", "xmm15");
}

static int holds(unsigned char v) {
    unsigned char m[4][32];
    __asm__ volatile("vmovups %%ymm1, %0\n vmovups %%ymm7, %1\n vmovups %%ymm8, %2\n vmovups %%ymm15, %3"
                     : "=m"(m[0]), "=m"(m[1]), "=m"(m[2]), "=m"(m[3]));
    for (int i = 0; i < 4 * 32; i++)
        if (m[i / 32][i % 32] != v) return 0;
    return 1;
}

static volatile int seen;
static void in_handler(int s, siginfo_t *i, void *u) {
    (void)s, (void)i;
    ucontext_t *uc = u;
    unsigned char *fp = (void *)uc->uc_mcontext.fpregs;
    uint32_t *sw = (uint32_t *)(fp + 464);
    uint64_t *header = (uint64_t *)(fp + 512);
    // As Linux: the marks, what is saved, and AVX's upper halves at 576.
    seen = (uc->uc_flags & 1) && sw[0] == 0x46505853 && *(uint32_t *)(fp + sw[4]) == 0x46505845 && sw[1] == sw[4] + 4
        && *(uint64_t *)(sw + 2) == xcr0 && (header[0] & 7) == 7 && (uintptr_t)fp % 64 == 0;
    seen &= fp[160 + 16] == 0x11 && fp[576 + 16 * 7] == 0x11 && fp[576 + 16 * 15 + 15] == 0x11;
    // What it leaves in the frame is what the program goes on with.
    fp[160 + 16 * 7] = 0x22;
    fp[576 + 16 * 7] = 0x33;
    fill(0x44);
}

// A frame full of what the CPU refuses: the program goes on, or ends; not arcane.
static void nonsense(int s, siginfo_t *i, void *u) {
    (void)i;
    unsigned char *fp = (void *)((ucontext_t *)u)->uc_mcontext.fpregs;
    if (s == SIGUSR1) memset(fp + 512, 0xff, 64), memset(fp + 24, 0xff, 4);
    else memset(fp, 0xff, 512);
}

static void registers(void) {
    struct sigaction a = {.sa_sigaction = in_handler, .sa_flags = SA_SIGINFO};
    sigaction(SIGUSR1, &a, NULL);
    fill(0x11);
    syscall(SYS_tgkill, getpid(), syscall(SYS_gettid), SIGUSR1);
    unsigned char seven[32];
    __asm__ volatile("vmovups %%ymm7, %0" : "=m"(seven));
    check(seen, "AVX in the signal frame");
    check(seven[0] == 0x22 && seven[1] == 0x11 && seven[16] == 0x33 && seven[17] == 0x11, "AVX changed in the signal frame");
    // Each of three programs has its own, whoever ran between.
    pid_t p[3];
    for (int k = 0; k < 3; k++) {
        if ((p[k] = fork()) == 0) {
            fill(0x50 + k);
            for (long n = 0; n < 60; n++) {
                for (volatile long w = 0; w < 200000; w++) { }
                syscall(SYS_sched_yield);
                if (!holds(0x50 + k)) _exit(1);
            }
            _exit(0);
        }
    }
    for (int k = 0; k < 3; k++) {
        int st;
        waitpid(p[k], &st, 0);
        check(st == 0, "AVX kept beside other programs");
    }
    // A child starts with its parent's; a program with none.
    fill(0x66);
    if (fork() == 0) _exit(!holds(0x66));
    int st;
    wait(&st);
    check(st == 0, "AVX in a child");
    // (Linux ends it, arcane leaves out what the CPU refuses.)
    for (int k = 0; k < 2; k++) {
        if (fork() == 0) {
            signal(SIGSEGV, SIG_DFL);
            a.sa_sigaction = nonsense;
            sigaction(SIGUSR1, &a, NULL);
            sigaction(SIGUSR2, &a, NULL);
            syscall(SYS_tgkill, getpid(), syscall(SYS_gettid), k ? SIGUSR2 : SIGUSR1);
            _exit(0);
        }
        wait(&st);
        check(st == 0 || st == SIGSEGV, "nonsense in a signal frame");
    }
}

// `iretq` in a program, as Wine does: SMAP is not for it.
static void returns(void) {
    long ok = 0;
    if (sigsetjmp(back, 1)) {
        check(0, "iretq");
        return;
    }
    __asm__ volatile("mov %%rsp, %%rcx\n sub $256, %%rsp\n mov %%ss, %%edx\n push %%rdx\n push %%rcx\n pushfq\n mov %%cs, %%edx\n push %%rdx\n"
                     "lea 1f(%%rip), %%rdx\n push %%rdx\n iretq\n 1: mov $1, %0" : "=r"(ok) : : "rcx", "rdx", "memory", "cc");
    check(ok, "iretq");
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "places")) {
        uint64_t p[4];
        places(p);
        return write(1, p, sizeof p) != sizeof p;
    }
    // Ends in its data: jinxed says why.
    if (argc > 1 && !strcmp(argv[1], "data")) {
        ((void (*)(void))(uintptr_t)data)();
        return 0;
    }
    look();
    struct sigaction a = {.sa_sigaction = caught, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGSEGV, &a, NULL);
    no_exec();
    random_places("/proc/self/exe");
    hidden();
    returns();
    uint64_t can = 0;
    check(syscall(SYS_arch_prctl, 0x1022, &can) == 0 && can == xcr0, "ARCH_GET_XCOMP_PERM");
    check(syscall(SYS_arch_prctl, 0x1023, 18L) == -1, "AMX given");
    check(getauxval(AT_MINSIGSTKSZ) >= 512 + 440, "AT_MINSIGSTKSZ");
    if (has_avx) registers();
    printf("protect: %s (nx %s, avx %s, umip %s)\n", bad ? "wrong" : "ok", has_nx ? "yes" : "no", has_avx ? "yes" : "no", has_umip ? "yes" : "no");
    return bad;
}
