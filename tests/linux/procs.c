/* Processes on arcane: fork, wait, exit codes, pipes both ways, exec with
 * arguments and environment, close-on-exec, posix_spawn. MIT. */
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

extern char **environ;

static int fail(const char *what) {
    printf("procs: %s failed (errno %d)\n", what, errno);
    return 1;
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "child")) {
        /* Started by execve: arguments, environment, files kept or closed. */
        const char *v = getenv("ARCANE_TEST");
        int kept = fcntl(3, F_GETFD) >= 0, closed = fcntl(4, F_GETFD) < 0;
        printf("procs: exec ok (%s %s, env %s, kept %d, closed %d)\n", argv[2], argv[3], v ? v : "-", kept, closed);
        return 5;
    }
    if (argc > 1 && !strcmp(argv[1], "bomb")) {
        /* Forks until it can't: the table fills, nothing breaks. */
        int n = 0;
        for (;;) {
            pid_t p = fork();
            if (p < 0) break;
            if (p == 0) { for (;;) pause(); }
            n++;
        }
        printf("procs: fork refused after %d (errno %d)\n", n, errno);
        fflush(stdout);
        kill(0, 9);
        return 0;
    }

    /* 1. fork and wait: exit codes and a crash. */
    pid_t me = getpid();
    pid_t c = fork();
    if (c < 0) return fail("fork");
    if (c == 0) {
        if (getppid() != me) _exit(99);
        _exit(42);
    }
    int st;
    if (waitpid(c, &st, 0) != c || !WIFEXITED(st) || WEXITSTATUS(st) != 42) {
        printf("procs: wait gave %x\n", st);
        return 1;
    }
    c = fork();
    if (c == 0) { *(volatile int *)0 = 1; _exit(0); }
    if (waitpid(c, &st, 0) != c || !WIFSIGNALED(st) || WTERMSIG(st) != SIGSEGV) {
        printf("procs: crash gave %x\n", st);
        return 1;
    }
    if (waitpid(-1, &st, WNOHANG) != -1 || errno != ECHILD) return fail("ECHILD");

    /* 2. Memory is copied, not shared. */
    static int value = 1;
    c = fork();
    if (c == 0) { value = 2; _exit(value); }
    waitpid(c, &st, 0);
    if (value != 1 || WEXITSTATUS(st) != 2) return fail("copy");

    /* 3. A pipe each way: the child doubles numbers. */
    int down[2], up[2];
    if (pipe(down) || pipe(up)) return fail("pipe");
    c = fork();
    if (c == 0) {
        close(down[1]);
        close(up[0]);
        int x;
        while (read(down[0], &x, sizeof x) == sizeof x) {
            x *= 2;
            write(up[1], &x, sizeof x);
        }
        _exit(0); /* EOF: the parent closed its end */
    }
    close(down[0]);
    close(up[1]);
    long sum = 0;
    for (int i = 1; i <= 1000; i++) {
        int x = i;
        write(down[1], &x, sizeof x);
        if (read(up[0], &x, sizeof x) != sizeof x) return fail("pipe read");
        sum += x;
    }
    close(down[1]);
    char b;
    if (read(up[0], &b, 1) != 0) return fail("EOF");
    waitpid(c, &st, 0);
    close(up[0]);

    /* 4. A big write through a small pipe, and EPIPE. */
    int p[2];
    pipe(p);
    c = fork();
    if (c == 0) {
        close(p[1]);
        long got = 0, n;
        static char buf[3000];
        while ((n = read(p[0], buf, sizeof buf)) > 0) got += n;
        _exit(got == 100000 ? 0 : 1);
    }
    close(p[0]);
    static char big[100000];
    if (write(p[1], big, sizeof big) != sizeof big) return fail("big write");
    close(p[1]);
    waitpid(c, &st, 0);
    if (WEXITSTATUS(st) != 0) return fail("big read");
    pipe(p);
    close(p[0]);
    signal(SIGPIPE, SIG_IGN);
    if (write(p[1], "x", 1) != -1 || errno != EPIPE) return fail("EPIPE");
    close(p[1]);

    /* 5. poll on a pipe, with a timeout. */
    pipe2(p, O_NONBLOCK);
    struct pollfd pf = { .fd = p[0], .events = POLLIN };
    if (poll(&pf, 1, 30) != 0) return fail("poll timeout");
    if (read(p[0], &b, 1) != -1 || errno != EAGAIN) return fail("EAGAIN");
    write(p[1], "y", 1);
    if (poll(&pf, 1, -1) != 1 || !(pf.revents & POLLIN)) return fail("poll");
    close(p[0]);
    close(p[1]);

    /* A program that ignores SIGCHLD never waits: its children leave no
     * trace, so they cannot fill the table of tasks (256). */
    signal(SIGCHLD, SIG_IGN);
    for (int i = 0; i < 300; i++) {
        if (pipe(p)) return fail("ignored children's pipe");
        c = fork();
        if (c < 0) return fail("fork with SIGCHLD ignored");
        if (c == 0) _exit(0);
        close(p[1]);
        read(p[0], &b, 1); /* end of file: the child is gone */
        close(p[0]);
    }
    if (wait(&st) != -1 || errno != ECHILD) return fail("ECHILD with SIGCHLD ignored");
    signal(SIGCHLD, SIG_DFL);

    /* 6. exec: arguments, environment, close-on-exec. */
    int keep = open("/dev/null", O_RDONLY);
    int gone = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (keep != 3 || gone != 4) return fail("open");
    c = fork();
    if (c == 0) {
        char *args[] = { argv[0], "child", "two", "three", 0 };
        char *env[] = { "ARCANE_TEST=yes", 0 };
        execve("/arcane/home/linux/procs", args, env);
        _exit(98);
    }
    waitpid(c, &st, 0);
    if (WEXITSTATUS(st) != 5) return fail("exec");
    if (execve("/arcane/home/linux/missing", argv, environ) != -1 || errno != ENOENT) return fail("exec missing");
    if (execve("/arcane/home/welcome.txt", argv, environ) != -1 || errno != ENOEXEC) return fail("exec text");

    /* 7. posix_spawn (clone with CLONE_VM|CLONE_VFORK in musl). */
    char *hello[] = { "hello", "spawned", 0 };
    pid_t h;
    if (posix_spawn(&h, "/arcane/home/linux/hello", 0, 0, hello, environ)) return fail("posix_spawn");
    waitpid(h, &st, 0);
    if (WEXITSTATUS(st) != 3) return fail("spawn status");

    printf("procs: ok (sum %ld)\n", sum);
    return 0;
}
