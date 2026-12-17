/* Threads on jiro: pthreads, a mutex, a condition variable, join, thread
 * ids, and exit from a thread taking the whole program down. MIT. */
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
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
    if (total == (long)THREADS * ROUNDS && sum == 280 && distinct && mine == 0)
        printf("threads: ok (%d threads, total %ld)\n", THREADS, total);
    else
        printf("threads: wrong (total %ld, sum %ld, distinct %d, mine %d)\n", total, sum, distinct, mine);
    return 0;
}
