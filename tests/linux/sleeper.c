/* A Linux program that runs while the machine sleeps and wakes: its clocks,
 * its timers, its open file, its floating point. MIT. */
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

static double at(clockid_t c) {
    struct timespec t;
    clock_gettime(c, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

static int rang(int fd) {
    uint64_t n;
    return read(fd, &n, 8) == 8;
}

int main(void) {
    const char *path = "/arcane/home/sleeper.txt";
    int f = open(path, O_RDWR | O_CREAT | O_TRUNC, 0644);
    if (f < 0 || write(f, "before\n", 7) != 7) { printf("sleeper: no file\n"); return 1; }
    int awake = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK), both = timerfd_create(CLOCK_BOOTTIME, TFD_NONBLOCK);
    double boot = at(CLOCK_BOOTTIME), mono = at(CLOCK_MONOTONIC), real = at(CLOCK_REALTIME), sum = 0, slept = 0;
    printf("sleeper started\n");
    fflush(stdout);
    double set = 0;
    int i;
    for (i = 1; i <= 600 && slept < 1; i++) {
        /* Rings 2 s from now, unless set again before. */
        struct itimerspec in2 = {{0, 0}, {2, 0}};
        set = at(CLOCK_MONOTONIC);
        timerfd_settime(awake, 0, &in2, 0);
        timerfd_settime(both, 0, &in2, 0);
        struct timespec tenth = {0, 100 * 1000 * 1000};
        nanosleep(&tenth, 0);
        sum += 0.5;
        slept = (at(CLOCK_BOOTTIME) - boot) - (at(CLOCK_MONOTONIC) - mono);
    }
    if (slept < 1) { printf("sleeper: the machine did not sleep\n"); return 1; }
    int b = rang(both), a = rang(awake);
    double age = at(CLOCK_MONOTONIC) - set;
    double off = (at(CLOCK_REALTIME) - real) - (at(CLOCK_BOOTTIME) - boot);
    char text[32] = {0};
    if (sum != (i - 1) * 0.5) { printf("sleeper: floating point %f\n", sum); return 1; }
    /* Both real times, and how long it slept, are known to a second. */
    if (off < -2.5 || off > 2.5) { printf("sleeper: the real time is off by %.1f s\n", off); return 1; }
    if (slept >= 2 && !b) { printf("sleeper: the boot clock's timer did not ring\n"); return 1; }
    /* (With much else to run, 2 s awake may have passed.) */
    if (a && age < 2) { printf("sleeper: the other timer rang after %.1f s\n", age); return 1; }
    if (write(f, "after\n", 6) != 6 || fsync(f) || pread(f, text, 31, 0) != 13 || strcmp(text, "before\nafter\n")) { printf("sleeper: the file\n"); return 1; }
    printf("sleeper: ok, for %.0f s (the real time is off by %.2f s)\n", slept, off);
    return 0;
}
