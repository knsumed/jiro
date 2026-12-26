/* Several CPUs at once: `speed`, are four threads and four programs about
 * four times as fast as one; `stress`, memory, threads, programs, signals and
 * futexes on all of them together; `hostile`, a program whose threads change
 * its memory while jinxed looks at it. (Checked with -smp 4.) */
#define _GNU_SOURCE
#include <errno.h>
#include <x86intrin.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define PAGE 4096
#define CPUS 4

static void bad(const char *what) {
    printf("cpus: wrong: %s (errno %d)\n", what, errno);
    fflush(stdout);
    _exit(1);
}

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

/* --- speed --- */

static uint64_t work(uint64_t n) {
    uint64_t x = 88172645463325252ull;
    while (n--) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
    }
    return x;
}

static uint64_t amount;
static _Atomic unsigned seen;

static void *busy(void *arg) {
    volatile uint64_t x = work(amount);
    (void)x;
    atomic_fetch_or(&seen, 1u << sched_getcpu());
    return arg;
}

static double threads(int n) {
    pthread_t t[CPUS];
    double from = now();
    for (int i = 0; i < n; i++)
        if (pthread_create(&t[i], 0, busy, 0)) bad("pthread_create");
    for (int i = 0; i < n; i++) pthread_join(t[i], 0);
    return now() - from;
}

static double programs(int n) {
    double from = now();
    for (int i = 0; i < n; i++) {
        pid_t p = fork();
        if (p < 0) bad("fork");
        if (!p) {
            busy(0);
            _exit(0);
        }
    }
    for (int i = 0; i < n; i++) wait(0);
    return now() - from;
}

static int speed(void) {
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    printf("cpus: %ld of %ld online\n", n, sysconf(_SC_NPROCESSORS_CONF));
    /* As much as takes one CPU about a second and a half. */
    amount = 4000000;
    double one = threads(1);
    amount = amount * 1.5 / one;
    one = threads(1);
    seen = 0;
    double four = threads(CPUS);
    printf("cpus: speed: 4 threads %.2f times one, on CPUs %#x\n", CPUS * one / four, seen);
    one = programs(1);
    four = programs(CPUS);
    printf("cpus: speed: 4 programs %.2f times one\n", CPUS * one / four);

    cpu_set_t set;
    if (sched_getaffinity(0, sizeof set, &set) || CPU_COUNT(&set) != n) bad("sched_getaffinity");
    for (int c = 0; c < n; c++) {
        CPU_ZERO(&set);
        CPU_SET(c, &set);
        if (sched_setaffinity(0, sizeof set, &set)) bad("sched_setaffinity");
        for (int i = 0; i < 50; i++) {
            if (sched_getcpu() != c) bad("ran on a CPU it did not ask for");
            sched_yield();
        }
    }
    CPU_ZERO(&set);
    CPU_SET(63, &set);
    if (n < 64 && (sched_setaffinity(0, sizeof set, &set) != -1 || errno != EINVAL)) bad("a CPU that is not there");
    /* The time of all threads is the program's: more than went by. */
    struct timespec t;
    double from = now(), used;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t);
    used = t.tv_sec + t.tv_nsec / 1e9;
    CPU_ZERO(&set);
    for (int c = 0; c < n; c++) CPU_SET(c, &set);
    sched_setaffinity(0, sizeof set, &set);
    threads(CPUS);
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t);
    used = t.tv_sec + t.tv_nsec / 1e9 - used;
    used /= now() - from;
    /* A busy host takes some of it: one after the other would be 1. */
    printf("cpus: %.2f CPUs used at once\n", used);
    if (n >= CPUS && used < 2) bad("the threads did not run at the same time");
    puts("cpus: speed ok");
    return 0;
}

/* --- stress --- */

static double until;
static _Atomic long turns;

/* A page of its own, taken away and given back with another meaning: what
 * another CPU remembers of it would show. */
static __thread sigjmp_buf out;
static void fault(int sig) { (void)sig; siglongjmp(out, 1); }

static char *_Atomic shown;
static void *looks(void *arg) {
    /* Reads and writes what the others map, protect and unmap. */
    while (now() < until) {
        char *p = shown;
        if (p && !sigsetjmp(out, 1)) {
            for (int i = 0; i < 2000; i++) {
                *(volatile char *)(p + 8 * (i % 500)) = 1;
                (void)*(volatile char *)p;
            }
        }
    }
    return arg;
}

static void *maps(void *arg) {
    do {
        size_t len = PAGE * (1 + turns % 40);
        char *p = mmap(0, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (p == MAP_FAILED) bad("mmap");
        /* (At the end of each: a late `looks` may write the start.) */
        for (size_t i = PAGE - 1; i < len; i += PAGE)
            if (p[i]) bad("a new page has something of another");
        shown = p;
        for (int i = 0; i < 3; i++) {
            if (mprotect(p, len, PROT_READ)) bad("mprotect");
            /* Nobody writes now: what is there stays. */
            char a = p[8];
            for (int k = 0; k < 300; k++)
                if (*(volatile char *)(p + 8) != a) bad("a page only to read was written");
            if (mprotect(p, len, PROT_READ | PROT_WRITE)) bad("mprotect");
        }
        shown = 0;
        if (munmap(p, len)) bad("munmap");
        turns++;
    } while (now() < until);
    return arg;
}

/* Many threads touch the same new pages at once. */
static _Atomic int ready;
static char *fresh;
static void *touches(void *arg) {
    ready++;
    while (ready < CPUS) ;
    for (int i = 0; i < 64; i++) atomic_fetch_add((_Atomic int *)(fresh + i * PAGE), 1);
    return arg;
}

static void together(void) {
    fresh = mmap(0, 64 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    /* Copy on write by all at once, too. */
    for (int round = 1; round <= 2; round++) {
        pid_t p = round == 2 ? fork() : 0;
        if (round == 2 && !p) {
            usleep(1000);
            for (int i = 0; i < 64; i++)
                if (*(int *)(fresh + i * PAGE) != CPUS) _exit(1);
            _exit(0);
        }
        pthread_t t[CPUS];
        ready = 0;
        for (int i = 0; i < CPUS; i++)
            if (pthread_create(&t[i], 0, touches, 0)) bad("pthread_create");
        for (int i = 0; i < CPUS; i++) pthread_join(t[i], 0);
        for (int i = 0; i < 64; i++)
            if (*(int *)(fresh + i * PAGE) != CPUS * round) bad("a page touched by all at once lost a write");
        int st = 0;
        if (round == 2 && (waitpid(p, &st, 0) != p || st)) bad("a child saw what its parent wrote");
    }
    munmap(fresh, 64 * PAGE);
}

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
static long count, passed;
static void *counts(void *arg) {
    long mine = 0;
    while (now() < until) {
        for (int i = 0; i < 200; i++) {
            pthread_mutex_lock(&lock);
            count++;
            pthread_mutex_unlock(&lock);
            mine++;
        }
        pthread_mutex_lock(&lock);
        passed++;
        pthread_cond_broadcast(&cond);
        struct timespec t;
        clock_gettime(CLOCK_REALTIME, &t);
        if ((t.tv_nsec += 2000000) >= 1000000000) t.tv_nsec -= 1000000000, t.tv_sec++;
        pthread_cond_timedwait(&cond, &lock, &t);
        pthread_mutex_unlock(&lock);
    }
    (void)arg;
    return (void *)mine;
}

static _Atomic int got;
static void usr1(int sig) { (void)sig; got++; }

static char *self;

static void memory_program(void) {
    /* `maps` last, and nothing else maps memory here: a late `looks` writes
     * where `maps` had some, so nobody else's may come there. */
    pthread_t t[5];
    signal(SIGSEGV, fault);
    for (int i = 0; i < 5; i++)
        if (pthread_create(&t[i], 0, i < 3 ? looks : i < 4 ? counts : maps, 0)) bad("pthread_create");
    for (int i = 0; i < 5; i++) pthread_join(t[i], 0);
}

static void touch_program(void) {
    while (now() < until) together();
}

static void futex_program(void) {
    pthread_t t[6];
    long sum = 0;
    for (int i = 0; i < 6; i++)
        if (pthread_create(&t[i], 0, counts, 0)) bad("pthread_create");
    for (int i = 0; i < 6; i++) {
        void *n;
        pthread_join(t[i], &n);
        sum += (long)n;
    }
    if (sum != count) bad("a mutex let two in");
}

/* A lock with FUTEX_LOCK_PI: taken and given up without a call by one CPU
 * while the kernel marks for another that it waits. */
static pthread_mutex_t handed;
static long under;
static void *hands(void *arg) {
    long mine = 0;
    (void)arg;
    while (now() < until)
        for (int i = 0; i < 200; i++, mine++) {
            if (pthread_mutex_lock(&handed)) bad("a PI mutex would not lock");
            under++;
            if (pthread_mutex_unlock(&handed)) bad("a PI mutex would not unlock");
        }
    return (void *)mine;
}

static void handed_program(void) {
    pthread_t t[4];
    pthread_mutexattr_t a;
    long sum = 0;
    pthread_mutexattr_init(&a);
    if (pthread_mutexattr_setprotocol(&a, PTHREAD_PRIO_INHERIT) || pthread_mutex_init(&handed, &a)) bad("no PI mutex");
    alarm(60);
    for (int i = 0; i < 4; i++)
        if (pthread_create(&t[i], 0, hands, 0)) bad("pthread_create");
    for (int i = 0; i < 4; i++) {
        void *n;
        pthread_join(t[i], &n);
        sum += (long)n;
    }
    if (sum != under) bad("a PI mutex let two in");
}

static void *spins(void *arg) {
    for (;;) (void)*(volatile int *)arg;
    return arg;
}

static void process_program(void) {
    int zero = 0;
    signal(SIGUSR1, usr1);
    while (now() < until) {
        /* One that runs on is ended, with its threads, from another CPU. */
        pid_t p = fork();
        if (p < 0) bad("fork");
        if (!p) {
            pthread_t t;
            for (int i = 0; i < 3; i++) pthread_create(&t, 0, spins, &zero);
            spins(&zero);
        }
        usleep(3000);
        /* A signal gets to one that never calls jinxed. */
        pid_t q = fork();
        if (!q) {
            int was = got;
            kill(getppid(), SIGUSR1);
            while (got == was) ;
            _exit(9);
        }
        int st;
        while (!got) ;
        got = 0;
        usleep(1000);
        kill(q, SIGUSR1);
        if (waitpid(q, &st, 0) != q || !WIFEXITED(st) || WEXITSTATUS(st) != 9) bad("a signal to one that runs");
        kill(p, SIGKILL);
        if (waitpid(p, &st, 0) != p || !WIFSIGNALED(st) || WTERMSIG(st) != SIGKILL) bad("kill of one that runs");
        /* exec from a program with threads. */
        p = fork();
        if (!p) {
            pthread_t t;
            pthread_create(&t, 0, spins, &zero);
            execl(self, self, "nothing", (char *)0);
            _exit(1);
        }
        if (waitpid(p, &st, 0) != p || !WIFEXITED(st) || WEXITSTATUS(st) != 5) bad("exec");
    }
}

static void pipe_program(void) {
    int a[2], b[2];
    if (pipe(a) || pipe(b)) bad("pipe");
    pid_t p = fork();
    if (!p) {
        int v;
        close(a[1]);
        while (read(a[0], &v, sizeof v) == sizeof v) {
            v++;
            if (write(b[1], &v, sizeof v) != sizeof v) _exit(1);
        }
        _exit(0);
    }
    for (int i = 0; now() < until; i++) {
        int v = i;
        if (write(a[1], &v, sizeof v) != sizeof v || read(b[0], &v, sizeof v) != sizeof v || v != i + 1) bad("pipe");
    }
    close(a[1]);
    int st;
    if (waitpid(p, &st, 0) != p || st) bad("the end of the pipe");
}

/* The AVX registers and the rounding mode go with a thread from CPU to CPU. */
__attribute__((target("avx"))) static void *keeps(void *arg) {
    long me = (long)arg, n = sysconf(_SC_NPROCESSORS_ONLN);
    uint64_t v = me * 0x0101010101010101ull, is[4];
    unsigned mode = 0x1f80 | (me & 3) << 13, is_mode, usual = 0x1f80;
    for (long i = me; now() < until; i++) {
        cpu_set_t set;
        CPU_ZERO(&set);
        CPU_SET(i % n, &set);
        sched_setaffinity(0, sizeof set, &set);
        for (int k = 0; k < 10; k++) {
            __asm__ volatile("vbroadcastsd %2, %%ymm9\n ldmxcsr %3\n mov %5, %%eax\n syscall\n mov $100000, %%ecx\n"
                             "1: dec %%ecx\n jnz 1b\n vmovups %%ymm9, %0\n stmxcsr %1\n ldmxcsr %4"
                             : "=m"(is), "=m"(is_mode) : "m"(v), "m"(mode), "m"(usual), "i"(SYS_sched_yield) : "rax", "rcx", "r11", "xmm9", "memory");
            for (int j = 0; j < 4; j++)
                if (is[j] != v) bad("another thread's AVX registers");
            if ((is_mode & ~0x3f) != mode) bad("another thread's rounding mode");
        }
    }
    return arg;
}

static void register_program(void) {
    pthread_t t[CPUS + 2];
    if (!__builtin_cpu_supports("avx")) return;
    for (long i = 0; i < CPUS + 2; i++)
        if (pthread_create(&t[i], 0, keeps, (void *)(i + 1))) bad("pthread_create");
    for (int i = 0; i < CPUS + 2; i++) pthread_join(t[i], 0);
}

static int all(void (*const what[])(void), int n) {
    for (int i = 0; i < n; i++) {
        pid_t p = fork();
        if (p < 0) bad("fork");
        if (!p) {
            what[i]();
            _exit(0);
        }
    }
    int fine = 1, st;
    for (int i = 0; i < n; i++)
        if (wait(&st) < 0 || st) {
            printf("cpus: wrong: one ended with status %#x\n", st);
            fine = 0;
        }
    return fine;
}

/* --- hostile --- */

/* Memory that changes all the time. */
static char *shared;
static void *flips(void *arg) {
    static const char *const names[] = {"/arcane/system/x", "a/../../../b", "\xf0\x9f\x98\x80\xff", "\xe2\x82", "/dev/null", "", "/proc/self/maps"};
    for (unsigned i = 0; now() < until; i++) {
        if (!sigsetjmp(out, 1)) {
            strcpy(shared, names[i % 7]);
            shared[1 + i % 300] = i;
            memset(shared + 1024 + i % 512, i, 64);
        }
    }
    return arg;
}

/* The memory goes, comes back and changes its rights. */
static void *shakes(void *arg) {
    for (unsigned i = 0; now() < until; i++) {
        switch (i % 4) {
        case 0: mprotect(shared, PAGE, PROT_READ); break;
        case 1: mprotect(shared, 2 * PAGE, PROT_READ | PROT_WRITE); break;
        case 2: madvise(shared, 2 * PAGE, MADV_DONTNEED); break;
        default: mmap(shared, 2 * PAGE, PROT_READ | PROT_WRITE, MAP_FIXED | MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        }
    }
    return arg;
}

static void *calls(void *arg) {
    int p[2], s[2];
    if (pipe2(p, O_NONBLOCK) || socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, s)) bad("files");
    static const int numbers[] = {SYS_open, SYS_stat, SYS_lstat, SYS_access, SYS_readlink, SYS_chdir, SYS_statfs};
    for (unsigned i = 0; now() < until; i++) {
        if (sigsetjmp(out, 1)) continue;
        int fd = syscall(numbers[i % 7], shared, i % 7 == 0 ? (long)O_RDONLY : (long)shared + 2048, 100);
        if (i % 7 == 0 && fd > 2) close(fd);
        syscall(SYS_write, p[1], shared, 3000);
        syscall(SYS_read, p[0], shared + 100, 5000);
        syscall(SYS_writev, s[0], shared + 1024, 8);
        syscall(SYS_sendmsg, s[0], shared + 1024, MSG_DONTWAIT | MSG_NOSIGNAL);
        syscall(SYS_recvmsg, s[1], shared + 1024, MSG_DONTWAIT);
        int u = socket(AF_UNIX, SOCK_STREAM, 0);
        *(volatile short *)(shared + 1536) = AF_UNIX;
        syscall(SYS_bind, u, shared + 1536, 40);
        syscall(SYS_connect, u, shared + 1536, 90);
        close(u);
        static const struct timespec at_once;
        syscall(SYS_ppoll, shared + 1024, 20, &at_once, 0, 8);
        syscall(SYS_futex, shared + 1024, 128 | 1, 5);
        syscall(SYS_mincore, shared, 2 * PAGE, shared + 1024);
        turns++;
    }
    return arg;
}

static void races(void) {
    pthread_t t[6];
    shared = mmap(0, 2 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    signal(SIGSEGV, fault);
    signal(SIGPIPE, SIG_IGN);
    for (int i = 0; i < 6; i++)
        if (pthread_create(&t[i], 0, i < 2 ? flips : i < 3 ? shakes : calls, 0)) bad("pthread_create");
    for (int i = 0; i < 6; i++) pthread_join(t[i], 0);
    if (!turns) bad("no turn of calls");
}

/* Frames of signal handlers another thread writes over. It may crash, only
 * itself. */
static char stack[1 << 16];
static void *scribbles(void *arg) {
    unsigned seed = 1;
    for (;;) {
        seed = seed * 1103515245 + 12345;
        ((volatile uint64_t *)(stack + sizeof stack - 2048))[seed / 65536 % 256] = (uint64_t)seed << (seed % 48);
    }
    return arg;
}

static void nothing(int sig) { (void)sig; }

static void frames(void) {
    while (now() < until) {
        pid_t p = fork();
        if (p < 0) bad("fork");
        if (!p) {
            pthread_t t;
            stack_t alt = {.ss_sp = stack, .ss_size = sizeof stack};
            sigaltstack(&alt, 0);
            struct sigaction act = {.sa_handler = nothing, .sa_flags = SA_ONSTACK};
            sigaction(SIGUSR1, &act, 0);
            pthread_create(&t, 0, scribbles, 0);
            for (;;) raise(SIGUSR1);
        }
        /* (Its mask may be anything by now.) */
        usleep(50000);
        kill(p, SIGKILL);
        waitpid(p, 0, 0);
    }
}

/* Writes in pages while they are taken from it: the frames are other
 * programs' then, whose new pages must hold zeros only. */
static char *_Atomic given;
static void *hammers(void *arg) {
    while (now() < until) {
        char *p = given;
        if (p && !sigsetjmp(out, 1))
            for (int i = 0; i < 20000; i++) *(volatile uint64_t *)(p + PAGE * (i % 128)) = ~0ull;
    }
    return arg;
}

static void stale(void) {
    pthread_t t[2];
    signal(SIGSEGV, fault);
    for (int i = 0; i < 2; i++)
        if (pthread_create(&t[i], 0, hammers, 0)) bad("pthread_create");
    while (now() < until) {
        char *p = mmap(0, 128 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (p == MAP_FAILED) bad("mmap");
        given = p;
        sched_yield();
        munmap(p, 128 * PAGE);
        given = 0;
    }
    for (int i = 0; i < 2; i++) pthread_join(t[i], 0);
}

static void takes(void) {
    while (now() < until) {
        uint64_t *p = mmap(0, 256 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (p == MAP_FAILED) bad("mmap");
        for (int k = 0; k < 4; k++)
            for (int i = 0; i < 256; i++) {
                if (p[i * 512] != (k ? 7u : 0u)) bad("another program wrote in this one");
                p[i * 512] = p[i * 512 + 511] = 7;
            }
        munmap(p, 256 * PAGE);
    }
}

/* Two threads touch new pages at the same moment: neither may see what
 * another program (`takes`) left in them. */
static _Atomic long go, looked;
static void look(void) {
    for (int i = 0; i < 256; i++)
        if (*(volatile uint64_t *)(fresh + i * PAGE + PAGE - 8)) bad("a new page with something in it");
}
static void *peeks(void *arg) {
    for (long r = 1;; r++) {
        while (go != r)
            if (go < 0) return arg;
        look();
        looked = r;
    }
}

static void new_pages(void) {
    pthread_t t;
    if (pthread_create(&t, 0, peeks, 0)) bad("pthread_create");
    for (long r = 1; now() < until; r++) {
        fresh = mmap(0, 256 * PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (fresh == MAP_FAILED) bad("mmap");
        go = r;
        look();
        while (looked != r) ;
        munmap(fresh, 256 * PAGE);
    }
    go = -1;
    pthread_join(t, 0);
}

/* The limit of files changes after it was checked: it may not pass the
 * highest one the program has. */
static struct rlimit files = {10, 64};
static void *raises(void *arg) {
    while (now() < until)
        for (int i = 0; i < 1000000; i++) *(volatile rlim_t *)&files.rlim_cur = i % 2 ? 200 : 10;
    return arg;
}

static void limits(void) {
    pthread_t t;
    struct rlimit most = {64, 64};
    if (setrlimit(RLIMIT_NOFILE, &most) || pthread_create(&t, 0, raises, 0)) bad("setrlimit");
    while (now() < until)
        for (int i = 0; i < 100; i++) {
            syscall(SYS_prlimit64, 0, RLIMIT_NOFILE, &files, 0);
            if (fcntl(0, F_DUPFD, 100) >= 0) bad("more files than the highest limit");
        }
    pthread_join(t, 0);
}

/* --- storm --- */

/* A fork bomb, killed whole once the table is full; before that some of it
 * ends, faults, waits, signals the others and has threads. Round after round. */
static void nobody(int sig) { (void)sig; }
static void *sits(void *arg) { pause(); return arg; }
static void one(int n) {
    pthread_t t;
    signal(SIGUSR1, nobody);
    switch (n % 6) {
    case 0: _exit(n);
    case 1: *(volatile int *)0 = 1; break;
    case 2: pthread_create(&t, 0, sits, 0); break;
    case 3: for (int i = 0; i < 20; i++) kill(0, SIGUSR1), sched_yield(); break;
    case 4: {
        pid_t p = fork();
        if (!p) { memset(malloc(300000), 1, 300000); _exit(0); }
        if (p > 0) waitpid(p, 0, 0);
        break;
    }
    }
    for (;;) pause();
}

static void bomb(volatile double *killed) {
    int n = 0;
    setpgid(0, 0);
    signal(SIGUSR1, nobody);
    for (pid_t p; (p = fork()) >= 0; n++) {
        if (!p) one(n);
        if (n % 7 == 6) waitpid(-1, 0, WNOHANG);
    }
    *killed = now();
    kill(0, SIGKILL);
    for (;;) pause();
}

static int storm(double seconds) {
    double end = now() + seconds, most = 0, end_most = 0;
    double *killed = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    int rounds = 0, st;
    while (now() < end) {
        double start = now();
        pid_t p = fork();
        if (!p) bomb(killed);
        /* The last round's may still be ending. */
        if (p < 0) { usleep(10000); continue; }
        if (waitpid(p, &st, 0) != p || !WIFSIGNALED(st) || WTERMSIG(st) != SIGKILL) bad("a bomb ended in another way");
        if (now() - start > most) most = now() - start;
        if (now() - *killed > end_most) end_most = now() - *killed;
        if (++rounds % 10 == 0) printf("cpus: storm: %d rounds, the longest %.1f s, the longest end %.1f s\n", rounds, most, end_most), fflush(stdout);
    }
    printf("cpus: storm ok, %d rounds, the longest %.1f s, the longest end %.1f s\n", rounds, most, end_most);
    return 0;
}

int main(int argc, char **argv) {
    const char *what = argc > 1 ? argv[1] : "speed";
    double seconds = argc > 2 ? atof(argv[2]) : 10;
    if (!strcmp(what, "nothing")) return 5;
    setvbuf(stdout, 0, _IOLBF, 0);
    self = argv[0];
    until = now() + seconds;
    if (!strcmp(what, "storm")) return storm(seconds);
    if (!strcmp(what, "stress")) {
        void (*const parts[])(void) = {memory_program, touch_program, futex_program, handed_program, process_program, pipe_program, register_program};
        if (!all(parts, 7)) return 1;
        puts("cpus: stress ok");
    } else if (!strcmp(what, "hostile")) {
        void (*const parts[])(void) = {races, frames, stale, takes, new_pages, limits};
        /* The clock keeps up with the CPU's counter, though the CPU that
         * counts its ticks waits for the others most of the time. */
        double start = now(), quiet;
        unsigned long long from = __rdtsc();
        while (now() < start + 1) ;
        quiet = (__rdtsc() - from) / (now() - start);
        until = now() + seconds;
        if (!all(parts, 6)) return 1;
        double lost = 1 - quiet * (now() - start) / (__rdtsc() - from);
        printf("cpus: the clock lost %.1f %%\n", lost * 100);
        if (lost > 0.05 || lost < -0.05) bad("the clock does not keep up");
        puts("cpus: hostile ok");
    } else {
        return speed();
    }
    return 0;
}
