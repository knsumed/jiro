/* Files of a Linux program on arcane. MIT. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("files: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

static int bad_pointers_get_efault(void) {
    int fd = open("/arcane/home/lx.txt", O_RDONLY);
    CHECK(fd >= 0, "open for bad pointers");
    errno = 0;
    CHECK(read(fd, (void *)0x1000, 10) == -1 && errno == EFAULT, "read into jinxed's memory");
    errno = 0;
    CHECK(write(1, (void *)0x700000000000, 5) == -1 && errno == EFAULT, "write from nowhere");
    errno = 0;
    CHECK(read(fd, (void *)0x7FFFFFF000 - 3, 100) == -1 && errno == EFAULT, "read past the stack");
    errno = 0;
    CHECK(open((const char *)0x2000, O_RDONLY) == -1 && errno == EFAULT, "open a path in jinxed's memory");
    close(fd);
    return 0;
}

int main(void) {
    const char *p = "/arcane/home/lx.txt";
    FILE *f = fopen(p, "w");
    CHECK(f, "fopen w");
    fprintf(f, "first line\n");
    fclose(f);
    f = fopen(p, "a");
    CHECK(f, "fopen a");
    fprintf(f, "second line\n");
    fclose(f);
    char buf[64] = {0};
    int fd = open(p, O_RDONLY);
    CHECK(fd >= 0, "open");
    CHECK(read(fd, buf, sizeof buf - 1) == 23, "read all");
    CHECK(!strcmp(buf, "first line\nsecond line\n"), "contents");
    CHECK(lseek(fd, 6, SEEK_SET) == 6, "lseek");
    memset(buf, 0, sizeof buf);
    CHECK(read(fd, buf, 4) == 4 && !strcmp(buf, "line"), "read after lseek");
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 23 && S_ISREG(st.st_mode), "fstat");
    close(fd);
    /* Writing in the middle and past the end. */
    fd = open(p, O_WRONLY);
    CHECK(fd >= 0 && pwrite(fd, "FIRST", 5, 0) == 5, "pwrite");
    CHECK(pwrite(fd, "!", 1, 30) == 1, "pwrite past the end");
    close(fd);
    CHECK(stat(p, &st) == 0 && st.st_size == 31, "size after a hole");
    CHECK(truncate(p, 23) == 0 && stat(p, &st) == 0 && st.st_size == 23, "truncate");
    /* Put on the disk for sure. */
    fd = open(p, O_WRONLY | O_APPEND);
    CHECK(fd >= 0 && write(fd, "more", 4) == 4 && fsync(fd) == 0 && fdatasync(fd) == 0, "fsync");
    close(fd);
    CHECK(fsync(fd) == -1 && errno == EBADF, "fsync of a closed file");
    sync();
    /* A save, as editors do it: written beside, then moved over. */
    f = fopen("/arcane/home/lx.tmp", "w");
    CHECK(f, "fopen beside");
    fprintf(f, "saved\n");
    fclose(f);
    /* renameat2 with NOREPLACE (mv -n) and EXCHANGE: musl has no function. */
    CHECK(syscall(SYS_renameat2, AT_FDCWD, "/arcane/home/lx.tmp", AT_FDCWD, p, 1) == -1 && errno == EEXIST, "not over a file");
    CHECK(syscall(SYS_renameat2, AT_FDCWD, "/arcane/home/lx.tmp", AT_FDCWD, p, 2) == 0 && stat(p, &st) == 0 && st.st_size == 6, "exchange");
    CHECK(syscall(SYS_renameat2, AT_FDCWD, "/arcane/home/lx.tmp", AT_FDCWD, p, 2) == 0, "exchange back");
    CHECK(stat(p, &st) == 0 && st.st_size == 27, "still there after both");
    CHECK(rename("/arcane/home/lx.tmp", p) == 0, "rename over a file");
    CHECK(access("/arcane/home/lx.tmp", F_OK) == -1 && errno == ENOENT, "gone after rename over");
    memset(buf, 0, sizeof buf);
    fd = open(p, O_RDONLY);
    CHECK(fd >= 0 && read(fd, buf, sizeof buf - 1) == 6 && !strcmp(buf, "saved\n"), "the new contents");
    close(fd);
    CHECK(rename(p, "/arcane/home/pictures") == -1 && errno == EISDIR, "no file over a folder");
    /* Folders. */
    CHECK(mkdir("/arcane/home/lxdir", 0755) == 0, "mkdir");
    CHECK(rename(p, "/arcane/home/lxdir/moved.txt") == 0, "rename");
    CHECK(access("/arcane/home/lxdir/moved.txt", R_OK) == 0, "access");
    CHECK(access(p, F_OK) == -1 && errno == ENOENT, "gone after rename");
    CHECK(mkdir("/arcane/home/lxdir/in", 0755) == 0, "mkdir in it");
    CHECK(rename("/arcane/home/lxdir", "/arcane/home/lxdir/in") == -1 && errno == EINVAL, "no folder into itself");
    CHECK(rmdir("/arcane/home/lxdir/in") == 0, "still there");
    int seen = 0;
    DIR *d = opendir("/arcane/home/lxdir");
    CHECK(d, "opendir");
    struct dirent *e;
    while ((e = readdir(d))) if (!strcmp(e->d_name, "moved.txt")) seen++;
    closedir(d);
    CHECK(seen == 1, "readdir");
    int home = 0;
    d = opendir("/arcane/home");
    while (d && (e = readdir(d))) home++;
    if (d) closedir(d);
    CHECK(home > 3, "list home");
    CHECK(rmdir("/arcane/home/lxdir") == -1 && errno == ENOTEMPTY, "rmdir of a full folder");
    CHECK(unlink("/arcane/home/lxdir/moved.txt") == 0, "unlink");
    CHECK(rmdir("/arcane/home/lxdir") == 0, "rmdir");
    /* cwd */
    CHECK(chdir("/arcane/home") == 0, "chdir");
    char cwd[128];
    CHECK(getcwd(cwd, sizeof cwd) && !strcmp(cwd, "/arcane/home"), "getcwd");
    /* What programs may not touch. */
    errno = 0;
    CHECK(open("/arcane/system/account.txt", O_RDONLY) == -1 && errno == EACCES, "the account file is private");
    errno = 0;
    CHECK(open("/arcane/system/lx.txt", O_WRONLY | O_CREAT, 0644) == -1 && errno == EACCES, "no writes in /arcane/system");
    errno = 0;
    CHECK(rename("/arcane/system", "/arcane/home/sys") == -1 && errno == EACCES, "no moving /arcane/system");
    /* Devices. */
    fd = open("/dev/null", O_WRONLY);
    CHECK(fd >= 0 && write(fd, "x", 1) == 1, "/dev/null");
    close(fd);
    unsigned char r[32] = {0};
    fd = open("/dev/urandom", O_RDONLY);
    CHECK(fd >= 0 && read(fd, r, 32) == 32, "/dev/urandom");
    close(fd);
    int zeros = 0;
    for (int i = 0; i < 32; i++) zeros += r[i] == 0;
    CHECK(zeros < 8, "random bytes");
    /* A file for the bad pointer checks. */
    f = fopen("/arcane/home/lx.txt", "w");
    fputs("0123456789abcdef", f);
    fclose(f);
    if (bad_pointers_get_efault()) return 1;
    unlink("/arcane/home/lx.txt");
    printf("files: ok\n");
    return 0;
}
