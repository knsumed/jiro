// What programs share by number or name (System V and POSIX), and locks that
// outlive who had them.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <mqueue.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/ipc.h>
#include <sys/mman.h>
#include <sys/msg.h>
#include <sys/prctl.h>
#include <sys/sem.h>
#include <sys/shm.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

static void say(const char *what, int ok) {
    printf("ipc: %s %s\n", what, ok ? "ok" : "FAILED");
    fflush(stdout);
}
#define CHECK(x) do { if (!(x)) { printf("ipc: line %d: %s (%s)\n", __LINE__, #x, strerror(errno)); ok = 0; } } while (0)
#define FAILS(x, e) ((x) == -1 && errno == (e))
#define BAD ((void *)0xffff800000000000)
union arg { int val; struct semid_ds *buf; unsigned short *array; };

static int ended(pid_t p) {
    int st = -1;
    waitpid(p, &st, 0);
    return WIFEXITED(st) ? WEXITSTATUS(st) : -1;
}

static int shm(void) {
    int ok = 1;
    int id = shmget(0x5150, 10000, IPC_CREAT | IPC_EXCL | 0600);
    CHECK(id >= 0 && shmget(0x5150, 0, 0) == id);
    CHECK(FAILS(shmget(0x5150, 10000, IPC_CREAT | IPC_EXCL | 0600), EEXIST) && FAILS(shmget(0x5151, 1, 0600), ENOENT));
    CHECK(FAILS(shmget(0x5150, 20000, 0600), EINVAL) && FAILS(shmget(IPC_PRIVATE, 0, 0600), EINVAL) && FAILS(shmget(IPC_PRIVATE, ~0UL, 0600), EINVAL));
    char *a = shmat(id, 0, 0), *b = shmat(id, 0, SHM_RDONLY);
    CHECK(a != (void *)-1 && b != (void *)-1 && a != b);
    strcpy(a + 9000, "shared");
    CHECK(!strcmp(b + 9000, "shared"));
    pid_t p = fork();
    if (!p) { strcpy(a, "from the child"); _exit(shmdt(b) || shmdt(a)); }
    CHECK(ended(p) == 0 && !strcmp(b, "from the child"));
    struct shmid_ds d;
    CHECK(!shmctl(id, IPC_STAT, &d) && d.shm_nattch == 2 && d.shm_segsz == 10000 && d.shm_cpid == getpid() && d.shm_lpid == p && (d.shm_perm.mode & 0777) == 0600 && d.shm_perm.__key == 0x5150);
    CHECK((long)shmat(id, a + 1, 0) == -1 && errno == EINVAL);
    CHECK((long)shmat(id, a, 0) == -1 && errno == EINVAL);
    CHECK((long)shmat(id, BAD, 0) == -1 && errno == EINVAL);
    CHECK((long)shmat(-1, 0, 0) == -1 && errno == EINVAL && (long)shmat(0x7fffffff, 0, 0) == -1);
    CHECK(FAILS(shmctl(id, IPC_STAT, BAD), EFAULT) && FAILS(shmctl(id, 99, &d), EINVAL) && FAILS(shmdt(a + 4096), EINVAL) && FAILS(shmdt(BAD), EINVAL));
    CHECK(!shmctl(id, IPC_RMID, 0) && !strcmp(a, "from the child") && FAILS(shmget(0x5150, 0, 0), ENOENT));
    CHECK(!shmdt(a) && !shmctl(id, IPC_STAT, &d) && !shmdt(b) && FAILS(shmctl(id, IPC_STAT, &d), EINVAL));
    // More than there may be, all given back.
    int ids[200], n = 0;
    while (n < 200 && (ids[n] = shmget(IPC_PRIVATE, 4096, 0600)) >= 0) n++;
    CHECK(n > 4 && n < 200 && errno == ENOSPC);
    while (n) CHECK(!shmctl(ids[--n], IPC_RMID, 0));
    return ok;
}

static int sems(void) {
    int ok = 1, id = semget(IPC_PRIVATE, 3, 0600);
    unsigned short v[3] = {1, 0, 5};
    CHECK(id >= 0 && !semctl(id, 0, SETALL, (union arg){.array = v}));
    struct sembuf two[2] = {{0, -1, IPC_NOWAIT}, {1, -1, IPC_NOWAIT}};
    CHECK(FAILS(semop(id, two, 2), EAGAIN) && semctl(id, 0, GETVAL) == 1);
    // A child waits; its undo is done when it ends.
    pid_t p = fork();
    if (!p) { struct sembuf w[2] = {{1, -1, 0}, {2, -2, SEM_UNDO}}; _exit(semop(id, w, 2) != 0 || semctl(id, 2, GETVAL) != 3); }
    while (semctl(id, 1, GETNCNT) != 1) usleep(1000);
    CHECK(!semop(id, &(struct sembuf){1, 1, 0}, 1) && ended(p) == 0 && semctl(id, 2, GETVAL) == 5 && semctl(id, 1, GETPID) == p);
    // For zero; and removed meanwhile.
    p = fork();
    if (!p) { struct sembuf z = {2, 0, 0}; _exit(!FAILS(semop(id, &z, 1), EIDRM)); }
    while (semctl(id, 2, GETZCNT) != 1) usleep(1000);
    struct timespec t = {0, 20000000};
    CHECK(FAILS(semtimedop(id, &(struct sembuf){2, 0, 0}, 1, &t), EAGAIN));
    CHECK(FAILS(semop(id, &(struct sembuf){3, 1, 0}, 1), EFBIG) && FAILS(semop(id, BAD, 1), EFAULT) && FAILS(semop(id, two, 0), EINVAL) && FAILS(semop(id, two, 100000), E2BIG));
    CHECK(FAILS(semop(id, &(struct sembuf){2, 32767, 0}, 1), ERANGE) && FAILS(semctl(id, 0, SETVAL, (union arg){.val = 40000}), ERANGE) && FAILS(semctl(id, 0, SETVAL, (union arg){.val = -1}), ERANGE));
    CHECK(FAILS(semctl(id, 3, GETVAL), EINVAL) && FAILS(semctl(id, -1, GETVAL), EINVAL) && FAILS(semctl(id, 0, GETALL, (union arg){.array = BAD}), EFAULT));
    struct semid_ds d;
    CHECK(!semctl(id, 0, IPC_STAT, (union arg){.buf = &d}) && d.sem_nsems == 3 && d.sem_otime > 0);
    CHECK(!semctl(id, 0, IPC_RMID) && ended(p) == 0 && FAILS(semctl(id, 0, GETVAL), EINVAL));
    CHECK(FAILS(semget(IPC_PRIVATE, 0, 0600), EINVAL) && FAILS(semget(IPC_PRIVATE, 100000, 0600), EINVAL));
    return ok;
}

struct letter { long kind; char text[100]; };

static int msgs(void) {
    int ok = 1, id = msgget(IPC_PRIVATE, 0600);
    struct letter m = {2, "two"}, r;
    CHECK(id >= 0 && !msgsnd(id, &m, 4, 0));
    m = (struct letter){1, "one"};
    CHECK(!msgsnd(id, &m, 4, 0));
    CHECK(msgrcv(id, &r, 100, -5, 0) == 4 && r.kind == 1 && !strcmp(r.text, "one"));
    CHECK(FAILS(msgrcv(id, &r, 2, 0, 0), E2BIG) && msgrcv(id, &r, 2, 0, MSG_NOERROR) == 2 && r.kind == 2 && FAILS(msgrcv(id, &r, 100, 0, IPC_NOWAIT), ENOMSG));
    pid_t p = fork();
    if (!p) { long n = msgrcv(id, &r, 100, 7, 0); _exit(n != 5 || strcmp(r.text, "late") || !FAILS(msgrcv(id, &r, 100, 0, 0), EIDRM)); }
    usleep(20000);
    m = (struct letter){7, "late"};
    CHECK(!msgsnd(id, &m, 5, 0));
    // Full: 16384 bytes, also of letters with none.
    usleep(20000);
    static struct { long kind; char b[8192]; } big = {3, {0}};
    CHECK(FAILS(msgsnd(id, &m, 9000, 0), EINVAL) && FAILS(msgsnd(id, &(struct letter){0, ""}, 1, 0), EINVAL) && FAILS(msgsnd(id, BAD, 1, 0), EFAULT) && FAILS(msgrcv(id, &r, -1, 0, 0), EINVAL));
    struct msqid_ds d;
    CHECK(!msgctl(id, IPC_STAT, &d) && d.msg_qnum == 0 && d.msg_lrpid == p);
    CHECK(!msgctl(id, IPC_RMID, 0) && ended(p) == 0);
    id = msgget(IPC_PRIVATE, 0600);
    CHECK(!msgsnd(id, &big, 8192, 0) && !msgsnd(id, &big, 8192, 0) && FAILS(msgsnd(id, &big, 1, IPC_NOWAIT), EAGAIN));
    CHECK(!msgctl(id, IPC_RMID, 0));
    id = msgget(IPC_PRIVATE, 0600);
    int n = 0;
    while (n < 100000 && !msgsnd(id, &big, 0, IPC_NOWAIT)) n++;
    CHECK(n > 100 && n < 100000 && errno == EAGAIN && !msgctl(id, IPC_RMID, 0));
    return ok;
}

static volatile sig_atomic_t told;
static void on_letter(int s, siginfo_t *i, void *c) { (void)s, (void)c; if (i->si_code == SI_MESGQ && i->si_value.sival_int == 77) told++; }

static int queues(void) {
    int ok = 1;
    struct mq_attr a = {.mq_maxmsg = 3, .mq_msgsize = 64}, b;
    mq_unlink("/arcane-test");
    mqd_t q = mq_open("/arcane-test", O_CREAT | O_EXCL | O_RDWR | O_NONBLOCK, 0600, &a);
    CHECK(q >= 0 && FAILS(mq_open("/arcane-test", O_CREAT | O_EXCL | O_RDWR, 0600, 0), EEXIST) && FAILS(mq_open("/none", O_RDWR), ENOENT));
    unsigned prio = 9;
    char text[64];
    CHECK(!mq_send(q, "low", 4, 1) && !mq_send(q, "high", 5, 30) && !mq_send(q, "low2", 5, 1) && FAILS(mq_send(q, "x", 1, 1), EAGAIN));
    CHECK(!mq_getattr(q, &b) && b.mq_curmsgs == 3 && b.mq_maxmsg == 3 && b.mq_msgsize == 64 && b.mq_flags == O_NONBLOCK);
    CHECK(mq_receive(q, text, 64, &prio) == 5 && !strcmp(text, "high") && prio == 30 && mq_receive(q, text, 64, 0) == 4 && mq_receive(q, text, 64, 0) == 5 && !strcmp(text, "low2") && FAILS(mq_receive(q, text, 64, 0), EAGAIN));
    CHECK(FAILS(mq_receive(q, text, 63, 0), EMSGSIZE) && FAILS(mq_send(q, text, 65, 0), EMSGSIZE) && FAILS(mq_send(q, text, 1, 32768), EINVAL) && FAILS(syscall(SYS_mq_timedsend, q, BAD, 4, 0, 0), EFAULT) && FAILS(mq_send(1, text, 1, 0), EBADF));
    struct pollfd p = {q, POLLIN | POLLOUT, 0};
    CHECK(poll(&p, 1, 0) == 1 && p.revents == POLLOUT);
    struct sigaction s = {.sa_sigaction = on_letter, .sa_flags = SA_SIGINFO};
    sigaction(SIGUSR1, &s, 0);
    struct sigevent e = {.sigev_notify = SIGEV_SIGNAL, .sigev_signo = SIGUSR1, .sigev_value.sival_int = 77};
    CHECK(!mq_notify(q, &e) && FAILS(mq_notify(q, &e), EBUSY) && !mq_send(q, "a", 1, 0) && !mq_send(q, "b", 1, 0) && told == 1);
    CHECK(poll(&p, 1, 0) == 1 && p.revents == (POLLIN | POLLOUT));
    CHECK(mq_receive(q, text, 64, 0) == 1 && mq_receive(q, text, 64, 0) == 1);
    // One that waits, by its name; then the name goes, the queue stays.
    mqd_t w = mq_open("/arcane-test", O_RDONLY);
    CHECK(w >= 0 && FAILS(mq_send(w, "x", 1, 0), EBADF));
    struct timespec t;
    clock_gettime(CLOCK_REALTIME, &t);
    t.tv_nsec += 30000000;
    if (t.tv_nsec >= 1000000000) t.tv_nsec -= 1000000000, t.tv_sec++;
    CHECK(FAILS(mq_timedreceive(w, text, 64, 0, &t), ETIMEDOUT));
    pid_t c = fork();
    if (!c) _exit(mq_receive(w, text, 64, 0) != 2);
    usleep(20000);
    CHECK(!mq_unlink("/arcane-test") && !mq_send(q, "yo", 2, 0) && ended(c) == 0 && FAILS(mq_unlink("/arcane-test"), ENOENT));
    CHECK(!mq_close(w) && !mq_close(q));
    a.mq_msgsize = 1 << 30;
    CHECK(FAILS(mq_open("/arcane-big", O_CREAT | O_RDWR, 0600, &a), EINVAL) && FAILS(syscall(SYS_mq_open, "a/b", O_CREAT | O_RDWR, 0600, 0), EACCES) && FAILS(syscall(SYS_mq_open, BAD, O_CREAT | O_RDWR, 0600, 0), EFAULT));
    return ok;
}

struct shared { pthread_mutex_t robust, pi; pthread_barrier_t bar; int n; };

static void *leaves(void *p) { pthread_mutex_lock(p); return 0; }

static struct shared *sh;
static void *adds(void *p) {
    (void)p;
    for (int i = 0; i < 2000; i++) {
        pthread_mutex_lock(&sh->pi);
        int n = sh->n;
        if (i % 64 == 0) sched_yield();
        sh->n = n + 1;
        pthread_mutex_unlock(&sh->pi);
    }
    return 0;
}

static int locks(void) {
    int ok = 1;
    sh = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    pthread_mutexattr_t a;
    pthread_mutexattr_init(&a);
    pthread_mutexattr_setpshared(&a, PTHREAD_PROCESS_SHARED);
    pthread_mutexattr_setrobust(&a, PTHREAD_MUTEX_ROBUST);
    pthread_mutex_init(&sh->robust, &a);
    // Its thread ends; its process is killed, while another waits.
    pthread_t t;
    pthread_create(&t, 0, leaves, &sh->robust);
    pthread_join(t, 0);
    CHECK(pthread_mutex_lock(&sh->robust) == EOWNERDEAD && !pthread_mutex_consistent(&sh->robust) && !pthread_mutex_unlock(&sh->robust));
    pid_t p = fork();
    if (!p) { pthread_mutex_lock(&sh->robust); sh->n = 1; pause(); }
    while (!((volatile struct shared *)sh)->n) usleep(1000);
    pid_t w = fork();
    if (!w) _exit(pthread_mutex_lock(&sh->robust) != EOWNERDEAD);
    usleep(20000);
    kill(p, SIGKILL);
    CHECK(ended(w) == 0);
    waitpid(p, 0, 0);
    // A list that never ends, or is nowhere.
    p = fork();
    if (!p) {
        static void *ring[3];
        ring[0] = &ring[1], ring[1] = &ring[1], ring[2] = 0;
        syscall(SYS_set_robust_list, ring, 24);
        syscall(SYS_exit, 0);
    }
    CHECK(ended(p) == 0);
    p = fork();
    if (!p) { syscall(SYS_set_robust_list, BAD, 24); syscall(SYS_exit, 0); }
    CHECK(ended(p) == 0 && FAILS(syscall(SYS_set_robust_list, sh, 5), EINVAL));
    pthread_mutexattr_init(&a);
    int e = pthread_mutexattr_setprotocol(&a, PTHREAD_PRIO_INHERIT);
    CHECK(e == 0);
    pthread_mutex_init(&sh->pi, &a);
    sh->n = 0;
    pthread_t all[4];
    for (int i = 0; i < 4; i++) pthread_create(&all[i], 0, adds, 0);
    for (int i = 0; i < 4; i++) pthread_join(all[i], 0);
    CHECK(sh->n == 8000);
    unsigned f = 0, other = 0x3ffffff0;
    CHECK(FAILS(syscall(SYS_futex, &f, FUTEX_UNLOCK_PI, 0, 0), EPERM) && !syscall(SYS_futex, &f, FUTEX_LOCK_PI, 0, 0) && f == (unsigned)gettid() && FAILS(syscall(SYS_futex, &f, FUTEX_LOCK_PI, 0, 0), EDEADLK) && !syscall(SYS_futex, &f, FUTEX_UNLOCK_PI, 0, 0) && f == 0);
    CHECK(FAILS(syscall(SYS_futex, &other, FUTEX_LOCK_PI, 0, 0), ESRCH) && FAILS(syscall(SYS_futex, BAD, FUTEX_LOCK_PI, 0, 0), EFAULT));
    return ok;
}

static int order[4], got;
static void on_rt(int s, siginfo_t *i, void *c) { (void)s, (void)c; if (got < 4) order[got++] = i->si_value.sival_int; }
static int realtime(void) {
    int ok = 1;
    struct sigaction s = {.sa_sigaction = on_rt, .sa_flags = SA_SIGINFO};
    sigaction(SIGRTMIN + 1, &s, 0);
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, SIGRTMIN + 1);
    sigprocmask(SIG_BLOCK, &set, 0);
    for (int i = 0; i < 3; i++) sigqueue(getpid(), SIGRTMIN + 1, (union sigval){.sival_int = i + 1});
    sigprocmask(SIG_UNBLOCK, &set, 0);
    CHECK(got == 3 && order[0] == 1 && order[1] == 2 && order[2] == 3);
    return ok;
}

// A child's child whose parent ended comes to who asked for it.
static int left(void) {
    int ok = 1, on = 0, fd[2];
    CHECK(!prctl(PR_SET_CHILD_SUBREAPER, 1) && !prctl(PR_GET_CHILD_SUBREAPER, &on) && on == 1 && !pipe(fd));
    pid_t p = fork(), q = 0;
    if (!p) {
        if (!(q = fork())) { usleep(50000); _exit(getppid() == getpid() ? 1 : 42); }
        _exit(write(fd[1], &q, sizeof q) != sizeof q);
    }
    CHECK(ended(p) == 0 && read(fd[0], &q, sizeof q) == sizeof q && ended(q) == 42);
    CHECK(!prctl(PR_SET_CHILD_SUBREAPER, 0) && FAILS(waitpid(-1, 0, 0), ECHILD) && FAILS(prctl(PR_GET_CHILD_SUBREAPER, BAD), EFAULT));
    return ok;
}

// A terminal's master in packet mode.
static int packets(void) {
    int ok = 1, m = posix_openpt(O_RDWR | O_NOCTTY), on = 1;
    char b[64];
    CHECK(m >= 0 && !grantpt(m) && !unlockpt(m) && !ioctl(m, TIOCPKT, &on));
    int s = open(ptsname(m), O_RDWR | O_NOCTTY);
    CHECK(s >= 0 && write(s, "hi", 2) == 2 && read(m, b, sizeof b) == 3 && b[0] == 0 && b[1] == 'h');
    CHECK(!tcflush(s, TCIFLUSH) && read(m, b, sizeof b) == 1 && b[0] == TIOCPKT_FLUSHREAD);
    CHECK(write(s, "abc", 3) == 3 && read(m, b, 2) == 2 && b[1] == 'a' && read(m, b, 1) == 1 && read(m, b, 9) == 3 && b[2] == 'c');
    CHECK(FAILS(ioctl(m, TIOCPKT, BAD), EFAULT) && FAILS(ioctl(s, TIOCPKT, &on), ENOTTY));
    on = 0;
    CHECK(!ioctl(m, TIOCPKT, &on) && write(s, "x", 1) == 1 && read(m, b, 9) == 1 && b[0] == 'x');
    close(m), close(s);
    return ok;
}

int main(void) {
    say("left behind", left());
    say("packets", packets());
    say("shared memory", shm());
    say("semaphores", sems());
    say("messages", msgs());
    say("queues", queues());
    say("locks", locks());
    say("signals in order", realtime());
    return 0;
}
