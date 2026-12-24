#define _GNU_SOURCE
/* What a program asks of the desktop on its message bus: notifications (the
 * two ways), the screen kept on, a file for the trash, a secret, a picture of
 * the screen, files to choose. `desktop notify`, `flood` and `ask` run as any
 * program; the rest kept apart, by flat. It speaks D-Bus by hand. MIT. */
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/un.h>
#include "dbus.h"

#define CHECK(c, what) do { if (!(c)) { printf("desktop: failed: %s (errno %d)\n", what, errno); return 1; } } while (0)

static const char *desk = "org.freedesktop.portal.Desktop", *path = "/org/freedesktop/portal/desktop";
static char *r;
static int kind, n;

static void u8(int v) { body[nbody++] = v; }
static void sig(const char *s) { u8(strlen(s)); strcpy(body + nbody, s); nbody += strlen(s) + 1; }

/* An array (its elements aligned to `to`): what starts it, and its end. */
static int start(int to) { u32(body, &nbody, 0); int at = nbody; align(body, &nbody, to); return at; }
static void end(int at, int to) { uint32_t len = nbody - ((at + to - 1) / to * to); memcpy(body + at - 4, &len, 4); }

/* An entry of an a{sv}, up to its value. */
static void entry(const char *key, const char *type) { align(body, &nbody, 8); str(body, &nbody, key); sig(type); }
static void text(const char *key, const char *s) { entry(key, "s"); str(body, &nbody, s); }

static void portal(const char *iface, const char *name, const char *types) {
    char full[100];
    snprintf(full, sizeof full, "org.freedesktop.portal.%s", iface);
    call(desk, path, full, name, types);
}

/* Waits for the signal `name`: its body. */
static char *hear(const char *name) {
    for (;;) {
        char *b = message(&kind, &n);
        if (!b || (kind == 4 && memmem(got, b - got, name, strlen(name)))) return b;
    }
}

static void notify(const char *title, int buttons) {
    str(body, &nbody, "tester");
    u32(body, &nbody, 0);
    str(body, &nbody, "");
    str(body, &nbody, title);
    str(body, &nbody, "one line\nand another, \xe2\x82\xac\x1b[31m");
    int a = start(4);
    if (buttons) for (int i = 0; i < 4; i++) str(body, &nbody, (const char *[]){ "yes", "Yes", "no", "No" }[i]);
    end(a, 4);
    a = start(8);
    end(a, 8);
    u32(body, &nbody, buttons ? 0 : -1);
    call("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Notify", "susssasa{sv}i");
    r = answer(&kind, &n);
}

/* A file the bus is given; its number in the body is 0. */
static void give(int fd) { sent = fd; u32(body, &nbody, 0); }

static int join(void) {
    const char *at = getenv("DBUS_SESSION_BUS_ADDRESS");
    CHECK(at && !strncmp(at, "unix:path=", 10), "the bus's address");
    struct sockaddr_un a = { .sun_family = AF_UNIX };
    strncpy(a.sun_path, at + 10, sizeof a.sun_path - 1);
    bus = socket(AF_UNIX, SOCK_STREAM, 0);
    CHECK(connect(bus, (void *)&a, sizeof a) == 0, "connect to the bus");
    return 0;
}

/* Bad ones, and questions, of a program that is not kept apart. */
static int ask(void) {
    static char zeros[4096];
    more = 256 * sizeof zeros;
    u32(body, &nbody, more);
    call("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Notify", "ay");
    for (int i = 0; i < 256; i++)
        for (int k, at = 0; at < 4096; at += k) CHECK((k = write(bus, zeros + at, 4096 - at)) > 0, "write a long message");
    more = 0;
    CHECK((r = answer(&kind, &n)) && kind == 3, "a message too long is refused");
    notify("after a long one", 0);
    CHECK(r && kind == 2, "and the next one is not");
    /* Its own end of the connection goes along, and nobody told of it. */
    int first = bus;
    for (int i = 0; i < 20; i++) {
        if (join()) return 1;
        sent = bus;
        call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", "");
        CHECK(read(bus, zeros, 1) == 0, "its connection is over");
        close(bus);
    }
    bus = first;
    printf("desktop: bad ones ended\n");
    for (int i = 0; i < 2; i++) {
        fflush(stdout);
        str(body, &nbody, "");
        str(body, &nbody, "Pick");
        end(start(8), 8);
        portal("FileChooser", "OpenFile", "ssa{sv}");
        CHECK((r = hear("Response")) && r[0] == 1, "refused by the user");
        printf("desktop: no %d\n", i + 1);
    }
    return 0;
}

int main(int argc, char **argv) {
    char b[100] = { 0 };
    const char *what = argc > 1 ? argv[1] : "";
    if (join()) return 1;
    CHECK(write(bus, "\0AUTH EXTERNAL 31303030\r\n", 25) == 25 && all(b, 37) && !memcmp(b, "OK ", 3), "auth");
    CHECK(write(bus, "NEGOTIATE_UNIX_FD\r\n", 19) == 19 && all(b, 15) && !memcmp(b, "AGREE_UNIX_FD\r\n", 15), "files");
    CHECK(write(bus, "BEGIN\r\n", 7) == 7, "begin");
    call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", "");
    CHECK((r = answer(&kind, &n)) && kind == 2 && r[4] == ':', "hello");

    if (!strcmp(what, "ask")) return ask();
    if (!strcmp(what, "flood")) {
        int shown = 0;
        for (int i = 0; i < 60; i++) {
            notify("again", 0);
            CHECK(r, "an answer");
            shown += kind == 2;
        }
        printf("desktop: flood %s\n", shown >= 8 && shown < 30 ? "held back" : "not held back");
        return 0;
    }
    if (!strcmp(what, "notify")) {
        notify("A question", 1);
        CHECK(r && kind == 2, "notify");
        uint32_t id = *(uint32_t *)r;
        printf("desktop: asked\n");
        fflush(stdout);
        CHECK((r = hear("ActionInvoked")) && *(uint32_t *)r == id, "pressed");
        printf("desktop: pressed %s\n", r + 8);
        CHECK((r = hear("NotificationClosed")) && *(uint32_t *)r == id, "closed");
        printf("desktop: closed %u\n", *(uint32_t *)(r + 4));
        return 0;
    }

    /* The portal: kept apart from here on. */
    CHECK(getenv("FLATPAK_ID"), "kept apart");
    str(body, &nbody, "tag");
    int v = start(8);
    text("title", "From the portal");
    text("default-action", "app.go");
    end(v, 8);
    portal("Notification", "AddNotification", "sa{sv}");
    CHECK((r = answer(&kind, &n)) && kind == 2, "a notification");
    printf("desktop: shown\n");
    fflush(stdout);
    CHECK((r = hear("ActionInvoked")) && !strcmp(r + 4, "tag") && !strcmp(r + 12, "app.go"), "its action");
    printf("desktop: action\n");

    str(body, &nbody, "");
    u32(body, &nbody, 8);
    end(start(8), 8);
    portal("Inhibit", "Inhibit", "sua{sv}");
    CHECK((r = hear("Response")) && r[0] == 0, "the screen kept on");

    int f = open("/arcane/home/documents/old.txt", O_RDONLY);
    CHECK(f >= 0, "a file for the trash");
    give(f);
    portal("Trash", "TrashFile", "h");
    CHECK((r = answer(&kind, &n)) && kind == 2 && r[0] == 1, "the trash");
    CHECK(access("/arcane/home/documents/old.txt", F_OK) == -1, "it is gone");
    f = open("/app/bin/desktop", O_RDONLY);
    give(f);
    portal("Trash", "TrashFile", "h");
    CHECK((r = answer(&kind, &n)) && kind == 2 && r[0] == 0, "not what it only sees");

    char secret[2][65] = { 0 };
    for (int i = 0; i < 2; i++) {
        int p[2];
        CHECK(pipe(p) == 0, "pipe");
        give(p[1]);
        end(start(8), 8);
        portal("Secret", "RetrieveSecret", "ha{sv}");
        close(p[1]);
        CHECK((r = hear("Response")) && r[0] == 0, "a secret");
        CHECK(read(p[0], secret[i], 65) == 64 && read(p[0], b, 1) == 0, "all of it");
        close(p[0]);
    }
    CHECK(!memcmp(secret[0], secret[1], 64), "the same again");
    int zeros = 0;
    for (int i = 0; i < 64; i++) zeros += !secret[0][i];
    CHECK(zeros < 10, "not zeros");

    str(body, &nbody, "");
    end(start(8), 8);
    portal("Email", "ComposeEmail", "sa{sv}");
    CHECK((r = hear("Response")) && r[0] == 2, "no mail");
    printf("desktop: portal\n");
    fflush(stdout);

    str(body, &nbody, "");
    end(start(8), 8);
    portal("Screenshot", "Screenshot", "sa{sv}");
    CHECK((r = hear("Response")) && r[0] == 0, "a picture");
    char *uri = memmem(r, n, "file://", 7);
    CHECK(uri && (f = open(uri + 7, O_RDONLY)) >= 0 && read(f, b, 2) == 2 && !memcmp(b, "\x89P", 2), "it can read it");
    printf("desktop: picture\n");
    fflush(stdout);

    /* Two files, of one kind. */
    str(body, &nbody, "");
    str(body, &nbody, "Pick two");
    v = start(8);
    entry("multiple", "b");
    u32(body, &nbody, 1);
    entry("filters", "a(sa(us))");
    int list = start(8);
    str(body, &nbody, "Text");
    int some = start(8);
    u32(body, &nbody, 0);
    str(body, &nbody, "*.[tT][xX][tT]");
    end(some, 8);
    end(list, 8);
    end(v, 8);
    portal("FileChooser", "OpenFile", "ssa{sv}");
    CHECK((r = hear("Response")) && r[0] == 0, "files");
    int files = 0;
    for (char *u = r; (u = memmem(u, r + n - u, "file://", 7)); u += 7) {
        printf("desktop: file %s\n", u);
        files += access(u + 7, R_OK) == 0;
    }
    CHECK(files == 2, "two of them");

    /* One opened in arcane's own program. */
    f = open("/arcane/home/documents/given.txt", O_RDONLY);
    CHECK(f >= 0, "a file to open");
    str(body, &nbody, "");
    give(f);
    end(start(8), 8);
    portal("OpenURI", "OpenFile", "sha{sv}");
    CHECK((r = hear("Response")) && r[0] == 0, "opened");
    printf("desktop: ok\n");
    return 0;
}
