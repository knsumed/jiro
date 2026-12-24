/* What the M18 security review found, played again: each attack must now
   fail or end only its own program, and leave arcane running. MIT. */
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

/* A new process whose FS base is not a user address: jinxed would fault
   loading it at the next switch. */
static int tls(void) {
    long r = syscall(SYS_clone, SIGCHLD | 0x80000 /* CLONE_SETTLS */, 0, 0, 0, 0x8000000000000000UL);
    if (r == 0) _exit(0);
    if (r > 0) {
        waitpid(r, 0, 0);
        printf("attack2: tls accepted\n");
        return 1;
    }
    printf("attack2: tls ok (errno %d)\n", errno);
    return 0;
}

/* A child stops its parent (an ancestor of the task doing it). */
static int killparent(void) {
    pid_t parent = getpid();
    if (fork() == 0) {
        kill(parent, SIGTERM);
        printf("attack2: parent stopped, child goes on\n");
        _exit(0);
    }
    for (;;) pause();
    return 0;
}

/* One thread writes to jyu from a page another thread unmaps meanwhile. */
static char *page;

static void *unmapper(void *arg) {
    (void)arg;
    sched_yield();
    munmap(page, 4096);
    return 0;
}

static int unmapwrite(void) {
    page = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(page, '.', 4096);
    page[1199] = '\n';
    pthread_t t;
    pthread_create(&t, 0, unmapper, 0);
    write(1, page, 1200);
    pthread_join(t, 0);
    printf("attack2: unmapwrite ok\n");
    return 0;
}

/* A thread crashes: the whole program ends, no thread is left behind. */
static void *crasher(void *arg) {
    volatile int *p = arg;
    *p = 1;
    return 0;
}

static int threadcrash(void) {
    pthread_t a, b;
    pthread_create(&a, 0, crasher, (void *)8);
    pthread_create(&b, 0, crasher, (void *)8);
    for (;;) pause();
    return 0;
}

/* A child asks poll about one untouched page after the other, until there
   is no memory for the next: it ends in the middle of the call. Pipes must
   still have both their ends afterwards, for everyone. */
static int pollmem(void) {
    pid_t c = fork();
    if (c == 0) {
        size_t size = (size_t)3 << 30;
        char *m = mmap(0, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
        if (m == MAP_FAILED) _exit(1);
        for (size_t i = 0; i < size; i += 4096) poll((struct pollfd *)(m + i), 1, 0);
        _exit(0);
    }
    int st, ok;
    waitpid(c, &st, 0);
    signal(SIGPIPE, SIG_IGN);
    ok = WIFSIGNALED(st);
    /* Two: the first one made would still be found. */
    for (int i = 0; i < 2; i++) {
        int p[2];
        char b = 0;
        ok = ok && !pipe(p) && write(p[1], "x", 1) == 1 && read(p[0], &b, 1) == 1 && b == 'x';
    }
    printf("attack2: pollmem %s (child %x)\n", ok ? "ok" : "failed", st);
    return 0;
}

int main(int argc, char **argv) {
    const char *m = argc > 1 ? argv[1] : "";
    if (!strcmp(m, "tls")) return tls();
    if (!strcmp(m, "killparent")) return killparent();
    if (!strcmp(m, "unmapwrite")) return unmapwrite();
    if (!strcmp(m, "threadcrash")) return threadcrash();
    if (!strcmp(m, "pollmem")) return pollmem();
    printf("usage: attack2 tls|killparent|unmapwrite|threadcrash|pollmem\n");
    return 2;
}
