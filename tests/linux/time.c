/* Time, randomness and the system's name for a Linux program on arcane. MIT. */
#include <stdio.h>
#include <string.h>
#include <sys/random.h>
#include <sys/utsname.h>
#include <time.h>

int main(void) {
    struct timespec a, b, req = {0, 200 * 1000 * 1000};
    clock_gettime(CLOCK_MONOTONIC, &a);
    nanosleep(&req, 0);
    clock_gettime(CLOCK_MONOTONIC, &b);
    long ms = (b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000;
    if (ms < 190 || ms > 400) { printf("time: slept %ld ms\n", ms); return 1; }
    /* Waits end between the 4 ms ticks: a hundred of 1 ms would take 400. */
    req.tv_nsec = 1000 * 1000;
    clock_gettime(CLOCK_MONOTONIC, &a);
    for (int i = 0; i < 100; i++) nanosleep(&req, 0);
    clock_gettime(CLOCK_MONOTONIC, &b);
    ms = (b.tv_sec - a.tv_sec) * 1000 + (b.tv_nsec - a.tv_nsec) / 1000000;
    printf("time: 100 waits of 1 ms took %ld ms\n", ms);
    if (ms < 100 || ms > 330) return 1;
    time_t now = time(0);
    struct tm *t = gmtime(&now);
    if (t->tm_year + 1900 < 2024) { printf("time: year %d\n", t->tm_year + 1900); return 1; }
    unsigned char r[32] = {0};
    if (getrandom(r, 32, 0) != 32) { printf("time: getrandom failed\n"); return 1; }
    int zeros = 0;
    for (int i = 0; i < 32; i++) zeros += r[i] == 0;
    if (zeros > 8) { printf("time: random bytes are zeros\n"); return 1; }
    struct utsname u;
    if (uname(&u) != 0 || strcmp(u.sysname, "Linux") || strcmp(u.machine, "x86_64")) { printf("time: uname\n"); return 1; }
    printf("time: ok (%s %s on %s, year %d)\n", u.sysname, u.release, u.nodename, t->tm_year + 1900);
    return 0;
}
