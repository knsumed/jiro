/* A Linux program on jiro: its arguments, environment and exit code. MIT. */
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv) {
    const char *home = getenv("HOME");
    printf("hello from linux: argc=%d argv[1]=%s HOME=%s\n", argc, argc > 1 ? argv[1] : "-", home ? home : "-");
    return 3;
}
