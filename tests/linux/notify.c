/* Changes in folders told by inotify, and signals read from a descriptor,
 * by a Linux program on arcane (passes on Linux too). MIT. */
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/ioctl.h>
#include <sys/signalfd.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("notify: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

static int fd;

/* Reads what waits: is there an event `mask` for `name`? Its cookie, and 1. */
static unsigned told(unsigned mask, const char *name) {
    char buf[4096] __attribute__((aligned(8)));
    struct pollfd p = { fd, POLLIN, 0 };
    unsigned found = 0;
    while (poll(&p, 1, found ? 0 : 1000) == 1) {
        int n = read(fd, buf, sizeof buf);
        if (n <= 0) return 0;
        for (int at = 0; at < n;) {
            struct inotify_event *e = (void *)(buf + at);
            if ((e->mask & mask) == mask && (!name || (e->len && !strcmp(e->name, name)))) found = e->cookie + 1;
            at += sizeof *e + e->len;
        }
    }
    return found;
}

int main(void) {
    mkdir("/tmp/nt", 0755);
    mkdir("/tmp/nt/in", 0755);
    unlink("/tmp/nt/a");
    unlink("/tmp/nt/b");
    fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    CHECK(fd >= 0, "inotify_init1");
    char buf[64];
    CHECK(read(fd, buf, sizeof buf) == -1 && errno == EAGAIN, "nothing yet");
    int wd = inotify_add_watch(fd, "/tmp/nt", IN_ALL_EVENTS);
    CHECK(wd > 0, "watch a folder");
    CHECK(inotify_add_watch(fd, "/tmp/nt", IN_ALL_EVENTS) == wd, "the same watch again");
    CHECK(inotify_add_watch(fd, "/tmp/nowhere", IN_ALL_EVENTS) == -1 && errno == ENOENT, "watch nothing");

    int f = open("/tmp/nt/a", O_CREAT | O_WRONLY, 0644);
    CHECK(f >= 0 && told(IN_CREATE, "a"), "a file made");
    CHECK(write(f, "x", 1) == 1 && told(IN_MODIFY, "a"), "a file written");
    close(f);
    CHECK(told(IN_CLOSE_WRITE, "a"), "a file closed");
    CHECK(mkdir("/tmp/nt/dir", 0755) == 0 && told(IN_CREATE | IN_ISDIR, "dir"), "a folder made");
    CHECK(rmdir("/tmp/nt/dir") == 0 && told(IN_DELETE | IN_ISDIR, "dir"), "a folder deleted");
    CHECK(rename("/tmp/nt/a", "/tmp/nt/b") == 0, "rename");
    int left = 0;
    poll(&(struct pollfd){ fd, POLLIN, 0 }, 1, 1000);
    CHECK(ioctl(fd, FIONREAD, &left) == 0 && left > 0, "FIONREAD");
    CHECK(told(IN_MOVED_TO, "b") > 1, "a file renamed, with a cookie");

    /* The change of another program. */
    pid_t child = fork();
    if (child == 0) {
        close(open("/tmp/nt/in/c", O_CREAT | O_WRONLY, 0644));
        unlink("/tmp/nt/b");
        _exit(0);
    }
    waitpid(child, 0, 0);
    CHECK(told(IN_DELETE, "b"), "another program's change");
    CHECK(inotify_rm_watch(fd, wd) == 0, "stop watching");
    CHECK(told(IN_IGNORED, 0), "the watch is over");
    CHECK(inotify_rm_watch(fd, wd) == -1 && errno == EINVAL, "stop twice");
    close(open("/tmp/nt/d", O_CREAT | O_WRONLY, 0644));
    CHECK(read(fd, buf, sizeof buf) == -1 && errno == EAGAIN, "nothing more");
    close(fd);
    unlink("/tmp/nt/d");
    unlink("/tmp/nt/in/c");
    rmdir("/tmp/nt/in");
    rmdir("/tmp/nt");

    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    sigaddset(&set, SIGCHLD);
    sigprocmask(SIG_BLOCK, &set, 0);
    int s = signalfd(-1, &set, SFD_CLOEXEC);
    CHECK(s >= 0, "signalfd");
    struct pollfd p = { s, POLLIN, 0 };
    CHECK(poll(&p, 1, 0) == 0, "no signal yet");
    child = fork();
    if (child == 0) {
        usleep(50000);
        kill(getppid(), SIGUSR1);
        _exit(3);
    }
    struct signalfd_siginfo i;
    int usr = 0, chld = 0;
    while (!usr || !chld) {
        CHECK(read(s, &i, sizeof i) == sizeof i, "read a signal");
        if (i.ssi_signo == SIGUSR1) usr = i.ssi_pid == (unsigned)child;
        if (i.ssi_signo == SIGCHLD) chld = i.ssi_pid == (unsigned)child;
    }
    waitpid(child, 0, 0);
    CHECK(poll(&p, 1, 0) == 0, "each signal once");
    printf("notify: ok\n");
    return 0;
}
