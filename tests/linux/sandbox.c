// seccomp: filters as sandboxes make them, and programs that would break
// jinxed with one. Also what jinxed says to who asks for namespaces.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define NR offsetof(struct seccomp_data, nr)
#define L BPF_STMT(BPF_LD | BPF_W | BPF_ABS, NR)
#define IF(n, what) BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, n, 0, 1), BPF_STMT(BPF_RET | BPF_K, what)
#define ALLOW BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW)
#define SET(f, flags) syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, flags, &(struct sock_fprog){sizeof(f) / sizeof(*f), f})

static void say(const char *what, int ok) {
    printf("sandbox: %s %s\n", what, ok ? "ok" : "FAILED");
    fflush(stdout);
}

// Runs `f` in a child: how it ended (as `wait4`).
static int child(int (*f)(void)) {
    int st = -1;
    pid_t p = fork();
    if (!p) _exit(f());
    waitpid(p, &st, 0);
    return st;
}

static int rejects(void) {
    struct sock_filter one[] = {ALLOW};
    // Without no_new_privs (root may).
    int bad = getuid() && (SET(one, 0) != -1 || errno != EACCES);
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    struct sock_filter end[] = {L};
    struct sock_filter far[] = {BPF_JUMP(BPF_JMP | BPF_JA, 0xffffffff, 0, 0), ALLOW};
    struct sock_filter past[] = {BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, 0, 200, 0), ALLOW};
    struct sock_filter out[] = {BPF_STMT(BPF_LD | BPF_W | BPF_ABS, 64), ALLOW};
    struct sock_filter odd[] = {BPF_STMT(BPF_LD | BPF_W | BPF_ABS, 1), ALLOW};
    struct sock_filter mem[] = {BPF_STMT(BPF_ST, 16), ALLOW};
    struct sock_filter div[] = {BPF_STMT(BPF_ALU | BPF_DIV | BPF_K, 0), ALLOW};
    struct sock_filter what[] = {{0xffff, 0, 0, 0}, ALLOW};
    struct { struct sock_filter *f; int n; } all[] = {{end, 1}, {far, 2}, {past, 2}, {out, 2}, {odd, 2}, {mem, 2}, {div, 2}, {what, 2}, {one, 0}, {one, 4097}};
    for (size_t i = 0; i < sizeof all / sizeof *all; i++) {
        struct sock_fprog p = {all[i].n, all[i].f};
        if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &p) != -1 || errno != EINVAL) bad |= 2 << i, fprintf(stderr, "program %zu\n", i);
    }
    struct sock_fprog wild = {1, (void *)0xffff800000000000};
    if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &wild) != -1 || errno != EFAULT) bad = 1;
    if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, 8) != -1 || errno != EFAULT) bad = 1;
    if (SET(one, 1 << 20) != -1 || errno != EINVAL) bad = 1;
    if (syscall(SYS_seccomp, 77, 0, 0) != -1 || errno != EINVAL) bad = 1;
    unsigned act = SECCOMP_RET_TRAP, none = 0x12340000;
    if (syscall(SYS_seccomp, SECCOMP_GET_ACTION_AVAIL, 0, &act) || !syscall(SYS_seccomp, SECCOMP_GET_ACTION_AVAIL, 0, &none)) bad = 1;
    // None of them was taken.
    return bad || prctl(PR_GET_SECCOMP) != 0;
}

static int answers(void) {
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    struct sock_filter f[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, arch)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH_X86_64, 1, 0), BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
        L, IF(SYS_getppid, SECCOMP_RET_ERRNO | 77),
        // dup(9) only.
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_dup, 0, 3),
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, args)), IF(9, SECCOMP_RET_ERRNO | 78), ALLOW};
    if (SET(f, 0)) return 1;
    if (syscall(SYS_getppid) != -1 || errno != 77) return 2;
    if (syscall(SYS_dup, 9) != -1 || errno != 78) return 3;
    if (dup(1) < 0 || prctl(PR_GET_SECCOMP) != 2) return 4;
    // A second one: the stricter answer counts; both are a child's too.
    struct sock_filter g[] = {L, IF(SYS_getppid, SECCOMP_RET_ALLOW), IF(SYS_getuid, SECCOMP_RET_ERRNO | 5), ALLOW};
    if (prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &(struct sock_fprog){6, g})) return 5;
    pid_t p = fork();
    if (!p) _exit(syscall(SYS_getppid) == -1 && errno == 77 && syscall(SYS_getuid) == -1 && errno == 5 ? 0 : 1);
    int st;
    waitpid(p, &st, 0);
    char line[256];
    int found = 0;
    FILE *s = fopen("/proc/self/status", "r");
    while (s && fgets(line, sizeof line, s)) found += !strcmp(line, "NoNewPrivs:\t1\n") + !strcmp(line, "Seccomp:\t2\n");
    return st || found != 2 ? 6 : 0;
}

static volatile int trapped;
static void on_sys(int sig, siginfo_t *i, void *ctx) {
    ucontext_t *u = ctx;
    if (sig == SIGSYS && i->si_code == 1 && i->si_errno == 99 && i->si_syscall == SYS_getppid && i->si_arch == AUDIT_ARCH_X86_64 && i->si_call_addr == (void *)u->uc_mcontext.gregs[REG_RIP] && u->uc_mcontext.gregs[REG_RAX] == SYS_getppid) trapped++;
    u->uc_mcontext.gregs[REG_RAX] = 4242;
}

static int traps(void) {
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    struct sigaction a = {.sa_sigaction = on_sys, .sa_flags = SA_SIGINFO};
    sigaction(SIGSYS, &a, 0);
    struct sock_filter f[] = {L, IF(SYS_getppid, SECCOMP_RET_TRAP | 99), ALLOW};
    if (SET(f, 0)) return 1;
    if (syscall(SYS_getppid) != 4242 || trapped != 1) return 2;
    signal(SIGSYS, SIG_IGN);
    syscall(SYS_getppid);
    return 3;
}

static int killed(void) {
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    struct sock_filter f[] = {L, IF(SYS_getppid, SECCOMP_RET_KILL_PROCESS), ALLOW};
    signal(SIGSYS, SIG_IGN);
    if (SET(f, 0)) return 1;
    syscall(SYS_getppid);
    return 2;
}

static int strict(void) {
    if (prctl(PR_SET_SECCOMP, SECCOMP_MODE_STRICT)) return 1;
    if (write(1, "", 0)) return 2;
    syscall(SYS_getpid);
    return 3;
}

static pthread_barrier_t bar;
static void *thread(void *p) {
    pthread_barrier_wait(&bar);
    pthread_barrier_wait(&bar);
    *(long *)p = syscall(SYS_getppid) == -1 ? errno : 0;
    return 0;
}
static int threads(void) {
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    pthread_t t;
    long got = 0;
    pthread_barrier_init(&bar, 0, 2);
    pthread_create(&t, 0, thread, &got);
    pthread_barrier_wait(&bar);
    struct sock_filter f[] = {L, IF(SYS_getppid, SECCOMP_RET_ERRNO | 33), ALLOW};
    if (SET(f, SECCOMP_FILTER_FLAG_TSYNC)) return 1;
    pthread_barrier_wait(&bar);
    pthread_join(t, 0);
    return got != 33;
}

// A thread's own filter, not its program's, is that of the child it forks.
static void *forks(void *p) {
    struct sock_filter f[] = {L, IF(SYS_getppid, SECCOMP_RET_ERRNO | 33), ALLOW};
    if (SET(f, 0)) return 0;
    pid_t c = fork();
    if (!c) _exit(syscall(SYS_getppid) == -1 && errno == 33 && prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1 ? 7 : 1);
    waitpid(c, p, 0);
    return 0;
}
static int inherits(void) {
    pthread_t t;
    int st = 0;
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    pthread_create(&t, 0, forks, &st);
    pthread_join(t, 0);
    return !WIFEXITED(st) || WEXITSTATUS(st) != 7;
}

// Many long filters: their number and length have an end, not jinxed.
static int many(void) {
    static struct sock_filter f[4096];
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    for (int i = 0; i < 4095; i++) f[i] = (struct sock_filter)L;
    f[4095] = (struct sock_filter)ALLOW;
    int n = 0;
    while (n < 1000 && !SET(f, 0)) n++;
    return errno != ENOMEM || n != 7;
}

int main(void) {
    say("rejects", child(rejects) == 0);
    int st = child(answers);
    say("answers", st == 0);
    if (st) printf("answers: %x\n", st);
    st = child(traps);
    say("traps", WIFSIGNALED(st) && WTERMSIG(st) == SIGSYS);
    st = child(killed);
    say("kills", WIFSIGNALED(st) && WTERMSIG(st) == SIGSYS);
    st = child(strict);
    say("strict", WIFSIGNALED(st) && WTERMSIG(st) == SIGKILL);
    say("threads", child(threads) == 0);
    say("inherits", child(inherits) == 0);
    st = child(many);
    say("many", st == 0);
    // Freed when their programs ended: again and again.
    int ok = 1;
    for (int i = 0; i < 40; i++) ok &= child(many) == 0;
    say("again", ok);
    // arcane has no namespaces, and says so (Linux as root does have them).
    if (getuid()) {
        ok = 1;
        int all[] = {CLONE_NEWUSER, CLONE_NEWNS, CLONE_NEWPID, CLONE_NEWNET, CLONE_NEWUTS, CLONE_NEWIPC, CLONE_NEWUSER | CLONE_NEWPID};
        for (int i = 0; i < 7; i++) {
            ok &= unshare(all[i]) == -1 && errno == EPERM;
            ok &= syscall(SYS_clone, all[i] | SIGCHLD, 0, 0, 0, 0) == -1 && errno == EPERM;
        }
        say("no namespaces", ok && unshare(CLONE_FILES) == 0 && unshare(1) == -1 && errno == EINVAL);
    }
    return 0;
}
