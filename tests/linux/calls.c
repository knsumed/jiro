// The calls everyday programs make beyond the basics, with their flags and
// the errors they give: moving bytes between files, positions and holes,
// times and modes, names, locks, jobs, pidfds, timers, memory. Prints
// "calls: ok" if all is well; works the same on Linux.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/select.h>
#include <sys/sendfile.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/times.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

// What the host's musl does not have yet.
struct open_how { unsigned long long flags, mode, resolve; };
enum { RESOLVE_NO_MAGICLINKS = 2, RESOLVE_NO_SYMLINKS = 4, RESOLVE_BENEATH = 8, NOREPLACE = 1, EXCHANGE = 2 };
#define preadv2_(f, v, n, at, flags) syscall(SYS_preadv2, f, v, n, (long)(at), 0L, flags)
#define pwritev2_(f, v, n, at, flags) syscall(SYS_pwritev2, f, v, n, (long)(at), 0L, flags)
#define renameat2_(d, a, e, b, flags) syscall(SYS_renameat2, d, a, e, b, flags)

static int bad;
#define OK(e) do { errno = 0; if (!(e)) { printf("calls: line %d: %s (errno %d)\n", __LINE__, #e, errno); bad++; } } while (0)
#define NO(e, want) do { errno = 0; long r_ = (long)(e); if (r_ != -1 || errno != (want)) { printf("calls: line %d: %s: %ld (errno %d, not %d)\n", __LINE__, #e, r_, errno, want); bad++; } } while (0)

static char buf[200000], got[200000];

static int file(const char *name, const void *text, size_t len) {
    int fd = open(name, O_RDWR | O_CREAT | O_TRUNC, 0644);
    if (fd < 0 || write(fd, text, len) != (ssize_t)len) { printf("calls: cannot write %s (errno %d)\n", name, errno); exit(1); }
    return fd;
}

static off_t size(int fd) {
    struct stat st;
    return fstat(fd, &st) ? -1 : st.st_size;
}

static void copies(void) {
    int f = file("a", buf, 100000), g = file("b", "", 0), p[2], q[2];
    off_t off = 10;
    OK(sendfile(g, f, &off, 1000) == 1000 && off == 1010 && lseek(f, 0, SEEK_CUR) == 100000 && size(g) == 1000);
    OK(pread(g, got, 1000, 0) == 1000 && !memcmp(got, buf + 10, 1000));
    lseek(f, 99990, SEEK_SET);
    OK(sendfile(g, f, 0, 1000) == 10 && lseek(f, 0, SEEK_CUR) == 100000);
    OK(pipe(p) == 0 && pipe(q) == 0);
    NO(sendfile(g, p[0], 0, 10), EINVAL);
    NO(sendfile(g, 99, 0, 10), EBADF);
    // copy_file_range
    off_t from = 0, to = 5000;
    for (off_t left = 100000; left > 0;) {
        ssize_t n = copy_file_range(f, &from, g, &to, left, 0);
        if (n <= 0) break;
        left -= n;
    }
    OK(from == 100000 && to == 105000 && size(g) == 105000);
    OK(pread(g, got, 105000, 0) == 105000 && !memcmp(got + 5000, buf, 100000) && got[1010] == 0 && got[4999] == 0);
    from = 100000;
    OK(copy_file_range(f, &from, g, 0, 10, 0) == 0);
    from = 0, to = 100;
    NO(copy_file_range(f, &from, f, &to, 200, 0), EINVAL);
    NO(copy_file_range(f, 0, g, 0, 10, 1), EINVAL);
    int d = open(".", O_RDONLY | O_DIRECTORY), a = open("b", O_WRONLY | O_APPEND);
    NO(copy_file_range(d, 0, g, 0, 10, 0), EISDIR);
    NO(copy_file_range(f, 0, a, 0, 10, 0), EBADF);
    NO(sendfile(a, f, 0, 10), EINVAL);
    // splice, tee, vmsplice
    loff_t at = 7;
    OK(splice(f, &at, p[1], 0, 5000, 0) == 5000 && at == 5007);
    OK(tee(p[0], q[1], 3000, 0) == 3000);
    OK(read(q[0], got, 5000) == 3000 && !memcmp(got, buf + 7, 3000));
    at = 50;
    OK(splice(p[0], 0, g, &at, 100000, 0) == 5000 && at == 5050);
    OK(pread(g, got, 5000, 50) == 5000 && !memcmp(got, buf + 7, 5000));
    NO(splice(p[0], 0, g, &at, 10, SPLICE_F_NONBLOCK), EAGAIN);
    NO(splice(f, 0, g, 0, 10, 0), EINVAL);
    NO(splice(f, 0, p[1], &at, 10, 0), ESPIPE);
    NO(tee(p[0], g, 10, 0), EINVAL);
    struct iovec iv[2] = {{"abc", 3}, {"defg", 4}};
    OK(vmsplice(p[1], iv, 2, 0) == 7);
    OK(splice(p[0], 0, q[1], 0, 4, 0) == 4 && read(q[0], got, 9) == 4 && !memcmp(got, "abcd", 4));
    OK(read(p[0], got, 9) == 3 && !memcmp(got, "efg", 3));
    int s[2];
    OK(socketpair(AF_UNIX, SOCK_STREAM, 0, s) == 0 && write(s[0], "sock", 4) == 4);
    OK(splice(s[1], 0, p[1], 0, 100, 0) == 4 && splice(p[0], 0, s[1], 0, 100, 0) == 4 && read(s[0], got, 9) == 4 && !memcmp(got, "sock", 4));
    // A pipe takes 64 KiB, and few bytes go in whole or not at all.
    fcntl(p[1], F_SETFL, O_NONBLOCK);
    OK(fcntl(p[1], F_GETPIPE_SZ) == 65536);
    OK(write(p[1], buf, 100000) == 65536);
    NO(write(p[1], buf, 1), EAGAIN);
    OK(read(p[0], got, 100) == 100);
    NO(write(p[1], buf, 4096), EAGAIN);
    struct pollfd pf = {p[1], POLLOUT, 0};
    OK(poll(&pf, 1, 0) == 0);
    OK(read(p[0], got, 200000) == 65436 && !memcmp(got, buf + 100, 65436));
    OK(poll(&pf, 1, 0) == 1 && pf.revents == POLLOUT);
    OK(fcntl(p[1], F_SETPIPE_SZ, 5000) == 8192 && write(p[1], buf, 10000) == 8192);
    close(p[0]);
    signal(SIGPIPE, SIG_IGN);
    at = 0;
    NO(splice(f, &at, p[1], 0, 10, 0), EPIPE);
    for (int i = 0; i < 2; i++) close(q[i]), close(s[i]);
    close(p[1]), close(f), close(g), close(a), close(d);
}

static void places(void) {
    int f = file("a", "0123456789", 10);
    OK(lseek(f, 3, SEEK_DATA) == 3 && lseek(f, 3, SEEK_HOLE) == 10);
    NO(lseek(f, 10, SEEK_DATA), ENXIO);
    NO(lseek(f, 0, 9), EINVAL);
    NO(lseek(f, -1, SEEK_SET), EINVAL);
    // preadv2, pwritev2
    struct iovec w = {"XY", 2}, r = {got, 100};
    OK(pwritev2_(f, &w, 1, 4, 0) == 2 && preadv2_(f, &r, 1, 0, 0) == 10 && !memcmp(got, "0123XY6789", 10));
    lseek(f, 1, SEEK_SET);
    OK(pwritev2_(f, &w, 1, -1, 2) == 2 && lseek(f, 0, SEEK_CUR) == 3); // RWF_DSYNC
    OK(pwritev2_(f, &w, 1, 0, 0x10) == 2 && size(f) == 12);            // RWF_APPEND
    NO(preadv2_(f, &r, 1, 0, 0x4000), EOPNOTSUPP);
    // Longer and shorter; what is cut off is gone.
    OK(ftruncate(f, 5) == 0 && ftruncate(f, 3000000) == 0 && size(f) == 3000000);
    OK(pread(f, got, 100, 0) == 100 && got[4] == 'X' && got[5] == 0 && pread(f, got, 100, 2999990) == 10 && got[9] == 0);
    OK(pwrite(f, "end", 3, 4000000) == 3 && size(f) == 4000003 && pread(f, got, 3, 3500000) == 3 && got[0] == 0);
    OK(truncate("a", 2000000) == 0 && size(f) == 2000000);
    NO(ftruncate(f, -1), EINVAL);
    int ro = open("a", O_RDONLY);
    NO(ftruncate(ro, 0), EINVAL);
    NO(truncate("none", 0), ENOENT);
    // fallocate
    OK(ftruncate(f, 0) == 0 && pwrite(f, buf, 10000, 0) == 10000);
    OK(fallocate(f, 0, 9000, 3000) == 0 && size(f) == 12000 && pread(f, got, 1, 9999) == 1 && got[0] == buf[9999]);
    OK(fallocate(f, FALLOC_FL_PUNCH_HOLE | FALLOC_FL_KEEP_SIZE, 100, 5000) == 0 && size(f) == 12000);
    OK(pread(f, got, 5200, 0) == 5200 && got[99] == buf[99] && got[100] == 0 && got[5099] == 0 && got[5100] == buf[5100]);
    NO(fallocate(f, 0, 0, 0), EINVAL);
    NO(fallocate(f, FALLOC_FL_PUNCH_HOLE, 0, 10), EOPNOTSUPP);
    NO(fallocate(ro, 0, 0, 10), EBADF);
    int p[2];
    OK(pipe(p) == 0);
    NO(fallocate(p[1], 0, 0, 10), ESPIPE);
    NO(lseek(p[0], 0, SEEK_SET), ESPIPE);
    NO(fsync(p[0]), EINVAL);
    NO(posix_fadvise(f, 0, 0, 77) ? (errno = EINVAL, -1) : 0, EINVAL);
    OK(posix_fadvise(f, 0, 0, POSIX_FADV_WILLNEED) == 0 && posix_fadvise(p[0], 0, 0, 0) == ESPIPE);
    OK(sync_file_range(f, 0, 100, SYNC_FILE_RANGE_WRITE) == 0 && readahead(f, 0, 100) == 0 && fdatasync(f) == 0);
    NO(sync_file_range(f, 0, 100, 8), EINVAL);
    close(p[0]), close(p[1]), close(ro), close(f);
}

static void names(void) {
    close(file("a", "a", 1)), close(file("b", "bb", 2));
    struct stat st;
    OK(renameat2_(AT_FDCWD, "a", AT_FDCWD, "b", EXCHANGE) == 0 && stat("a", &st) == 0 && st.st_size == 2);
    NO(renameat2_(AT_FDCWD, "a", AT_FDCWD, "b", NOREPLACE), EEXIST);
    NO(renameat2_(AT_FDCWD, "a", AT_FDCWD, "none", EXCHANGE), ENOENT);
    NO(renameat2_(AT_FDCWD, "a", AT_FDCWD, "b", EXCHANGE | NOREPLACE), EINVAL);
    // A file keeps its number under another name; the next one of its name,
    // made while it is still open, has another.
    int f1 = file("i", "i", 1), f2;
    ino_t i1 = fstat(f1, &st) == 0 ? st.st_ino : 0;
    OK(rename("i", "j") == 0 && stat("j", &st) == 0 && st.st_ino == i1);
    OK((f2 = file("i", "i", 1)) >= 0 && fstat(f2, &st) == 0 && st.st_ino != i1);
    OK(unlink("j") == 0 && unlink("i") == 0 && fstat(f1, &st) == 0 && st.st_ino == i1);
    close(f1), close(f2);
    // Times and modes
    struct timespec t[2] = {{0, UTIME_OMIT}, {1000000000, 5000000}};
    OK(utimensat(AT_FDCWD, "a", t, 0) == 0 && stat("a", &st) == 0 && st.st_mtim.tv_sec == 1000000000 && st.st_mtim.tv_nsec == 5000000);
    OK(rename("a", "c") == 0 && stat("c", &st) == 0 && st.st_mtime == 1000000000);
    int f = open("c", O_RDWR);
    OK(write(f, "x", 1) == 1 && fstat(f, &st) == 0 && st.st_mtime > 1000000000);
    t[1].tv_nsec = 1000000000;
    NO(utimensat(AT_FDCWD, "c", t, 0), EINVAL);
    OK(fchmod(f, 0400) == 0 && stat("c", &st) == 0 && (st.st_mode & 07777) == 0400);
    if (getuid() != 0) {
        NO(open("c", O_RDWR), EACCES);
        NO(access("c", W_OK), EACCES);
        NO(access("c", X_OK), EACCES);
    }
    close(f);
    mode_t m = umask(027);
    OK(mkdir("d", 0777) == 0 && stat("d", &st) == 0 && (st.st_mode & 07777) == 0750);
    f = open("d/new", O_WRONLY | O_CREAT | O_EXCL, 0666);
    OK(f >= 0 && fstat(f, &st) == 0 && (st.st_mode & 0777) == 0640 && umask(m) == 027);
    close(f);
    struct { unsigned mask, blksize; unsigned long long attributes; unsigned nlink, uid, gid; unsigned short mode, pad; unsigned long long rest[28]; } sx;
    OK(syscall(SYS_statx, AT_FDCWD, "d/new", 0, 0x7ff, &sx) == 0 && S_ISREG(sx.mode) && sx.nlink == 1 && (sx.mask & 0x40));
    NO(syscall(SYS_statx, AT_FDCWD, "d", 0x6000, 0, &sx), EINVAL);
    NO(fstatat(AT_FDCWD, "d", &st, 0x40000), EINVAL);
    if (getuid() != 0) {
        OK(chmod("d", 0500) == 0);
        NO(unlink("d/new"), EACCES);
        NO(rename("d/new", "new"), EACCES);
        NO(open("d/other", O_CREAT | O_WRONLY, 0600), EACCES);
        NO(mkdir("d/other", 0700), EACCES);
        NO(unlink("d/none"), ENOENT);
        OK(chmod("d", 0700) == 0);
    }
    NO(mkdir("/dev", 0700), EEXIST);
    NO(open("b/", O_RDONLY), ENOTDIR);
    NO(stat("b/", &st), ENOTDIR);
    NO(open("none/", O_WRONLY | O_CREAT, 0600), EISDIR);
    OK(symlink("d", "dl") == 0 && lstat("dl/", &st) == 0 && S_ISDIR(st.st_mode) && lstat("dl", &st) == 0 && S_ISLNK(st.st_mode) && unlink("dl") == 0);
    // openat2
    symlink("d", "l"), symlink("/", "root");
    struct open_how h = {.flags = O_RDONLY, .resolve = RESOLVE_NO_SYMLINKS};
    int d = open("d", O_RDONLY | O_DIRECTORY);
    NO(syscall(SYS_openat2, AT_FDCWD, "l/new", &h, sizeof h), ELOOP);
    h.resolve = RESOLVE_BENEATH;
    NO(syscall(SYS_openat2, d, "../b", &h, sizeof h), EXDEV);
    NO(syscall(SYS_openat2, AT_FDCWD, "root/dev", &h, sizeof h), EXDEV);
    OK((f = syscall(SYS_openat2, AT_FDCWD, "l/new", &h, sizeof h)) >= 0 && close(f) == 0);
    h.mode = 0600;
    NO(syscall(SYS_openat2, AT_FDCWD, "b", &h, sizeof h), EINVAL);
    h = (struct open_how){.flags = O_RDONLY, .resolve = 1 << 20};
    NO(syscall(SYS_openat2, AT_FDCWD, "b", &h, sizeof h), EINVAL);
    NO(syscall(SYS_openat2, AT_FDCWD, "b", &h, 8), EINVAL);
    // `..` after a link leaves the folder the link leads to.
    OK(mkdir("o", 0700) == 0 && mkdir("o/in", 0700) == 0 && close(open("o/secret", O_WRONLY | O_CREAT, 0600)) == 0);
    OK(symlink("../o/in", "d/ml") == 0 && mkdir("d/sub", 0700) == 0 && symlink("sub", "d/s") == 0);
    OK((f = open("d/ml/../secret", O_RDONLY)) >= 0 && close(f) == 0);
    h.resolve = RESOLVE_NO_SYMLINKS;
    NO(syscall(SYS_openat2, d, "ml/../secret", &h, sizeof h), ELOOP);
    h.resolve = RESOLVE_BENEATH;
    NO(syscall(SYS_openat2, d, "ml/../secret", &h, sizeof h), EXDEV);
    NO(syscall(SYS_openat2, d, "/dev/null", &h, sizeof h), EXDEV);
    OK((f = syscall(SYS_openat2, d, "s/../new", &h, sizeof h)) >= 0 && close(f) == 0);
    h.resolve = RESOLVE_NO_MAGICLINKS;
    char self[40];
    sprintf(self, "/proc/self/fd/%d", d);
    NO(syscall(SYS_openat2, AT_FDCWD, self, &h, sizeof h), ELOOP);
    unlink("d/ml"), unlink("d/s"), rmdir("d/sub"), unlink("o/secret"), rmdir("o/in"), rmdir("o");
    // O_PATH: only a place
    f = file("p", "text", 4), close(f);
    f = open("p", O_PATH | O_RDWR | O_TRUNC);
    OK(f >= 0 && size(f) == 4 && fcntl(f, F_GETFL) & O_PATH);
    NO(read(f, got, 4), EBADF);
    NO(write(f, "x", 1), EBADF);
    NO(lseek(f, 0, SEEK_SET), EBADF);
    NO(ftruncate(f, 0), EBADF);
    NO(mmap(0, 4096, PROT_READ, MAP_PRIVATE, f, 0), EBADF);
    NO(flock(f, LOCK_SH), EBADF);
    sprintf(self, "/proc/self/fd/%d", f);
    int whole = open(self, O_RDWR);
    OK(whole >= 0 && read(whole, got, 9) == 4 && close(whole) == 0 && chmod("p", 0) == 0);
    NO(open(self, O_RDONLY), EACCES);
    close(f), unlink("p");
    // A pipe with a name
    OK(mkfifo("fifo", 0600) == 0 && stat("fifo", &st) == 0 && S_ISFIFO(st.st_mode));
    NO(mkfifo("fifo", 0600), EEXIST);
    NO(open("fifo", O_WRONLY | O_NONBLOCK), ENXIO);
    pid_t c = fork();
    if (c == 0) {
        int w = open("fifo", O_WRONLY);
        _exit(write(w, "through", 7) == 7 ? 0 : 1);
    }
    NO(open("fifo", O_RDONLY | O_DIRECTORY), ENOTDIR);
    f = open("fifo", O_RDONLY);
    int status = -1, n = 0;
    for (int k; (k = read(f, got + n, 9)) > 0;) n += k;
    OK(n == 7 && !memcmp(got, "through", 7) && waitpid(c, &status, 0) == c && status == 0 && unlink("fifo") == 0);
    NO(open("fifo", O_RDONLY), ENOENT);
    close(f);
    OK(mkfifo("both", 0600) == 0 && (f = open("both", O_RDWR)) >= 0 && write(f, "own", 3) == 3 && read(f, got, 9) == 3);
    struct pollfd pf = {f, POLLIN | POLLOUT, 0};
    OK(poll(&pf, 1, 0) == 1 && pf.revents == POLLOUT && unlink("both") == 0);
    close(f);
    // ioctls of any file, and places in a folder
    int one = 1, left;
    OK((f = open("b", O_RDONLY)) >= 0 && ioctl(f, FIONBIO, &one) == 0 && fcntl(f, F_GETFL) & O_NONBLOCK);
    OK(ioctl(f, FIONREAD, &left) == 0 && left == 1 && ioctl(f, FIOCLEX) == 0 && fcntl(f, F_GETFD) == FD_CLOEXEC);
    close(f), close(d);
    DIR *dir = opendir(".");
    OK(dir && readdir(dir));
    long at = telldir(dir);
    struct dirent *de = readdir(dir);
    snprintf(got, sizeof got, "%s", de ? de->d_name : "");
    while (readdir(dir)) {}
    seekdir(dir, at);
    OK((de = readdir(dir)) && !strcmp(de->d_name, got));
    closedir(dir);
    struct statfs sf;
    OK(statfs(".", &sf) == 0 && sf.f_blocks > sf.f_bavail && sf.f_bavail > 0);
    unlink("d/new"), rmdir("d"), unlink("l"), unlink("root"), unlink("b"), unlink("c");
}

static void *waits(void *at) { return flock(*(int *)at, LOCK_EX), (void *)0; }

static void locks(void) {
    int f = file("a", buf, 100), st;
    // Closed by a thread while another waits to lock it: nobody has the lock.
    int g = open("a", O_RDWR), h = open("a", O_RDWR), closed = g;
    pthread_t t;
    OK(flock(h, LOCK_EX) == 0 && pthread_create(&t, 0, waits, &closed) == 0);
    usleep(100000);
    OK(close(g) == 0 && close(open("a", O_RDONLY)) == 0 && close(h) == 0 && pthread_join(t, 0) == 0);
    OK((h = open("a", O_RDWR)) >= 0 && flock(h, LOCK_EX | LOCK_NB) == 0 && close(h) == 0);
    struct flock l = {F_WRLCK, SEEK_SET, 10, 20, 0};
    OK(fcntl(f, F_SETLK, &l) == 0 && flock(f, LOCK_EX) == 0);
    if (fork() == 0) {
        int g = open("a", O_RDWR), n = 0;
        struct flock k = {F_WRLCK, SEEK_SET, 0, 0, 0};
        n += fcntl(g, F_SETLK, &k) == -1 && errno == EAGAIN;
        n += fcntl(g, F_GETLK, &k) == 0 && k.l_type == F_WRLCK && k.l_start == 10 && k.l_len == 20 && k.l_pid == getppid();
        k = (struct flock){F_WRLCK, SEEK_SET, 30, 5, 0};
        n += fcntl(g, F_SETLK, &k) == 0;
        n += flock(g, LOCK_SH | LOCK_NB) == -1 && errno == EWOULDBLOCK;
        k = (struct flock){F_RDLCK, SEEK_SET, 15, 1, 0};
        n += fcntl(g, F_SETLKW, &k) == 0; // once the parent lets go
        _exit(n);
    }
    usleep(200000);
    l.l_type = F_UNLCK;
    OK(fcntl(f, F_SETLK, &l) == 0 && wait(&st) > 0 && WEXITSTATUS(st) == 5);
    l = (struct flock){F_WRLCK, SEEK_SET, 30, 5, 0};
    OK(fcntl(f, F_SETLK, &l) == 0); // its locks ended with it
    close(f);
}

static volatile sig_atomic_t rang, value;
static void ring(int sig, siginfo_t *i, void *c) { (void)sig, (void)c; rang++; value = i->si_code == SI_TIMER ? i->si_value.sival_int : -1; }

static void count(int sig) { (void)sig, rang++; }

static void jobs(void) {
    int st, p[2];
    char c;
    OK(pipe(p) == 0);
    pid_t child = fork();
    if (child == 0) {
        setpgid(0, 0);
        if (write(p[1], "x", 1) != 1) _exit(1);
        for (;;) pause();
    }
    OK(read(p[0], &c, 1) == 1 && getpgid(child) == child && getsid(child) == getsid(0));
    int pfd = syscall(SYS_pidfd_open, child, 0);
    struct pollfd pf = {pfd, POLLIN, 0};
    siginfo_t si;
    OK(pfd >= 0 && (fcntl(pfd, F_GETFD) & FD_CLOEXEC) && poll(&pf, 1, 0) == 0);
    OK(kill(-child, SIGSTOP) == 0 && waitpid(child, &st, WUNTRACED) == child && WIFSTOPPED(st) && WSTOPSIG(st) == SIGSTOP);
    OK(kill(child, SIGCONT) == 0 && waitpid(-child, &st, WCONTINUED) == child && WIFCONTINUED(st));
    OK(waitid(P_ALL, 0, &si, WEXITED | WNOHANG) == 0 && si.si_pid == 0);
    OK(syscall(SYS_pidfd_send_signal, pfd, SIGTERM, 0, 0) == 0 && poll(&pf, 1, 5000) == 1);
    OK(waitid(P_PIDFD, pfd, &si, WEXITED | WNOWAIT) == 0 && si.si_pid == child && si.si_code == CLD_KILLED && si.si_status == SIGTERM);
    struct rusage ru;
    OK(wait4(child, &st, 0, &ru) == child && WIFSIGNALED(st) && ru.ru_maxrss > 0);
    NO(waitpid(-1, &st, 0), ECHILD);
    NO(syscall(SYS_pidfd_send_signal, pfd, 0, 0, 0), ESRCH);
    NO(syscall(SYS_pidfd_open, 0, 0), EINVAL);
    NO(kill(-child, 0), ESRCH);
    close(pfd), close(p[0]), close(p[1]);
    child = fork();
    if (child == 0) _exit(setsid() == getpid() && getsid(0) == getpid() && setsid() == -1 && errno == EPERM ? 7 : 1);
    OK(waitpid(child, &st, 0) == child && WEXITSTATUS(st) == 7);
    // Timers
    struct sigaction sa = {.sa_sigaction = ring, .sa_flags = SA_SIGINFO};
    sigaction(SIGUSR1, &sa, 0);
    struct sigevent ev = {.sigev_notify = SIGEV_SIGNAL, .sigev_signo = SIGUSR1, .sigev_value.sival_int = 1234};
    timer_t tm;
    struct itimerspec its = {{0, 30000000}, {0, 30000000}}, left;
    OK(timer_create(CLOCK_MONOTONIC, &ev, &tm) == 0 && timer_settime(tm, 0, &its, 0) == 0);
    for (int i = 0; i < 100 && rang < 3; i++) usleep(20000);
    OK(rang >= 3 && value == 1234 && timer_gettime(tm, &left) == 0 && left.it_interval.tv_nsec == 30000000 && timer_getoverrun(tm) >= 0);
    OK(timer_delete(tm) == 0);
    // The mask of ppoll and pselect is there while they wait, not before.
    sigset_t block, none;
    sigemptyset(&none), sigemptyset(&block), sigaddset(&block, SIGUSR1);
    sigprocmask(SIG_BLOCK, &block, 0);
    rang = 0;
    raise(SIGUSR1);
    struct timespec ts = {5, 0};
    OK(rang == 0);
    NO(ppoll(0, 0, &ts, &none), EINTR);
    OK(rang == 1);
    raise(SIGUSR1);
    NO(pselect(0, 0, 0, 0, &ts, &none), EINTR);
    int ep = epoll_create1(0);
    struct epoll_event e;
    raise(SIGUSR1);
    NO(epoll_pwait(ep, &e, 1, 5000, &none), EINTR);
    OK(rang == 3 && sigprocmask(SIG_UNBLOCK, &block, &none) == 0 && sigismember(&none, SIGUSR1));
    // More files than one page of results: all 150 are told.
    int evs[150], n = 0;
    struct rlimit rl;
    OK(getrlimit(RLIMIT_NOFILE, &rl) == 0 && rl.rlim_cur >= 256);
    for (; n < 100; n++) {
        evs[n] = eventfd(1, 0);
        e = (struct epoll_event){EPOLLIN, {.fd = n}};
        if (evs[n] < 0 || epoll_ctl(ep, EPOLL_CTL_ADD, evs[n], &e) != 0) break;
    }
    static struct epoll_event all[200];
    OK(n == 100 && epoll_wait(ep, all, 200, 0) == 100 && all[99].data.fd != all[0].data.fd);
    // A list shared with a child: a file the child closes stays in it, one
    // everybody closed does not; and it goes by the file, not its number.
    int two = epoll_create1(0), q[2];
    OK(two >= 0 && pipe(p) == 0 && pipe(q) == 0);
    e = (struct epoll_event){EPOLLIN, {.fd = 1}};
    OK(epoll_ctl(two, EPOLL_CTL_ADD, p[0], &e) == 0);
    child = fork();
    if (!child) {
        close(p[0]);
        _exit(0);
    }
    OK(waitpid(child, 0, 0) == child && write(p[1], "x", 1) == 1);
    OK(epoll_wait(two, all, 200, 1000) == 1 && all[0].data.fd == 1);
    int kept = dup(p[0]);
    close(p[0]);
    OK(epoll_wait(two, all, 200, 0) == 1);
    OK(dup2(q[0], p[0]) == p[0]);
    e.data.fd = 2;
    OK(epoll_ctl(two, EPOLL_CTL_ADD, p[0], &e) == 0);
    NO(epoll_ctl(two, EPOLL_CTL_ADD, p[0], &e), EEXIST);
    OK(epoll_wait(two, all, 200, 0) == 1 && all[0].data.fd == 1);
    close(kept);
    OK(epoll_wait(two, all, 200, 0) == 0);
    OK(write(q[1], "x", 1) == 1 && epoll_wait(two, all, 200, 0) == 1 && all[0].data.fd == 2);
    for (n = 0; n < 300; n++) {
        int r[2];
        if (pipe(r) || epoll_ctl(two, EPOLL_CTL_ADD, r[0], &e)) break;
        close(r[0]), close(r[1]);
    }
    OK(n == 300 && epoll_wait(two, all, 200, 0) == 1);
    close(two), close(p[0]), close(p[1]), close(q[0]), close(q[1]);
    for (n = 0; n < 100; n++) close(evs[n]);
    close(ep);
    // Limits, turns, time used
    rl.rlim_cur = 20;
    child = fork();
    if (child == 0) {
        int last = -1;
        for (int f; (f = dup(0)) >= 0;) last = f;
        _exit(setrlimit(RLIMIT_NOFILE, &rl) == 0 && errno == EMFILE ? (last > 20 && dup(0) == -1 && close(5) == 0 && dup(0) == 5 ? 9 : 2) : 1);
    }
    OK(waitpid(child, &st, 0) == child && WEXITSTATUS(st) == 9);
    child = fork();
    if (child == 0) {
        rang = bad = 0;
        signal(SIGXFSZ, count);
        int f = file("a", "", 0);
        struct rlimit most = {1000, 1000};
        OK(setrlimit(RLIMIT_FSIZE, &most) == 0 && write(f, buf, 2000) == 1000 && rang == 0);
        NO(write(f, buf, 1), EFBIG);
        NO(ftruncate(f, 1001), EFBIG);
        OK(rang == 2 && ftruncate(f, 10) == 0 && size(f) == 10);
        most.rlim_cur = most.rlim_max = 1;
        OK(setrlimit(RLIMIT_NPROC, &most) == 0);
        NO(fork(), EAGAIN);
        most.rlim_cur = most.rlim_max = 64 << 20;
        OK(setrlimit(RLIMIT_AS, &most) == 0 && mmap(0, 1 << 20, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) != MAP_FAILED);
        NO(mmap(0, 65 << 20, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0), ENOMEM);
        signal(SIGXCPU, count);
        most.rlim_cur = 1, most.rlim_max = 2;
        OK(setrlimit(RLIMIT_CPU, &most) == 0);
        while (rang == 2) {}
        OK(clock() >= CLOCKS_PER_SEC * 9 / 10);
        if (bad) _exit(1);
        for (;;) {} // killed at the hard limit
    }
    OK(waitpid(child, &st, 0) == child && WIFSIGNALED(st) && WTERMSIG(st) == SIGKILL);
    cpu_set_t cpus;
    OK(sched_getaffinity(0, sizeof cpus, &cpus) == 0 && CPU_COUNT(&cpus) >= 1 && sched_setaffinity(0, sizeof cpus, &cpus) == 0);
    CPU_ZERO(&cpus);
    NO(sched_setaffinity(0, sizeof cpus, &cpus), EINVAL);
    signal(SIGVTALRM, count), signal(SIGPROF, count);
    struct itimerval iv = {{0, 0}, {0, 50000}}, was;
    rang = 0;
    OK(setitimer(ITIMER_VIRTUAL, &iv, 0) == 0 && setitimer(ITIMER_PROF, &iv, 0) == 0);
    usleep(200000);
    OK(rang == 0 && getitimer(ITIMER_PROF, &was) == 0 && was.it_value.tv_usec > 0);
    while (rang < 2 && clock() < 5 * CLOCKS_PER_SEC) {}
    OK(rang == 2);
    clockid_t mine;
    struct timespec used;
    OK(clock_getcpuclockid(getpid(), &mine) == 0 && clock_gettime(mine, &used) == 0 && (used.tv_sec || used.tv_nsec));
    OK(pthread_getcpuclockid(pthread_self(), &mine) == 0 && clock_gettime(mine, &used) == 0 && (used.tv_sec || used.tv_nsec));
    clock_t c0 = clock();
    struct tms tms;
    for (volatile int i = 0; i < 30000000; i++) {}
    OK(clock() > c0 && times(&tms) != (clock_t)-1 && getrusage(RUSAGE_SELF, &ru) == 0 && (ru.ru_utime.tv_sec || ru.ru_utime.tv_usec));
}

static void *early(void *at) {
    int f = *(int *)at;
    while (size(f) < 200) usleep(1000);
    return pwrite(f, "early", 5, 100) == 5 ? at : 0;
}

static void memory(void) {
    int f = file("a", buf, 10000);
    char *m = mmap(0, 10000, PROT_READ | PROT_WRITE, MAP_SHARED, f, 0);
    OK(m != MAP_FAILED && m[9999] == buf[9999] && m[10001] == 0);
    if (m == MAP_FAILED) return;
    strcpy(m + 4090, "across pages");
    OK(pread(f, got, 12, 4090) == 12 && !memcmp(got, "across pages", 12));
    OK(pwrite(f, "file", 4, 100) == 4 && !memcmp(m + 100, "file", 4));
    char *r = mmap(0, 10000, PROT_READ, MAP_SHARED, open("a", O_RDONLY), 0);
    OK(r != MAP_FAILED && !memcmp(r + 4090, "across pages", 12) && msync(m, 10000, MS_SYNC) == 0);
    NO(msync(m + 1, 10, MS_SYNC), EINVAL);
    NO(mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, open("a", O_RDONLY), 0), EACCES);
    pid_t c = fork();
    if (c == 0) {
        strcpy(m + 200, "child");
        _exit(0);
    }
    waitpid(c, 0, 0);
    OK(!strcmp(m + 200, "child"));
    munmap(r, 10000), munmap(m, 10000), close(f);
    f = open("a", O_RDONLY);
    OK(pread(f, got, 5, 200) == 5 && !memcmp(got, "child", 5) && size(f) == 10000);
    close(f);
    // Written, saved, written again; and mapped again in its own place.
    f = open("a", O_RDWR);
    m = mmap(0, 8192, PROT_READ | PROT_WRITE, MAP_SHARED, f, 0);
    OK(m[5000] == buf[5000] && (m[5000] = '1') && msync(m, 8192, MS_SYNC) == 0 && (m[5000] = '2'));
    OK(mmap(m, 8192, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, f, 0) == m && m[5000] == '2' && (m[5001] = '3'));
    int b = file("b", buf, 8192);
    OK(mmap(m, 8192, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_FIXED, b, 0) == m && m[5000] == buf[5000] && (m[5000] = '4'));
    OK(pread(f, got, 2, 5000) == 2 && !memcmp(got, "23", 2) && munmap(m, 8192) == 0);
    OK(pread(b, got, 1, 5000) == 1 && got[0] == '4');
    // 8 MiB left by a program that ended
    OK(ftruncate(b, 8 << 20) == 0);
    c = fork();
    if (c == 0) {
        m = mmap(0, 8 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, b, 0);
        for (int i = 0; i < 8 << 20; i += 4096) memcpy(m + i, &i, sizeof i);
        _exit(0);
    }
    waitpid(c, 0, 0);
    int sum = 0;
    for (int i = 0, v; i < 8 << 20; i += 4096) sum += pread(b, &v, sizeof v, i) == sizeof v && v == i;
    OK(sum == 2048);
    // MADV_POPULATE_READ, MADV_POPULATE_WRITE
    m = mmap(0, 8 << 20, PROT_READ, MAP_SHARED, b, 0);
    unsigned char in[2048];
    OK(madvise(m, 8 << 20, 22) == 0 && mincore(m, 8 << 20, in) == 0 && in[0] & in[2047] & 1);
    NO(madvise(m, 4096, 23), EINVAL);
    munmap(m, 8 << 20);
    m = mmap(0, 16384, PROT_READ, MAP_SHARED, f, 0); // of 10000 bytes
    OK(madvise(m, 12288, 22) == 0);
    NO(madvise(m, 16384, 22), EFAULT);
    munmap(m, 16384), close(b), close(f), unlink("b");
    // What another thread writes while a file grows stays.
    f = file("a", "", 0);
    pthread_t t;
    signal(SIGALRM, count);
    struct itimerval often = {{0, 10000}, {0, 10000}}, never = {0};
    OK(pthread_create(&t, 0, early, &f) == 0 && setitimer(ITIMER_REAL, &often, 0) == 0);
    while (fallocate(f, 0, 0, 12 << 20) && errno == EINTR) {}
    setitimer(ITIMER_REAL, &never, 0);
    OK(pthread_join(t, 0) == 0 && size(f) == 12 << 20 && pread(f, got, 5, 100) == 5 && !memcmp(got, "early", 5));
    close(f);
    // mremap keeps what is there, wherever it goes.
    m = mmap(0, 9 * 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    strcpy(m, "one"), strcpy(m + 4096, "two");
    OK(mprotect(m + 8 * 4096, 4096, PROT_NONE) == 0); // in the way of growing in place
    NO(mremap(m, 8 * 4096, 64 * 4096, 0), ENOMEM);
    r = mremap(m, 8 * 4096, 64 * 4096, MREMAP_MAYMOVE);
    OK(r != MAP_FAILED && r != m && !strcmp(r, "one") && !strcmp(r + 4096, "two") && r[63 * 4096] == 0);
    OK(mremap(r, 64 * 4096, 2 * 4096, 0) == r && !strcmp(r + 4096, "two"));
    m = mmap(0, 2 * 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    OK(mremap(r, 2 * 4096, 2 * 4096, MREMAP_MAYMOVE | MREMAP_FIXED, m) == m && !strcmp(m + 4096, "two"));
    NO(mremap(m + 1, 4096, 4096, 0), EINVAL);
    NO(madvise(m, 4096, 9999), EINVAL);
    OK(madvise(m, 4096, MADV_DONTNEED) == 0 && m[0] == 0 && !strcmp(m + 4096, "two"));
    unsigned char vec[2];
    OK(mincore(m, 8192, vec) == 0 && (vec[1] & 1));
    OK(mlock(m, 4096) == 0 && munlock(m, 4096) == 0);
    munmap(m, 8192);
    // A semaphore two programs share by its name
    sem_unlink("/calls");
    sem_t *s = sem_open("/calls", O_CREAT | O_EXCL, 0600, 0);
    OK(s != SEM_FAILED);
    if (s != SEM_FAILED) {
        c = fork();
        if (c == 0) {
            sem_t *t = sem_open("/calls", 0);
            _exit(t != SEM_FAILED && sem_post(t) == 0 ? 0 : 1);
        }
        int st = -1;
        struct timespec ts;
        clock_gettime(CLOCK_REALTIME, &ts);
        ts.tv_sec += 5;
        OK(sem_timedwait(s, &ts) == 0 && waitpid(c, &st, 0) == c && st == 0 && sem_unlink("/calls") == 0);
    }
    char rnd[16];
    OK(syscall(SYS_getrandom, rnd, sizeof rnd, 1) == 16);
    NO(syscall(SYS_getrandom, rnd, sizeof rnd, 8), EINVAL);
    OK(syscall(SYS_membarrier, 0, 0) >= 1);
}

static void packets(void) {
    int s[2];
    OK(socketpair(AF_UNIX, SOCK_DGRAM, 0, s) == 0);
    struct iovec o[2] = {{"first", 5}, {"2nd", 3}}, in[3];
    struct mmsghdr out[2] = {{{0, 0, &o[0], 1}}, {{0, 0, &o[1], 1}}}, r[3] = {0};
    for (int i = 0; i < 3; i++) in[i] = (struct iovec){got + i * 100, 100}, r[i].msg_hdr.msg_iov = &in[i], r[i].msg_hdr.msg_iovlen = 1;
    OK(sendmmsg(s[0], out, 2, 0) == 2 && out[1].msg_len == 3);
    OK(recvmmsg(s[1], r, 3, MSG_WAITFORONE, 0) == 2 && r[0].msg_len == 5 && r[1].msg_len == 3 && !memcmp(got + 100, "2nd", 3));
    // What a socket is, and how long it waits.
    int v = -1;
    socklen_t l = sizeof v;
    OK(getsockopt(s[0], SOL_SOCKET, SO_DOMAIN, &v, &l) == 0 && v == AF_UNIX);
    OK(getsockopt(s[0], SOL_SOCKET, SO_PROTOCOL, &v, &l) == 0 && v == 0);
    NO(getsockopt(s[0], 6, 1, &v, &l), EOPNOTSUPP);
    struct timeval t = {0, 50000}, u;
    l = sizeof u;
    OK(setsockopt(s[0], SOL_SOCKET, SO_RCVTIMEO, &t, sizeof t) == 0 && setsockopt(s[0], SOL_SOCKET, SO_SNDTIMEO, &t, sizeof t) == 0);
    OK(getsockopt(s[0], SOL_SOCKET, SO_RCVTIMEO, &u, &l) == 0 && l == sizeof u && u.tv_sec == 0 && u.tv_usec >= 50000 && u.tv_usec < 70000);
    NO(read(s[0], got, 1), EAGAIN);
    int n = 0;
    while (n < 10000 && send(s[0], buf, 1000, 0) == 1000) n++;
    int e = errno;
    OK(e == EAGAIN && n > 0);
    close(s[0]), close(s[1]);
}

// A thread sees the folder its program goes to after the thread started.
static void *looks(void *at) {
    char c;
    return (void *)(long)(read(*(int *)at, &c, 1) == 1 && access("inside", F_OK) == 0 && chdir("..") == 0);
}

static void one_folder(void) {
    int p[2];
    pthread_t t;
    void *seen = 0;
    OK(pipe(p) == 0 && mkdir("room", 0755) == 0 && pthread_create(&t, 0, looks, p) == 0);
    OK(chdir("room") == 0 && close(file("inside", "", 0)) == 0 && write(p[1], "x", 1) == 1);
    OK(pthread_join(t, &seen) == 0 && seen && access("room/inside", F_OK) == 0);
    // One that may not be read
    OK(chmod("room", 0300) == 0 && access("room/inside", F_OK) == 0);
    NO(open("room", O_RDONLY | O_DIRECTORY), EACCES);
    unlink("room/inside"), rmdir("room"), close(p[0]), close(p[1]);
}

// `..` is the parent of where a name leads.
static void up_again(void) {
    struct stat a, b;
    OK(mkdir("deep", 0755) == 0 && mkdir("deep/er", 0755) == 0 && symlink("deep/er", "short") == 0);
    OK(stat("short/..", &a) == 0 && stat("deep", &b) == 0 && a.st_ino == b.st_ino);
    OK(stat("short/../../deep/er/../er", &a) == 0 && stat("deep/er", &b) == 0 && a.st_ino == b.st_ino);
    int f = file("deep/plain", "", 0);
    OK(access("short/../plain", F_OK) == 0);
    NO(stat("deep/plain/..", &a), ENOTDIR);
    NO(ioctl(f, 0x40049409, f), EOPNOTSUPP); // FICLONE
    close(f), unlink("deep/plain"), unlink("short"), rmdir("deep/er"), rmdir("deep");
}

// Unix sockets with names, and messages looked at before they are taken.
static int named(int type, struct sockaddr_un *a, const char *name) {
    int s = socket(AF_UNIX, type, 0);
    a->sun_family = AF_UNIX;
    snprintf(a->sun_path, sizeof a->sun_path, "%s", name);
    OK(bind(s, (void *)a, sizeof *a) == 0);
    return s;
}

static void unix_sockets(void) {
    struct sockaddr_un a, b, from;
    char cwd[60], one[80], two[80];
    OK(getcwd(cwd, sizeof cwd) != 0);
    snprintf(one, sizeof one, "%s/one", cwd), snprintf(two, sizeof two, "%s/two", cwd);
    int s = named(SOCK_DGRAM, &a, one), t = named(SOCK_DGRAM, &b, two);
    socklen_t len = sizeof from;
    OK(getsockname(s, (void *)&from, &len) == 0 && !strcmp(from.sun_path, one));
    NO(send(t, "x", 1, 0), ENOTCONN);
    OK(sendto(t, "hello", 5, 0, (void *)&a, sizeof a) == 5 && sendto(t, "", 0, 0, (void *)&a, sizeof a) == 0);
    len = sizeof from;
    OK(recvfrom(s, got, 9, MSG_PEEK, (void *)&from, &len) == 5 && !strcmp(from.sun_path, two));
    memset(&from, 0, sizeof from), len = sizeof from;
    OK(recvfrom(s, got, 2, MSG_TRUNC, (void *)&from, &len) == 5 && !memcmp(got, "he", 2) && !strcmp(from.sun_path, two));
    OK(recv(s, got, 9, 0) == 0);
    NO(recv(s, got, 9, MSG_DONTWAIT), EAGAIN);
    int u = socket(AF_UNIX, SOCK_DGRAM, 0), n = 0;
    OK(connect(u, (void *)&a, sizeof a) == 0 && send(u, "nobody", 6, 0) == 6);
    len = sizeof from;
    OK(recvfrom(s, got, 9, 0, (void *)&from, &len) == 6 && len == 0);
    // One connected hears only its peer.
    OK(connect(s, (void *)&b, sizeof b) == 0);
    NO(send(u, "x", 1, 0), EPERM);
    while (n < 1000 && send(s, buf, 1000, MSG_DONTWAIT) == 1000) n++;
    int full = errno;
    OK(full == EAGAIN && n > 1 && n < 1000);
    close(s);
    NO(send(u, "x", 1, 0), ECONNREFUSED);
    // (In arcane its name goes with it: ENOENT.)
    OK(connect(u, (void *)&a, sizeof a) == -1 && (errno == ECONNREFUSED || errno == ENOENT));
    close(file("plain", "", 0)), snprintf(b.sun_path, sizeof b.sun_path, "plain");
    NO(bind(u, (void *)&b, sizeof b), EADDRINUSE);
    unlink("plain");
    unlink(one), unlink(two), close(t), close(u);
    snprintf(b.sun_path, sizeof b.sun_path, "%s", two);
    NO(connect(s = socket(AF_UNIX, SOCK_DGRAM, 0), (void *)&b, sizeof b), ENOENT);
    // An abstract name of the system's choice
    OK(bind(s, (void *)&a, 2) == 0);
    len = sizeof from;
    OK(getsockname(s, (void *)&from, &len) == 0 && len == 8 && from.sun_path[0] == 0);
    close(s);
    // Records and streams, whose accepted end has the name of the listener
    int types[] = {SOCK_SEQPACKET, SOCK_STREAM};
    for (int i = 0; i < 2; i++) {
        int l = named(types[i], &a, one), p[2], c = socket(AF_UNIX, types[i], 0);
        OK(listen(l, 2) == 0 && connect(c, (void *)&a, sizeof a) == 0 && (s = accept(l, 0, 0)) >= 0);
        NO(connect(u = socket(AF_UNIX, types[!i], 0), (void *)&a, sizeof a), EPROTOTYPE);
        len = sizeof from;
        OK(getpeername(c, (void *)&from, &len) == 0 && !strcmp(from.sun_path, one));
        OK(send(c, "ab", 2, 0) == 2 && send(c, "cd", 2, 0) == 2);
        struct iovec v[2] = {{got, 1}, {got + 1, 9}};
        struct msghdr m = {.msg_iov = v, .msg_iovlen = 2};
        OK(recvmsg(s, &m, MSG_PEEK) == (i ? 4 : 2) && !memcmp(got, i ? "abcd" : "ab", i ? 4 : 2));
        OK(recv(s, got, 9, 0) == (i ? 4 : 2));
        if (i) {
            pid_t k = fork();
            if (k == 0) {
                for (int j = 0; j < 3; j++) send(c, "xyz", 3, 0), usleep(20000);
                _exit(0);
            }
            OK(recv(s, got, 9, MSG_WAITALL) == 9 && waitpid(k, 0, 0) == k);
            // A file looked at is there twice.
            OK(pipe(p) == 0);
            char ctl[CMSG_SPACE(4)] = {0};
            struct msghdr f = {.msg_iov = v, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl};
            struct cmsghdr *h = CMSG_FIRSTHDR(&f);
            h->cmsg_level = SOL_SOCKET, h->cmsg_type = SCM_RIGHTS, h->cmsg_len = CMSG_LEN(4);
            memcpy(CMSG_DATA(h), &p[1], 4);
            OK(sendmsg(c, &f, 0) == 1 && close(p[1]) == 0);
            for (int j = 0; j < 2; j++) {
                f.msg_controllen = sizeof ctl;
                int fd = -1;
                OK(recvmsg(s, &f, j ? 0 : MSG_PEEK) == 1 && (h = CMSG_FIRSTHDR(&f)));
                if (h) memcpy(&fd, CMSG_DATA(h), 4);
                OK(write(fd, "x", 1) == 1 && close(fd) == 0);
            }
            OK(read(p[0], got, 9) == 2 && read(p[0], got, 9) == 0 && close(p[0]) == 0);
        }
        close(l), close(c), close(s), close(u), unlink(one);
    }
    NO(sethostname("x", 1), EPERM);
}

int main(int argc, char **argv) {
    if (argc > 1) {
        printf("calls: run by its descriptor: %s\n", argv[1]);
        return 0;
    }
    char dir[] = "/tmp/calls.XXXXXX";
    int self = open(argv[0], O_RDONLY | O_CLOEXEC);
    if (!mkdtemp(dir) || chdir(dir)) return printf("calls: no folder (errno %d)\n", errno), 1;
    for (size_t i = 0; i < sizeof buf; i++) buf[i] = 'a' + i * 7 % 26 + (i >> 9) % 4;
    copies(), places(), names(), locks(), jobs(), memory(), packets(), up_again(), one_folder(), unix_sockets();
    unlink("a");
    chdir("/"), rmdir(dir);
    if (bad) return printf("calls: %d wrong\n", bad), 1;
    printf("calls: ok\n");
    fflush(stdout);
    char *args[] = {"calls", "yes", 0};
    syscall(SYS_execveat, self, "", args, environ, AT_EMPTY_PATH);
    return printf("calls: execveat failed (errno %d)\n", errno), 1;
}
