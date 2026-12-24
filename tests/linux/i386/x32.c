// An i386 program (built with gcc -m32, static PIE or against glibc's
// libc.so.6): what jinxed translates for 32-bit programs. Prints
// "i386: ok" when everything worked.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int failed;
#define CHECK(c) do { if (!(c)) { printf("i386: FAILED %s (line %d, errno %d)\n", #c, __LINE__, errno); failed = 1; } } while (0)

static __thread int mine = 7;
static volatile sig_atomic_t got, info_pid;
static sigjmp_buf back;

static void on_usr1(int sig) { got = sig; }
static void on_info(int sig, siginfo_t *si, void *uc) { (void)uc; got = sig; info_pid = si->si_pid; }
static void on_segv(int sig) { (void)sig; siglongjmp(back, 1); }

// Attacks (M21 review): each runs in a child, without its C library.
// The stack segment on the thread data segment while a call empties it:
// the return to the program must not fault in the kernel.
static struct { unsigned entry, base, limit, flags; } empty_desc = {0, 0, 0, 0x28};
static void ss_on_tls(void) {
    unsigned short gs;
    __asm__ volatile("mov %%gs, %0" : "=r"(gs));
    empty_desc.entry = gs >> 3;
    __asm__ volatile("mov %%gs, %%cx\n mov %%cx, %%ss\n int $0x80\n"
                     "mov $252, %%eax\n xor %%ebx, %%ebx\n int $0x80\n"
                     :: "a"(243), "b"(&empty_desc) : "ecx", "memory");
}
// Data segments another program must not get: read-only code in DS and
// ES while it yields again and again.
static void odd_data_segments(void) {
    __asm__ volatile("mov $0x3b, %%eax\n mov %%eax, %%ds\n mov %%eax, %%es\n"
                     "mov $300, %%ecx\n 1: mov $158, %%eax\n push %%ecx\n int $0x80\n pop %%ecx\n loop 1b\n"
                     "mov $252, %%eax\n xor %%ebx, %%ebx\n int $0x80\n" ::: "eax", "ecx", "memory");
}

static void *worker(void *arg) {
    mine = (int)(long)arg;
    return (void *)(long)(mine * 2);
}

int main(int argc, char **argv) {
    printf("i386: %d-bit, argc=%d, %s\n", (int)sizeof(void *) * 8, argc, getenv("HOME") ? "env" : "no env");
    CHECK(sizeof(void *) == 4);
    CHECK((unsigned long)argv > 0x80000000ul);

    // Memory: the heap, mmap below 4 GiB.
    char *p = malloc(100000);
    CHECK(p != NULL);
    memset(p, 1, 100000);
    char *m = mmap(NULL, 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(m != MAP_FAILED);
    m[12345] = 3;
    CHECK(munmap(m, 1 << 20) == 0);

    // Files: open, write with writev, seek, read with readv, stat64.
    const char *path = "/arcane/home/i386.txt";
    int fd = open(path, O_CREAT | O_RDWR | O_TRUNC, 0644);
    CHECK(fd >= 0);
    struct iovec out[2] = {{"hello ", 6}, {"arcane", 4}};
    CHECK(writev(fd, out, 2) == 10);
    CHECK(lseek(fd, 0, SEEK_CUR) == 10);
    CHECK(lseek64(fd, 6, SEEK_SET) == 6);
    char a[3] = {0}, b[2] = {0};
    struct iovec in[2] = {{a, 2}, {b, 2}};
    CHECK(readv(fd, in, 2) == 4 && memcmp(a, "ji", 2) == 0 && memcmp(b, "ro", 2) == 0);
    CHECK(pread(fd, a, 2, 0) == 2 && memcmp(a, "he", 2) == 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 10 && S_ISREG(st.st_mode));
    CHECK(stat(path, &st) == 0 && st.st_size == 10);
    CHECK(ftruncate(fd, 4) == 0 && fstat(fd, &st) == 0 && st.st_size == 4);
    close(fd);
    CHECK(unlink(path) == 0);

    // Time.
    struct timespec t0, t1;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t0) == 0);
    struct timespec nap = {0, 20 * 1000 * 1000};
    CHECK(nanosleep(&nap, NULL) == 0);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t1) == 0);
    long ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
    CHECK(ms >= 19);
    struct timeval tv;
    CHECK(gettimeofday(&tv, NULL) == 0 && tv.tv_sec > 1000000000);
    CHECK(time(NULL) > 1000000000);
    struct rlimit rl;
    CHECK(getrlimit(RLIMIT_STACK, &rl) == 0 && rl.rlim_cur > 0);

    // Threads, each with its own thread data (set_thread_area, clone).
    pthread_t th[3];
    for (long i = 0; i < 3; i++)
        CHECK(pthread_create(&th[i], NULL, worker, (void *)(i + 10)) == 0);
    for (long i = 0; i < 3; i++) {
        void *r;
        CHECK(pthread_join(th[i], &r) == 0 && (long)r == (i + 10) * 2);
    }
    CHECK(mine == 7);

    // A child process and its status.
    pid_t c = fork();
    if (c == 0) {
        mine = 1;
        _exit(5);
    }
    int status;
    CHECK(c > 0 && waitpid(c, &status, 0) == c && WIFEXITED(status) && WEXITSTATUS(status) == 5);

    // Signals: a plain handler, one with siginfo, and a fault caught.
    signal(SIGUSR1, on_usr1);
    raise(SIGUSR1);
    CHECK(got == SIGUSR1);
    struct sigaction sa = {0};
    sa.sa_sigaction = on_info;
    sa.sa_flags = SA_SIGINFO;
    CHECK(sigaction(SIGUSR2, &sa, NULL) == 0);
    got = 0;
    kill(getpid(), SIGUSR2);
    CHECK(got == SIGUSR2 && info_pid == getpid());
    struct sigaction old;
    CHECK(sigaction(SIGUSR2, NULL, &old) == 0 && old.sa_sigaction == on_info);
    signal(SIGSEGV, on_segv);
    if (sigsetjmp(back, 1) == 0) {
        volatile int *volatile bad = (int *)16;
        *bad = 1;
        CHECK(0);
    }
    // SIGALRM while it computes: the timer interrupts compatibility mode.
    signal(SIGALRM, on_usr1);
    got = 0;
    struct itimerval it = {{0, 0}, {0, 30000}};
    CHECK(setitimer(ITIMER_REAL, &it, NULL) == 0);
    for (volatile unsigned long spin = 0; !got; spin++) {}
    CHECK(got == SIGALRM);
    // Thread data that is not a ring 3 data segment is refused.
    struct { unsigned entry, base, limit, flags; } desc = {(unsigned)-1, 0, 0xfffff, 1 | 3 << 1 /* code */};
    CHECK(syscall(SYS_set_thread_area, &desc) == -1 && errno == EINVAL);

    // Still in compatibility mode with its thread data after all this.
    CHECK(mine == 7 && sizeof(long) == 4);

    // A pipe between two processes.
    int pf[2];
    CHECK(pipe(pf) == 0);
    if (fork() == 0) {
        close(pf[0]);
        _exit(write(pf[1], "pipe", 4) == 4 ? 0 : 1);
    }
    close(pf[1]);
    char buf[8] = {0};
    CHECK(read(pf[0], buf, sizeof buf) == 4 && strcmp(buf, "pipe") == 0);
    wait(NULL);

    // The attacks: arcane (and this program) go on.
    pid_t k = fork();
    if (k == 0) {
        signal(SIGSEGV, SIG_DFL);
        ss_on_tls();
        _exit(1);
    }
    CHECK(k > 0 && waitpid(k, &status, 0) == k);
    k = fork();
    if (k == 0) {
        signal(SIGSEGV, SIG_DFL);
        odd_data_segments();
        _exit(1);
    }
    static char area[300];
    for (int i = 0; i < 300; i++) {
        sched_yield();
        area[i] = (char)i;
    }
    CHECK(waitpid(k, &status, 0) == k && area[299] == (char)299);

    printf(failed ? "i386: failed\n" : "i386: ok\n");
    return failed;
}
