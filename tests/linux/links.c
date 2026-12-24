/* Symbolic links of a Linux program on arcane (passes on Linux too). MIT. */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("links: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

static int read_all(const char *p, char *buf, int n) {
    int fd = open(p, O_RDONLY);
    if (fd < 0) return -1;
    int k = read(fd, buf, n);
    close(fd);
    return k;
}

int main(void) {
    char buf[64];
    struct stat st;
    mkdir("/tmp/lk", 0755);
    int fd = open("/tmp/lk/real.txt", O_WRONLY | O_CREAT | O_TRUNC, 0644);
    CHECK(fd >= 0 && write(fd, "arcane", 6) == 6, "write the file");
    close(fd);
    mkdir("/tmp/lk/dir", 0755);

    CHECK(symlink("real.txt", "/tmp/lk/a") == 0, "symlink relative");
    CHECK(symlink("/tmp/lk", "/tmp/lk2") == 0, "symlink to a folder");
    CHECK(symlink("../real.txt", "/tmp/lk/dir/up") == 0, "symlink up");
    CHECK(symlink("x", "/tmp/lk/a") == -1 && errno == EEXIST, "symlink over a link");
    memset(buf, 0, sizeof buf);
    CHECK(readlink("/tmp/lk/a", buf, sizeof buf) == 8 && memcmp(buf, "real.txt", 8) == 0, "readlink");
    CHECK(readlink("/tmp/lk/real.txt", buf, sizeof buf) == -1 && errno == EINVAL, "readlink of a file");
    CHECK(lstat("/tmp/lk/a", &st) == 0 && S_ISLNK(st.st_mode) && st.st_size == 8, "lstat sees the link");
    CHECK(stat("/tmp/lk/a", &st) == 0 && S_ISREG(st.st_mode) && st.st_size == 6, "stat sees the file");
    CHECK(fstatat(AT_FDCWD, "/tmp/lk/a", &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(st.st_mode), "fstatat nofollow");
    memset(buf, 0, sizeof buf);
    CHECK(read_all("/tmp/lk/a", buf, sizeof buf) == 6 && strcmp(buf, "arcane") == 0, "read through the link");
    memset(buf, 0, sizeof buf);
    CHECK(read_all("/tmp/lk2/dir/up", buf, sizeof buf) == 6 && strcmp(buf, "arcane") == 0, "read through two links");
    CHECK(chdir("/tmp/lk2/dir") == 0, "chdir through a link");
    memset(buf, 0, sizeof buf);
    CHECK(read_all("up", buf, sizeof buf) == 6, "relative path from there");
    CHECK(chdir("/") == 0, "chdir back");
    CHECK(open("/tmp/lk/a", O_RDONLY | O_NOFOLLOW) == -1 && errno == ELOOP, "O_NOFOLLOW");
    CHECK(open("/tmp/lk/a", O_WRONLY | O_CREAT | O_EXCL, 0644) == -1 && errno == EEXIST, "O_EXCL on a link");

    CHECK(symlink("loop", "/tmp/lk/loop") == 0, "symlink to itself");
    CHECK(open("/tmp/lk/loop", O_RDONLY) == -1 && errno == ELOOP, "a loop");
    CHECK(symlink("nowhere", "/tmp/lk/dangling") == 0, "dangling link");
    CHECK(stat("/tmp/lk/dangling", &st) == -1 && errno == ENOENT, "stat a dangling link");
    CHECK(lstat("/tmp/lk/dangling", &st) == 0 && S_ISLNK(st.st_mode), "lstat a dangling link");

    CHECK(rename("/tmp/lk/a", "/tmp/lk/b") == 0, "rename a link");
    CHECK(readlink("/tmp/lk/b", buf, sizeof buf) == 8, "renamed link still a link");
    CHECK(unlink("/tmp/lk/b") == 0, "unlink a link");
    CHECK(stat("/tmp/lk/real.txt", &st) == 0 && st.st_size == 6, "the file stays");

    struct utsname u;
    if (uname(&u) == 0 && strstr(u.release, "arcane")) {
        /* arcane: no links planted in the programs' tree, none that reach
           the account file. */
        CHECK(symlink("/tmp", "/usr/lib/evil") == -1 && errno == EACCES, "symlink in /usr");
        CHECK(symlink("/arcane/system/account.txt", "/tmp/lk/acct") == 0, "symlink to the account file");
        CHECK(read_all("/tmp/lk/acct", buf, sizeof buf) == -1 && errno == EACCES, "account file through a link");
        unlink("/tmp/lk/acct");
    }
    unlink("/tmp/lk/loop");
    unlink("/tmp/lk/dangling");
    unlink("/tmp/lk/dir/up");
    unlink("/tmp/lk2");
    unlink("/tmp/lk/real.txt");
    rmdir("/tmp/lk/dir");
    CHECK(rmdir("/tmp/lk") == 0, "rmdir");
    printf("links: ok\n");
    return 0;
}
