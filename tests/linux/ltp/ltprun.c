/* Runs tests of the Linux Test Project one after another and says how each
   ended:  ltprun LIST SECONDS [FROM TO]   (lines FROM to TO of LIST, from 1).
   A line of LIST is "name program arguments...". What a test that did not
   pass printed about it comes first, a few lines of it. MIT. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define OUT "/tmp/ltp-out"

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

/* The lines of the test's output that tell why. */
static void why(const char *name) {
    static char line[400];
    FILE *f = fopen(OUT, "r");
    int n = 0;
    while (f && n < 4 && fgets(line, sizeof line, f)) {
        line[strcspn(line, "\n")] = 0;
        if (strstr(line, "FAIL") || strstr(line, "BROK") || strstr(line, "CONF") || strstr(line, "WARN")) {
            printf("  %s: %.200s\n", name, line);
            n++;
        }
    }
    if (f)
        fclose(f);
}

int main(int argc, char **argv) {
    static char line[1000], copy[1000];
    int count[6] = {0}, n = 0;
    static const char *const words[6] = {"PASS", "CONF", "FAIL", "BROK", "TIME", "DIED"};
    if (argc < 3)
        return 2;
    int limit = atoi(argv[2]), from = argc > 3 ? atoi(argv[3]) : 1, to = argc > 4 ? atoi(argv[4]) : 1 << 30;
    FILE *list = fopen(argv[1], "re");
    if (!list)
        return 2;
    setvbuf(stdout, NULL, _IOLBF, 0);
    setenv("PATH", "/ltp/bin:/usr/bin:/bin", 1);
    setenv("LTPROOT", "/ltp", 1);
    setenv("TMPDIR", "/tmp", 1);
    setenv("KCONFIG_SKIP_CHECK", "1", 1);
    setenv("LTP_COLORIZE_OUTPUT", "0", 1);
    /* What tests leave behind comes here, to be ended. */
    prctl(PR_SET_CHILD_SUBREAPER, 1);
    signal(SIGUSR1, SIG_IGN); /* their sign of life, for a parent that ended */
    chdir("/ltp/bin");        /* where tests look for the programs they start */
    struct utsname u;
    uname(&u);
    int arcane = strstr(u.release, "arcane") != NULL;
    while (fgets(line, sizeof line, list)) {
        if (++n < from || n > to)
            continue;
        strcpy(copy, line);
        char *args[40];
        int a = 0;
        for (char *w = strtok(copy, " \t\n"); w && a < 39; w = strtok(NULL, " \t\n"))
            args[a++] = w;
        args[a] = NULL;
        if (a < 2)
            continue;
        double start = now();
        pid_t p = fork();
        if (p == 0) {
            int fd = open(OUT, O_CREAT | O_TRUNC | O_RDWR, 0600);
            dup2(open("/dev/null", O_RDONLY), 0);
            dup2(fd, 1);
            dup2(fd, 2);
            for (int i = 3; i < 100; i++)
                close(i);
            setpgid(0, 0);
            signal(SIGUSR1, SIG_DFL);
            execvp(args[1], args + 1);
            _exit(2);
        }
        int st = 0, done = 0;
        while (!(done = waitpid(p, &st, WNOHANG) == p) && now() - start < limit)
            usleep(20000);
        kill(-p, SIGKILL);
        /* All but this one: on arcane no program but those it started. */
        if (arcane)
            kill(-1, SIGKILL);
        if (!done) {
            kill(p, SIGKILL);
            waitpid(p, &st, 0);
        }
        while (waitpid(-1, NULL, arcane ? 0 : WNOHANG) > 0)
            ;
        int e = WEXITSTATUS(st);
        int r = !done ? 4 : WIFSIGNALED(st) ? 5 : e & 2 ? 3 : e & 5 ? 2 : e & 32 ? 1 : e ? 2 : 0;
        count[r]++;
        if (r)
            why(args[0]);
        if (r == 5)
            printf("  %s: signal %d\n", args[0], WTERMSIG(st));
        printf("ltp: %s %s %.1f\n", words[r], args[0], now() - start);
    }
    printf("ltp: all: %d passed, %d not for arcane, %d failed, %d broke, %d too long, %d died\n", count[0], count[1], count[2], count[3], count[4], count[5]);
    puts("ltp all done");
    return 0;
}
