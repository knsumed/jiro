/* What Linux programs share, and what they must not: file offsets after
 * dup and fork, files deleted or renamed while open, futexes and memory
 * between processes, and the pages fork shares until one is written
 * (copy on write), by the program or by the kernel for it. Prints
 * "share: ok"; works the same on Linux. MIT. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("share: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)
#define PG 4096
#define FUTEX_WAIT 0
#define FUTEX_WAKE 1

static int ended_with(pid_t c, int code) {
    int st;
    return waitpid(c, &st, 0) == c && WIFEXITED(st) && WEXITSTATUS(st) == code;
}

static long now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

/* The whole of file `p` is `want`. */
static int holds(const char *p, const char *want) {
    char b[64] = {0};
    int fd = open(p, O_RDONLY);
    int n = fd < 0 ? -1 : (int)read(fd, b, sizeof b - 1);
    if (fd >= 0) close(fd);
    return n == (int)strlen(want) && !strcmp(b, want);
}

static int offsets(void) {
    int a = open("/tmp/off", O_RDWR | O_CREAT | O_TRUNC, 0644);
    CHECK(a >= 0, "open off");
    int b = dup(a), c = fcntl(a, F_DUPFD, 20);
    CHECK(write(a, "ab", 2) == 2 && lseek(b, 0, SEEK_CUR) == 2 && lseek(c, 0, SEEK_CUR) == 2, "offset after dup");
    pid_t p = fork();
    if (p == 0) _exit(write(b, "cd", 2) == 2 ? 0 : 1);
    CHECK(ended_with(p, 0) && lseek(a, 0, SEEK_CUR) == 4, "offset after fork");
    CHECK(write(a, "ef", 2) == 2 && holds("/tmp/off", "abcdef"), "nothing overwritten");
    int again = open("/tmp/off", O_RDONLY);
    CHECK(lseek(again, 0, SEEK_CUR) == 0, "opened again: its own offset");
    CHECK(fcntl(b, F_SETFL, O_APPEND) == 0 && (fcntl(a, F_GETFL) & O_APPEND), "flags shared");
    close(a); close(b); close(c); close(again);
    unlink("/tmp/off");
    return 0;
}

static int names(void) {
    char b[64] = {0};
    int fd = open("/tmp/gone", O_RDWR | O_CREAT | O_TRUNC, 0644);
    CHECK(fd >= 0 && write(fd, "one ", 4) == 4, "open gone");
    CHECK(unlink("/tmp/gone") == 0 && access("/tmp/gone", F_OK) == -1, "unlink an open file");
    int other = open("/tmp/gone", O_RDWR | O_CREAT | O_EXCL, 0644);
    CHECK(other >= 0 && write(other, "other", 5) == 5, "the name is free");
    CHECK(write(fd, "two", 3) == 3 && pread(fd, b, 60, 0) == 7 && !strcmp(b, "one two"), "write and read a deleted file");
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 7, "fstat a deleted file");
    int kept = dup(fd);
    close(fd);
    CHECK(lseek(kept, 0, SEEK_SET) == 0 && read(kept, b, 3) == 3, "deleted, one copy closed");
    CHECK(holds("/tmp/gone", "other"), "the new file");
    /* Replaced by a rename: who has the old one open keeps it. */
    int n = open("/tmp/new", O_RDWR | O_CREAT | O_TRUNC, 0644);
    CHECK(write(n, "new", 3) == 3 && rename("/tmp/new", "/tmp/gone") == 0, "rename over an open file");
    memset(b, 0, sizeof b);
    CHECK(pread(other, b, 60, 0) == 5 && !strcmp(b, "other"), "the replaced file");
    CHECK(write(n, "er", 2) == 2 && holds("/tmp/gone", "newer"), "a renamed file goes on");
    close(kept); close(other); close(n);
    /* In a renamed folder. */
    mkdir("/tmp/d1", 0755);
    int f = open("/tmp/d1/x", O_RDWR | O_CREAT | O_TRUNC, 0644);
    CHECK(rename("/tmp/d1", "/tmp/d2") == 0 && write(f, "in", 2) == 2 && holds("/tmp/d2/x", "in"), "renamed folder");
    close(f);
    CHECK(unlink("/tmp/d2/x") == 0 && rmdir("/tmp/d2") == 0 && unlink("/tmp/gone") == 0, "clean up");
    /* Mapped: read after it is closed and deleted. */
    static unsigned char page[PG];
    f = open("/tmp/map", O_RDWR | O_CREAT | O_TRUNC, 0644);
    for (int i = 0; i < 20; i++) { memset(page, i + 1, PG); write(f, page, i < 19 ? PG : 100); }
    unsigned char *m = mmap(0, 24 * PG, PROT_READ | PROT_WRITE, MAP_PRIVATE, f, 0);
    CHECK(m != MAP_FAILED, "map a file");
    close(f);
    CHECK(m[3 * PG] == 4 && unlink("/tmp/map") == 0, "unlink a mapped file");
    m[5 * PG] = 99;
    for (int i = 18; i >= 0; i--) CHECK(m[i * PG + 9] == i + 1 && m[i * PG + PG - 1] == i + 1, "a page of a deleted file");
    CHECK(m[19 * PG + 99] == 20 && m[19 * PG + 100] == 0 && m[19 * PG + PG - 1] == 0, "zeros past its end");
    munmap(m, 24 * PG);
    /* The hidden files are gone, or at least not shown. */
    DIR *d = opendir("/tmp");
    struct dirent *e;
    while (d && (e = readdir(d))) CHECK(strncmp(e->d_name, ".gone", 5), "a deleted file is shown");
    if (d) closedir(d);
    return 0;
}

static long futex(int *w, int op, int v, struct timespec *t) { return syscall(SYS_futex, w, op, v, t, 0, 0); }

/* A word both see at `mine`, the child at `his`. */
static int wake_other(int *mine, int *his, const char *what) {
    struct timespec t = { 10, 0 };
    *mine = 0;
    pid_t c = fork();
    if (c == 0) {
        usleep(100000);
        *his = 1;
        _exit(futex(his, FUTEX_WAKE, 1, 0) == 1 ? 0 : 1);
    }
    while (*(volatile int *)mine == 0)
        CHECK(futex(mine, FUTEX_WAIT, 0, &t) == 0 || errno == EAGAIN, what);
    CHECK(ended_with(c, 0), what);
    return 0;
}

static int between(void) {
    int *w = mmap(0, PG, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    CHECK(w != MAP_FAILED, "shared anonymous");
    if (wake_other(w, w, "futex in shared anonymous memory")) return 1;
    munmap(w, PG);
    int m = memfd_create("share", 0);
    CHECK(m >= 0 && ftruncate(m, 3 * PG) == 0, "memfd");
    char *a = mmap(0, 3 * PG, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0);
    char *b = mmap(0, PG, PROT_READ | PROT_WRITE, MAP_SHARED, m, 2 * PG);
    CHECK(a != MAP_FAILED && b != MAP_FAILED, "map memfd");
    if (wake_other((int *)(a + 2 * PG + 8), (int *)(b + 8), "futex in a memfd")) return 1;
    munmap(a, 3 * PG); munmap(b, PG); close(m);
    /* Many mapped and unmapped: each gives its place back. */
    for (int i = 0; i < 300; i++) {
        w = mmap(0, PG, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
        CHECK(w != MAP_FAILED && *w == 0, "many shared maps");
        *w = 1;
        munmap(w, PG);
    }
    w = mmap(0, PG, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    return wake_other(w, w, "futex after many maps");
}

#define N 64
static int all(const unsigned char *p, int from, int to, int v) {
    for (int i = from; i < to; i++) if (p[i * PG] != v || p[i * PG + PG - 1] != v) return 0;
    return 1;
}

static int copies(void) {
    unsigned char *p = mmap(0, N * PG, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED, "map");
    memset(p, 1, N * PG);
    int go[2], back[2];
    CHECK(pipe(go) == 0 && pipe(back) == 0, "pipes");
    int zero = open("/dev/zero", O_RDONLY);
    pid_t c = fork();
    if (c == 0) {
        char x;
        if (!all(p, 0, N, 1)) _exit(1);
        memset(p, 2, 8 * PG);                                 /* written here */
        if (read(zero, p + 8 * PG + 7, 4 * PG) != 4 * PG) _exit(2); /* by the kernel */
        if (mprotect(p + 16 * PG, 4 * PG, PROT_READ) || mprotect(p + 16 * PG, 4 * PG, PROT_READ | PROT_WRITE)) _exit(3);
        memset(p + 16 * PG, 3, 4 * PG);
        madvise(p + 24 * PG, 4 * PG, MADV_DONTNEED);
        if (!all(p, 24, 28, 0)) _exit(4);
        munmap(p + 32 * PG, 4 * PG);
        /* A grandchild writes what both others still share. */
        pid_t g = fork();
        if (g == 0) {
            memset(p + 40 * PG, 9, 4 * PG);
            _exit(all(p, 0, 8, 2) && all(p, 40, 44, 9) ? 0 : 1);
        }
        if (!ended_with(g, 0) || !all(p, 40, 44, 1)) _exit(5);
        write(back[1], "x", 1);
        if (read(go[0], &x, 1) != 1) _exit(6);
        /* The parent wrote and unmapped its own meanwhile. */
        _exit(all(p, 48, 60, 1) && all(p, 0, 8, 2) ? 0 : 7);
    }
    char x;
    CHECK(read(back[0], &x, 1) == 1 && all(p, 0, N, 1), "the parent's pages are its own");
    CHECK(read(zero, p + 48 * PG, 4 * PG) == 4 * PG, "read into shared pages");
    memset(p + 52 * PG, 5, 4 * PG);
    munmap(p + 56 * PG, 4 * PG);
    write(go[1], "x", 1);
    CHECK(ended_with(c, 0), "the child's pages are its own");
    CHECK(all(p, 48, 52, 0) && all(p, 52, 56, 5) && all(p, 60, 64, 1), "the parent's writes");
    /* A child killed while it shares everything. */
    c = fork();
    if (c == 0) for (;;) pause();
    kill(c, SIGKILL);
    waitpid(c, 0, 0);
    memset(p, 6, 48 * PG);
    CHECK(all(p, 0, 48, 6), "after a killed child");
    munmap(p, N * PG);
    close(go[0]); close(go[1]); close(back[0]); close(back[1]); close(zero);
    return 0;
}

/* Memory comes back: 40 children that write all they share. */
static int leaks(void) {
    struct sysinfo a, b;
    size_t size = 4 << 20;
    unsigned char *p = mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(p, 1, size);
    sysinfo(&a);
    for (int i = 0; i < 40; i++) {
        pid_t c = fork();
        if (c == 0) { memset(p, 2, size); _exit(0); }
        CHECK(ended_with(c, 0) && p[size - 1] == 1, "a child of many");
    }
    sysinfo(&b);
    unsigned long fa = a.freeram * a.mem_unit, fb = b.freeram * b.mem_unit;
    CHECK(fb + (32 << 20) > fa, "memory after 40 forks");
    munmap(p, size);
    return 0;
}

static int speed(void) {
    size_t size = 128 << 20;
    unsigned char *p = mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED, "map 128 MiB");
    for (size_t i = 0; i < size; i += PG) p[i] = 1;
    long t = now_ms();
    for (int i = 0; i < 4; i++) {
        pid_t c = fork();
        if (c == 0) _exit(p[size - PG]);
        CHECK(ended_with(c, 1), "fork with 128 MiB");
    }
    printf("share: fork with 128 MiB: %ld ms\n", (now_ms() - t) / 4);
    munmap(p, size);
    int fd = open("/lib/ld-musl-x86_64.so.1", O_RDONLY);
    struct stat st;
    if (fd >= 0 && fstat(fd, &st) == 0) {
        for (int k = 0; k < 2; k++) {
            t = now_ms();
            volatile unsigned char *m = mmap(0, st.st_size, PROT_READ, MAP_PRIVATE, fd, 0);
            unsigned s = 0;
            for (long i = 0; i < st.st_size; i += PG) s += m[i];
            munmap((void *)m, st.st_size);
            printf("share: %ld KiB mapped and read: %ld ms (%u)\n", (long)st.st_size >> 10, now_ms() - t, s & 1);
        }
        close(fd);
    }
    return 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IONBF, 0);
    if (argc > 1) return speed();
    if (offsets() || names() || between() || copies() || leaks() || speed()) return 1;
    printf("share: ok\n");
    return 0;
}
