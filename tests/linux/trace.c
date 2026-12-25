// ptrace as strace and gdb use it, and as nobody should.
#define _GNU_SOURCE
#include <elf.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ptrace.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/user.h>
#include <sys/wait.h>
#include <unistd.h>

static void say(const char *what, int ok) {
    printf("trace: %s %s\n", what, ok ? "ok" : "FAILED");
    fflush(stdout);
}

static volatile long word = 0x1122334455667788;
static const char text[16] = "read only";
// (Read as it is, not as the compiler knows it was.)
static int reads(const char *what) { const volatile char *t = text; while (*what && *t == *what) t++, what++; return *t == *what; }
static volatile int hit;

__attribute__((noinline)) static long target(long a) {
    __asm__ volatile("" : "+r"(a));
    return a + 1;
}

#define CHECK(x) do { if (!(x)) { printf("trace: line %d: %s (%s)\n", __LINE__, #x, strerror(errno)); ok = 0; } } while (0)
static long fails(long r, int e) { return r == -1 && errno == e; }

// A child that asks to be traced and stops itself.
static pid_t started(int (*f)(void)) {
    pid_t p = fork();
    if (!p) {
        ptrace(PTRACE_TRACEME, 0, 0, 0);
        raise(SIGSTOP);
        _exit(f());
    }
    int st;
    if (waitpid(p, &st, 0) != p || !WIFSTOPPED(st) || WSTOPSIG(st) != SIGSTOP) printf("trace: start %x\n", st);
    return p;
}

static int calls(void) {
    long r = syscall(SYS_getppid);
    r = syscall(SYS_write, -1, "x", 1) == -1 && errno == EBADF && r > 0;
    return r ? 7 : 1;
}

// Every call of it, both ends.
static int syscalls(void) {
    pid_t p = started(calls);
    ptrace(PTRACE_SETOPTIONS, p, 0, PTRACE_O_TRACESYSGOOD);
    int st, ppid = 0, bad = 0, in = 0, info = 0;
    for (;;) {
        if (ptrace(PTRACE_SYSCALL, p, 0, 0)) return 1;
        waitpid(p, &st, 0);
        if (WIFEXITED(st)) break;
        if (!WIFSTOPPED(st) || WSTOPSIG(st) != (SIGTRAP | 0x80)) return 2;
        struct user_regs_struct r;
        ptrace(PTRACE_GETREGS, p, 0, &r);
        in = !in;
        struct { unsigned char op, pad[3]; unsigned arch; unsigned long long ip, sp, a[8]; } i;
        long n = ptrace(0x420e, p, sizeof i, &i);
        info += n > 0 && i.op == (in ? 1 : 2) && i.arch == 0xc000003e && i.ip == r.rip && i.sp == r.rsp && (in ? i.a[0] == r.orig_rax : i.a[0] == r.rax) ? 0 : 1;
        if (r.orig_rax == SYS_getppid) {
            if (in && r.rax != (unsigned long)-ENOSYS) bad = 1;
            if (!in) ppid = r.rax;
        }
        if (r.orig_rax == SYS_write && in && (int)r.rdi != -1) bad = 2;
        if (r.cs != 0x33 || r.ss != 0x2b) bad = 3;
    }
    return bad || info || ppid != getpid() || WEXITSTATUS(st) != 7;
}

static int memory_child(void) {
    return word == 0x99 && reads("rexd only") && hit == 5 ? 0 : 1;
}

static int memory(void) {
    pid_t p = started(memory_child);
    errno = 0;
    int ok = ptrace(PTRACE_PEEKDATA, p, &word, 0) == 0x1122334455667788 && !errno;
    CHECK(ptrace(PTRACE_POKEDATA, p, &word, 0x99) == 0);
    long w = ptrace(PTRACE_PEEKTEXT, p, text, 0);
    ((char *)&w)[2] = 'x';
    // What the program itself may not write.
    CHECK(ptrace(PTRACE_POKETEXT, p, text, w) == 0 && reads("read only"));
    CHECK(fails(ptrace(PTRACE_PEEKDATA, p, 8, 0), EIO) && fails(ptrace(PTRACE_POKEDATA, p, 0xffff800000000000, 1), EIO));
    CHECK(fails(ptrace(PTRACE_PEEKDATA, p, -4, 0), EIO));
    int five = 5, got = 0;
    struct iovec l = {&five, 4}, r = {(void *)&hit, 4}, back = {&got, 4};
    CHECK(process_vm_writev(p, &l, 1, &r, 1, 0) == 4 && process_vm_readv(p, &back, 1, &r, 1, 0) == 4 && got == 5);
    r.iov_base = (void *)text;
    CHECK(fails(process_vm_writev(p, &l, 1, &r, 1, 0), EFAULT));
    CHECK(fails(process_vm_readv(p, &l, 1, &r, 1, 1), EINVAL) && fails(process_vm_readv(p, &l, 1, &r, 2000, 0), EINVAL));
    r.iov_base = (void *)-4096L;
    CHECK(fails(process_vm_readv(p, &l, 1, &r, 1, 0), EFAULT));
    ptrace(PTRACE_CONT, p, 0, 0);
    int st;
    waitpid(p, &st, 0);
    return !ok || st;
}

static int on_break(void) { return target(41) == 43 ? 0 : 1; }

// A breakpoint in the code, one step over it, a register changed.
static int breakpoint(void) {
    pid_t p = started(on_break);
    int st;
    long old = ptrace(PTRACE_PEEKTEXT, p, target, 0);
    if (ptrace(PTRACE_POKETEXT, p, target, (old & ~0xffL) | 0xcc)) return 1;
    ptrace(PTRACE_CONT, p, 0, 0);
    waitpid(p, &st, 0);
    if (!WIFSTOPPED(st) || WSTOPSIG(st) != SIGTRAP) return printf("trace: breakpoint: %x\n", st), 2;
    struct user_regs_struct r;
    struct iovec v = {&r, sizeof r};
    if (ptrace(PTRACE_GETREGSET, p, NT_PRSTATUS, &v) || v.iov_len != sizeof r || r.rip != (unsigned long)target + 1 || r.rdi != 41) return 3;
    ptrace(PTRACE_POKETEXT, p, target, old);
    r.rip--;
    r.rdi = 42;
    if (ptrace(PTRACE_SETREGSET, p, NT_PRSTATUS, &v)) return 4;
    for (int i = 0; i < 3; i++) {
        if (ptrace(PTRACE_SINGLESTEP, p, 0, 0)) return 5;
        waitpid(p, &st, 0);
        siginfo_t si;
        if (!WIFSTOPPED(st) || WSTOPSIG(st) != SIGTRAP || ptrace(PTRACE_GETSIGINFO, p, 0, &si) || si.si_signo != SIGTRAP) return 6;
        unsigned long before = r.rip;
        ptrace(PTRACE_GETREGS, p, 0, &r);
        if (r.rip == before) return 7;
    }
    // Registers no program may have.
    struct user_regs_struct bad = r;
    bad.rip = 0xffff800000000000;
    if (!fails(ptrace(PTRACE_SETREGS, p, 0, &bad), EIO)) return 8;
    bad = r;
    bad.eflags = ~0UL;
    bad.cs = 8;
    if (ptrace(PTRACE_SETREGS, p, 0, &bad)) { if (errno != EIO) return 9; }
    ptrace(PTRACE_GETREGS, p, 0, &bad);
    if (bad.cs != 0x33 || (bad.eflags & 0x3000) || !(bad.eflags & 0x200)) return 10;
    ptrace(PTRACE_SETREGS, p, 0, &r);
    struct user_fpregs_struct f, g;
    if (ptrace(PTRACE_GETFPREGS, p, 0, &f)) return 11;
    g = f;
    g.mxcsr = ~0;
    ptrace(PTRACE_SETFPREGS, p, 0, &g);
    if (ptrace(PTRACE_SETFPREGS, p, 0, &f)) return 12;
    ptrace(PTRACE_CONT, p, 0, 0);
    waitpid(p, &st, 0);
    return st;
}

static volatile int usr1, usr2;
static void on_usr(int s) { s == SIGUSR1 ? usr1++ : usr2++; }
static int signalled(void) {
    signal(SIGUSR1, on_usr);
    signal(SIGUSR2, on_usr);
    raise(SIGUSR1); // taken away
    raise(SIGUSR1); // made another
    raise(SIGUSR2); // let through
    return usr1 == 0 && usr2 == 2 ? 0 : 1;
}

static int signals(void) {
    pid_t p = started(signalled);
    int st, with[] = {0, SIGUSR2, SIGUSR2};
    ptrace(PTRACE_CONT, p, 0, 0);
    for (int i = 0; i < 3; i++) {
        waitpid(p, &st, 0);
        siginfo_t si;
        if (!WIFSTOPPED(st) || WSTOPSIG(st) != (i < 2 ? SIGUSR1 : SIGUSR2) || ptrace(PTRACE_GETSIGINFO, p, 0, &si) || si.si_pid != p) return 1;
        ptrace(PTRACE_CONT, p, 0, with[i]);
    }
    waitpid(p, &st, 0);
    return st;
}

static void *thread(void *p) { return p; }
static int family(void) {
    pthread_t t;
    pthread_create(&t, 0, thread, 0);
    pthread_join(t, 0);
    pid_t p = fork();
    if (!p) _exit(3);
    int st;
    waitpid(p, &st, 0);
    if (WEXITSTATUS(st) != 3) return 1;
    execl("/proc/self/exe", "trace", "child", NULL);
    return 2;
}

// Its threads, children and execve are told, and they are traced.
static int events(void) {
    pid_t p = started(family);
    ptrace(PTRACE_SETOPTIONS, p, 0, PTRACE_O_TRACECLONE | PTRACE_O_TRACEFORK | PTRACE_O_TRACEVFORK | PTRACE_O_TRACEEXEC | PTRACE_O_TRACEEXIT | PTRACE_O_EXITKILL);
    ptrace(PTRACE_CONT, p, 0, 0);
    int st, clones = 0, forks = 0, execs = 0, ended = 0, stops = 0, exits = 0;
    pid_t q;
    while ((q = waitpid(-1, &st, __WALL)) > 0) {
        if (WIFEXITED(st)) {
            ended++;
            if (q == p) return st || clones != 1 || forks != 1 || execs != 1 || stops != 2 || ended != 3 || exits != (1 | 1 << 3 | 1 << 8) ? printf("trace: events: %x %d %d %d %d %d %x\n", st, clones, forks, execs, stops, ended, exits), 1 : 0;
            continue;
        }
        if (!WIFSTOPPED(st)) return 2;
        unsigned long msg = 0;
        int ev = st >> 16, sig = 0;
        if (ev) ptrace(PTRACE_GETEVENTMSG, q, 0, &msg);
        if (ev == PTRACE_EVENT_CLONE) clones += msg > (unsigned long)p;
        else if (ev == PTRACE_EVENT_FORK || ev == PTRACE_EVENT_VFORK) forks += msg > (unsigned long)p;
        // The thread and the last ended with 0, the child with 3.
        else if (ev == PTRACE_EVENT_EXIT) exits |= 1 << (msg >> 8 ? msg >> 8 : q == p ? 8 : 0);
        else if (ev == PTRACE_EVENT_EXEC) execs += msg == (unsigned long)p;
        else if (WSTOPSIG(st) == SIGSTOP) stops++;
        else sig = WSTOPSIG(st);
        ptrace(PTRACE_CONT, q, 0, sig);
    }
    return 3;
}

// Attached to one that runs and one that sleeps in a call; let go again.
static int attach(int seize) {
    int fd[2], back[2];
    if (pipe(fd) || pipe(back)) return 1;
    pid_t p = fork();
    if (!p) {
        char c;
        close(fd[1]);
        // The stop does not end the read.
        _exit(read(fd[0], &c, 1) == 1 && c == 'x' ? 9 : 1);
    }
    usleep(50000);
    int st;
    if (seize) {
        if (ptrace(PTRACE_SEIZE, p, 0, PTRACE_O_TRACESYSGOOD) || ptrace(PTRACE_INTERRUPT, p, 0, 0)) return 2;
    } else if (ptrace(PTRACE_ATTACH, p, 0, 0)) return 2;
    if (waitpid(p, &st, 0) != p || !WIFSTOPPED(st)) return 3;
    if (seize ? st >> 16 != 128 /* EVENT_STOP */ || WSTOPSIG(st) != SIGTRAP : st >> 8 != SIGSTOP) return printf("trace: stopped %x\n", st), 4;
    if (!fails(ptrace(PTRACE_ATTACH, p, 0, 0), EPERM)) return 5;
    char line[128], path[64];
    snprintf(path, sizeof path, "/proc/%d/status", p);
    FILE *f = fopen(path, "r");
    int told = 0, by;
    while (f && fgets(line, sizeof line, f)) if (sscanf(line, "TracerPid: %d", &by) == 1) told = by == getpid();
    if (f) fclose(f);
    if (!told || ptrace(PTRACE_DETACH, p, 0, 0)) return 6;
    if (write(fd[1], "x", 1) != 1) return 7;
    waitpid(p, &st, 0);
    return WIFEXITED(st) && WEXITSTATUS(st) == 9 ? 0 : (printf("trace: after %x\n", st), 8);
}

static int quiet(void) { pause(); return 0; }

static int out[2];
static int writes(void) { return write(out[1], "x", 1) != 1; }

static int hostile(void) {
    int st, ok = fails(ptrace(PTRACE_ATTACH, 0, 0, 0), ESRCH) & fails(ptrace(PTRACE_ATTACH, -5, 0, 0), ESRCH);
    // (Never as root on a real Linux: that would stop its init.)
    CHECK(!getuid() || (ptrace(PTRACE_ATTACH, 1, 0, 0) == -1 && (errno == EPERM || errno == ESRCH)));
    CHECK(fails(ptrace(PTRACE_ATTACH, getpid(), 0, 0), EPERM) & fails(ptrace(PTRACE_CONT, getppid(), 0, 0), ESRCH));
    pid_t p = started(quiet);
    CHECK(fails(ptrace(PTRACE_GETREGS, p, 0, 8), EFAULT) & fails(ptrace(PTRACE_SETREGS, p, 0, 0xffff800000000000), EFAULT));
    CHECK(fails(ptrace(PTRACE_CONT, p, 0, 5000), EIO) & fails(ptrace(PTRACE_SETOPTIONS, p, 0, -1), EINVAL));
    CHECK(fails(ptrace(0x7777, p, 0, 0), EIO) & fails(ptrace(PTRACE_PEEKUSER, p, 3, 0), EIO) & fails(ptrace(PTRACE_PEEKUSER, p, 1 << 20, 0), EIO));
    struct iovec v = {(void *)8, 1 << 30};
    CHECK(fails(ptrace(PTRACE_GETREGSET, p, NT_PRSTATUS, &v), EFAULT) & fails(ptrace(PTRACE_GETREGSET, p, 0xdead, &v), EINVAL));
    ptrace(PTRACE_CONT, p, 0, 0);
    // It runs: nothing may be read of it.
    CHECK(fails(ptrace(PTRACE_PEEKDATA, p, &word, 0), ESRCH));
    kill(p, SIGKILL);
    CHECK(waitpid(p, &st, 0) == p && WIFSIGNALED(st) && WTERMSIG(st) == SIGKILL);
    // Killed while it is stopped.
    p = started(quiet);
    kill(p, SIGKILL);
    CHECK(waitpid(p, &st, 0) == p && WIFSIGNALED(st));
    // A signal with a number that is none, and let go of with one.
    p = started(on_break);
    kill(p, SIGUSR1);
    ptrace(PTRACE_CONT, p, 0, 0);
    CHECK(waitpid(p, &st, 0) == p && WIFSTOPPED(st) && WSTOPSIG(st) == SIGUSR1);
    siginfo_t i = {.si_signo = 99999, .si_code = SI_USER};
    CHECK(!ptrace(PTRACE_SETSIGINFO, p, 0, &i) && !ptrace(PTRACE_CONT, p, 0, SIGUSR1));
    CHECK(waitpid(p, &st, 0) == p && WIFSIGNALED(st) && WTERMSIG(st) == SIGUSR1);
    p = started(on_break);
    kill(p, SIGUSR1);
    ptrace(PTRACE_CONT, p, 0, 0);
    CHECK(waitpid(p, &st, 0) == p && WIFSTOPPED(st) && !ptrace(PTRACE_DETACH, p, 0, SIGUSR1));
    CHECK(waitpid(p, &st, 0) == p && WIFSIGNALED(st) && WTERMSIG(st) == SIGUSR1);
    // Killed at a call: that is not made.
    if (pipe(out)) return 1;
    p = started(writes);
    struct user_regs_struct u = {0};
    do {
        ptrace(PTRACE_SYSCALL, p, 0, 0);
        if (waitpid(p, &st, 0) != p || !WIFSTOPPED(st)) return 3;
        ptrace(PTRACE_GETREGS, p, 0, &u);
    } while (u.orig_rax != SYS_write);
    kill(p, SIGKILL);
    CHECK(waitpid(p, &st, 0) == p && WIFSIGNALED(st));
    close(out[1]);
    char c;
    CHECK(read(out[0], &c, 1) == 0);
    close(out[0]);
    // Its tracer ends: it goes on.
    int fd[2];
    if (pipe(fd)) return 1;
    if (!fork()) {
        p = started(quiet);
        ptrace(PTRACE_CONT, p, 0, 0);
        _exit(write(fd[1], &p, sizeof p) != sizeof p);
    }
    if (read(fd[0], &p, sizeof p) != sizeof p) return 2;
    wait(&st);
    usleep(20000);
    CHECK(kill(p, 0) == 0);
    kill(p, SIGKILL);
    return !ok;
}

int main(int argc, char **argv) {
    (void)argv;
    if (argc > 1) return 0;
    struct { const char *name; int (*f)(void); } all[] = {{"calls", syscalls}, {"memory", memory}, {"breakpoint", breakpoint}, {"signals", signals}, {"events", events}, {"hostile", hostile}};
    for (int i = 0; i < 6; i++) {
        int r = all[i].f();
        if (r) printf("trace: %s: %d (%s)\n", all[i].name, r, strerror(errno));
        say(all[i].name, r == 0);
    }
    int r = attach(0);
    say("attach", r == 0);
    if (r) printf("trace: attach: %d\n", r);
    r = attach(1);
    say("seize", r == 0);
    if (r) printf("trace: seize: %d\n", r);
    return 0;
}
