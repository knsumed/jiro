// A program built against glibc (the GNU C library), dynamically linked as
// most Linux programs are: glibc's loader, libc.so.6, threads, malloc,
// stdio, a signal handler, fork and wait, the time. Prints "gnu: ok" if all
// is well; works the same on Linux.
#define _GNU_SOURCE
#include <errno.h>
#include <gnu/libc-version.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int bad;
static void fail(const char *what) {
    printf("gnu: %s failed (errno %d)\n", what, errno);
    bad = 1;
}

static long total;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

static void *work(void *arg) {
    long n = (long)arg;
    for (long i = 0; i < 1000; i++) {
        pthread_mutex_lock(&lock);
        total += n;
        pthread_mutex_unlock(&lock);
    }
    return 0;
}

static volatile sig_atomic_t got;
static void on_usr1(int sig) { got = sig; }

int main(int argc, char **argv) {
    printf("gnu: glibc %s, argc=%d\n", gnu_get_libc_version(), argc);
    pthread_t t[4];
    for (long i = 0; i < 4; i++)
        if (pthread_create(&t[i], 0, work, (void *)(i + 1)) != 0) fail("pthread_create");
    for (int i = 0; i < 4; i++) pthread_join(t[i], 0);
    if (total != 10000) fail("threads");
    char *p = malloc(1 << 20);
    if (!p) fail("malloc");
    memset(p, 7, 1 << 20);
    free(p);
    char buf[64];
    snprintf(buf, sizeof buf, "%5.2f|%-4s|%lx", 3.14159, "ab", 0xbeefUL);
    if (strcmp(buf, " 3.14|ab  |beef")) fail("snprintf");
    signal(SIGUSR1, on_usr1);
    raise(SIGUSR1);
    if (got != SIGUSR1) fail("raise");
    pid_t c = fork();
    if (c == 0) _exit(6);
    int st;
    if (waitpid(c, &st, 0) != c || WEXITSTATUS(st) != 6) fail("fork");
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    if (ts.tv_sec < 1600000000) fail("clock");
    if (!getenv("HOME")) fail("getenv");
    if (!bad) printf("gnu: ok\n");
    return bad;
}
