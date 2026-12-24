/* A Linux program on arcane: its arguments, environment and exit code. MIT. */
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

int main(int argc, char **argv) {
    const char *home = getenv("HOME");
    printf("hello from linux: argc=%d argv[1]=%s HOME=%s\n", argc, argc > 1 ? argv[1] : "-", home ? home : "-");
    fflush(stdout);
    /* One byte a write: letters and a colour code cut in the middle. */
    for (const char *c = "in pieces: \033[31mcaf\u00e9\033[0m 5 \u20ac\n"; *c; c++) {
        if (write(1, c, 1) != 1) return 1;
    }
    return 3;
}
