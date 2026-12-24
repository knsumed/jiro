// timer_create: a signal with a value, once and again and again, rings
// counted while the signal is blocked, timers that start threads
// (SIGEV_THREAD), one that only tells the time left, and what is refused.
// Prints "ptimer: ok" if all is well; works the same on Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static int bad;
static void fail(const char *what) {
    printf("ptimer: %s failed (errno %d)\n", what, errno);
    bad = 1;
}

static volatile sig_atomic_t rang, code, over;
static void *volatile value;
static void on_sig(int sig, siginfo_t *i, void *uc) {
    (void)sig, (void)uc;
    rang++;
    code = i->si_code;
    value = i->si_value.sival_ptr;
    over = i->si_overrun;
}

static volatile int called;
static void on_thread(union sigval v) { called += v.sival_int; }

static void nap(int ms) {
    struct timespec t = {ms / 1000, ms % 1000 * 1000000};
    while (nanosleep(&t, &t) && errno == EINTR) {}
}

int main(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_sig;
    sa.sa_flags = SA_SIGINFO;
    sigaction(SIGRTMIN + 1, &sa, 0);
    struct sigevent e;
    memset(&e, 0, sizeof e);
    e.sigev_notify = SIGEV_SIGNAL;
    e.sigev_signo = SIGRTMIN + 1;
    e.sigev_value.sival_ptr = (void *)0x123456789abcdef0;
    timer_t t;
    if (timer_create(CLOCK_MONOTONIC, &e, &t)) fail("timer_create");
    struct itimerspec s = {{0, 0}, {0, 50000000}}, left;
    if (timer_settime(t, 0, &s, 0)) fail("timer_settime");
    if (timer_gettime(t, &left) || left.it_value.tv_nsec == 0 || left.it_value.tv_nsec > 60000000) fail("the time left");
    nap(200);
    if (rang != 1 || code != SI_TIMER || value != (void *)0x123456789abcdef0) fail("one ring");
    if (timer_gettime(t, &left) || left.it_value.tv_nsec || left.it_value.tv_sec) fail("it rang once");
    // Again and again, unheard, then heard once.
    sigset_t set, old;
    sigemptyset(&set);
    sigaddset(&set, SIGRTMIN + 1);
    sigprocmask(SIG_BLOCK, &set, &old);
    s.it_interval.tv_nsec = 20000000;
    rang = 0;
    timer_settime(t, 0, &s, 0);
    nap(400);
    sigprocmask(SIG_SETMASK, &old, 0);
    int n = timer_getoverrun(t);
    memset(&s, 0, sizeof s);
    timer_settime(t, 0, &s, 0);
    if (rang < 1 || rang > 3 || n < 3 || over < 3) printf("rang %d over %d %d\n", rang, n, over), fail("rings unheard");
    if (timer_delete(t)) fail("timer_delete");
    // At a time, on the clock of the day.
    e.sigev_value.sival_int = 7;
    if (timer_create(CLOCK_REALTIME, &e, &t)) fail("real time");
    clock_gettime(CLOCK_REALTIME, &s.it_value);
    rang = 0;
    timer_settime(t, TIMER_ABSTIME, &s, 0);
    nap(100);
    if (rang != 1) fail("a time gone by");
    timer_delete(t);
    // Threads.
    memset(&e, 0, sizeof e);
    e.sigev_notify = SIGEV_THREAD;
    e.sigev_notify_function = on_thread;
    e.sigev_value.sival_int = 5;
    if (timer_create(CLOCK_MONOTONIC, &e, &t)) fail("SIGEV_THREAD");
    memset(&s, 0, sizeof s);
    s.it_value.tv_nsec = 30000000;
    timer_settime(t, 0, &s, 0);
    nap(300);
    if (called != 5) fail("the thread");
    timer_delete(t);
    nap(50);
    e.sigev_notify = SIGEV_NONE;
    if (timer_create(CLOCK_MONOTONIC, &e, &t) || timer_delete(t)) fail("SIGEV_NONE");
    if (timer_create(77, &e, &t) != -1 || errno != EINVAL) fail("no such clock");
    e.sigev_notify = SIGEV_SIGNAL;
    e.sigev_signo = 99;
    if (timer_create(CLOCK_MONOTONIC, &e, &t) != -1 || errno != EINVAL) fail("no such signal");
    if (!bad) puts("ptimer: ok");
    return bad;
}
