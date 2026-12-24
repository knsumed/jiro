#define _GNU_SOURCE
/* An application kept apart, as `flat` runs it: what it sees, what it must
 * not, and the portal on its message bus (settings, and a file the user
 * chooses). It speaks D-Bus by hand. MIT. */
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <time.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("portal: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

static int bus;
static uint32_t serial;
static char body[1024], got[65536];
static int nbody;

static void align(char *b, int *n, int to) { while (*n % to) b[(*n)++] = 0; }
static void u32(char *b, int *n, uint32_t v) { align(b, n, 4); memcpy(b + *n, &v, 4); *n += 4; }
static void str(char *b, int *n, const char *s) { u32(b, n, strlen(s)); strcpy(b + *n, s); *n += strlen(s) + 1; }

static void field(char *b, int *n, int code, char type, const char *s) {
    align(b, n, 8);
    b[(*n)++] = code;
    b[(*n)++] = 1;
    b[(*n)++] = type;
    b[(*n)++] = 0;
    if (type == 'g') { b[(*n)++] = strlen(s); strcpy(b + *n, s); *n += strlen(s) + 1; }
    else str(b, n, s);
}

/* Calls a method with `body` of type `sig`. */
static void call(const char *to, const char *path, const char *iface, const char *name, const char *sig) {
    char m[2048] = { 'l', 1, 0, 1 };
    int n = 4;
    u32(m, &n, nbody);
    u32(m, &n, ++serial);
    n += 4;
    field(m, &n, 1, 'o', path);
    field(m, &n, 6, 's', to);
    field(m, &n, 2, 's', iface);
    field(m, &n, 3, 's', name);
    if (*sig) field(m, &n, 8, 'g', sig);
    uint32_t len = n - 16;
    memcpy(m + 12, &len, 4);
    align(m, &n, 8);
    memcpy(m + n, body, nbody);
    write(bus, m, n + nbody);
    nbody = 0;
}

static int all(char *b, int n) {
    for (int k, at = 0; at < n; at += k) if ((k = read(bus, b + at, n - at)) <= 0) return 0;
    return 1;
}

/* The next message into `got`: its body (its size in *n), its kind in *kind. */
static char *message(int *kind, int *n) {
    uint32_t len, fields;
    if (!all(got, 16)) return 0;
    memcpy(&len, got + 4, 4);
    memcpy(&fields, got + 12, 4);
    int head = (16 + fields + 7) & ~7;
    if (head + len > sizeof got || !all(got + 16, head + len - 16)) return 0;
    *kind = got[1];
    *n = len;
    return got + head;
}

/* The answer to the last call. */
static char *answer(int *kind, int *n) {
    char *b;
    do b = message(kind, n); while (b && *kind == 4);
    return b;
}

static volatile int interrupted;
static void on_int(int s) { (void)s; interrupted = 1; }

int main(int argc, char **argv) {
    struct stat st;
    int kind, n;
    CHECK(argc >= 2, "arguments");
    CHECK(stat("/app/bin/portal", &st) == 0 && stat("/usr/lib/small", &st) == 0, "its own files");
    CHECK(getenv("FLATPAK_ID") && stat("/.flatpak-info", &st) == 0, "it knows where it is");
    CHECK(open("/app/bin/portal", O_WRONLY) == -1 && open("/usr/new", O_WRONLY | O_CREAT, 0644) == -1, "those do not change");
    const char *no[] = { "/arcane/home/secret.txt", "/arcane/system", "/arcane/flat", "/arcane/linux", "../../../home/secret.txt",
                         "/proc/self/root/arcane/home/secret.txt", "/app/../../../../home/secret.txt" };
    for (unsigned i = 0; i < sizeof no / sizeof *no; i++) CHECK(stat(no[i], &st) == -1, no[i]);
    CHECK(symlink("/arcane/home/secret.txt", "/tmp/l") == 0 || errno == EEXIST, "symlink");
    CHECK(open("/tmp/l", O_RDONLY) == -1, "a link out");
    CHECK(link("/app/bin/portal", "/tmp/hard") == -1, "a second name for a file it only sees");
    CHECK(socket(AF_INET, SOCK_STREAM, 0) == -1 && errno == EACCES, "the network");
    /* flat, which started it, and its windows are not its to stop. */
    CHECK(kill(getppid(), SIGTERM) == -1 && errno == EPERM, "stop flat");
    kill(-1, SIGTERM);
    CHECK(kill(getppid(), 0) == -1 && errno == EPERM, "flat goes on");
    /* It sees no other process, by name or listed. */
    char other[32];
    snprintf(other, sizeof other, "/proc/%d", getppid());
    CHECK(stat(other, &st) == -1 && errno == ENOENT && stat("/proc/1/stat", &st) == -1 && stat("/proc/self/stat", &st) == 0, "others in /proc");
    DIR *d = opendir("/proc");
    int seen = 0;
    for (struct dirent *e; (e = readdir(d)); ) if (atoi(e->d_name)) seen += atoi(e->d_name) == getpid() ? 1 : 100;
    closedir(d);
    CHECK(seen == 1, "only itself in /proc");
    CHECK(stat("/sys/class/net/eth0", &st) == -1 && opendir("/sys/block") && stat("/sys/block/ata0", &st) == -1, "the PC's disks and network");
    /* Names in /dev/shm: some, not all there are. */
    int names = 0;
    for (; names < 64; names++) {
        snprintf(other, sizeof other, "/dev/shm/%d", names);
        if ((n = open(other, O_RDWR | O_CREAT, 0600)) < 0) break;
        close(n);
    }
    CHECK(names == 16 && errno == ENOSPC, "its share of /dev/shm");
    while (names--) snprintf(other, sizeof other, "/dev/shm/%d", names), unlink(other);
    /* The file named on the line. */
    char b[64] = { 0 };
    int f = open(argv[1], O_RDWR);
    CHECK(f >= 0 && read(f, b, 60) == 6 && !strcmp(b, "given\n"), "the file given");
    CHECK(write(f, "back\n", 5) == 5 && close(f) == 0, "write it");
    /* Saved as many programs do: a new file beside it takes its place. */
    char new[300];
    snprintf(new, sizeof new, "%s.new", argv[1]);
    f = open(new, O_WRONLY | O_CREAT | O_EXCL, 0644);
    CHECK(f >= 0 && write(f, "saved beside\n", 13) == 13 && close(f) == 0 && rename(new, argv[1]) == 0, "save beside it");
    CHECK(realpath(argv[1], new) && !strcmp(new, argv[1]), "its whole path");
    printf("portal: apart\n");
    if (argc > 2 && !strcmp(argv[2], "wait")) {
        signal(SIGINT, on_int);
        for (int i = 0; i < 100 && !interrupted; i++) nanosleep(&(struct timespec){ 0, 100000000 }, 0);
        printf("portal: %s\n", interrupted ? "caught ctrl+c" : "no ctrl+c");
        return 0;
    }

    struct sockaddr_un a = { .sun_family = AF_UNIX, .sun_path = "/run/user/1000/bus" };
    bus = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(connect(bus, (void *)&a, sizeof a) == 0, "connect to the bus");
    CHECK(write(bus, "\0AUTH EXTERNAL 31303030\r\n", 25) == 25 && read(bus, b, 60) == 37 && !memcmp(b, "OK ", 3), "auth");
    CHECK(write(bus, "BEGIN\r\n", 7) == 7, "begin");
    call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", "");
    char *r = answer(&kind, &n);
    CHECK(r && kind == 2 && r[4] == ':', "hello");

    const char *desk = "org.freedesktop.portal.Desktop", *path = "/org/freedesktop/portal/desktop";
    str(body, &nbody, "org.freedesktop.appearance");
    str(body, &nbody, "color-scheme");
    call(desk, path, "org.freedesktop.portal.Settings", "ReadOne", "ss");
    r = answer(&kind, &n);
    CHECK(r && kind == 2 && n == 8 && !strcmp(r + 1, "u") && r[4] == 1, "dark");

    call("org.example.Nobody", "/", "a.b", "C", "");
    r = answer(&kind, &n);
    CHECK(r && kind == 3, "nobody there");

    if (argc > 2) {
        /* One it takes back: its window goes. */
        str(body, &nbody, "");
        str(body, &nbody, "Never mind");
        u32(body, &nbody, 0);
        align(body, &nbody, 8);
        call(desk, path, "org.freedesktop.portal.FileChooser", "OpenFile", "ssa{sv}");
        r = answer(&kind, &n);
        CHECK(r && kind == 2 && strstr(r + 4, "/request/"), "a request");
        char request[200];
        strcpy(request, r + 4);
        call(desk, request, "org.freedesktop.portal.Request", "Close", "");
        r = answer(&kind, &n);
        CHECK(r && kind == 2, "close it");
        str(body, &nbody, "");
        str(body, &nbody, "http://10.0.2.2:1/");
        u32(body, &nbody, 0);
        align(body, &nbody, 8);
        call(desk, path, "org.freedesktop.portal.OpenURI", "OpenURI", "ssa{sv}");
        while ((r = message(&kind, &n)) && !(kind == 4 && memmem(got, r - got, "Response", 8)));
        printf("portal: link %d\n", r ? r[0] : -1);
        return 0;
    }
    for (int save = 0; save < 2; save++) {
        str(body, &nbody, "");
        str(body, &nbody, save ? "Save it" : "Open one");
        u32(body, &nbody, 0);
        align(body, &nbody, 8);
        printf("portal: asking\n");
        call(desk, path, "org.freedesktop.portal.FileChooser", save ? "SaveFile" : "OpenFile", "ssa{sv}");
        r = answer(&kind, &n);
        CHECK(r && kind == 2 && strstr(r + 4, "/request/"), "a request");
        while ((r = message(&kind, &n)) && !(kind == 4 && memmem(got, r - got, "Response", 8)));
        CHECK(r && r[0] == 0, "chosen");
        char *uri = memmem(r, n, "file://", 7);
        CHECK(uri, "a file");
        printf("portal: chosen %s\n", uri);
        f = open(uri + 7, save ? O_WRONLY | O_CREAT : O_RDONLY, 0644);
        memset(b, 0, sizeof b);
        CHECK(f >= 0, "open it");
        if (save) CHECK(write(f, "saved apart\n", 12) == 12, "write it");
        else CHECK(read(f, b, 60) > 0, "read it");
        printf("portal: read %s\n", b);
        close(f);
    }
    /* The other files stay out of sight. */
    CHECK(stat("/arcane/home/other.txt", &st) == -1 && stat("/arcane/system", &st) == -1, "nothing more");
    printf("portal: ok\n");
    /* What it leaves behind keeps its bus. */
    fflush(stdout);
    if (fork()) return 0;
    sleep(1);
    call("org.freedesktop.DBus", "/", "org.freedesktop.DBus.Peer", "Ping", "");
    r = answer(&kind, &n);
    printf("portal: left behind %d\n", r ? kind : -1);
    return 0;
}
