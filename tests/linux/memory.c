/* Memory of a Linux program on arcane: malloc, mmap, munmap, mprotect, and
   what happens when it wants too much. MIT. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

static int grow(void) {
    /* 64 MiB of malloc, touched, then freed. */
    size_t n = 64u << 20;
    unsigned char *p = malloc(n);
    if (!p) { printf("memory: malloc failed\n"); return 1; }
    for (size_t i = 0; i < n; i += 4096) p[i] = (unsigned char)i;
    for (size_t i = 0; i < n; i += 4096) if (p[i] != (unsigned char)i) { printf("memory: lost a byte\n"); return 1; }
    free(p);
    /* Many small blocks. */
    void *blocks[1000];
    for (int i = 0; i < 1000; i++) { blocks[i] = malloc(100 + i); memset(blocks[i], i, 100 + i); }
    for (int i = 0; i < 1000; i++) free(blocks[i]);
    /* 1 GiB reserved, three pages used. */
    size_t big = 1u << 30;
    unsigned char *r = mmap(0, big, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (r == MAP_FAILED) { printf("memory: mmap failed\n"); return 1; }
    r[0] = 1; r[big / 2] = 2; r[big - 1] = 3;
    if (r[0] + r[big / 2] + r[big - 1] != 6 || r[4096] != 0) { printf("memory: mmap lost bytes\n"); return 1; }
    if (munmap(r, big) != 0) { printf("memory: munmap failed\n"); return 1; }
    /* A hole in the middle of a mapping. */
    unsigned char *m = mmap(0, 3 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    m[0] = 7; m[2 * 4096] = 8;
    if (munmap(m + 4096, 4096) != 0 || m[0] != 7 || m[2 * 4096] != 8) { printf("memory: hole failed\n"); return 1; }
    printf("memory: grow ok\n");
    return 0;
}

static int ro(void) {
    unsigned char *m = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    m[0] = 1;
    if (mprotect(m, 4096, PROT_READ) != 0) { printf("memory: mprotect failed\n"); return 1; }
    printf("memory: writing to a read-only page\n");
    fflush(stdout);
    m[1] = 2; /* must end the program */
    printf("memory: the write went through\n");
    return 1;
}

static int null_pointer(void) {
    printf("memory: reading address 0\n");
    fflush(stdout);
    volatile int *p = 0;
    return *p;
}

static int hog(void) {
    printf("memory: taking all I can\n");
    fflush(stdout);
    for (size_t total = 0;; total += 1 << 20) {
        unsigned char *p = malloc(1 << 20);
        if (!p) { printf("memory: malloc said no at %zu MiB\n", total >> 20); return 0; }
        for (size_t i = 0; i < (1 << 20); i += 4096) p[i] = 1;
    }
}

/* 1.5 GiB, every page written then checked: memory past jinxed's first
 * GiB (QEMU started with -m 2G), then given back. */
static int big(void) {
    size_t size = (size_t)1536 << 20;
    unsigned char *p = mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) {
        printf("memory: big mmap failed\n");
        return 1;
    }
    for (size_t i = 0; i < size; i += 4096) p[i] = (unsigned char)(i >> 12) ^ 0x5a;
    for (size_t i = 0; i < size; i += 4096) {
        if (p[i] != (unsigned char)((i >> 12) ^ 0x5a)) {
            printf("memory: big lost a page at %zu\n", i);
            return 1;
        }
    }
    munmap(p, size);
    printf("memory: big ok (%zu MiB)\n", size >> 20);
    return 0;
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "grow";
    if (!strcmp(mode, "grow")) return grow();
    if (!strcmp(mode, "ro")) return ro();
    if (!strcmp(mode, "null")) return null_pointer();
    if (!strcmp(mode, "hog")) return hog();
    if (!strcmp(mode, "big")) return big();
    printf("usage: memory grow|ro|null|hog\n");
    return 2;
}
