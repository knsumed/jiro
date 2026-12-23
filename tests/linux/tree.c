/* A Linux program that reads a folder with all it holds (tools/test-boot.sh,
   ext4): tree FOLDER says each thing's kind, size and the sum of its bytes,
   and that nothing can be written there. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void walk(const char *dir) {
    DIR *d = opendir(dir);
    if (!d) {
        printf("tree: %s: %s\n", dir, strerror(errno));
        return;
    }
    struct dirent *e;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, "..")) continue;
        char path[512];
        snprintf(path, sizeof path, "%s/%s", dir, e->d_name);
        struct stat s;
        if (stat(path, &s)) {
            printf("tree: %s: %s\n", path, strerror(errno));
        } else if (S_ISDIR(s.st_mode)) {
            printf("tree: %s/\n", path);
            walk(path);
        } else {
            unsigned char buf[8192];
            unsigned long sum = 0, size = 0;
            int f = open(path, O_RDONLY);
            for (ssize_t n; (n = read(f, buf, sizeof buf)) > 0; size += n)
                for (ssize_t i = 0; i < n; i++) sum = (sum * 31 + buf[i]) & 0xffffffff;
            close(f);
            printf("tree: %s %lu %lu %s\n", path, size, sum, size == (unsigned long)s.st_size ? "whole" : "cut");
        }
    }
    closedir(d);
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    walk(argv[1]);
    char path[512];
    snprintf(path, sizeof path, "%s/new.txt", argv[1]);
    int f = open(path, O_WRONLY | O_CREAT, 0644);
    printf("tree: a new file: %s\n", f < 0 || write(f, "x", 1) < 0 ? "refused" : "made");
    return 0;
}
