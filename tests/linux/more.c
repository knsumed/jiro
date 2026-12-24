// What Firefox asks of the system beyond the basics: read-only views of
// shared memory (/proc/self/fd/N), vectored writes at an offset, statfs,
// prctl, membarrier, ids, and a Linux tree whose programs stay as they are.
// Prints "more: ok" if all is well; works the same on Linux (as root, the
// /usr write is allowed there and reported).
#define _GNU_SOURCE
#include <errno.h>
#include <netinet/in.h>
#include <poll.h>
#include <sched.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/random.h>
#include <sys/resource.h>
#include <sys/socket.h>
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
    // mremap: smaller in place; an unmapped page is EFAULT (the stack
    // probe Firefox does); growing in place may be refused.
    char *grow = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (grow == MAP_FAILED) return fail("mmap");
    if (syscall(SYS_mremap, grow, 8192, 4096, 0) != (long)grow) return fail("mremap smaller");
    if (syscall(SYS_mremap, grow + 4096, 4096, 8192, 0) != -1 || errno != EFAULT) return fail("mremap unmapped");
    grow[0] = 1;
    munmap(grow, 4096);
    // File locks (Firefox's profile lock): nothing in the way, then held.
    struct flock fl = { .l_type = F_WRLCK, .l_whence = SEEK_SET };
    if (fcntl(m, F_GETLK, &fl) != 0 || fl.l_type != F_UNLCK) return fail("F_GETLK");
    fl.l_type = F_WRLCK;
    if (fcntl(m, F_SETLK, &fl) != 0) return fail("F_SETLK");
    // A GS base of its own (Firefox's wasm sandbox), read through %gs.
    static unsigned long gsword = 0x6a69726f;
    unsigned long gsgot = 0, back = 0;
    if (syscall(SYS_arch_prctl, 0x1001 /* ARCH_SET_GS */, &gsword) != 0) return fail("ARCH_SET_GS");
    __asm__ volatile("mov %%gs:0, %0" : "=r"(gsgot));
    if (syscall(SYS_arch_prctl, 0x1004 /* ARCH_GET_GS */, &back) != 0 || back != (unsigned long)&gsword || gsgot != gsword)
        return fail("ARCH_GET_GS");
    sched_yield();
    __asm__ volatile("mov %%gs:0, %0" : "=r"(gsgot));
    if (gsgot != gsword) return fail("GS kept");
    // sendmsg with many iovecs (Firefox's IPC sends up to 256).
    int sp[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sp) != 0) return fail("socketpair");
    static char many[200];
    struct iovec iv200[200];
    for (int i = 0; i < 200; i++) { many[i] = (char)i; iv200[i].iov_base = &many[i]; iv200[i].iov_len = 1; }
    struct msghdr mh = { .msg_iov = iv200, .msg_iovlen = 200 };
    if (sendmsg(sp[0], &mh, 0) != 200) return fail("sendmsg 200 iovecs");
    // More words with it than any use has: refused at once.
    static char words[1 << 20];
    struct msghdr big = { .msg_iov = iv200, .msg_iovlen = 1, .msg_control = words, .msg_controllen = sizeof words };
    // (musl refuses it by itself.)
    if (syscall(SYS_sendmsg, sp[0], &big, 0) != -1 || errno != ENOBUFS) return fail("sendmsg control too long");
    // Random bytes come in pieces, all of them.
    if (getrandom(words, sizeof words, 0) != (ssize_t)sizeof words) return fail("getrandom 1 MiB");
    int zeros = 0;
    for (int i = 0; i < 4096; i++) zeros += !words[sizeof words - 4096 + i];
    if (zeros > 100) return fail("getrandom end");
    int waiting = 0;
    if (ioctl(sp[1], FIONREAD, &waiting) != 0 || waiting != 200) return fail("FIONREAD socket");
    char back200[200];
    if (read(sp[1], back200, 200) != 200 || memcmp(back200, many, 200) != 0) return fail("200 iovecs read");
    close(sp[0]);
    close(sp[1]);
    int pp[2];
    if (pipe(pp) != 0 || write(pp[1], "abc", 3) != 3) return fail("pipe");
    if (ioctl(pp[0], FIONREAD, &waiting) != 0 || waiting != 3) return fail("FIONREAD pipe");
    close(pp[0]);
    close(pp[1]);
    // close_range: marks close-on-exec, then closes a range (glib, Rust).
    int cr[2];
    if (pipe(cr) != 0) return fail("pipe for close_range");
    int lo = cr[0] < cr[1] ? cr[0] : cr[1], hi = cr[0] < cr[1] ? cr[1] : cr[0];
    if (syscall(436, lo, hi, 4) != 0 || !(fcntl(lo, F_GETFD) & FD_CLOEXEC) || !(fcntl(hi, F_GETFD) & FD_CLOEXEC)) return fail("close_range cloexec");
    if (syscall(436, lo, ~0u, 0) != 0 || fcntl(lo, F_GETFD) != -1 || fcntl(hi, F_GETFD) != -1) return fail("close_range");
    if (syscall(436, 5, 4, 0) != -1 || errno != EINVAL) return fail("close_range backwards");
    if (fcntl(1, F_GETFD) == -1) return fail("close_range kept stdout");
    // madvise(MADV_DONTNEED): anonymous pages come back as zeros (malloc
    // counts on it), a memfd's pages keep what it holds.
    char *mz = mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (mz == MAP_FAILED) return fail("madvise map");
    memset(mz, 7, 8192);
    if (madvise(mz, 8192, MADV_DONTNEED) != 0 || mz[0] != 0 || mz[8191] != 0) return fail("madvise zeros");
    mz[100] = 1;
    if (madvise(mz + 4096, 4096, MADV_DONTNEED) != 0 || mz[100] != 1) return fail("madvise part");
    munmap(mz, 8192);
    if (madvise(mz, 4096, MADV_DONTNEED) != -1 || errno != ENOMEM) return fail("madvise unmapped");
    int mfd = memfd_create("advice", 0);
    if (mfd < 0 || ftruncate(mfd, 4096) != 0) return fail("madvise memfd");
    char *ms = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, mfd, 0);
    if (ms == MAP_FAILED) return fail("madvise memfd map");
    ms[0] = 'k';
    if (madvise(ms, 4096, MADV_DONTNEED) != 0 || ms[0] != 'k') return fail("madvise shared");
    char *mp = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE, mfd, 0);
    if (mp == MAP_FAILED || madvise(mp, 4096, MADV_DONTNEED) != 0 || mp[0] != 'k') return fail("madvise private memfd");
    munmap(mp, 4096);
    munmap(ms, 4096);
    close(mfd);
    char *sa = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (sa == MAP_FAILED) return fail("madvise shared anon map");
    sa[5] = 9;
    if (madvise(sa, 4096, MADV_DONTNEED) != 0 || sa[5] != 9) return fail("madvise shared anon");
    munmap(sa, 4096);
    // epoll_wait may ask far more events than are ready (glib asks 1024).
    static struct epoll_event evs[1024];
    int ep = epoll_create1(0);
    if (ep < 0 || epoll_wait(ep, evs, 1024, 0) != 0) return fail("epoll_wait 1024");
    if (epoll_wait(ep, evs, 0, 0) != -1 || errno != EINVAL) return fail("epoll_wait 0");
    // One list asked about many times in a poll: each gets its answer, and
    // the next poll a new one.
    int lp[2];
    struct epoll_event le = { .events = EPOLLIN };
    struct pollfd same[60];
    if (pipe(lp) != 0 || epoll_ctl(ep, EPOLL_CTL_ADD, lp[0], &le) != 0) return fail("list pipe");
    for (int i = 0; i < 60; i++) same[i] = (struct pollfd){ ep, POLLIN, 0 };
    if (poll(same, 60, 0) != 0 || write(lp[1], "x", 1) != 1 || poll(same, 60, 0) != 60) return fail("poll of one list");
    char lc;
    if (read(lp[0], &lc, 1) != 1 || poll(same, 60, 0) != 0) return fail("poll of one list again");
    close(lp[0]), close(lp[1]);
    close(ep);
    long q = syscall(SYS_membarrier, 0, 0, 0);
    if (q < 0) return fail("membarrier query");
    uid_t a, b, c;
    if (getresuid(&a, &b, &c) != 0 || a != getuid()) return fail("getresuid");
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) != 0) return fail("getrusage");
    if (setpriority(PRIO_PROCESS, 0, 0) != 0) return fail("setpriority");

    // Reads and writes in pieces: what came is not kept waiting, messages
    // stay whole, and what was written is no error.
    int vp[2], vs[2];
    char v1[4], v2[100];
    struct iovec vin[2] = { { v1, 4 }, { v2, 100 } }, vout[2] = { { "head", 4 }, { "body", 4 } };
    if (pipe(vp) != 0 || write(vp[1], "four", 4) != 4 || readv(vp[0], vin, 2) != 4) return fail("readv of what is there");
    if (syscall(SYS_pwritev2, vp[1], vout, 2, -1L, -1L, 2) != 8) return fail("synced writev on a pipe");
    close(vp[0]), close(vp[1]);
    if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, vs) != 0 || writev(vs[0], vout, 2) != 8 || write(vs[0], "next", 4) != 4) return fail("writev of a message");
    if (readv(vs[1], vin, 2) != 8 || memcmp(v1, "head", 4) != 0 || memcmp(v2, "body", 4) != 0) return fail("readv of a message");
    if (readv(vs[1], vin, 2) != 4 || memcmp(v1, "next", 4) != 0) return fail("readv of the next message");
    close(vs[0]), close(vs[1]);
    int us = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in ua = { .sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK) };
    socklen_t ul = sizeof ua;
    if (bind(us, (void *)&ua, ul) != 0 || getsockname(us, (void *)&ua, &ul) != 0 || connect(us, (void *)&ua, ul) != 0) return fail("udp to itself");
    if (writev(us, vout, 2) != 8 || readv(us, vin, 2) != 8 || memcmp(v2, "body", 4) != 0) return fail("a datagram in pieces");
    close(us);
    int vf = open("/tmp/pieces", O_CREAT | O_RDWR | O_TRUNC, 0644);
    if (vf < 0 || write(vf, "0123", 4) != 4) return fail("write pieces");
    close(vf);
    vf = open("/tmp/pieces", O_RDONLY);
    if (syscall(SYS_pwritev2, vf, vout, 2, -1L, -1L, 16) != -1 || errno != EBADF || lseek(vf, 0, SEEK_CUR) != 0) return fail("refused append");
    struct iovec bad[2] = { { "x", 1 }, { (void *)16, 4 } };
    close(vf);
    vf = open("/tmp/pieces", O_RDWR);
    if (writev(vf, bad, 2) != 1 || syscall(SYS_pwritev2, vf, vout, 2, -1L, -1L, 16) != 8 || lseek(vf, 0, SEEK_CUR) != 12) return fail("append in pieces");
    close(vf);
    unlink("/tmp/pieces");

    // The Linux tree: libraries stay, /tmp is the program's.
    int f = open("/tmp/more.txt", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (f < 0 || write(f, "tmp", 3) != 3) return fail("write /tmp");
    close(f);
    unlink("/tmp/more.txt");
    // Left behind on purpose: arcane empties /tmp at its next start.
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
