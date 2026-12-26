/* /dev/snd without alsa-lib: a stream mapped and polled, the volume and who
 * is told of it, and calls with nonsense in them. "snd play": only a tone of
 * 440 Hz for 1 s, through the mapped ring; "snd two": 660 Hz with it, from a
 * child; "snd busy": 440 Hz while three programs never rest, each period asked
 * of a chain of four processes as Firefox does, with 40 ms in the ring; "snd
 * listen": records until it is stopped, and tries every second whether another
 * stream of its may start, as none may while the screen is locked. Built
 * for i386 too (snd32), whose shapes are smaller. MIT. */
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(c, what) do { if (!(c)) { printf("snd: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

/* The kernel's shapes (sound/asound.h), as bytes with names for what is
 * used here. */
struct hw { uint32_t flags, masks[8][8]; struct { uint32_t min, max, flags; } iv[21]; uint32_t rest[22]; unsigned long fifo; };
struct sync {
    uint32_t flags;
    union { struct { int32_t state, pad1; unsigned long hw; long t[2]; int32_t susp; long a[2]; }; long pad2[64 / sizeof(long)]; };
    union { struct { unsigned long appl, avail_min; }; long pad3[64 / sizeof(long)]; };
};
struct xfer { long result; void *buf; unsigned long frames; };
struct value { uint32_t id[16], indirect; long v[128]; uint8_t rest[128]; };
#define SIZE(x86_64, i386) (sizeof(long) == 8 ? x86_64 : i386)
_Static_assert(sizeof(struct hw) == SIZE(608, 604) && sizeof(struct sync) == SIZE(136, 132) && sizeof(struct value) == SIZE(1224, 708), "sizes");

#define HW_REFINE _IOWR('A', 0x10, struct hw)
#define HW_PARAMS _IOWR('A', 0x11, struct hw)
#define HW_FREE _IO('A', 0x12)
#define STATUS _IOR('A', 0x20, char[SIZE(152, 108)])
#define SYNC _IOWR('A', 0x23, struct sync)
#define PREPARE _IO('A', 0x40)
#define START _IO('A', 0x42)
#define DROP _IO('A', 0x43)
#define DRAIN _IO('A', 0x44)
#define PAUSE _IOW('A', 0x45, int)
#define READI _IOR('A', 0x51, struct xfer)
#define WRITEI _IOW('A', 0x50, struct xfer)
#define ELEM_READ _IOWR('U', 0x12, struct value)
#define ELEM_WRITE _IOWR('U', 0x13, struct value)
#define SUBSCRIBE _IOWR('U', 0x16, int)

static uint32_t seed = 1;
static uint32_t rnd(void) { seed ^= seed << 13; seed ^= seed >> 17; return seed ^= seed << 5; }

static void any(struct hw *h) {
    memset(h, 0, sizeof *h);
    memset(h->masks, 255, sizeof h->masks);
    for (int i = 0; i < 21; i++) h->iv[i].max = -1;
}

/* A stream with a ring of 4 periods of `period` frames. */
static int stream_of(const char *dev, int mapped, int period) {
    struct hw h;
    int fd = open(dev, O_RDWR);
    if (fd < 0) return -1;
    any(&h);
    memset(h.masks[0], 0, 32);
    h.masks[0][0] = mapped ? 1 : 8;
    h.iv[5].min = h.iv[5].max = period;
    h.iv[7].min = h.iv[7].max = 4;
    if (ioctl(fd, HW_PARAMS, &h) || ioctl(fd, PREPARE)) return -1;
    return h.iv[9].min == 4 * period && h.iv[9].max == 4 * period ? fd : -1;
}

static int stream(int mapped, int period) { return stream_of("/dev/snd/pcmC0D0p", mapped, period); }

/* A tone without a table of sines: a parabola each half turn. */
static int16_t tone(int i, int hz) {
    int t = i * hz % 48000, half = t % 24000;
    int v = (int64_t)half * (24000 - half) * 12000 / 144000000;
    return t < 24000 ? v : -v;
}

static int play(int hz) {
    int fd = stream(1, 960), n = 0;
    CHECK(fd >= 0, "stream");
    int16_t *ring = mmap(0, 3840 * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(ring != MAP_FAILED, "mmap");
    struct pollfd p = { fd, POLLOUT, 0 };
    struct sync s = { .flags = 0, .avail_min = 960 };
    while (n < 48000) {
        CHECK(poll(&p, 1, 2000) == 1 && p.revents & POLLOUT, "poll");
        CHECK(!(p.revents & POLLERR), "it ran out");
        s.flags = 2 | 4;
        CHECK(!ioctl(fd, SYNC, &s), "sync");
        for (int room = s.hw + 3840 - n; room > 0 && n < 48000; room--, n++)
            ring[n % 3840 * 2] = ring[n % 3840 * 2 + 1] = tone(n, hz);
        s.flags = 0;
        s.appl = n;
        s.avail_min = 960;
        CHECK(!ioctl(fd, SYNC, &s), "sync");
        if (s.state == 2) CHECK(!ioctl(fd, START), "start");
    }
    CHECK(!ioctl(fd, DRAIN), "drain");
    s.flags = 2 | 4;
    CHECK(!ioctl(fd, SYNC, &s) && s.state == 1 && s.hw == 48000, "all of it played");
    printf("snd: mapped ok\n");
    return 0;
}

static int16_t period[480 * 2];

/* A process that makes the period it is asked for, behind `n` more that pass
 * it on. */
static pid_t chain(int n, int *ask, int *get) {
    int up[2], down[2], i, a, g;
    if (pipe(up) || pipe(down)) return -1;
    pid_t pid = fork();
    if (pid) {
        close(up[0]);
        close(down[1]);
        *ask = up[1];
        *get = down[0];
        return pid;
    }
    close(up[1]);
    close(down[0]);
    if (n && chain(n - 1, &a, &g) < 0) _exit(1);
    while (read(up[0], &i, 4) == 4) {
        if (n && (write(a, &i, 4) != 4 || read(g, period, sizeof period) != sizeof period)) break;
        if (!n) for (int k = 0; k < 480; k++) period[2 * k] = period[2 * k + 1] = tone(i + k, 440);
        if (write(down[1], period, sizeof period) != sizeof period) break;
    }
    _exit(0);
}

static int busy(void) {
    pid_t hogs[3];
    int ask, get, late = 0;
    for (int i = 0; i < 3; i++) if (!(hogs[i] = fork())) for (;;) __asm__ volatile("");
    CHECK(chain(3, &ask, &get) > 0, "chain");
    int fd = stream(0, 480);
    CHECK(fd >= 0, "stream");
    for (int i = 0; i < 96000; i += 480) {
        CHECK(write(ask, &i, 4) == 4 && read(get, period, sizeof period) == sizeof period, "the chain");
        struct xfer x = { 0, period, 480 };
        if (ioctl(fd, WRITEI, &x)) {
            CHECK(errno == EPIPE && !ioctl(fd, PREPARE) && !ioctl(fd, WRITEI, &x), "write");
            late++;
        }
    }
    CHECK(!ioctl(fd, DRAIN) || errno == EPIPE, "drain");
    for (int i = 0; i < 3; i++) kill(hogs[i], SIGKILL);
    printf("snd: busy: late %d times\n", late);
    return 0;
}

/* 10 ms of what the microphone hears. */
static int heard(int fd) {
    struct xfer x = { 0, period, 480 };
    return ioctl(fd, READI, &x) ? errno : 0;
}

static int listens(void) {
    const char *mic = "/dev/snd/pcmC0D0c";
    int fd = stream_of(mic, 0, 480), last = 0, e;
    CHECK(fd >= 0, "stream");
    /* Two that recorded, one stopped since and one paused, ask anew. */
    int stopped = stream_of(mic, 0, 480), paused = stream_of(mic, 0, 480);
    CHECK(stopped >= 0 && paused >= 0 && !heard(stopped) && !heard(paused), "two more hear");
    CHECK(!ioctl(paused, PAUSE, 1), "pause");
    for (int n = 1;; n++) {
        if ((e = heard(fd)) == EPIPE) {
            printf("snd: a break\n");
            CHECK(!ioctl(fd, PREPARE), "prepare");
        } else CHECK(!e, "the first one hears");
        if (n == 1) printf("snd: listening\n");
        if (n % 100) continue;
        int other = stream_of(mic, 0, 480);
        CHECK(other >= 0, "another stream");
        e = heard(other);
        close(other);
        CHECK(!ioctl(stopped, DROP) && !ioctl(stopped, PREPARE) && heard(stopped) == e, "one that was stopped, as another");
        if (e == EACCES) CHECK(ioctl(paused, PAUSE, 0) && (errno == EACCES || errno == EBADFD), "a paused one goes on");
        CHECK(!e || e == EACCES, "another one hears or may not");
        if (e != last) printf("snd: another one %s\n", e ? "may not" : "may again");
        else if (e) printf("snd: the first goes on\n");
        last = e;
    }
}

static int volume(void) {
    int c = open("/dev/snd/controlC0", O_RDWR), d = open("/dev/snd/controlC0", O_RDWR | O_NONBLOCK), on = 1;
    char e[200];
    struct value v = { .id = { 1 } };
    CHECK(c >= 0 && d >= 0, "control");
    CHECK(read(d, e, 200) == -1 && errno == EBADFD, "events not asked for");
    CHECK(!ioctl(d, SUBSCRIBE, &on), "subscribe");
    CHECK(read(d, e, 200) == -1 && errno == EAGAIN, "no event yet");
    CHECK(!ioctl(c, ELEM_READ, &v), "read the volume");
    long was = v.v[0];
    v.v[0] = 101;
    CHECK(ioctl(c, ELEM_WRITE, &v) == -1 && errno == EINVAL, "too loud");
    v.v[0] = 37;
    CHECK(ioctl(c, ELEM_WRITE, &v) == 1, "write the volume");
    struct pollfd p = { d, POLLIN, 0 };
    CHECK(poll(&p, 1, 1000) == 1 && read(d, e, 200) == 72, "told of the volume");
    CHECK(!ioctl(d, ELEM_READ, &v) && v.v[0] == 37, "the new volume");
    v.v[0] = was;
    CHECK(ioctl(c, ELEM_WRITE, &v) == 1, "the volume back");
    v.id[0] = 2;
    CHECK(ioctl(c, ELEM_READ, &v) == -1 && errno == ENOENT, "a control that is not");
    printf("snd: volume ok\n");
    return 0;
}

static int hostile(void) {
    int fds[9], n = 0;
    while (n < 9 && (fds[n] = open("/dev/snd/pcmC0D0p", O_RDWR | O_NONBLOCK)) >= 0) n++;
    CHECK(n == 8 && errno == EBUSY, "eight streams");
    while (n) close(fds[--n]);

    /* Every call, with places that are not the program's. */
    /* What is played stays zeros: a noise would be one sound too many. */
    static char page[8192], silence[8192];
    int fd = stream(1, 960), c = open("/dev/snd/controlC0", O_RDWR);
    CHECK(fd >= 0, "stream");
    unsigned long places[] = { 0, 1, (unsigned long)0xffff800000000000, -256, (unsigned long)0x7fffffffff00, 1 << 20 };
    static const int sizes[] = { 0, 4, 8, 12, 16, 24, 64, 72, 80, 104, 108, 128, 132, 136, 152, 272, 288, 376, 604, 608, 708, 1224 };
    for (int k = 0; k < 2; k++)
        for (int nr = 0; nr < 256; nr++)
            for (unsigned s = 0; s < sizeof sizes / 4; s++)
                for (int dir = 0; dir < 4; dir++)
                    for (int i = 0; i < 6; i++) {
                        int r = ioctl(k ? c : fd, _IOC(dir, k ? 'U' : 'A', nr, sizes[s]), places[i]);
                        CHECK(r <= 0 || (r == -1 && errno), "a call gave something");
                    }
    close(fd);

    /* Shapes made of noise: refused, or possible. */
    CHECK((fd = open("/dev/snd/pcmC0D0p", O_RDWR | O_NONBLOCK)) >= 0, "open");
    int fits = 0;
    for (int i = 0; i < 20000; i++) {
        struct hw h;
        any(&h);
        for (int k = rnd() % 4 + 1; k--;) {
            int at = rnd() % 11;
            uint32_t a = rnd() >> rnd() % 32, b = rnd() >> rnd() % 32;
            h.iv[at].min = rnd() % 8 ? a < b ? a : b : a;
            h.iv[at].max = rnd() % 8 ? a < b ? b : a : b;
            h.iv[at].flags = rnd() % 4 ? 0 : rnd() % 16;
        }
        int r = ioctl(fd, i % 16 ? HW_REFINE : HW_PARAMS, &h);
        CHECK(r == 0 || errno == EINVAL, "a shape of noise");
        if (!r) {
            fits++;
            CHECK(h.iv[9].max <= 32768 && h.iv[5].min >= 480 && h.iv[5].min <= h.iv[9].max / 2, "a shape that cannot be");
        }
    }
    CHECK(fits > 100, "shapes that fit");
    close(fd);

    /* A program that says it is anywhere, while it plays. */
    CHECK((fd = stream(1, 960)) >= 0, "stream");
    char *ring = mmap(0, 3840 * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(ring != MAP_FAILED, "mmap");
    CHECK(mmap(0, 1 << 20, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 1 << 20) == MAP_FAILED, "mmap past the ring");
    CHECK(mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0x80000000) == MAP_FAILED, "mmap of the status");
    for (int i = 0; i < 20000; i++) {
        struct sync s = { .flags = rnd() % 8, .appl = (uint64_t)rnd() << rnd() % 33, .avail_min = (uint64_t)rnd() << rnd() % 33 };
        ioctl(fd, SYNC, &s);
        ioctl(fd, _IOC(rnd() % 4, 'A', 0x40 + rnd() % 10, rnd() % 2 * 8), page);
        ioctl(fd, STATUS, page);
        struct xfer x = { 0, rnd() % 2 ? silence : (void *)(uintptr_t)(rnd() % 4096), rnd() % 2 ? rnd() % 2048 : (uint64_t)rnd() << 32 };
        fcntl(fd, F_SETFL, O_NONBLOCK);
        CHECK(ioctl(fd, WRITEI, &x) == 0 || errno, "write");
    }
    /* The ring stays while it is mapped, whatever became of the stream. */
    ioctl(fd, DROP);
    ioctl(fd, HW_FREE);
    close(fd);
    memset(ring, 1, 3840 * 4);
    munmap(ring, 3840 * 4);

    /* A stream shared with a child, that ends in the middle of a sound. */
    CHECK((fd = stream(0, 960)) >= 0, "stream");
    pid_t pid = fork();
    if (!pid) {
        struct xfer x = { 0, silence, 2048 };
        ioctl(fd, WRITEI, &x);
        abort();
    }
    CHECK(waitpid(pid, 0, 0) == pid, "wait");
    struct xfer x = { 0, silence, 2048 };
    CHECK(!ioctl(fd, PREPARE) || errno == EBUSY, "prepare");
    CHECK(!ioctl(fd, WRITEI, &x) || errno == EPIPE, "write after a child");
    printf("snd: hostile ok\n");
    return 0;
}

int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IOLBF, 0);
    if (argc > 1 && !strcmp(argv[1], "busy")) return busy();
    if (argc > 1 && !strcmp(argv[1], "listen")) return listens();
    if (argc > 1) return play(!strcmp(argv[1], "two") && !fork() ? 660 : 440);
    return volume() || hostile();
}
