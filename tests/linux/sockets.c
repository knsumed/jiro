// What the Wayland compositor's clients need from jinxed: Unix sockets
// (pairs, names, abstract names), files passed along them (SCM_RIGHTS),
// memfds mapped shared between processes, epoll with eventfd, timerfd
// and sockets. Prints "sockets: ok (...)" or the first thing wrong.
#define _GNU_SOURCE
#include <errno.h>
#include <stddef.h>
#include <stdint.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/timerfd.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void fail(const char *what) {
    printf("sockets: %s failed (errno %d)\n", what, errno);
    exit(1);
}

static long ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static int send_fd(int s, int fd, const char *byte) {
    char buf[CMSG_SPACE(sizeof(int))];
    memset(buf, 0, sizeof buf);
    struct iovec io = {.iov_base = (void *)byte, .iov_len = 1};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = buf, .msg_controllen = sizeof buf};
    struct cmsghdr *c = CMSG_FIRSTHDR(&m);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &fd, sizeof(int));
    return sendmsg(s, &m, 0);
}

static int recv_fd(int s, char *byte, int *flags) {
    char buf[CMSG_SPACE(sizeof(int))];
    struct iovec io = {.iov_base = byte, .iov_len = 1};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = buf, .msg_controllen = sizeof buf};
    if (recvmsg(s, &m, MSG_CMSG_CLOEXEC) != 1) return -2;
    if (flags) *flags = m.msg_flags;
    struct cmsghdr *c = CMSG_FIRSTHDR(&m);
    if (!c || c->cmsg_type != SCM_RIGHTS) return -1;
    int fd;
    memcpy(&fd, CMSG_DATA(c), sizeof(int));
    return fd;
}

// A sendmsg that waits for room, holding a file another thread closes.
static int guard_pair[2], guard_fd, guard_ret, guard_errno;
static void *blocked_send(void *x) {
    guard_ret = send_fd(guard_pair[0], guard_fd, "g");
    guard_errno = errno;
    return x;
}

// What a hostile client might try: returns how the blocked send ended.
static const char *guards(int ep) {
    // A memfd sealed against writes stays read-only: no mprotect, no write.
    int m = memfd_create("sealed", MFD_ALLOW_SEALING);
    if (m < 0 || ftruncate(m, 4096) < 0 || fcntl(m, F_ADD_SEALS, F_SEAL_WRITE | F_SEAL_SEAL) < 0) fail("guard seal");
    char *p = mmap(NULL, 4096, PROT_READ, MAP_SHARED, m, 0);
    if (p == MAP_FAILED) fail("guard map");
    if (mprotect(p, 4096, PROT_READ | PROT_WRITE) == 0 || errno != EACCES) fail("sealed memfd made writable");
    if (write(m, "x", 1) >= 0) fail("sealed memfd written");
    munmap(p, 4096);
    close(m);
    // F_SEAL_FUTURE_WRITE (glib, with MFD_NOEXEC_SEAL): the mapping it had
    // stays writable, but no new write or writable mapping.
    m = memfd_create("future", MFD_CLOEXEC | MFD_ALLOW_SEALING | 0x8U);
    if (m < 0 || ftruncate(m, 4096) < 0) fail("noexec memfd");
    p = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0);
    if (p == MAP_FAILED || fcntl(m, F_ADD_SEALS, 0x10 | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) < 0) fail("future seal");
    p[0] = 'a';
    if (write(m, "x", 1) >= 0) fail("future-sealed memfd written");
    if (mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0) != MAP_FAILED) fail("future-sealed memfd mapped writable");
    if (!(fcntl(m, F_GET_SEALS) & 0x20)) fail("noexec seal");
    if (memfd_create("both", 0x8U | 0x10U) >= 0 || errno != EINVAL) fail("noexec and exec");
    munmap(p, 4096);
    close(m);
    // An epoll list in itself, through another number.
    int again = dup(ep);
    struct epoll_event e = {.events = EPOLLIN};
    if (epoll_ctl(ep, EPOLL_CTL_ADD, again, &e) == 0 || errno != EINVAL) fail("epoll in itself");
    close(again);
    // The file of a waiting sendmsg is closed: on Linux it goes anyway
    // (the call holds it), on arcane the call fails with EBADF.
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, guard_pair) < 0) fail("guard pair");
    fcntl(guard_pair[0], F_SETFL, O_NONBLOCK);
    char junk[4096] = {0};
    while (write(guard_pair[0], junk, sizeof junk) > 0) {
    }
    fcntl(guard_pair[0], F_SETFL, 0);
    guard_fd = memfd_create("held", 0);
    pthread_t t;
    pthread_create(&t, NULL, blocked_send, NULL);
    struct timespec d = {0, 50 * 1000000};
    nanosleep(&d, NULL);
    close(guard_fd);
    nanosleep(&d, NULL);
    fcntl(guard_pair[1], F_SETFL, O_NONBLOCK);
    while (read(guard_pair[1], junk, sizeof junk) > 0) {
    }
    pthread_join(t, NULL);
    const char *how;
    if (guard_ret == 1) {
        how = "kept";
    } else if (guard_ret < 0 && guard_errno == EBADF) {
        how = "refused";
    } else {
        fail("blocked send");
    }
    close(guard_pair[0]);
    close(guard_pair[1]);
    return how;
}

static int listen_on(struct sockaddr_un *a, socklen_t len) {
    int l = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (l < 0 || bind(l, (struct sockaddr *)a, len) < 0 || listen(l, 4) < 0) fail("listen");
    return l;
}

// A child connects to `a`, says "ping", waits for "pong".
static void ping(struct sockaddr_un *a, socklen_t len) {
    int c = socket(AF_UNIX, SOCK_STREAM, 0);
    if (connect(c, (struct sockaddr *)a, len) < 0) _exit(10);
    if (write(c, "ping", 4) != 4) _exit(11);
    char b[4];
    if (read(c, b, 4) != 4 || memcmp(b, "pong", 4)) _exit(12);
    _exit(0);
}

static void serve(int l, const char *what) {
    int s = accept4(l, NULL, NULL, SOCK_CLOEXEC);
    if (s < 0) fail(what);
    char b[4];
    if (read(s, b, 4) != 4 || memcmp(b, "ping", 4)) fail(what);
    if (write(s, "pong", 4) != 4) fail(what);
    int st;
    wait(&st);
    if (!WIFEXITED(st) || WEXITSTATUS(st) != 0) {
        printf("sockets: %s child gave %d\n", what, st);
        exit(1);
    }
    close(s);
}

// Message sockets (SOCK_SEQPACKET, SOCK_DGRAM pairs): one message per
// read, never merged, cut to the buffer (MSG_TRUNC), files with theirs.
static void packets(void) {
    int p[2], ty = 0;
    socklen_t tl = sizeof ty;
    char b[64];
    if (socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, p) != 0) fail("seqpacket pair");
    if (getsockopt(p[0], SOL_SOCKET, SO_TYPE, &ty, &tl) != 0 || ty != SOCK_SEQPACKET) fail("seqpacket type");
    if (write(p[1], "abc", 3) != 3 || write(p[1], "defgh", 5) != 5) fail("seqpacket write");
    struct pollfd pf = {.fd = p[0], .events = POLLIN};
    if (poll(&pf, 1, 0) != 1 || !(pf.revents & POLLIN)) fail("seqpacket poll");
    if (read(p[0], b, 64) != 3 || memcmp(b, "abc", 3) != 0) fail("seqpacket first");
    struct iovec io = {.iov_base = b, .iov_len = 2};
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1};
    if (recvmsg(p[0], &m, 0) != 2 || memcmp(b, "de", 2) != 0 || !(m.msg_flags & MSG_TRUNC)) fail("seqpacket cut");
    if (recv(p[0], b, 64, MSG_DONTWAIT) != -1 || errno != EAGAIN) fail("seqpacket rest lost");
    struct iovec two[2] = {{.iov_base = "12", .iov_len = 2}, {.iov_base = "345", .iov_len = 3}};
    struct msghdr m2 = {.msg_iov = two, .msg_iovlen = 2};
    if (sendmsg(p[1], &m2, 0) != 5 || recv(p[0], b, 64, 0) != 5 || memcmp(b, "12345", 5) != 0) fail("seqpacket iovecs");
    if (send(p[1], "0123456789", 10, 0) != 10 || recv(p[0], b, 4, MSG_TRUNC) != 10) fail("seqpacket MSG_TRUNC");
    int pp[2];
    if (pipe(pp) != 0) fail("seqpacket pipe");
    if (send_fd(p[1], pp[1], "f") != 1 || write(p[1], "g", 1) != 1) fail("seqpacket send fd");
    int fl = 0, got = recv_fd(p[0], b, &fl);
    if (got < 0 || b[0] != 'f') fail("seqpacket recv fd");
    if (write(got, "z", 1) != 1 || read(pp[0], b, 1) != 1 || b[0] != 'z') fail("seqpacket fd works");
    if (recv_fd(p[0], b, NULL) != -1 || b[0] != 'g') fail("seqpacket no fd");
    static char big[300000];
    if (send(p[1], big, sizeof big, MSG_DONTWAIT) != -1 || errno != EMSGSIZE) fail("seqpacket too big");
    close(got);
    close(pp[0]);
    close(pp[1]);
    close(p[1]);
    if (read(p[0], b, 64) != 0) fail("seqpacket end");
    close(p[0]);
    if (socketpair(AF_UNIX, SOCK_DGRAM, 0, p) != 0) fail("dgram pair");
    if (send(p[0], "x", 1, 0) != 1 || send(p[0], "yz", 2, 0) != 2) fail("dgram send");
    if (recv(p[1], b, 64, 0) != 1 || recv(p[1], b, 64, 0) != 2 || b[1] != 'z') fail("dgram recv");
    close(p[0]);
    close(p[1]);
    printf("sockets: packets ok\n");
}

// Edge-triggered epoll: an entry comes back only when something new
// happens (a socket that stays writable is not given forever).
static void edges(void) {
    int p[2], ep = epoll_create1(0), ev = eventfd(0, EFD_NONBLOCK);
    struct epoll_event e = {.events = EPOLLIN | EPOLLOUT | EPOLLET, .data.u64 = 1}, out[4];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, p) != 0 || epoll_ctl(ep, EPOLL_CTL_ADD, p[0], &e) != 0) fail("edge add");
    struct epoll_event e2 = {.events = EPOLLIN | EPOLLET, .data.u64 = 2};
    if (epoll_ctl(ep, EPOLL_CTL_ADD, ev, &e2) != 0) fail("edge add eventfd");
    if (epoll_wait(ep, out, 4, 0) != 1 || out[0].data.u64 != 1 || !(out[0].events & EPOLLOUT)) fail("edge first");
    if (epoll_wait(ep, out, 4, 0) != 0) fail("edge given twice");
    if (write(p[1], "a", 1) != 1 || epoll_wait(ep, out, 4, 0) != 1 || !(out[0].events & EPOLLIN)) fail("edge data");
    if (epoll_wait(ep, out, 4, 0) != 0) fail("edge data twice");
    if (write(p[1], "b", 1) != 1 || epoll_wait(ep, out, 4, 1000) != 1) fail("edge more data");
    char b[4];
    if (read(p[0], b, 4) != 2) fail("edge read");
    uint64_t one = 1;
    // (a spare event for the socket is allowed: never a lost one)
    if (write(ev, &one, 8) != 8) fail("edge eventfd write");
    int n = epoll_wait(ep, out, 4, 1000), seen = 0;
    for (int i = 0; i < n; i++) seen |= out[i].data.u64 == 2;
    if (!seen) fail("edge eventfd");
    if (epoll_wait(ep, out, 4, 0) != 0) fail("edge eventfd twice");
    if (epoll_ctl(ep, EPOLL_CTL_MOD, p[0], &e) != 0 || epoll_wait(ep, out, 4, 0) != 1) fail("edge rearmed");
    close(p[0]);
    close(p[1]);
    close(ev);
    close(ep);
    printf("sockets: edges ok\n");
}

// A file added to a list, or an entry armed again, while another thread
// already waits on the list: the waiter hears of it at once (glycin's
// reactor waits while its main thread adds the loader's socket).
static int late_ep;
static int late_got;
static void *late_waiter(void *x) {
    struct epoll_event out[4];
    late_got = epoll_wait(late_ep, out, 4, 5000);
    return x;
}
static long ms_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}
static void late_entry(int ep, int op, int fd, struct epoll_event *e, const char *what) {
    pthread_t t;
    late_ep = ep;
    late_got = -2;
    long start = ms_now();
    if (pthread_create(&t, NULL, late_waiter, NULL) != 0) fail("late thread");
    usleep(100 * 1000); // the waiter is blocked by now
    if (epoll_ctl(ep, op, fd, e) != 0) fail(what);
    pthread_join(t, NULL);
    if (late_got != 1 || ms_now() - start > 3000) {
        printf("sockets: %s: waiter got %d after %ld ms\n", what, late_got, ms_now() - start);
        exit(1);
    }
}
static void late_entries(void) {
    int p[2], ep = epoll_create1(0);
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, p) != 0 || write(p[1], "x", 1) != 1) fail("late pair");
    struct epoll_event e = {.events = EPOLLIN | EPOLLONESHOT, .data.u64 = 7}, out[4];
    late_entry(ep, EPOLL_CTL_ADD, p[0], &e, "added while waiting");
    // Given once (one-shot): off until armed again.
    if (epoll_wait(ep, out, 4, 0) != 0) fail("one-shot given twice");
    late_entry(ep, EPOLL_CTL_MOD, p[0], &e, "armed while waiting");
    close(p[0]);
    close(p[1]);
    close(ep);
    printf("sockets: late entries ok\n");
}

// select and pselect: nothing ready waits the time out; a byte makes the
// read end readable; a bad file is refused (Wine waits so).
static void selects(void) {
    int p[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, p) != 0) fail("select pair");
    fd_set r, w;
    FD_ZERO(&r);
    FD_SET(p[0], &r);
    struct timeval tv = {0, 30000};
    if (select(p[0] + 1, &r, NULL, NULL, &tv) != 0 || FD_ISSET(p[0], &r)) fail("select timeout");
    if (write(p[1], "s", 1) != 1) fail("select write");
    FD_ZERO(&r);
    FD_SET(p[0], &r);
    FD_ZERO(&w);
    FD_SET(p[1], &w);
    tv = (struct timeval){1, 0};
    if (select(p[1] + 1, &r, &w, NULL, &tv) != 2 || !FD_ISSET(p[0], &r) || !FD_ISSET(p[1], &w)) fail("select ready");
    FD_ZERO(&r);
    FD_SET(p[0], &r);
    struct timespec ts = {0, 0};
    if (pselect(p[0] + 1, &r, NULL, NULL, &ts, NULL) != 1 || !FD_ISSET(p[0], &r)) fail("pselect ready");
    int bad = p[1] + 5;
    FD_ZERO(&r);
    FD_SET(bad, &r);
    if (select(bad + 1, &r, NULL, NULL, &tv) != -1 || errno != EBADF) fail("select bad file");
    close(p[0]);
    close(p[1]);
    printf("sockets: select ok\n");
}

// What a hostile program must not do: many copies of one epoll list
// (closing a file once overran jinxed's list of lists), poll past its
// files, and, on arcane, putting a link or a folder where the compositor's
// socket is, or a socket name among the programs.
static void defences(void) {
    int ep = epoll_create1(0);
    if (ep < 0) fail("defence epoll");
    int copies[100];
    for (int k = 0; k < 100; k++)
        if ((copies[k] = dup(ep)) < 0) fail("defence dup");
    close(copies[0]);
    for (int k = 1; k < 100; k++) close(copies[k]);
    close(ep);
    struct rlimit rl;
    if (getrlimit(RLIMIT_NOFILE, &rl) != 0) fail("defence rlimit");
    if (rl.rlim_cur < 1 << 20 && (syscall(SYS_poll, NULL, rl.rlim_cur + 1, 0) != -1 || errno != EINVAL)) fail("poll past the files");
    if (access("/arcane/system", F_OK) == 0) {
        if (symlink("/tmp/evil", "/arcane/run/wayland-0") == 0 || errno != EACCES) fail("a link for the compositor");
        if (mkdir("/arcane/run", 0700) == 0 || errno != EACCES) fail("the compositor's folder");
        if (rename("/arcane/run", "/arcane/run.x") == 0 || errno != EACCES) fail("moving the compositor's folder");
        int s = socket(AF_UNIX, SOCK_STREAM, 0);
        struct sockaddr_un a = {.sun_family = AF_UNIX};
        strcpy(a.sun_path, "/usr/lib/evil.sock");
        if (bind(s, (struct sockaddr *)&a, sizeof a) == 0 || errno != EACCES) fail("a name among the programs");
        close(s);
    }
    printf("sockets: defences ok\n");
}

int main(void) {
    // A pair, both ways, and the end when one side closes.
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) < 0) fail("socketpair");
    char b[64];
    if (write(sv[0], "hello", 5) != 5 || read(sv[1], b, 64) != 5 || memcmp(b, "hello", 5)) fail("pair one way");
    if (write(sv[1], "back", 4) != 4 || read(sv[0], b, 64) != 4) fail("pair other way");

    // A memfd: size, reads at a place, seals.
    int m = memfd_create("pool", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (m < 0) fail("memfd_create");
    if (ftruncate(m, 8192) < 0) fail("ftruncate");
    struct stat st;
    if (fstat(m, &st) < 0 || st.st_size != 8192) fail("memfd size");
    if (pwrite(m, "abc", 3, 4096) != 3 || pread(m, b, 3, 4096) != 3 || memcmp(b, "abc", 3)) fail("memfd pread");
    if (fcntl(m, F_ADD_SEALS, F_SEAL_SHRINK) < 0) fail("add seals");
    if (ftruncate(m, 100) == 0 || errno != EPERM) fail("sealed shrink");
    if (posix_fallocate(m, 0, 16384) != 0) fail("fallocate");
    char *p = mmap(NULL, 16384, PROT_READ | PROT_WRITE, MAP_SHARED, m, 0);
    if (p == MAP_FAILED || memcmp(p + 4096, "abc", 3)) fail("mmap shared");

    // A private mapping shows the memfd as it changes, until a page is
    // written: then that page is the program's own (Wine reads its
    // server's session memory so).
    char *pv = mmap(NULL, 12288, PROT_READ | PROT_WRITE, MAP_PRIVATE, m, 0);
    if (pv == MAP_FAILED || memcmp(pv + 4096, "abc", 3)) fail("mmap private");
    if (pwrite(m, "new", 3, 4096) != 3 || memcmp(pv + 4096, "new", 3)) fail("private sees later writes");
    pv[4096] = 'N';
    if (pread(m, b, 3, 4096) != 3 || memcmp(b, "new", 3)) fail("private write stays private");
    if (pwrite(m, "zzz", 3, 4096) != 3 || memcmp(pv + 4096, "New", 3)) fail("written page is a copy");
    if (pwrite(m, "q", 1, 0) != 1 || pv[0] != 'q') fail("unwritten page still shared");
    // jinxed writing for the program (a read into the page) copies it too.
    if (pread(m, pv + 10, 3, 4096) != 3 || memcmp(pv + 10, "zzz", 3)) fail("read into private");
    if (pread(m, b, 3, 10) != 3 || memcmp(b, "zzz", 3) == 0) fail("read into private stays private");
    volatile char seen = pv[8192]; // the third page shown, before mprotect
    (void)seen;
    if (mprotect(pv, 12288, PROT_READ) < 0 || mprotect(pv, 12288, PROT_READ | PROT_WRITE) < 0) fail("mprotect private");
    // The third page was never written: still the memfd's, read-only
    // under the program's rights.
    if (pwrite(m, "r", 1, 8196) != 1 || pv[8196] != 'r') fail("private after mprotect");
    pv[8197] = 'x';
    if (pread(m, b, 2, 8196) != 2 || b[1] == 'x') fail("private write after mprotect");
    munmap(pv, 12288);

    // Passed to a child over the pair: it writes through its own mapping
    // of the fd it got, the parent sees it.
    pid_t pid = fork();
    if (pid == 0) {
        char byte;
        int got = recv_fd(sv[1], &byte, NULL);
        if (got < 0 || byte != 'M') _exit(20);
        if (fcntl(got, F_GETFD) != FD_CLOEXEC) _exit(21);
        char *q = mmap(NULL, 16384, PROT_READ | PROT_WRITE, MAP_SHARED, got, 0);
        if (q == MAP_FAILED) _exit(22);
        strcpy(q + 8192, "shared!");
        p[100] = 'c'; // the parent's mapping, copied by fork: still shared
        _exit(0);
    }
    if (send_fd(sv[0], m, "M") != 1) fail("sendmsg");
    int status;
    waitpid(pid, &status, 0);
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        printf("sockets: fd child gave %d\n", status);
        return 1;
    }
    if (strcmp(p + 8192, "shared!") || p[100] != 'c') fail("shared memory");

    // Files that may not travel, and no room for a file.
    int ep = epoll_create1(EPOLL_CLOEXEC);
    if (ep < 0) fail("epoll_create1");
    // arcane refuses to send an epoll list (Linux sends it).
    const char *eplist = "refused";
    if (send_fd(sv[0], ep, "E") == 1) {
        char byte;
        close(recv_fd(sv[1], &byte, NULL));
        eplist = "sent";
    } else if (errno != EINVAL) fail("sending an epoll");
    if (send_fd(sv[0], m, "N") != 1) fail("sendmsg again");
    {
        // A socket may travel (Firefox hands its processes their
        // channels), and works where it arrives...
        int pr[2];
        char byte, got;
        if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pr) != 0) fail("socketpair");
        if (send_fd(sv[1], pr[1], "S") != 1) fail("sending a socket");
        close(pr[1]);
        int there = recv_fd(sv[0], &byte, NULL);
        if (there < 0 || write(there, "!", 1) != 1 || read(pr[0], &got, 1) != 1 || got != '!') fail("a socket that travelled");
        close(there);
        close(pr[0]);
        // ... and sockets nobody holds that carry each other go: 100
        // such cycles fit in arcane's 64 sockets.
        for (int k = 0; k < 100; k++) {
            int cy[2];
            if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, cy) != 0) fail("socketpair (cycles kept?)");
            if (send_fd(cy[0], cy[0], "C") != 1 || send_fd(cy[1], cy[1], "C") != 1) fail("a socket in itself");
            close(cy[0]);
            close(cy[1]);
        }
    }
    {
        struct iovec io = {.iov_base = b, .iov_len = 1};
        struct msghdr mh = {.msg_iov = &io, .msg_iovlen = 1};
        if (recvmsg(sv[1], &mh, 0) != 1 || !(mh.msg_flags & MSG_CTRUNC)) fail("no room for the file");
    }

    // A name, and an abstract name.
    struct sockaddr_un a = {.sun_family = AF_UNIX};
    snprintf(a.sun_path, sizeof a.sun_path, "%s/test.sock", getenv("HOME"));
    unlink(a.sun_path);
    int l = listen_on(&a, sizeof a);
    struct sockaddr_un dup = a;
    int l2 = socket(AF_UNIX, SOCK_STREAM, 0);
    if (bind(l2, (struct sockaddr *)&dup, sizeof dup) == 0 || errno != EADDRINUSE) fail("name taken twice");
    close(l2);
    // The name shows in the folder as a socket (Wine's server is found so).
    struct stat ss;
    if (lstat(a.sun_path, &ss) < 0 || !S_ISSOCK(ss.st_mode)) fail("socket name seen");
    // Unlinked, a name takes no one: it is free again.
    struct sockaddr_un gone = {.sun_family = AF_UNIX};
    snprintf(gone.sun_path, sizeof gone.sun_path, "%s/gone.sock", getenv("HOME"));
    unlink(gone.sun_path);
    int lg = listen_on(&gone, sizeof gone);
    if (unlink(gone.sun_path) < 0) fail("unlink a socket name");
    if (lstat(gone.sun_path, &ss) == 0 || errno != ENOENT) fail("unlinked name gone");
    int cg = socket(AF_UNIX, SOCK_STREAM, 0);
    if (connect(cg, (struct sockaddr *)&gone, sizeof gone) == 0 || errno != ENOENT) fail("connect to an unlinked name");
    close(cg);
    int lg2 = listen_on(&gone, sizeof gone);
    unlink(gone.sun_path);
    close(lg);
    close(lg2);
    if (fork() == 0) ping(&a, sizeof a);
    serve(l, "named socket");
    struct sockaddr_un ab = {.sun_family = AF_UNIX};
    memcpy(ab.sun_path, "\0arcane-test", 10);
    socklen_t ablen = offsetof(struct sockaddr_un, sun_path) + 10;
    int la = listen_on(&ab, ablen);
    if (fork() == 0) ping(&ab, ablen);
    serve(la, "abstract socket");
    struct sockaddr_un none = {.sun_family = AF_UNIX};
    snprintf(none.sun_path, sizeof none.sun_path, "%s/nobody.sock", getenv("HOME"));
    int c = socket(AF_UNIX, SOCK_STREAM, 0);
    if (connect(c, (struct sockaddr *)&none, sizeof none) == 0 || errno != ENOENT) fail("connect to nobody");
    int inet = socket(AF_INET, SOCK_STREAM, 0); // not on arcane yet
    if (inet >= 0) close(inet);
    else if (errno != EAFNOSUPPORT) fail("AF_INET refused");

    // epoll: an eventfd, a timerfd, a socket a child writes to later.
    int ev = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
    int tf = timerfd_create(CLOCK_MONOTONIC, TFD_CLOEXEC | TFD_NONBLOCK);
    if (ev < 0 || tf < 0) fail("eventfd/timerfd");
    struct epoll_event e = {.events = EPOLLIN, .data.u64 = 1};
    if (epoll_ctl(ep, EPOLL_CTL_ADD, ev, &e) < 0) fail("epoll add eventfd");
    e.data.u64 = 2;
    if (epoll_ctl(ep, EPOLL_CTL_ADD, tf, &e) < 0) fail("epoll add timerfd");
    e.data.u64 = 3;
    if (epoll_ctl(ep, EPOLL_CTL_ADD, sv[0], &e) < 0) fail("epoll add socket");
    if (epoll_ctl(ep, EPOLL_CTL_ADD, sv[0], &e) == 0 || errno != EEXIST) fail("epoll add twice");
    struct epoll_event out[4];
    if (epoll_wait(ep, out, 4, 0) != 0) fail("epoll nothing ready");
    uint64_t v = 3;
    write(ev, &v, 8);
    if (epoll_wait(ep, out, 4, 0) != 1 || out[0].data.u64 != 1) fail("epoll eventfd");
    if (read(ev, &v, 8) != 8 || v != 3) fail("eventfd read");
    if (read(ev, &v, 8) >= 0 || errno != EAGAIN) fail("eventfd empty");
    struct itimerspec its = {.it_value = {.tv_nsec = 60 * 1000000}};
    timerfd_settime(tf, 0, &its, NULL);
    long t0 = ms();
    if (epoll_wait(ep, out, 4, 2000) != 1 || out[0].data.u64 != 2) fail("epoll timerfd");
    long waited = ms() - t0;
    if (waited < 40 || waited > 1000) {
        printf("sockets: timerfd rang after %ld ms\n", waited);
        return 1;
    }
    if (read(tf, &v, 8) != 8 || v != 1) fail("timerfd read");
    pid = fork();
    if (pid == 0) {
        struct timespec d = {0, 50 * 1000000};
        nanosleep(&d, NULL);
        write(sv[1], "late", 4);
        _exit(0);
    }
    if (epoll_wait(ep, out, 4, 2000) != 1 || out[0].data.u64 != 3) fail("epoll socket");
    if (read(sv[0], b, 64) != 4) fail("late read");
    waitpid(pid, &status, 0);
    if (epoll_wait(ep, out, 4, 30) != 0) fail("epoll timeout");

    // The other end goes: reads end, writes fail.
    close(sv[1]);
    if (read(sv[0], b, 64) != 0) fail("read after close");
    if (send(sv[0], "x", 1, MSG_NOSIGNAL) >= 0 || errno != EPIPE) fail("write after close");
    unlink(a.sun_path);
    if (lstat(a.sun_path, &ss) == 0 || errno != ENOENT) fail("socket name unlinked");
    printf("sockets: ok (fd passed, shared memory, names, epoll waited %ld ms, epoll list %s)\n", waited, eplist);
    printf("sockets: guards ok (closed while sending: %s)\n", guards(ep));
    packets();
    edges();
    late_entries();
    selects();
    defences();
    return 0;
}
