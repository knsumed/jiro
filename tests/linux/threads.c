/* Threads on arcane: pthreads, a mutex, a condition variable, join, thread
 * ids, and exit from a thread taking the whole program down. MIT. */
#include <poll.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

#define THREADS 8
#define ROUNDS 20000

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t turn = PTHREAD_COND_INITIALIZER;
static long total;
static int ready;
static pid_t tids[THREADS];
static __thread int mine;

static void *work(void *arg) {
    long n = (long)arg;
    tids[n] = syscall(SYS_gettid);
    mine = (int)n;
    for (int i = 0; i < ROUNDS; i++) {
        pthread_mutex_lock(&lock);
        total += 1;
        pthread_mutex_unlock(&lock);
        if (i % 1000 == 0) sched_yield();
    }
    pthread_mutex_lock(&lock);
    ready++;
    pthread_cond_signal(&turn);
    pthread_mutex_unlock(&lock);
    return (void *)(long)(mine * 10);
}

static void *spin(void *arg) {
    (void)arg;
    for (;;) sched_yield();
    return 0;
}

static void *ender(void *arg) {
    (void)arg;
    printf("threads: ending from a thread\n");
    fflush(stdout);
    exit(7);
}

/* Sets the timer another thread already waits on. */
static void *arm(void *arg) {
    struct itimerspec soon = { .it_value = { 0, 50 * 1000 * 1000 } };
    usleep(100 * 1000);
    timerfd_settime(*(int *)arg, 0, &soon, 0);
    return 0;
}

static long now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

/* A timerfd set by one thread rings for one asleep in poll, and for one
 * asleep in read on a longer time. */
static int timers(void) {
    int fd = timerfd_create(CLOCK_MONOTONIC, 0);
    struct pollfd p = { .fd = fd, .events = POLLIN };
    struct itimerspec late = { .it_value = { 5, 0 } };
    pthread_t t;
    unsigned long rings = 0;
    pthread_create(&t, 0, arm, &fd);
    long from = now_ms();
    int polled = poll(&p, 1, 5000), took = now_ms() - from;
    pthread_join(t, 0);
    timerfd_settime(fd, 0, &late, 0);
    pthread_create(&t, 0, arm, &fd);
    from = now_ms();
    long n = read(fd, &rings, 8);
    int took2 = now_ms() - from;
    pthread_join(t, 0);
    close(fd);
    if (polled == 1 && n == 8 && rings == 1 && took < 2000 && took2 < 2000) return 1;
    printf("threads: wrong timer (poll %d after %d ms, read %ld after %d ms)\n", polled, took, n, took2);
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "exit")) {
        pthread_t a, b;
        pthread_create(&a, 0, spin, 0);
        pthread_create(&b, 0, ender, 0);
        for (;;) pause();
    }
    pthread_t t[THREADS];
    for (long i = 0; i < THREADS; i++) {
        if (pthread_create(&t[i], 0, work, (void *)i)) {
            printf("threads: create failed\n");
            return 1;
        }
    }
    pthread_mutex_lock(&lock);
    while (ready < THREADS) pthread_cond_wait(&turn, &lock);
    pthread_mutex_unlock(&lock);
    long sum = 0;
    for (int i = 0; i < THREADS; i++) {
        void *r;
        pthread_join(t[i], &r);
        sum += (long)r;
    }
    int distinct = 1;
    for (int i = 0; i < THREADS; i++)
        for (int j = 0; j < i; j++)
            if (tids[i] == tids[j] || tids[i] == getpid()) distinct = 0;
    if (!timers()) return 1;
    printf("threads: timer ok\n");
    if (total == (long)THREADS * ROUNDS && sum == 280 && distinct && mine == 0)
        printf("threads: ok (%d threads, total %ld)\n", THREADS, total);
    else
        printf("threads: wrong (total %ld, sum %ld, distinct %d, mine %d)\n", total, sum, distinct, mine);
    return 0;
}
