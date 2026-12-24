/* What the M17 security review found, played again: each attack must now
   fail quickly and leave arcane as it was. MIT. */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysinfo.h>
#include <time.h>
#include <unistd.h>
#include <x86intrin.h>

static double hz;

static void calibrate(void) {
    struct timespec req = {0, 200 * 1000 * 1000};
    unsigned long long t = __rdtsc();
    nanosleep(&req, 0);
    hz = (double)(__rdtsc() - t) * 5;
}

static double since(unsigned long long t) { return (double)(__rdtsc() - t) / hz; }

static unsigned long free_mib(void) {
    struct sysinfo s;
    sysinfo(&s);
    return s.freeram >> 20;
}

/* Writing far past the end of a file. */
static int hole(void) {
    int fd = open("/arcane/home/hole.bin", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    unsigned long long t = __rdtsc();
    errno = 0;
    long r = pwrite(fd, "x", 1, 2l << 30);
    double s = since(t);
    if (r != -1 || errno != EFBIG || s > 1) { printf("attack: hole took %.1f s (r=%ld errno=%d)\n", s, r, errno); return 1; }
    /* More than the disk has: none of it stays. */
    struct stat st;
    r = pwrite(fd, "x", 1, 1000 << 20);
    if (r != -1 || errno != ENOSPC || fstat(fd, &st) || st.st_size) { printf("attack: hole kept (r=%ld errno=%d)\n", r, errno); return 1; }
    t = __rdtsc();
    r = pwrite(fd, "x", 1, 512 << 10);
    s = since(t);
    close(fd);
    stat("/arcane/home/hole.bin", &st);
    unlink("/arcane/home/hole.bin");
    if (r != 1 || st.st_size != (512 << 10) + 1 || s > 2) { printf("attack: small hole failed (%.1f s)\n", s); return 1; }
    printf("attack: hole ok\n");
    return 0;
}

/* One page per 2 MiB, mapped then unmapped: the tables must come back. */
static int tables(void) {
    unsigned long before = free_mib();
    for (unsigned long i = 0; i < 20000; i++) {
        char *want = (char *)(0x1000000000UL + i * (2UL << 20));
        char *p = mmap(want, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
        if (p == MAP_FAILED) { printf("attack: mmap failed at %lu\n", i); return 1; }
        p[0] = 1;
        munmap(p, 4096);
    }
    unsigned long after = free_mib();
    if (after + 2 < before) { printf("attack: tables kept %lu MiB\n", before - after); return 1; }
    printf("attack: tables ok\n");
    return 0;
}

/* mprotect and munmap of a huge, mostly empty range. */
static int huge(void) {
    unsigned long len = 384UL << 30;
    char *p = mmap(0, len, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (p == MAP_FAILED) { printf("attack: huge mmap failed\n"); return 1; }
    p[0] = 1;
    p[len - 1] = 2;
    unsigned long long t = __rdtsc();
    for (int i = 0; i < 10; i++) mprotect(p, len, i % 2 ? PROT_READ | PROT_WRITE : PROT_READ);
    double s = since(t);
    t = __rdtsc();
    munmap(p, len);
    double u = since(t);
    if (s > 0.5 || u > 0.2) { printf("attack: huge took %.2f s and %.2f s\n", s, u); return 1; }
    printf("attack: huge ok\n");
    return 0;
}

/* Keeps loading a data segment into FS (its base becomes 0). */
static int fszero(void) {
    unsigned long long t = __rdtsc();
    while (since(t) < 4) __asm__ volatile("mov %0, %%fs" ::"r"(0x1b));
    /* Its own thread data is gone now: leave without touching it. */
    __asm__ volatile("syscall" ::"a"(231), "D"(0));
    return 0;
}

static __thread volatile int mine = 42;

static int fsvictim(void) {
    for (int i = 0; i < 100; i++) {
        struct timespec req = {0, 10 * 1000 * 1000};
        nanosleep(&req, 0);
        if (mine != 42) { printf("attack: thread data lost\n"); return 1; }
    }
    printf("attack: fs ok\n");
    return 0;
}

int main(int argc, char **argv) {
    const char *m = argc > 1 ? argv[1] : "";
    calibrate();
    if (!strcmp(m, "hole")) return hole();
    if (!strcmp(m, "tables")) return tables();
    if (!strcmp(m, "huge")) return huge();
    if (!strcmp(m, "fszero")) return fszero();
    if (!strcmp(m, "fsvictim")) return fsvictim();
    printf("usage: attack hole|tables|huge|fszero|fsvictim\n");
    return 2;
}
