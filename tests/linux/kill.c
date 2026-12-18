// Signals programs send one another: kill and raise with handlers (who
// sent them), blocked and pending signals, a child stopped by SIGTERM,
// calls interrupted (EINTR) or restarted (SA_RESTART), SIGCHLD, sigsuspend,
// sigtimedwait, a thread in a loop with no calls, SIGSTOP and SIGCONT,
// alarm and setitimer, SIGPIPE. Prints "kill: ok" if all is well; works the
// same on Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int bad;
static void fail(const char *what) {
    printf("kill: %s failed (errno %d)\n", what, errno);
    bad = 1;
}

static volatile sig_atomic_t got, got_code, got_pid, got_status;

static void on_sig(int sig, siginfo_t *info, void *uc) {
    (void)uc;
    got = sig;
    got_code = info->si_code;
    got_pid = info->si_pid;
    got_status = info->si_status;
}

static void catch(int sig, int flags) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_sig;
    sa.sa_flags = SA_SIGINFO | flags;
    sigaction(sig, &sa, 0);
}

static void dfl(int sig) {
    signal(sig, SIG_DFL);
}

static long ms_now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

static void self(void) {
    catch(SIGUSR1, 0);
    got = 0;
    if (kill(getpid(), SIGUSR1) != 0 || got != SIGUSR1) fail("kill self");
    if (got_pid != getpid() || got_code != SI_USER) fail("kill self info");
    got = 0;
    raise(SIGUSR1);
    if (got != SIGUSR1 || got_code != SI_TKILL) fail("raise");
    if (kill(getpid(), 0) != 0) fail("signal 0");
    if (kill(999999, SIGUSR1) == 0 || errno != ESRCH) fail("no such process");
    if (kill(getpid(), 99) == 0 || errno != EINVAL) fail("bad signal");
}

static void blocked(void) {
    catch(SIGUSR2, 0);
    sigset_t s, old, pend;
    sigemptyset(&s);
    sigaddset(&s, SIGUSR2);
    sigprocmask(SIG_BLOCK, &s, &old);
    got = 0;
    kill(getpid(), SIGUSR2);
    if (got) fail("blocked signal ran");
    sigpending(&pend);
    if (!sigismember(&pend, SIGUSR2)) fail("sigpending");
    sigprocmask(SIG_SETMASK, &old, 0);
    if (got != SIGUSR2) fail("unblocked signal");
    sigpending(&pend);
    if (sigismember(&pend, SIGUSR2)) fail("still pending");
    // Ignored: dropped, even when it was waiting.
    sigprocmask(SIG_BLOCK, &s, 0);
    kill(getpid(), SIGUSR2);
    signal(SIGUSR2, SIG_IGN);
    sigpending(&pend);
    if (sigismember(&pend, SIGUSR2)) fail("ignored signal kept");
    sigprocmask(SIG_SETMASK, &old, 0);
    dfl(SIGUSR2);
}

// A child that waits for SIGUSR1 in pause(); exits 7 if it came from its parent.
static void to_child(void) {
    int p[2];
    pipe(p);
    pid_t me = getpid();
    pid_t c = fork();
    if (c == 0) {
        catch(SIGUSR1, 0);
        got = 0;
        write(p[1], "r", 1);
        while (!got) pause();
        _exit(got_pid == me ? 7 : 3);
    }
    char b;
    read(p[0], &b, 1);
    kill(c, SIGUSR1);
    int st = 0;
    if (waitpid(c, &st, 0) != c || !WIFEXITED(st) || WEXITSTATUS(st) != 7) fail("signal to a child");
    // Not caught: SIGTERM ends it.
    c = fork();
    if (c == 0) {
        write(p[1], "r", 1);
        for (;;) pause();
    }
    read(p[0], &b, 1);
    kill(c, SIGTERM);
    if (waitpid(c, &st, 0) != c || !WIFSIGNALED(st) || WTERMSIG(st) != SIGTERM) fail("SIGTERM");
    close(p[0]);
    close(p[1]);
}

// read() on an empty pipe: EINTR without SA_RESTART, goes on with it.
static void interrupted(void) {
    int p[2], q[2];
    pipe(p);
    pipe(q);
    pid_t c = fork();
    if (c == 0) {
        char b;
        catch(SIGUSR1, 0);
        write(q[1], "r", 1);
        int r = read(p[0], &b, 1);
        if (r != -1 || errno != EINTR) _exit(1);
        catch(SIGUSR1, SA_RESTART);
        got = 0;
        write(q[1], "r", 1);
        r = read(p[0], &b, 1);
        _exit(r == 1 && b == 'x' && got == SIGUSR1 ? 0 : 2);
    }
    char b;
    read(q[0], &b, 1);
    usleep(50000);
    kill(c, SIGUSR1);
    read(q[0], &b, 1);
    usleep(50000);
    kill(c, SIGUSR1);
    usleep(50000);
    write(p[1], "x", 1);
    int st = 0;
    waitpid(c, &st, 0);
    if (!WIFEXITED(st) || WEXITSTATUS(st) != 0) {
        printf("kill: interrupted read: child status %#x\n", st);
        bad = 1;
    }
    close(p[0]);
    close(p[1]);
    close(q[0]);
    close(q[1]);
}

static void child_ends(void) {
    catch(SIGCHLD, 0);
    sigset_t s, old, none;
    sigemptyset(&s);
    sigaddset(&s, SIGCHLD);
    sigprocmask(SIG_BLOCK, &s, &old);
    got = 0;
    pid_t c = fork();
    if (c == 0) _exit(5);
    sigemptyset(&none);
    while (!got) sigsuspend(&none);
    sigprocmask(SIG_SETMASK, &old, 0);
    if (got_pid != c || got_code != CLD_EXITED || got_status != 5) fail("SIGCHLD");
    int st;
    if (waitpid(c, &st, 0) != c || WEXITSTATUS(st) != 5) fail("wait after SIGCHLD");
    dfl(SIGCHLD);
}

static void timed_wait(void) {
    sigset_t s, old;
    sigemptyset(&s);
    sigaddset(&s, SIGUSR1);
    sigprocmask(SIG_BLOCK, &s, &old);
    pid_t me = getpid();
    pid_t c = fork();
    if (c == 0) {
        usleep(30000);
        kill(me, SIGUSR1);
        _exit(0);
    }
    siginfo_t info;
    struct timespec t = {5, 0};
    int sig = sigtimedwait(&s, &info, &t);
    if (sig != SIGUSR1 || info.si_pid != c) fail("sigtimedwait");
    struct timespec short_t = {0, 20000000};
    long t0 = ms_now();
    if (sigtimedwait(&s, &info, &short_t) != -1 || errno != EAGAIN || ms_now() - t0 < 15) fail("sigtimedwait timeout");
    waitpid(c, 0, 0);
    sigprocmask(SIG_SETMASK, &old, 0);
}

// The child spins with no system calls: the signal still reaches it.
static void spinning(void) {
    pid_t c = fork();
    if (c == 0) {
        catch(SIGUSR1, 0);
        got = 0;
        long n = 0;
        while (!got) n++;
        _exit(n > 0 ? 0 : 1);
    }
    usleep(100000);
    kill(c, SIGUSR1);
    int st = 0;
    if (waitpid(c, &st, 0) != c || !WIFEXITED(st) || WEXITSTATUS(st) != 0) fail("signal to a busy child");
}

// Stopped, the child writes nothing; continued, it goes on.
static void stop_cont(void) {
    int p[2];
    pipe(p);
    pid_t c = fork();
    if (c == 0) {
        close(p[0]);
        for (;;) {
            write(p[1], "t", 1);
            usleep(10000);
        }
    }
    close(p[1]);
    char buf[256];
    read(p[0], buf, 1);
    kill(c, SIGSTOP);
    usleep(100000);
    // Drain what was written before it stopped, then expect silence.
    for (;;) {
        struct pollfd f = {p[0], POLLIN, 0};
        if (poll(&f, 1, 0) <= 0) break;
        read(p[0], buf, sizeof buf);
    }
    usleep(150000);
    struct pollfd f = {p[0], POLLIN, 0};
    if (poll(&f, 1, 0) != 0) fail("stopped child still runs");
    kill(c, SIGCONT);
    if (poll(&f, 1, 2000) != 1) fail("continued child");
    kill(c, SIGKILL);
    int st = 0;
    if (waitpid(c, &st, 0) != c || !WIFSIGNALED(st) || WTERMSIG(st) != SIGKILL) fail("SIGKILL a child");
    close(p[0]);
}

static void timers(void) {
    catch(SIGALRM, 0);
    got = 0;
    struct itimerval it = {{0, 0}, {0, 50000}};
    long t0 = ms_now();
    setitimer(ITIMER_REAL, &it, 0);
    struct timespec t = {5, 0};
    int r = nanosleep(&t, &t);
    if (r != -1 || errno != EINTR || got != SIGALRM) fail("setitimer interrupts nanosleep");
    if (ms_now() - t0 < 40 || ms_now() - t0 > 2000) fail("setitimer time");
    if (t.tv_sec < 3) fail("nanosleep remaining time");
    // Repeating: three rings.
    int rings = 0;
    struct itimerval rep = {{0, 20000}, {0, 20000}};
    setitimer(ITIMER_REAL, &rep, 0);
    while (rings < 3) {
        got = 0;
        pause();
        if (got == SIGALRM) rings++;
    }
    struct itimerval off = {{0, 0}, {0, 0}}, was;
    setitimer(ITIMER_REAL, &off, &was);
    if (was.it_interval.tv_usec != 20000) fail("getitimer interval");
    got = 0;
    alarm(1);
    if (alarm(0) == 0) fail("alarm left");
    usleep(30000);
    if (got) fail("alarm cancelled");
    dfl(SIGALRM);
}

static void broken_pipe(void) {
    int p[2];
    pipe(p);
    close(p[0]);
    pid_t c = fork();
    if (c == 0) {
        write(p[1], "x", 1);
        _exit(0);
    }
    int st = 0;
    if (waitpid(c, &st, 0) != c || !WIFSIGNALED(st) || WTERMSIG(st) != SIGPIPE) fail("SIGPIPE");
    signal(SIGPIPE, SIG_IGN);
    if (write(p[1], "x", 1) != -1 || errno != EPIPE) fail("EPIPE when ignored");
    dfl(SIGPIPE);
    close(p[1]);
}

int main(void) {
    self();
    blocked();
    to_child();
    interrupted();
    child_ends();
    timed_wait();
    spinning();
    stop_cont();
    timers();
    broken_pipe();
    if (!bad) printf("kill: ok\n");
    return bad;
}
