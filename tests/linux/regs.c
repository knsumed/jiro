/* SSE registers and thread data (FS) stay with their program while others
   run. MIT. */
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static __thread volatile double mine = 0;

int main(int argc, char **argv) {
    int k = argc > 1 ? atoi(argv[1]) : 1;
    mine = 1000.5 * k;
    volatile double x = 3.25 * k;
    for (int round = 0; round < 150; round++) {
        struct timespec req = {0, 20 * 1000 * 1000};
        nanosleep(&req, 0);
        double y = 0;
        for (int i = 0; i < 100000; i++) y += x * 0.5;   /* keeps the XMM registers busy */
        if (y != 100000 * x * 0.5 || mine != 1000.5 * k) { printf("regs: lost %d\n", k); return 1; }
    }
    printf("regs: ok %d\n", k);
    return 0;
}
