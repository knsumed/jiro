/* A dynamically linked program that loads a library at run time. MIT. */
#include <dlfcn.h>
#include <stdio.h>

int main(void) {
    void *h = dlopen("/arcane/home/linux/libgreet.so", RTLD_NOW);
    if (!h) {
        printf("dl: dlopen failed: %s\n", dlerror());
        return 1;
    }
    int (*greet)(const char *) = (int (*)(const char *))dlsym(h, "greet");
    if (!greet) {
        printf("dl: no greet\n");
        return 1;
    }
    int a = greet("arcane"), b = greet("again");
    printf("dl: %s (%d %d)\n", a == 7 && b == 14 ? "ok" : "wrong", a, b);
    return dlclose(h);
}
