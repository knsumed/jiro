// What the Linux Test Project and real programs found: memory past the end of
// a file, folders read while they are emptied, long arguments, memory a child
// of vfork writes, and arguments meant to hurt.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/timex.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

static void say(const char *what, int ok) {
    printf("edges: %s %s\n", what, ok ? "ok" : "FAILED");
    fflush(stdout);
}
#define CHECK(x) do { if (!(x)) { printf("edges: line %d: %s (%s)\n", __LINE__, #x, strerror(errno)); ok = 0; } } while (0)
#define FAILS(x, e) ((x) == -1 && errno == (e))
#define BAD ((void *)0xffff800000000000)

static int ended(pid_t p) {
    int st = -1;
    waitpid(p, &st, 0);
    return WIFEXITED(st) ? WEXITSTATUS(st) : -1;
}

static sigjmp_buf back;
static volatile int sig_code;
static void *volatile sig_at;
static void on_bus(int s, siginfo_t *i, void *u) { sig_code = s << 8 | i->si_code, sig_at = i->si_addr; siglongjmp(back, 1); }

static int past_end(void) {
    int ok = 1;
    struct sigaction a = {.sa_sigaction = on_bus, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGBUS, &a, 0), sigaction(SIGSEGV, &a, 0);
    int fds[] = {open("edges.tmp", O_RDWR | O_CREAT | O_TRUNC, 0600), memfd_create("e", 0)};
    for (int i = 0; i < 2; i++) {
        CHECK(fds[i] >= 0 && write(fds[i], "1234", 4) == 4);
        for (int how = MAP_SHARED; how <= MAP_PRIVATE; how++) {
            volatile char *p = mmap(0, 3 * 4096, PROT_READ, how, fds[i], 0);
            CHECK(p != MAP_FAILED && p[3] == '4' && p[4] == 0);
            sig_code = 0;
            if (!sigsetjmp(back, 1)) { (void)p[4096]; CHECK(0); }
            CHECK(sig_code == (SIGBUS << 8 | BUS_ADRERR) && sig_at == p + 4096);
            // Not to be written: that is another fault.
            if (!sigsetjmp(back, 1)) { ((volatile char *)p)[4096] = 1; CHECK(0); }
            CHECK(sig_code >> 8 == SIGSEGV);
            munmap((void *)p, 3 * 4096);
        }
        close(fds[i]);
    }
    signal(SIGBUS, SIG_DFL), signal(SIGSEGV, SIG_DFL);
    unlink("edges.tmp");
    return ok;
}

struct dirent64_ { unsigned long ino, off; unsigned short len; unsigned char type; char name[]; };

// Every name is there once, though others go and come while it is read.
static int emptied(void) {
    int ok = 1, seen = 0, twice = 0;
    char n[64], b[200], had[300] = {0};
    CHECK(!mkdir("edges.dir", 0700));
    for (int i = 0; i < 300; i++) { snprintf(n, sizeof n, "edges.dir/f%03d", i); close(open(n, O_CREAT | O_WRONLY, 0600)); }
    int fd = open("edges.dir", O_DIRECTORY);
    long k;
    while ((k = syscall(SYS_getdents64, fd, b, sizeof b)) > 0)
        for (long at = 0; at < k;) {
            struct dirent64_ *d = (void *)(b + at);
            at += d->len;
            int i = d->name[0] == 'f' ? atoi(d->name + 1) : -1;
            if (i < 0) continue;
            twice += had[i], had[i] = 1, seen++;
            snprintf(n, sizeof n, "edges.dir/%s", d->name);
            unlink(n);
            if (i % 10 == 0) { snprintf(n, sizeof n, "edges.dir/a%03d", i); close(open(n, O_CREAT | O_WRONLY, 0600)); rename(n, "edges.dir/b"); }
        }
    CHECK(k == 0 && seen == 300 && !twice);
    CHECK(!unlink("edges.dir/b") && !rmdir("edges.dir"));
    CHECK(lseek(fd, 0, SEEK_SET) == 0 && FAILS(syscall(SYS_getdents64, fd, BAD, 100), EFAULT));
    close(fd);
    return ok;
}

static int arguments(char *self) {
    int ok = 1;
    char *big = malloc(100001), *many[1502];
    memset(big, 'x', 100000), big[100000] = 0;
    pid_t p = fork();
    if (!p) { execl(self, self, "big", big, NULL); _exit(99); }
    CHECK(ended(p) == 40);
    for (int i = 0; i < 1501; i++) many[i] = i ? "y" : self;
    many[1501] = 0;
    if (!(p = fork())) { execv(self, many); _exit(99); }
    CHECK(ended(p) == 41);
    // More than there is room for, or no address at all.
    char *more = malloc(4 << 20);
    memset(more, 'x', (4 << 20) - 1), more[(4 << 20) - 1] = 0;
    CHECK(FAILS(execl(self, self, more, NULL), E2BIG));
    CHECK(FAILS(execve(self, BAD, 0), EFAULT) && FAILS(execve(self, (char *[]){self, BAD, 0}, 0), EFAULT));
    free(big), free(more);
    return ok;
}

static volatile int lent;
static int family(void) {
    int ok = 1, tid = 0, ptid = 0;
    char *from_child = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    pid_t p = vfork();
    if (!p) { lent = 7, from_child[5000] = 9; _exit(0); }
    CHECK(ended(p) == 0 && lent == 7 && from_child[5000] == 9);
    p = syscall(SYS_clone, CLONE_CHILD_SETTID | SIGCHLD, 0, 0, &tid, 0);
    if (!p) _exit(tid != getpid());
    CHECK(ended(p) == 0 && tid == 0);
    p = syscall(SYS_clone, CLONE_CHILD_SETTID | CLONE_PARENT_SETTID | SIGCHLD, 0, &ptid, BAD, 0);
    if (!p) _exit(0);
    CHECK(p == -1 ? errno == EFAULT : ended(p) == 0 && ptid == p);
    CHECK(FAILS(syscall(SYS_clone, CLONE_THREAD | SIGCHLD, 0, 0, 0, 0), EINVAL) && FAILS(syscall(SYS_clone, CLONE_PARENT_SETTID | SIGCHLD, 0, BAD, 0, 0), EFAULT));
    CHECK(FAILS(waitpid(INT32_MIN, 0, 0), ESRCH));
    return ok;
}

static int files(void) {
    int ok = 1, fd = open("edges.tmp", O_RDWR | O_CREAT | O_TRUNC, 0600), in = inotify_init1(IN_NONBLOCK);
    char b[512] = {0};
    // One that can't be written: it is only read.
    static const struct flock lock = {.l_type = F_WRLCK, .l_whence = SEEK_SET, .l_start = 5, .l_len = 5};
    CHECK(!fcntl(fd, F_SETLK, &lock) && FAILS(fcntl(fd, F_GETLK, &lock), EFAULT) && FAILS(fcntl(fd, F_SETLK, BAD), EFAULT));
    CHECK(write(fd, "0123456789", 10) == 10 && FAILS(syscall(SYS_pread64, fd, b, 4, -1L), EINVAL) && FAILS(syscall(SYS_pwrite64, fd, b, 4, INT64_MIN), EINVAL));
    CHECK(FAILS(writev(fd, (struct iovec[]){{b, 1}, {b, ~0UL}}, 2), EINVAL) && FAILS(readv(fd, BAD, 2), EFAULT) && FAILS(readv(fd, BAD, 5000), EINVAL));
    CHECK(!fcntl(fd, F_SETFL, O_APPEND) && pwrite(fd, "+", 1, 0) == 1 && pread(fd, b, 20, 0) == 11 && b[0] == '0' && b[10] == '+');
    int w = inotify_add_watch(in, "edges.tmp", IN_ATTRIB);
    CHECK(w > 0 && !fchmod(fd, 0640) && read(in, b, sizeof b) == 16 && ((struct inotify_event *)b)->mask == IN_ATTRIB);
    close(in), close(fd), unlink("edges.tmp");
    int m = memfd_create("e", MFD_ALLOW_SEALING);
    CHECK(write(m, "abc", 3) == 3);
    snprintf(b, sizeof b, "/proc/self/fd/%d", m);
    int again = open(b, O_RDWR | O_TRUNC);
    CHECK(again >= 0 && lseek(m, 0, SEEK_END) == 0 && write(again, "abc", 3) == 3 && !fcntl(m, F_ADD_SEALS, F_SEAL_SHRINK) && FAILS(open(b, O_RDWR | O_TRUNC), EPERM));
    CHECK(FAILS(memfd_create(BAD, 0), EFAULT));
    // Whole pipes at once, and no more than they hold.
    int p[2];
    static char big[200000];
    CHECK(!pipe2(p, O_NONBLOCK) && vmsplice(p[1], &(struct iovec){big, sizeof big}, 1, 0) == 65536 && FAILS(vmsplice(p[1], &(struct iovec){big, 1}, 1, SPLICE_F_NONBLOCK), EAGAIN));
    CHECK(read(p[0], big, sizeof big) == 65536 && FAILS(vmsplice(p[1], &(struct iovec){BAD, 9}, 1, 0), EFAULT) && FAILS(vmsplice(p[1], BAD, 1, 0), EFAULT) && FAILS(syscall(SYS_vmsplice, p[1], BAD, ~0UL, 0), EINVAL));
    close(p[0]), close(p[1]), close(m), close(again);
    return ok;
}

static int settings(void) {
    int ok = 1;
    struct timex t = {0};
    CHECK(adjtimex(&t) >= 0 && t.tick == 10000 && FAILS(adjtimex(BAD), EFAULT));
    t.modes = ADJ_TICK;
    CHECK(FAILS(adjtimex(&t), EPERM));
    CHECK(!syscall(SYS_ioprio_set, 1, 0, 2 << 13 | 6) && syscall(SYS_ioprio_get, 1, 0) == (2 << 13 | 6));
    CHECK(FAILS(syscall(SYS_ioprio_set, 1, 0, 1 << 13), EPERM) && FAILS(syscall(SYS_ioprio_set, 1, 0, 2 << 13 | 8), EINVAL) && FAILS(syscall(SYS_ioprio_set, 9, 0, 0), EINVAL) && FAILS(syscall(SYS_ioprio_get, 1, 99999), ESRCH));
    CHECK(!prctl(PR_SET_TIMERSLACK, 1234) && prctl(PR_GET_TIMERSLACK) == 1234 && !prctl(PR_SET_TIMERSLACK, 0) && prctl(PR_GET_TIMERSLACK) == 50000);
    char *m = mmap(0, 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    unsigned char in[256] = {0};
    CHECK(!mlock(m, 1 << 20) && !mincore(m, 1 << 20, in) && in[255] & 1 && FAILS(mlock(BAD, 4096), ENOMEM) && mlock((void *)-4096L, 8192) == -1);
    CHECK((long)mmap(0, 4096, PROT_READ, MAP_SHARED_VALIDATE | MAP_ANONYMOUS | 1 << 30, -1, 0) == -1 && errno == EOPNOTSUPP);
    return ok;
}

int main(int n, char **v) {
    if (n == 3 && !strcmp(v[1], "big")) return strlen(v[2]) == 100000 ? 40 : 1;
    if (n == 1501) return !strcmp(v[1500], "y") && !v[1501] ? 41 : 1;
    say("past the end", past_end());
    say("emptied", emptied());
    say("arguments", arguments("/proc/self/exe"));
    say("family", family());
    say("files", files());
    say("settings", settings());
    return 0;
}
