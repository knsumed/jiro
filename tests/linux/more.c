// What Firefox asks of the system beyond the basics: read-only views of
// shared memory (/proc/self/fd/N), vectored writes at an offset, statfs,
// prctl, membarrier, ids, and a Linux tree whose programs stay as they are.
// Prints "more: ok" if all is well; works the same on Linux (as root, the
// /usr write is allowed there and reported).
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <unistd.h>

static int fail(const char *what) {
    printf("more: %s failed (errno %d)\n", what, errno);
    return 1;
}

int main(void) {
    // A memfd, and a read-only view of it.
    int m = memfd_create("more", MFD_CLOEXEC);
    if (m < 0 || ftruncate(m, 4096) != 0) return fail("memfd");
    char *w = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0);
    if (w == MAP_FAILED) return fail("mmap rw");
    strcpy(w, "shared");
    char name[32];
    snprintf(name, sizeof name, "/proc/self/fd/%d", m);
    int r = open(name, O_RDONLY | O_CLOEXEC);
    if (r < 0) return fail("open /proc/self/fd");
    char *v = mmap(0, 4096, PROT_READ, MAP_SHARED, r, 0);
    if (v == MAP_FAILED || strcmp(v, "shared") != 0) return fail("read-only view");
    if (mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, r, 0) != MAP_FAILED) return fail("writable map of a read-only view refused");
    if (write(r, "x", 1) != -1) return fail("write to a read-only view refused");
    if (mprotect(v, 4096, PROT_READ | PROT_WRITE) == 0) return fail("mprotect of a read-only view refused");

    // pwritev2 / preadv at an offset leave the file offset alone.
    struct iovec iv[2] = {{"ab", 2}, {"cd", 2}};
    if (syscall(SYS_pwritev2, m, iv, 2, 100L, 0L, 0) != 4) return fail("pwritev2");
    char got[5] = {0};
    struct iovec ov[1] = {{got, 4}};
    if (preadv(m, ov, 1, 100) != 4 || strcmp(got, "abcd") != 0) return fail("preadv");
    if (lseek(m, 0, SEEK_CUR) != 0) return fail("offset kept");

    struct statfs sf;
    if (statfs("/", &sf) != 0 || sf.f_bsize == 0) return fail("statfs");
    if (fstatfs(m, &sf) != 0) return fail("fstatfs");
    if (prctl(PR_SET_NAME, "more") != 0) return fail("prctl name");
    if (prctl(0x53564d41 /* PR_SET_VMA */, 0, 0, 0, 0) != -1) return fail("prctl vma refused");
    long q = syscall(SYS_membarrier, 0, 0, 0);
    if (q < 0) return fail("membarrier query");
    uid_t a, b, c;
    if (getresuid(&a, &b, &c) != 0 || a != getuid()) return fail("getresuid");
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) return fail("getrusage");
    if (setpriority(PRIO_PROCESS, 0, 0) != 0) return fail("setpriority");

    // The Linux tree: libraries stay, /tmp is the program's.
    int f = open("/tmp/more.txt", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (f < 0 || write(f, "tmp", 3) != 3) return fail("write /tmp");
    close(f);
    unlink("/tmp/more.txt");
    // Left behind on purpose: jiro empties /tmp at its next start.
    mkdir("/tmp/left", 0700);
    f = open("/tmp/left/behind.txt", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (f < 0 || write(f, "gone", 4) != 4) return fail("write /tmp/left");
    close(f);
    int lib = open("/lib/more-was-here", O_CREAT | O_WRONLY, 0644);
    printf("more: /lib %s\n", lib < 0 ? "kept" : "written");
    if (lib >= 0) {
        close(lib);
        unlink("/lib/more-was-here");
    }
    char cwd[256];
    if (chdir("/tmp") != 0 || !getcwd(cwd, sizeof cwd) || strcmp(cwd, "/tmp") != 0) return fail("cwd /tmp");
    printf("more: ok\n");
    return 0;
}
