// Pseudo-terminals: openpty, forkpty, the line discipline (echo, erase,
// signals from keys, bytes with VMIN and VTIME), window sizes and SIGWINCH,
// sessions and groups, a job stopped and gone on (WUNTRACED, WCONTINUED),
// SIGTTIN, SIGTTOU, SIGHUP when the master closes, poll, and what is
// refused. Prints "pty: ok" if all is well; works the same on Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pty.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

static int bad;
static void fail(const char *what) {
    printf("pty: %s failed (errno %d)\n", what, errno);
    bad = 1;
}

static volatile sig_atomic_t got;
static void on_sig(int sig) { got = sig; }

static void catch(int sig) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_sig;
    sigaction(sig, &sa, 0);
}

static long ms_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static int ready(int fd, int ms) {
    struct pollfd p = {fd, POLLIN, 0};
    return poll(&p, 1, ms) == 1 ? p.revents : 0;
}

// Reads from `fd` until `want` came (3 s at most): what came is in `seen`.
static char seen[4096];
static int until(int fd, const char *want) {
    size_t n = 0;
    long end = ms_now() + 3000;
    seen[0] = 0;
    while (ms_now() < end) {
        if (!(ready(fd, 100) & POLLIN)) continue;
        ssize_t r = read(fd, seen + n, sizeof seen - 1 - n);
        if (r <= 0) break;
        n += r;
        seen[n] = 0;
        if (strstr(seen, want)) return 1;
    }
    printf("pty: wanted \"%s\", got \"%s\"\n", want, seen);
    return 0;
}

static void say(int fd, const char *s) {
    if (write(fd, s, strlen(s)) != (ssize_t)strlen(s)) fail("write");
}

static int same(int fd, const char *want) {
    char b[256];
    ssize_t n = ready(fd, 1000) ? read(fd, b, sizeof b) : -1;
    return n == (ssize_t)strlen(want) && !memcmp(b, want, n);
}

static void lines(void) {
    int m, s;
    char name[64], b[64];
    struct winsize w = {30, 90, 0, 0};
    if (openpty(&m, &s, name, 0, &w)) return fail("openpty");
    if (strncmp(name, "/dev/pts/", 9)) fail("the name");
    if (!isatty(s) || !isatty(m) || !ttyname(s) || strcmp(ttyname(s), name)) fail("ttyname");
    struct stat a, c;
    if (stat(name, &a) || fstat(s, &c) || !S_ISCHR(a.st_mode) || a.st_rdev != c.st_rdev || a.st_ino != c.st_ino) fail("stat");
    memset(&w, 0, sizeof w);
    if (ioctl(s, TIOCGWINSZ, &w) || w.ws_row != 30 || w.ws_col != 90) fail("the size");
    struct termios t, old;
    tcgetattr(s, &old);
    old.c_iflag |= IUTF8;
    tcsetattr(s, TCSANOW, &old);
    // Typed on the master, a line at a time, with what it echoes.
    say(m, "hellp\177o");
    if (ready(s, 50)) fail("half a line");
    say(m, "\r");
    if (!same(s, "hello\n")) fail("a line");
    if (!until(m, "hellp\b \bo\r\n")) fail("the echo");
    say(m, "un deux trois\027\027one\025caf\303\251\177e\n");
    if (!same(s, "cafe\n")) fail("words and lines rubbed out");
    say(m, "a\nb\nend\004\004");
    if (!same(s, "a\n") || !same(s, "b\n") || !same(s, "end")) fail("one line a read");
    if (read(s, b, sizeof b) != 0) fail("ctrl-d");
    say(m, "\026\003\n");
    if (!same(s, "\003\n")) fail("ctrl-v");
    tcflush(m, TCIFLUSH);
    while (ready(m, 0)) if (read(m, b, sizeof b) <= 0) break;
    // Programs' new lines.
    say(s, "x\ny");
    if (!until(m, "x\r\ny")) fail("new lines");
    // Bytes.
    t = old;
    cfmakeraw(&t);
    if (tcsetattr(s, TCSANOW, &t)) fail("raw");
    tcgetattr(m, &t);
    if (t.c_lflag & (ICANON | ECHO | ISIG)) fail("the master sees raw");
    say(m, "\003\r\n");
    if (!same(s, "\003\r\n")) fail("raw bytes");
    say(s, "a\nb");
    if (!until(m, "a\nb")) fail("raw output");
    t.c_cc[VMIN] = 0;
    t.c_cc[VTIME] = 2;
    tcsetattr(s, TCSANOW, &t);
    long at = ms_now();
    if (read(s, b, 9) != 0) fail("a read with no byte");
    at = ms_now() - at;
    if (at < 150 || at > 2000) fail("the time to wait");
    t.c_cc[VMIN] = 3;
    tcsetattr(s, TCSANOW, &t);
    say(m, "ab");
    if (read(s, b, 9) != 2) fail("time between two bytes");
    t.c_cc[VMIN] = 1;
    t.c_cc[VTIME] = 0;
    tcsetattr(s, TCSANOW, &t);
    fcntl(s, F_SETFL, O_NONBLOCK);
    if (!(fcntl(s, F_GETFL) & O_NONBLOCK) || read(s, b, 9) != -1 || errno != EAGAIN) fail("O_NONBLOCK");
    // More than there is room for does not hang a master that does not wait.
    fcntl(m, F_SETFL, O_NONBLOCK);
    memset(b, 'z', sizeof b);
    long n = 0;
    for (int i = 0; i < 100000; i++) {
        ssize_t r = write(m, b, sizeof b);
        if (r < 0) break;
        n += r;
    }
    if (n < 1024 || n > 1000000 || errno != EAGAIN) fail("a full terminal");
    int k;
    if (ioctl(s, FIONREAD, &k) || k < 1024) fail("FIONREAD");
    tcflush(s, TCIFLUSH);
    if (ioctl(s, FIONREAD, &k) || k) fail("tcflush");
    k = 1;
    if (ioctl(s, TIOCPKT, &k) != -1) fail("packets on the wrong end");
    // The other end closes.
    close(s);
    if (!(ready(m, 500) & POLLHUP)) fail("POLLHUP");
    if (read(m, b, sizeof b) != -1 || errno != EIO) fail("read past the end");
    s = open(name, O_RDWR | O_NOCTTY);
    if (s < 0) fail("open again");
    close(m);
    if (read(s, b, sizeof b) != 0 || write(s, "x", 1) != -1 || errno != EIO) fail("no master");
    if (open(name, O_RDWR | O_NOCTTY) >= 0) fail("open with no master");
    close(s);
    if (!stat(name, &a)) fail("a terminal left behind");
}

// Many at once, given back; one that is locked.
static void many(void) {
    int fds[40], n = 0;
    while (n < 40 && (fds[n] = posix_openpt(O_RDWR | O_NOCTTY)) >= 0) n++;
    if (n < 40) fail("forty of them");
    if (open(ptsname(fds[7]), O_RDWR | O_NOCTTY) != -1 || errno != EIO) fail("a locked one");
    if (unlockpt(fds[7]) || grantpt(fds[7])) fail("unlockpt");
    int s = open(ptsname(fds[7]), O_RDWR | O_NOCTTY);
    if (s < 0) fail("an unlocked one");
    close(s);
    while (n) close(fds[--n]);
    for (int i = 0; i < 200; i++) {
        int m = posix_openpt(O_RDWR | O_NOCTTY);
        if (m < 0) return fail("again and again");
        close(m);
    }
}

static int child_status(pid_t p, int options) {
    int st = -1;
    for (int i = 0; i < 300; i++) {
        pid_t r = waitpid(p, &st, options | WNOHANG);
        if (r == p) return st;
        if (r < 0) return -1;
        usleep(10000);
    }
    return -2;
}

// A program in a terminal of its own.
static void session(void) {
    int m;
    pid_t p = forkpty(&m, 0, 0, &(struct winsize){24, 80, 0, 0});
    if (p < 0) return fail("forkpty");
    if (!p) {
        int tty = open("/dev/tty", O_RDWR);
        struct winsize w;
        catch(SIGWINCH);
        printf("sid %d pgrp %d fg %d tty %d\n", getsid(0) == getpid(), getpgrp() == getpid(), tcgetpgrp(0) == getpid(), tty >= 0);
        fflush(stdout);
        while (got != SIGWINCH) usleep(10000);
        ioctl(tty, TIOCGWINSZ, &w);
        printf("size %dx%d\n", w.ws_row, w.ws_col);
        fflush(stdout);
        catch(SIGINT);
        got = 0;
        char b[9];
        if (read(0, b, 9) == -1 && errno == EINTR && got == SIGINT) printf("interrupted\n");
        fflush(stdout);
        signal(SIGQUIT, SIG_DFL);
        for (;;) pause();
    }
    if (!until(m, "sid 1 pgrp 1 fg 1 tty 1")) fail("a session");
    if (getsid(p) != p || getpgid(p) != p) fail("getsid");
    if (tcgetpgrp(m) != p) fail("the group in front");
    ioctl(m, TIOCSWINSZ, &(struct winsize){50, 132, 0, 0});
    if (!until(m, "size 50x132")) fail("SIGWINCH");
    usleep(100000);
    say(m, "\003");
    if (!until(m, "^Cinterrupted")) fail("ctrl-c");
    say(m, "\034");
    int st = child_status(p, 0);
    if (!WIFSIGNALED(st) || WTERMSIG(st) != SIGQUIT) fail("ctrl-\\");
    close(m);
    // SIGHUP when the master closes.
    p = forkpty(&m, 0, 0, 0);
    if (!p) for (;;) pause();
    usleep(50000);
    close(m);
    st = child_status(p, 0);
    if (!WIFSIGNALED(st) || WTERMSIG(st) != SIGHUP) fail("SIGHUP");
}

// A pipeline whose first program is over before the second one joins it.
static void pipeline(void) {
    int st;
    pid_t a = fork(), b;
    if (!a) _exit(3);
    // Over, and not waited for.
    usleep(200000);
    if (setpgid(a, a)) fail("setpgid of one that ended");
    b = fork();
    if (!b) {
        if (setpgid(0, a)) _exit(1);
        for (;;) pause();
    }
    if (setpgid(b, a) || getpgid(b) != a) fail("joining the group of one that ended");
    signal(SIGTTOU, SIG_IGN);
    if (tcsetpgrp(0, a) || tcsetpgrp(0, getpgrp())) fail("that group in front");
    if (waitpid(-a, &st, 0) != a || WEXITSTATUS(st) != 3) fail("waiting for that group");
    if (kill(-a, SIGKILL) || waitpid(-a, &st, 0) != b) fail("the rest of the group");
    if (setpgid(0, a) != -1 || errno != EPERM) fail("a group that is gone");
}

// What a program leaves stopped: in its own group it is nobody's concern, in
// one of its own it hears SIGHUP.
static void left_behind(void) {
    for (int own = 0; own < 2; own++) {
        int st, p[2];
        char c = 0;
        if (pipe(p)) return fail("pipe");
        got = 0;
        catch(SIGHUP);
        pid_t mid = fork();
        if (!mid) {
            pid_t low = fork();
            if (!low) {
                if (own) setpgid(0, 0);
                raise(SIGSTOP);
                usleep(100000);
                if (write(p[1], got == SIGHUP ? "h" : "-", 1) != 1) _exit(1);
                _exit(0);
            }
            if (waitpid(low, &st, WUNTRACED) != low) _exit(1);
            // The other one goes on by hand, once this one is gone.
            if (!own && !fork()) {
                usleep(200000);
                kill(low, SIGCONT);
                _exit(0);
            }
            _exit(0);
        }
        waitpid(mid, &st, 0);
        if (!(ready(p[0], 3000) & POLLIN) || read(p[0], &c, 1) != 1 || c != (own ? 'h' : '-')) fail(own ? "SIGHUP to a job left stopped" : "a helper left stopped");
        usleep(50000);
        if (got) fail("SIGHUP to the group of one that ended");
        close(p[0]);
        close(p[1]);
    }
}

// What a shell does: jobs in groups of their own, in front and behind.
static void shell(void) {
    int st;
    pipeline();
    left_behind();
    signal(SIGTTOU, SIG_IGN);
    signal(SIGTSTP, SIG_IGN);
    pid_t j = fork();
    if (!j) {
        setpgid(0, 0);
        signal(SIGTTOU, SIG_DFL);
        signal(SIGTSTP, SIG_DFL);
        char b[9];
        // Behind: stopped until it is brought in front.
        ssize_t n = read(0, b, 9);
        _exit(n > 0 ? b[0] : 1);
    }
    setpgid(j, j);
    if (waitpid(j, &st, WUNTRACED) != j || !WIFSTOPPED(st) || WSTOPSIG(st) != SIGTTIN) fail("SIGTTIN");
    if (tcsetpgrp(0, j)) fail("tcsetpgrp");
    kill(-j, SIGCONT);
    if (waitpid(j, &st, WCONTINUED) != j || !WIFCONTINUED(st)) fail("WCONTINUED");
    printf("press Z\n");
    fflush(stdout);
    if (waitpid(j, &st, WUNTRACED) != j || !WIFSTOPPED(st) || WSTOPSIG(st) != SIGTSTP) fail("ctrl-z");
    if (tcsetpgrp(0, getpgrp())) fail("back in front");
    if (waitpid(j, &st, WUNTRACED | WNOHANG) != 0) fail("told once");
    tcsetpgrp(0, j);
    kill(-j, SIGCONT);
    printf("press Q\n");
    fflush(stdout);
    if (waitpid(j, &st, 0) != j || !WIFEXITED(st) || WEXITSTATUS(st) != 'Q') fail("the job's end");
    tcsetpgrp(0, getpgrp());
    if (tcsetpgrp(0, 1) != -1) fail("a group of others");
    j = fork();
    if (!j) {
        setpgid(0, 0);
        signal(SIGTTOU, SIG_DFL);
        struct termios t;
        tcgetattr(0, &t);
        tcsetattr(0, TCSANOW, &t);
        _exit(4);
    }
    if (waitpid(j, &st, WUNTRACED) != j || !WIFSTOPPED(st) || WSTOPSIG(st) != SIGTTOU) fail("SIGTTOU");
    if (kill(-j, SIGKILL) || waitpid(-j, &st, 0) != j || !WIFSIGNALED(st)) fail("SIGKILL to a stopped group");
    if (setsid() != -1 || errno != EPERM) fail("setsid of a leader");
    printf(bad ? "shell: bad\n" : "shell: ok\n");
    fflush(stdout);
    _exit(bad);
}

static void jobs(void) {
    int m;
    pid_t p = forkpty(&m, 0, 0, 0);
    if (!p) shell();
    if (!until(m, "press Z")) fail("a job in front");
    usleep(100000);
    say(m, "\032");
    if (!until(m, "press Q")) fail("a job stopped");
    say(m, "Q\n");
    if (!until(m, "shell: ok")) printf("%s", seen), fail("the shell");
    if (child_status(p, 0) != 0) fail("the shell's end");
    close(m);
}

// Tabs typed and rubbed out, 1 MiB of them: the others run during one call
// (counted, not timed: a clock may stand still meanwhile).
static void flood(void) {
    int m, s, st;
    if (openpty(&m, &s, 0, 0, 0)) return fail("openpty");
    volatile long *turns = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (turns == MAP_FAILED) return fail("mmap");
    static char b[1 << 20], echo[65536];
    memset(b, '\t', sizeof b);
    for (size_t i = 4095; i < sizeof b; i += 4096) b[i] = 025;
    pid_t p = fork();
    if (!p) for (;; sched_yield()) ++*turns;
    while (!*turns) usleep(1000);
    fcntl(m, F_SETFL, O_NONBLOCK);
    long end = ms_now() + 20000;
    for (size_t n = 0; n < sizeof b && ms_now() < end;) {
        long before = *turns;
        ssize_t r = write(m, b + n, sizeof b - n);
        if (r >= 65536 && *turns - before < r / 65536) fail("the others during a flood");
        // Linux takes it in pieces, and wants what it echoed read.
        if (r > 0) n += r;
        while (read(m, echo, sizeof echo) > 0) {}
    }
    if (ms_now() >= end) fail("a flood");
    kill(p, SIGKILL);
    waitpid(p, &st, 0);
    munmap((void *)turns, 4096);
    close(m);
    close(s);
}

int main(void) {
    lines();
    flood();
    many();
    session();
    jobs();
    if (!bad) puts("pty: ok");
    return bad;
}
