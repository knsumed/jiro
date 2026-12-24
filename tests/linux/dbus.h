/* D-Bus by hand, for the test programs: a message out of `body`, and the
 * next one in `got`. MIT. */
#include <stdint.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static int bus;
static uint32_t serial;
static char body[4096], got[65536];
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

/* The file the next call takes along (-1: none). */
static int sent = -1;
/* Bytes of its body that the caller writes itself, after it. */
static uint32_t more;

/* Calls a method with `body` of type `sig`. */
static void call(const char *to, const char *path, const char *iface, const char *name, const char *sig) {
    char m[8192] = { 'l', 1, 0, 1 };
    int n = 4;
    u32(m, &n, nbody + more);
    u32(m, &n, ++serial);
    n += 4;
    field(m, &n, 1, 'o', path);
    field(m, &n, 6, 's', to);
    field(m, &n, 2, 's', iface);
    field(m, &n, 3, 's', name);
    if (*sig) field(m, &n, 8, 'g', sig);
    if (sent >= 0) {
        align(m, &n, 8);
        memcpy(m + n, "\x09\x01u\0\x01\0\0\0", 8);
        n += 8;
    }
    uint32_t len = n - 16;
    memcpy(m + 12, &len, 4);
    align(m, &n, 8);
    memcpy(m + n, body, nbody);
    struct iovec iov = { m, n + nbody };
    char c[CMSG_SPACE(sizeof(int))] = { 0 };
    struct msghdr h = { .msg_iov = &iov, .msg_iovlen = 1 };
    if (sent >= 0) {
        h.msg_control = c;
        h.msg_controllen = sizeof c;
        struct cmsghdr *cm = CMSG_FIRSTHDR(&h);
        cm->cmsg_level = SOL_SOCKET;
        cm->cmsg_type = SCM_RIGHTS;
        cm->cmsg_len = CMSG_LEN(sizeof(int));
        memcpy(CMSG_DATA(cm), &sent, sizeof(int));
        sent = -1;
    }
    sendmsg(bus, &h, 0);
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
