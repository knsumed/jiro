#define _GNU_SOURCE
/* /proc, /sys and /dev of jinxed, as C libraries and tools use them: read at
 * any offset, listed in small pieces, their types, what they say of this
 * program, its children and its sockets, shared memory with a name. MIT. */
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <sys/times.h>
#include <sys/vfs.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("proc: failed: %s (errno %d)\n", what, errno); exit(1); } } while (0)

static char all[1 << 17];

/* The whole of `path`, read `step` bytes at a time. */
static char *slurp(const char *path, int step) {
    int fd = open(path, O_RDONLY), n = 0, k;
    CHECK(fd >= 0, path);
    while (n < (int)sizeof all - step - 1 && (k = read(fd, all + n, step)) > 0) n += k;
    CHECK(k == 0, path);
    all[n] = 0;
    close(fd);
    return all;
}

static int fails(int r, int with) { return r == -1 && errno == with; }

static int kind(const char *path) {
    struct stat s;
    CHECK(lstat(path, &s) == 0, path);
    return s.st_mode & S_IFMT;
}

/* How many names a folder has, read with a buffer of `size` bytes; each
 * must be there once, with the type `lstat` tells. */
static int listed(const char *path, int size) {
    static char seen[400][64];
    char b[4096], whole[512];
    int fd = open(path, O_RDONLY | O_DIRECTORY), n = 0, k;
    CHECK(fd >= 0, path);
    while ((k = syscall(SYS_getdents64, fd, b, size)) > 0) {
        for (int at = 0; at < k; ) {
            struct dirent *d = (void *)(b + at);
            CHECK(d->d_reclen && strlen(d->d_name) < 64 && n < 400, "a name");
            for (int i = 0; i < n; i++) CHECK(strcmp(seen[i], d->d_name), "a name twice");
            strcpy(seen[n++], d->d_name);
            snprintf(whole, sizeof whole, "%s/%s", path, d->d_name);
            CHECK(kind(whole) == DTTOIF(d->d_type), whole);
            at += d->d_reclen;
        }
    }
    CHECK(k == 0, path);
    close(fd);
    return n;
}

static long field(const char *stat, int n) {
    const char *p = strrchr(stat, ')') + 2;
    for (int i = 3; i < n; i++) p = strchr(p, ' ') + 1;
    return atol(p);
}

static long burn(int ms) {
    struct timespec a, b;
    volatile long x = 0;
    clock_gettime(CLOCK_MONOTONIC, &a);
    do {
        for (int i = 0; i < 100000; i++) x += i;
        clock_gettime(CLOCK_MONOTONIC, &b);
    } while ((b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000 < ms);
    return x;
}

static void *thread(void *arg) {
    char p[64], to[64] = { 0 };
    prctl(PR_SET_NAME, "a-very-long-thread-name");
    snprintf(p, sizeof p, "/proc/self/task/%d/comm", gettid());
    CHECK(!strcmp(slurp(p, 100), "a-very-long-thr\n"), "a thread's name");
    CHECK(readlink("/proc/thread-self", to, 63) > 0, "thread-self");
    snprintf(p, sizeof p, "%d/task/%d", getpid(), gettid());
    CHECK(!strcmp(p, to), "thread-self is this thread");
    CHECK(listed("/proc/self/task", 256) == 4, "two threads");
    return arg;
}

static void about_me(char **argv) {
    char p[256], to[256] = { 0 };
    struct stat a, b;
    CHECK(atoi(slurp("/proc/self/stat", 1)) == getpid(), "stat, a byte at a time");
    CHECK(getppid() == 1 && kill(getppid(), SIGTERM) == -1 && strstr(slurp("/proc/1/stat", 99), "1 (jsh) ") == all, "jsh is process 1");
    slurp("/proc/self/stat", 1);
    CHECK(field(all, 4) == getppid() && field(all, 20) == 1, "its parent and threads");
    CHECK(strstr(slurp("/proc/self/status", 3), "\nState:\tR (running)\n"), "status");
    CHECK(!strcmp(slurp("/proc/self/comm", 100), "proc\n"), "comm");
    int fd = open("/proc/self/comm", O_WRONLY);
    CHECK(write(fd, "renamed\n", 8) == 8 && close(fd) == 0 && prctl(PR_GET_NAME, p) == 0 && !strcmp(p, "renamed"), "another name");
    fd = open("/proc/self/cmdline", O_RDONLY);
    int n = read(fd, p, sizeof p);
    CHECK(n == (int)(strlen(argv[0]) + strlen(argv[1]) + 2) && !strcmp(p, argv[0]) && !strcmp(p + strlen(p) + 1, argv[1]), "cmdline");
    CHECK(pread(fd, p, 3, 1) == 3 && !memcmp(p, argv[0] + 1, 3) && pread(fd, p, 3, 1 << 30) == 0, "cmdline, from the middle");
    close(fd);
    unsigned long *aux = (void *)slurp("/proc/self/auxv", 5);
    while (aux[0] && aux[0] != AT_ENTRY) aux += 2;
    CHECK(aux[0] == AT_ENTRY && aux[1] == getauxval(AT_ENTRY), "auxv");
    CHECK(!strncmp(slurp("/proc/self/environ", 5), "HOME=/arcane/home", 16), "environ");
    CHECK(readlink("/proc/self/exe", to, 255) > 0 && stat(to, &a) == 0 && stat("/proc/self/exe", &b) == 0 && a.st_ino == b.st_ino, "exe");
    CHECK(getcwd(p, sizeof p) && memset(to, 0, 256) && readlink("/proc/self/cwd", to, 255) > 0 && !strcmp(p, to), "cwd");
    CHECK(fails(open("/proc/self/exe", O_RDONLY | O_NOFOLLOW), ELOOP), "a link not followed");
    /* The area of this function is of this file. */
    slurp("/proc/self/maps", 4096);
    int found = 0, stack = 0;
    for (char *l = strtok(all, "\n"); l; l = strtok(0, "\n")) {
        unsigned long s, e, off, ino, major, minor;
        char r[5];
        CHECK(sscanf(l, "%lx-%lx %4s %lx %lx:%lx %lu", &s, &e, r, &off, &major, &minor, &ino) == 7, l);
        unsigned long here = (unsigned long)about_me;
        found |= s <= here && here < e && !strcmp(r, "r-xp") && ino == a.st_ino && makedev(major, minor) == a.st_dev && strchr(l, '/');
        stack |= s <= (unsigned long)&s && (unsigned long)&s < e && !strcmp(l + 73, "[stack]");
    }
    CHECK(found && stack, "maps");
    CHECK(strstr(slurp("/proc/self/smaps", 777), "Private_Dirty:") && strstr(slurp("/proc/self/smaps_rollup", 50), "[rollup]\nRss:"), "smaps");
    CHECK(strstr(slurp("/proc/self/limits", 64), "Max open files            1024 "), "limits");
    CHECK(strstr(slurp("/proc/mounts", 64), "proc /proc proc rw") && strstr(slurp("/proc/self/mountinfo", 64), " - sysfs sysfs "), "mounts");
    CHECK(!strcmp(slurp("/proc/self/cgroup", 64), "0::/\n"), "cgroup");
    fd = open("/proc/self/oom_score_adj", O_RDWR);
    CHECK(write(fd, "300", 3) == 3 && !strcmp(slurp("/proc/self/oom_score_adj", 9), "300\n"), "oom_score_adj");
    CHECK(fails(write(fd, "-5", 2), EACCES) && fails(write(fd, "x", 1), EINVAL), "not lower, nor nonsense");
    close(fd);
}

static void files(void) {
    char p[64], to[256] = { 0 };
    struct stat a, b;
    int fd = open("/arcane/home/proc-test.txt", O_RDWR | O_CREAT | O_TRUNC, 0644);
    CHECK(fd >= 0 && write(fd, "abcdef", 6) == 6 && lseek(fd, 4, SEEK_SET) == 4, "a file");
    snprintf(p, sizeof p, "/proc/self/fd/%d", fd);
    CHECK(readlink(p, to, 255) == 26 && !strcmp(to, "/arcane/home/proc-test.txt"), "what an open file is");
    CHECK(kind(p) == S_IFLNK && stat(p, &a) == 0 && fstat(fd, &b) == 0 && a.st_ino == b.st_ino && a.st_size == 6, "stat through it");
    int again = open(p, O_RDONLY);
    CHECK(read(again, to, 9) == 6 && close(again) == 0, "opened again, from its start");
    snprintf(p, sizeof p, "/proc/self/fdinfo/%d", fd);
    CHECK(strstr(slurp(p, 5), "pos:\t4\nflags:\t02\n"), "fdinfo");
    int n = listed("/proc/self/fd", 64);
    CHECK(n == listed("/dev/fd/", 4096), "the open files");
    close(fd);
    CHECK(fails(open(p, O_RDONLY), ENOENT) && listed("/proc/self/fd", 64) == n - 1, "one less");
    unlink("/arcane/home/proc-test.txt");
    int e[2];
    CHECK(pipe(e) == 0 && write(e[1], "thro", 4) == 4, "a pipe");
    snprintf(p, sizeof p, "/dev/fd/%d", e[0]);
    again = open(p, O_WRONLY | O_NONBLOCK);
    CHECK(write(again, "ugh", 3) == 3 && fcntl(again, F_GETFL) == (O_WRONLY | O_NONBLOCK) && close(again) == 0, "its other end");
    memset(to, 0, 256);
    close(e[1]);
    CHECK(readlink(p, to, 255) > 0 && !strncmp(to, "pipe:[", 6) && !strcmp(slurp(p, 7), "through"), "a pipe by its name");
    close(e[0]);
    int no[] = { eventfd(0, 0), socket(AF_UNIX, SOCK_STREAM, 0), socket(AF_INET, SOCK_STREAM, 0) };
    for (int i = 0; i < 3; i++) {
        snprintf(p, sizeof p, "/proc/self/fd/%d", no[i]);
        CHECK(no[i] >= 0 && fails(open(p, O_RDWR), ENXIO) && close(no[i]) == 0, "no second one of these");
    }
}

static void devices(void) {
    char b[16];
    struct statfs f;
    int fd = open("/dev/full", O_RDWR);
    CHECK(fd >= 0 && fails(write(fd, "x", 1), ENOSPC) && read(fd, b, 16) == 16 && b[0] == 0 && b[15] == 0, "/dev/full");
    close(fd);
    CHECK(kind("/dev/null") == S_IFCHR && kind("/dev/tty") == S_IFCHR && kind("/dev/stdin") == S_IFLNK && kind("/dev/shm") == S_IFDIR, "/dev");
    fd = open("/dev/stdout", O_WRONLY);
    CHECK(fd >= 0 && write(fd, "proc: by /dev/stdout\n", 21) == 21 && close(fd) == 0, "/dev/stdout");
    CHECK(statfs("/proc/self", &f) == 0 && f.f_type == 0x9fa0 && statfs("/sys", &f) == 0 && f.f_type == 0x62656572, "statfs");
    CHECK(listed("/proc", 128) > 14 && listed("/proc", 4096) > 14 && listed("/dev", 64) == 18 && listed("/sys", 64) == 7, "listed");
    CHECK(listed("/proc/self", 70) > 20 && listed("/sys/devices/system/cpu/cpu0/topology", 64) > 5 && listed("/sys/class/net/lo", 64) == 10, "deeper");
    int top = 0;
    DIR *d = opendir("/");
    for (struct dirent *e; (e = readdir(d)); ) top += !strcmp(e->d_name, "proc") + !strcmp(e->d_name, "sys") + !strcmp(e->d_name, "dev");
    closedir(d);
    CHECK(top == 3, "in / once each");
    char cpus[32] = "0\n";
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    if (n > 1) snprintf(cpus, sizeof cpus, "0-%ld\n", n - 1);
    CHECK(n >= 1 && !strcmp(slurp("/sys/devices/system/cpu/online", 9), cpus), "as many CPUs everywhere");
    CHECK(strstr(slurp("/proc/cpuinfo", 100), "\nflags\t\t: fpu ") && strstr(slurp("/proc/meminfo", 100), "MemTotal: "), "cpuinfo, meminfo");
    CHECK(!strcmp(slurp("/sys/class/net/lo/operstate", 9), "unknown\n"), "lo");
}

static void refused(void) {
    struct stat s;
    char p[64];
    CHECK(fails(open("/proc/cpuinfo", O_WRONLY), EACCES) && fails(open("/proc/new", O_CREAT | O_WRONLY, 0644), ENOENT), "no writing");
    CHECK(fails(open("/proc/self", O_WRONLY | O_DIRECTORY), EISDIR) && fails(open("/proc/stat", O_RDONLY | O_DIRECTORY), ENOTDIR), "kinds");
    CHECK(fails(mkdir("/proc/x", 0755), EACCES) && fails(mkdir("/proc/sys", 0755), EEXIST) && fails(unlink("/proc/stat"), EACCES) && fails(unlink("/dev/null"), EPERM), "nor changing");
    CHECK(rename("/proc/stat", "/tmp/stat") == -1 && symlink("/tmp", "/dev/link") == -1, "nor moving");
    const char *no[] = { "/proc/0", "/proc/999999999", "/proc/99999999999999999999", "/proc/self/fd/99999", "/proc/self/task/1/task", "/dev/nothing", "/sys/class/net/eth9" };
    for (unsigned i = 0; i < sizeof no / sizeof *no; i++) CHECK(fails(stat(no[i], &s), ENOENT), no[i]);
    int fd = open("/proc/version", O_RDONLY);
    CHECK(pread(fd, p, 60, INT64_MAX) == 0 && fails(lseek(fd, 0, SEEK_END), EINVAL) && lseek(fd, INT64_MAX, SEEK_SET) == INT64_MAX && read(fd, p, 60) == 0, "past the end");
    CHECK(mmap(0, 4096, PROT_READ, MAP_PRIVATE, fd, 0) == MAP_FAILED && errno == ENODEV, "not mapped");
    CHECK(fails(read(fd, (void *)0x1000, 10), EFAULT) && close(fd) == 0, "a bad pointer");
    /* A folder read with no room for one name. */
    fd = open("/proc", O_RDONLY);
    CHECK(fails(syscall(SYS_getdents64, fd, p, 8), EINVAL) && close(fd) == 0, "no room");
}

static void children(void) {
    char p[64], b[64];
    int e[2];
    CHECK(pipe(e) == 0, "pipe");
    int pid = fork();
    if (pid == 0) { close(e[1]); read(e[0], b, 1); burn(300); _exit(3); }
    snprintf(p, sizeof p, "/proc/%d/stat", pid);
    CHECK(field(slurp(p, 99), 4) == getpid() && strstr(all, "(renamed) "), "a child, and its name");
    int fd = open(p, O_RDONLY);
    snprintf(b, sizeof b, "/proc/%d/comm", pid);
    int its = open(b, O_WRONLY);
    CHECK(fails(write(its, "other", 5), EINVAL) && close(its) == 0 && !strcmp(slurp(b, 99), "renamed\n"), "another program's name");
    close(e[0]);
    close(e[1]);
    while (!strstr(slurp(p, 99), ") Z ")) usleep(20000);
    CHECK(field(all, 52) == 3 << 8, "how it ended");
    CHECK(waitpid(pid, 0, 0) == pid && fails(read(fd, b, 9), ESRCH) && fails(open(p, O_RDONLY), ENOENT), "gone");
    close(fd);
    struct tms t;
    times(&t);
    CHECK(t.tms_cutime >= 15 && t.tms_cutime < 200, "the time a child took");
}

static void times_told(void) {
    struct rusage a, b, c;
    struct timespec t;
    getrusage(RUSAGE_SELF, &a);
    burn(300);
    getrusage(RUSAGE_SELF, &b);
    usleep(300000);
    getrusage(RUSAGE_SELF, &c);
    #define MS(r) ((r).ru_utime.tv_sec * 1000 + (r).ru_utime.tv_usec / 1000 + (r).ru_stime.tv_sec * 1000 + (r).ru_stime.tv_usec / 1000)
    long busy = MS(b) - MS(a), idle = MS(c) - MS(b);
    if (busy < 150 || busy > 2000 || idle > 100) { printf("proc: failed: CPU time: %ld ms busy, %ld asleep\n", busy, idle); exit(1); }
    CHECK(clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t) == 0 && t.tv_sec * 1000 + t.tv_nsec / 1000000 >= MS(c), "the clock of its CPU time");
    slurp("/proc/self/stat", 99);
    CHECK((field(all, 14) + field(all, 15)) * 10 >= MS(c) - 20, "and in stat");
}

static void shared(void) {
    struct stat s, t;
    CHECK(shm_unlink("/none") == -1 && errno == ENOENT, "no such name");
    int fd = shm_open("/mine", O_RDWR | O_CREAT | O_EXCL, 0600);
    CHECK(fd >= 0 && ftruncate(fd, 8192) == 0, "shm_open");
    CHECK(shm_open("/mine", O_RDWR | O_CREAT | O_EXCL, 0600) == -1 && errno == EEXIST, "once only");
    char *m = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(m != MAP_FAILED && fstat(fd, &s) == 0 && stat("/dev/shm/mine", &t) == 0 && s.st_ino == t.st_ino && s.st_dev == t.st_dev && t.st_size == 8192, "stat");
    close(fd);
    CHECK(strstr(slurp("/proc/self/maps", 999), "/dev/shm/mine\n") && listed("/dev/shm", 64) == 3, "named");
    if (fork() == 0) {
        int o = shm_open("/mine", O_RDWR, 0);
        char *n = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, o, 0);
        strcpy(n + 5000, "from a child");
        _exit(0);
    }
    wait(0);
    CHECK(!strcmp(m + 5000, "from a child"), "shared");
    fd = shm_open("/mine", O_RDWR | O_TRUNC, 0);
    CHECK(fd >= 0 && ftruncate(fd, 8192) == 0 && m[5000] == 0, "emptied");
    CHECK(shm_unlink("/mine") == 0 && stat("/dev/shm/mine", &t) == -1 && fstat(fd, &s) == 0 && (m[0] = 'x') == 'x', "deleted, still held");
    sem_t *q = sem_open("/sem", O_CREAT, 0600, 0);
    CHECK(q != SEM_FAILED, "sem_open");
    if (fork() == 0) { sem_t *r = sem_open("/sem", 0); sem_post(r); _exit(0); }
    CHECK(sem_wait(q) == 0 && sem_close(q) == 0 && sem_unlink("/sem") == 0 && listed("/dev/shm", 64) == 2, "a semaphore with a name");
    wait(0);
}

static int text(int fd, const char *want) {
    char b[64] = { 0 };
    return fd >= 0 && pread(fd, b, 63, 0) == (int)strlen(want) && !strcmp(b, want);
}

/* /dev/shm as a folder: its room, its names changed, its files cut. */
static void shared_names(void) {
    struct statfs f, g;
    int fd = open("/dev/shm/a.tmp", O_RDWR | O_CREAT, 0600), k;
    CHECK(write(fd, "new", 3) == 3 && statfs("/dev/shm", &f) == 0 && fstatfs(fd, &g) == 0, "statfs");
    CHECK(f.f_type == 0x01021994 && f.f_bavail * f.f_bsize > 16 << 20 && f.f_blocks > f.f_bavail && g.f_type == f.f_type && g.f_blocks == f.f_blocks, "room in /dev/shm");
    k = open("/dev/shm/a", O_RDWR | O_CREAT, 0600);
    CHECK(write(k, "old one", 7) == 7, "two files");
    CHECK(syscall(SYS_renameat2, AT_FDCWD, "/dev/shm/a.tmp", AT_FDCWD, "/dev/shm/a", 1) == -1 && errno == EEXIST, "not over another");
    CHECK(rename("/dev/shm/a.tmp", "/dev/shm/a") == 0 && fails(open("/dev/shm/a.tmp", O_RDONLY), ENOENT) && text(k, "old one"), "over another");
    close(k);
    CHECK(text(k = open("/dev/shm/a", O_RDWR), "new") && close(k) == 0 && fails(rename("/dev/shm/none", "/dev/shm/a"), ENOENT), "the new one");
    CHECK(fails(rename("/dev/shm/a", "/tmp/a"), EXDEV) && fails(rename("/tmp", "/dev/shm/b"), EXDEV), "between disks");
    CHECK(fails(rmdir("/dev/shm/a"), ENOTDIR) && fails(rmdir("/dev/shm/b"), ENOENT), "not a folder");
    CHECK(truncate("/dev/shm/a", 1) == 0 && text(fd, "n") && truncate("/dev/shm/a", 3) == 0 && pread(fd, all, 9, 0) == 3 && !memcmp(all, "n\0\0", 3), "cut, then longer");
    /* 20 MiB take jinxed several goes. */
    long big = 20 << 20, sum = 0;
    CHECK(ftruncate(fd, big) == 0, "bigger");
    char *m = mmap(0, big, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    memset(m, 7, big);
    CHECK(ftruncate(fd, 0) == 0 && close(open("/dev/shm/a", O_RDWR | O_TRUNC)) == 0 && ftruncate(fd, big) == 0, "emptied, then bigger");
    for (long i = 0; i < big; i++) sum += m[i];
    CHECK(sum == 0 && munmap(m, big) == 0 && unlink("/dev/shm/a") == 0 && close(fd) == 0, "only zeros");
}

/* smaps_rollup of a program that maps much: counted in several goes. */
static void counted(void) {
    enum { N = 1200 };
    long big = 64 << 20, rss, pss;
    int fd = memfd_create("counted", 0), e[2];
    CHECK(ftruncate(fd, N * 4096) == 0 && pipe(e) == 0, "memfd_create");
    /* Not as its neighbours, or it would be one area with them. */
    char *m = mmap(0, big, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    char *s = mmap(0, N * 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    memset(m, 1, big);
    memset(s, 1, N * 4096);
    CHECK(strstr(slurp("/proc/self/smaps", 4096), "Rss:               65536 kB"), "smaps");
    for (int i = 0; i < N; i += 2) CHECK(mprotect(s + i * 4096, 4096, PROT_READ) == 0, "pieces");
    int pid = fork();
    if (pid == 0) { close(e[1]); read(e[0], all, 1); _exit(0); }
    CHECK(sscanf(strstr(slurp("/proc/self/smaps_rollup", 4096), "Rss:"), "Rss: %ld kB Pss: %ld kB", &rss, &pss) == 2, "rollup");
    /* Shared with the child: half of each. */
    CHECK(rss > (64 << 10) + N * 4 && rss < (64 << 10) + N * 4 + 4096 && pss > rss / 2 - 1024 && pss < rss / 2 + 1024, "what it holds");
    close(e[0]);
    close(e[1]);
    waitpid(pid, 0, 0);
    munmap(m, big);
    munmap(s, N * 4096);
    close(fd);
}

static void sockets(void) {
    char want[64];
    struct stat s;
    struct sockaddr_in a = { .sin_family = AF_INET, .sin_port = htons(8181), .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(bind(fd, (void *)&a, sizeof a) == 0 && listen(fd, 1) == 0 && fstat(fd, &s) == 0, "listen");
    slurp("/proc/net/tcp", 100);
    snprintf(want, sizeof want, " 1000        0 %lu ", (unsigned long)s.st_ino);
    CHECK(strstr(all, ": 0100007F:1FF5 00000000:0000 0A ") && strstr(all, want), "/proc/net/tcp");
    int c = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(connect(c, (void *)&a, sizeof a) == 0 && strstr(slurp("/proc/net/tcp", 100), " 0100007F:1FF5 01 "), "a connection");
    CHECK(strstr(slurp("/proc/net/dev", 100), "    lo:") && strstr(slurp("/proc/net/unix", 100), "Inode Path\n") && strstr(slurp("/proc/net/route", 100), "Iface\t"), "/proc/net");
    close(c);
    close(fd);
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "again")) {
        printf("proc: run again by /proc/self/exe\n");
        fflush(stdout);
        /* What fexecve does where there is no execveat. */
        char p[64];
        snprintf(p, sizeof p, "/proc/self/fd/%d", open("/proc/self/exe", O_RDONLY));
        execl(p, "proc", "by-fd", (char *)0);
        CHECK(0, "exec /proc/self/fd/N");
    }
    if (argc > 1 && !strcmp(argv[1], "by-fd")) return printf("proc: run again by an open file\n"), 0;
    CHECK(argc > 1, "an argument");
    about_me(argv);
    files();
    devices();
    refused();
    children();
    times_told();
    shared();
    shared_names();
    counted();
    sockets();
    pthread_t t;
    CHECK(pthread_create(&t, 0, thread, 0) == 0 && pthread_join(t, 0) == 0, "a thread");
    CHECK(chdir("/proc") == 0 && access("self/stat", R_OK) == 0 && chdir("self/task") == 0 && getcwd(all, 99) && strstr(all, "/task"), "a folder of /proc as the current one");
    printf("proc: ok\n");
    fflush(stdout);
    execl("/proc/self/exe", "proc", "again", (char *)0);
    CHECK(0, "exec /proc/self/exe");
}
