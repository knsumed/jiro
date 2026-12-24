// A file mapped shared while jsh writes it (tools/test-boot.sh types the
// commands): what jsh wrote is seen, never written over with what was there
// before, and what this program wrote in the mapping is in the file after it
// ended without a word (no munmap, no msync).
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static int sees(volatile char *m, const char *text) {
    for (int i = 0; i < 600; i++, usleep(100000))
        if (!strncmp((char *)m, text, strlen(text))) return 1;
    return printf("mapped: never saw %s\n", text), 0;
}

int main(void) {
    static char old[8192];
    memset(old, 'o', sizeof old);
    int f = open("mapped.txt", O_RDWR | O_CREAT | O_TRUNC, 0644);
    if (f < 0 || write(f, old, sizeof old) != sizeof old) return printf("mapped: cannot write\n"), 1;
    volatile char *m = mmap(0, sizeof old, PROT_READ | PROT_WRITE, MAP_SHARED, f, 0);
    if (m == MAP_FAILED || m[0] != 'o' || m[8191] != 'o') return printf("mapped: cannot map\n"), 1;
    printf("mapped: file mapped\n");
    fflush(stdout);
    if (!sees(m, "new words\n") || !sees(m, "new words\nand more\n")) return 1;
    m[0] = 'N';
    printf("mapped: ok\n");
    return 0;
}
