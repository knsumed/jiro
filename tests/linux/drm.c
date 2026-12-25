/* /dev/dri/renderD128 without libdrm or Mesa: a texture goes to the host's
 * GPU and back, a picture is shared between two files, and calls with
 * nonsense in them are refused without harm; memory comes back. "drm none":
 * a machine without such a GPU has no such node. MIT. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("drm: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)
#define FAILS(call, e) (errno = 0, (long)(call) == -1 && errno == (e))

/* The shapes of drm.h and virtgpu_drm.h (MIT). */
struct version { int v[3]; size_t name_len; char *name; size_t date_len; char *date; size_t desc_len; char *desc; };
struct two { uint32_t a, b; };
struct prime { uint32_t handle, flags; int32_t fd; };
struct map { uint64_t offset; uint32_t handle, pad; };
struct exec { uint32_t flags, size; uint64_t command, handles; uint32_t n; int32_t fence; uint32_t rest[8]; };
struct param { uint64_t param, value; };
struct create { uint32_t target, format, bind, w, h, depth, layers, level, samples, flags, handle, res, size, stride; };
struct info { uint32_t handle, res, size, blob; };
struct transfer { uint32_t handle, x, y, z, w, h, d, level, offset, stride, layer; };
struct caps { uint32_t id, version; uint64_t addr; uint32_t size, pad; };

#define VERSION _IOWR('d', 0, struct version)
#define CLOSE _IOW('d', 9, struct two)
#define TO_FD _IOWR('d', 0x2d, struct prime)
#define FROM_FD _IOWR('d', 0x2e, struct prime)
#define MAP _IOWR('d', 0x41, struct map)
#define EXEC _IOWR('d', 0x42, struct exec)
#define GETPARAM _IOWR('d', 0x43, struct param)
#define CREATE _IOWR('d', 0x44, struct create)
#define INFO _IOWR('d', 0x45, struct info)
#define FROM_HOST _IOWR('d', 0x46, struct transfer)
#define TO_HOST _IOWR('d', 0x47, struct transfer)
#define WAIT _IOWR('d', 0x48, struct two)
#define CAPS _IOWR('d', 0x49, struct caps)

#define NODE "/dev/dri/renderD128"
#define MIB (1 << 20)
enum { TEXTURE = 2, BGRA = 1, TARGET = 2, SAMPLED = 8, SHARED = 1 << 20 };

static struct create texture(uint32_t w, uint32_t h, uint32_t bind) {
    return (struct create){ .target = TEXTURE, .format = BGRA, .bind = bind, .w = w, .h = h, .depth = 1, .layers = 1, .size = w * h * 4 };
}

static uint32_t *mapped(int fd, uint32_t handle, size_t len) {
    struct map m = { .handle = handle };
    if (ioctl(fd, MAP, &m)) return MAP_FAILED;
    return mmap(0, len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, m.offset);
}

/* All of a texture, to the host or back, waited for. */
static int moved(int fd, unsigned long dir, uint32_t handle, uint32_t w, uint32_t h) {
    struct transfer t = { .handle = handle, .w = w, .h = h, .d = 1 };
    struct two wait = { handle, 0 };
    return ioctl(fd, dir, &t) == 0 && ioctl(fd, WAIT, &wait) == 0;
}

/* Memory free, in KiB. */
static long memory(void) {
    static char b[2048];
    int f = open("/proc/meminfo", O_RDONLY);
    b[read(f, b, sizeof b - 1)] = 0;
    close(f);
    return atol(strstr(b, "MemFree:") + 8);
}

/* A GPU's work, and its files. */
static int works(void) {
    char name[16] = "";
    struct version v = { .name_len = sizeof name, .name = name };
    int fd = open(NODE, O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0, "open");
    CHECK(ioctl(fd, VERSION, &v) == 0 && v.name_len == 10 && !strcmp(name, "virtio_gpu"), "version");
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && S_ISCHR(st.st_mode) && st.st_rdev == (226 << 8 | 128), "its number");
    CHECK(stat("/sys/dev/char/226:128/device/drm", &st) == 0 && S_ISDIR(st.st_mode), "sysfs");
    int three = 0;
    struct param p = { 1, (uintptr_t)&three };
    CHECK(ioctl(fd, GETPARAM, &p) == 0 && three == 1, "3D");
    uint32_t caps[256] = { 0 };
    struct caps c = { .id = 2, .version = 1, .addr = (uintptr_t)caps, .size = sizeof caps };
    CHECK(ioctl(fd, CAPS, &c) == 0 && caps[0] != 0, "capabilities");

    struct create t = texture(256, 256, TARGET | SAMPLED | SHARED);
    CHECK(ioctl(fd, CREATE, &t) == 0 && t.handle && t.res, "create");
    uint32_t *px = mapped(fd, t.handle, 256 * 1024);
    CHECK(px != MAP_FAILED, "map");
    for (int i = 0; i < 65536; i++) px[i] = i * 2654435761u;
    CHECK(moved(fd, TO_HOST, t.handle, 256, 256), "to the host");
    memset(px, 0, 256 * 1024);
    CHECK(moved(fd, FROM_HOST, t.handle, 256, 256), "from the host");
    for (int i = 0; i < 65536; i++) CHECK(px[i] == i * 2654435761u, "the same pixels");
    printf("drm: a texture went to the GPU and back\n");

    /* Shared: another file's handle, the same memory. */
    struct prime out = { .handle = t.handle, .flags = O_CLOEXEC }, back;
    CHECK(ioctl(fd, TO_FD, &out) == 0, "to a file");
    int two = open(NODE, O_RDWR);
    struct prime in = { .fd = out.fd };
    CHECK(ioctl(two, FROM_FD, &in) == 0, "from a file");
    back = (struct prime){ .fd = out.fd };
    CHECK(ioctl(fd, FROM_FD, &back) == 0 && back.handle == t.handle, "its own handle");
    struct info i = { .handle = in.handle };
    CHECK(ioctl(two, INFO, &i) == 0 && i.res == t.res && i.size == 256 * 1024, "the same resource");
    uint32_t *seen = mapped(two, in.handle, 256 * 1024);
    CHECK(seen != MAP_FAILED && seen[77] == px[77], "the same memory");
    CHECK(FAILS(ftruncate(out.fd, 0), EPERM), "its size stays");
    close(fd);
    CHECK(moved(two, FROM_HOST, in.handle, 256, 256), "it lives on");
    close(two);
    CHECK(seen[78] == 78 * 2654435761u, "still mapped");
    munmap(px, 256 * 1024);
    munmap(seen, 256 * 1024);
    close(out.fd);
    printf("drm: shared between files\n");
    return 0;
}

static int refused(void) {
    int fd = open(NODE, O_RDWR), other = open(NODE, O_RDWR);
    struct create own = texture(64, 64, TARGET), theirs = own, bad;
    struct termios tty;
    CHECK(ioctl(fd, CREATE, &own) == 0 && ioctl(other, CREATE, &theirs) == 0, "create");
    CHECK(ioctl(other, CREATE, &(struct create){ .target = 0, .format = 64, .w = 4096, .h = 1, .depth = 1, .layers = 1, .size = 4096 }) == 0, "a buffer");
    CHECK(FAILS(tcgetattr(fd, &tty), ENOTTY) && FAILS(ioctl(fd, _IOWR('d', 0x4b, struct two), &own), EINVAL), "calls that are not");
    CHECK(FAILS(ioctl(fd, CREATE, 8), EFAULT) && FAILS(ioctl(fd, MAP, (void *)~0xfffull), EFAULT), "bad addresses");
    /* Handles that are not, or another file's. */
    uint32_t hs[] = { 0, 2, 2048, 2049, 0x7fffffff, 0xffffffff };
    for (int i = 0; i < 6; i++) {
        struct two w = { hs[i], 0 };
        struct map m = { .handle = hs[i] };
        struct transfer t = { .handle = hs[i], .w = 1, .h = 1, .d = 1 };
        struct prime p = { .handle = hs[i] };
        CHECK(FAILS(ioctl(fd, WAIT, &w), ENOENT) && FAILS(ioctl(fd, MAP, &m), ENOENT) && FAILS(ioctl(fd, TO_HOST, &t), ENOENT), "no such handle");
        CHECK(FAILS(ioctl(fd, CLOSE, &w), EINVAL) && FAILS(ioctl(fd, TO_FD, &p), ENOENT), "no such handle to close");
        CHECK(FAILS(mmap(0, 4096, PROT_READ, MAP_SHARED, fd, (off_t)((uint64_t)hs[i] << 32)), EINVAL), "nothing to map");
    }
    /* More than it has, or a copy of it. */
    off_t at = (off_t)own.handle << 32;
    CHECK(FAILS(mmap(0, 20480, PROT_READ, MAP_SHARED, fd, at), EINVAL) && FAILS(mmap(0, 4096, PROT_READ, MAP_SHARED, fd, at + 16384), EINVAL), "past its end");
    CHECK(FAILS(mmap(0, 4096, PROT_READ, MAP_PRIVATE, fd, at), EINVAL), "a private map");
    /* What is this file's alone, and memory that is no picture. */
    struct prime p = { .handle = own.handle };
    int mem = memfd_create("x", 0);
    CHECK(FAILS(ioctl(fd, TO_FD, &p), EINVAL), "not shared");
    p.fd = mem;
    CHECK(FAILS(ioctl(fd, FROM_FD, &p), EINVAL), "not a picture");
    p.fd = 99;
    CHECK(FAILS(ioctl(fd, FROM_FD, &p), EBADF), "not a file");
    close(mem);
    uint32_t sizes[][2] = { { 0, 1 }, { 20000, 1 }, { 1, 20000 }, { ~0u, ~0u } };
    for (int i = 0; i < 4; i++) {
        bad = texture(sizes[i][0], sizes[i][1], TARGET);
        CHECK(FAILS(ioctl(fd, CREATE, &bad), EINVAL), "too large");
    }
    bad = texture(64, 64, TARGET);
    bad.size = ~0u;
    CHECK(FAILS(ioctl(fd, CREATE, &bad), EINVAL), "too much memory");
    /* Commands: too many, half a word, with a fence, nowhere, bad handles. */
    static uint32_t junk[4096];
    uint32_t list[] = { own.handle, 77 };
    struct exec e = { .size = 600 << 10, .command = (uintptr_t)junk };
    CHECK(FAILS(ioctl(fd, EXEC, &e), EINVAL) && (e.size = 6, FAILS(ioctl(fd, EXEC, &e), EINVAL)), "sizes of commands");
    e = (struct exec){ .flags = 2, .size = 16, .command = (uintptr_t)junk };
    CHECK(FAILS(ioctl(fd, EXEC, &e), EINVAL) && (e.flags = 0, e.command = 64, FAILS(ioctl(fd, EXEC, &e), EFAULT)), "commands");
    e = (struct exec){ .size = 16, .command = (uintptr_t)junk, .handles = (uintptr_t)list, .n = 2 };
    CHECK(FAILS(ioctl(fd, EXEC, &e), ENOENT) && (e.n = ~0u, FAILS(ioctl(fd, EXEC, &e), EINVAL)), "handles of commands");
    /* Transfers far outside: the host looks at them, nothing comes of it. */
    uint32_t far[] = { 0, 1, 65, 1 << 20, 0x7fffffff, ~0u };
    for (int i = 0; i < 6; i++)
        for (int k = 1; k < 11; k++) {
            uint32_t t[11] = { own.handle, 0, 0, 0, 64, 64, 1, 0, 0, 0, 0 };
            t[k] = far[i];
            ioctl(fd, i & 1 ? TO_HOST : FROM_HOST, t);
        }
    /* Noise for commands: this file's context breaks, no other. */
    srand(7);
    for (int n = 0; n < 40; n++) {
        for (int i = 0; i < 4096; i++) junk[i] = rand() % 3 ? rand() % 64 | (rand() % 64) << 16 : (uint32_t)rand() * 2;
        e = (struct exec){ .size = sizeof junk, .command = (uintptr_t)junk, .handles = (uintptr_t)list, .n = 1 };
        CHECK(ioctl(fd, EXEC, &e) == 0, "noise");
    }
    CHECK(moved(other, TO_HOST, theirs.handle, 64, 64), "the other file still works");
    /* A program has so many files. */
    int more[8], n = 0;
    while (n < 8 && (more[n] = open(NODE, O_RDWR)) >= 0) n++;
    CHECK(n == 2 && errno == EMFILE, "files at once");
    close(more[0]); close(more[1]); close(fd); close(other);
    printf("drm: nonsense refused\n");
    return 0;
}

static int limits(void) {
    int fd = open(NODE, O_RDWR);
    /* 3 GiB, one after the other. */
    for (int i = 0; i < 3000; i++) {
        struct create t = texture(512, 512, TARGET);
        CHECK(ioctl(fd, CREATE, &t) == 0, "one after the other");
        struct two c = { t.handle, 0 };
        CHECK(ioctl(fd, CLOSE, &c) == 0, "close");
    }
    /* All a file may have, then as many small ones. */
    int n = 0;
    struct create b = { .target = 0, .format = 64, .w = 32 * MIB, .h = 1, .depth = 1, .layers = 1, .size = 32 * MIB };
    while (ioctl(fd, CREATE, &b) == 0) n++;
    CHECK(errno == ENOMEM && n > 0 && n <= 8, "memory of a file");
    close(fd);
    fd = open(NODE, O_RDWR);
    b.w = b.size = 64;
    for (n = 0; ioctl(fd, CREATE, &b) == 0; n++);
    CHECK(errno == ENOMEM && n == 2048, "resources of a file");
    close(fd);
    /* Killed in the middle of it. */
    for (int k = 0; k < 6; k++) {
        pid_t c = fork();
        if (!c) {
            fd = open(NODE, O_RDWR);
            for (;;) {
                struct create t = texture(1024, 1024, k & 1 ? SHARED : TARGET);
                if (ioctl(fd, CREATE, &t)) continue;
                moved(fd, TO_HOST, t.handle, 1024, 1024);
            }
        }
        usleep(150000);
        kill(c, SIGKILL);
        waitpid(c, 0, 0);
    }
    printf("drm: limits held\n");
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1) {
        struct stat st;
        int sees = 0;
        DIR *d = opendir("/dev");
        for (struct dirent *e; (e = readdir(d));) sees |= !strcmp(e->d_name, "dri");
        CHECK(!sees && FAILS(open(NODE, O_RDWR), ENOENT) && FAILS(stat("/dev/dri", &st), ENOENT), "no node");
        CHECK(FAILS(stat("/sys/class/drm", &st), ENOENT) && FAILS(stat("/sys/dev/char/226:128", &st), ENOENT), "nor in sysfs");
        printf("drm: none here\n");
        return 0;
    }
    if (works() || refused() || limits()) return 1;
    /* The first round leaves tables that stay; the second nothing. */
    sleep(2);
    long before = memory();
    if (limits()) return 1;
    sleep(2);
    long lost = before - memory();
    if (lost > 256) printf("drm: failed: %ld KiB lost\n", lost);
    else printf("drm: ok\n");
    return lost > 256;
}
