/* A shared library for the dlopen test. MIT. */
#include <stdio.h>

static int calls;

int greet(const char *who) {
    printf("greet: hello %s, from a shared library\n", who);
    return ++calls * 7;
}
