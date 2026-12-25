// IPv6 for Linux programs, and servers over both.
//
//   inet6 local            the socket API inside this machine: ::1, sockets
//                          for both (IPV6_V6ONLY), addresses, errors
//   inet6 net              against tests/net/six.py: names, a small link on
//                          the way, then that network calls: TCP and UDP
//   inet6 serve PORT N     a web server on [::]:PORT for N requests, and
//                          UDP there comes back
//   inet6 wall             tries to open the firewall by its file
//
// Prints "inet6: ... ok" or the first thing wrong.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static void fail(const char *what) {
    printf("inet6: %s failed (errno %d)\n", what, errno);
    exit(1);
}

typedef struct sockaddr_in6 in6;

static in6 six(const char *ip, int port) {
    in6 a = {.sin6_family = AF_INET6, .sin6_port = htons(port)};
    if (inet_pton(AF_INET6, ip, &a.sin6_addr) != 1) fail("inet_pton");
    return a;
}

static struct sockaddr_in four(const char *ip, int port) {
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port)};
    inet_pton(AF_INET, ip, &a.sin_addr);
    return a;
}

static const char *text(const in6 *a) {
    static char b[64];
    return inet_ntop(AF_INET6, &a->sin6_addr, b, sizeof b);
}

static int is(const in6 *a, const char *ip) {
    return a->sin6_family == AF_INET6 && !strcmp(text(a), ip);
}

static int sock6(int type, int only) {
    int s = socket(AF_INET6, type | SOCK_CLOEXEC, 0);
    if (s < 0) fail("socket(AF_INET6)");
    if (only && setsockopt(s, IPPROTO_IPV6, IPV6_V6ONLY, &only, sizeof only)) fail("IPV6_V6ONLY");
    return s;
}

static int port_of(int s) {
    in6 a;
    socklen_t len = sizeof a;
    if (getsockname(s, (void *)&a, &len)) fail("getsockname");
    return ntohs(a.sin6_port);
}

// A client's connection to a server here, from PEER as the server sees it.
static void meet(int l, int family, const void *to, socklen_t len, const char *peer) {
    int c = socket(family, SOCK_STREAM, 0);
    if (connect(c, to, len)) fail(peer);
    in6 a, own, far;
    socklen_t n = sizeof a, m = sizeof own;
    memset(&a, 0xff, sizeof a);
    int s = accept(l, (void *)&a, &n);
    if (s < 0 || n != sizeof a || !is(&a, peer) || a.sin6_flowinfo || a.sin6_scope_id) fail("accept's address");
    if (getsockname(s, (void *)&own, &m) || m != sizeof own || !is(&own, peer)) fail("the server's own address");
    m = sizeof far;
    if (getpeername(s, (void *)&far, &m) || memcmp(&far, &a, sizeof far)) fail("getpeername");
    char b[8];
    if (write(c, "hello", 5) != 5 || read(s, b, 8) != 5 || write(s, "yes", 3) != 3 || read(c, b, 8) != 3) fail("bytes both ways");
    close(c);
    if (read(s, b, 8) != 0) fail("the end");
    close(s);
}

static void local(void) {
    // Options.
    int v, l = sock6(SOCK_STREAM, 0);
    socklen_t len = sizeof v;
    if (getsockopt(l, SOL_SOCKET, SO_DOMAIN, &v, &len) || v != AF_INET6) fail("SO_DOMAIN");
    if (getsockopt(l, IPPROTO_IPV6, IPV6_V6ONLY, &v, &len) || v) fail("IPV6_V6ONLY is off at first");
    int f = socket(AF_INET, SOCK_STREAM, 0);
    if (!setsockopt(f, IPPROTO_IPV6, IPV6_V6ONLY, &v, sizeof v)) fail("IPV6_V6ONLY is not for IPv4");
    in6 any = six("::", 0), a;
    len = sizeof a;
    if (getsockname(l, (void *)&a, &len) || len != 28 || !is(&a, "::") || a.sin6_port) fail("the address of a new socket");

    // SO_KEEPALIVE's times.
    if (getsockopt(l, IPPROTO_TCP, TCP_KEEPIDLE, &v, &len) || v != 7200) fail("TCP_KEEPIDLE is two hours at first");
    v = 128;
    if (!setsockopt(l, IPPROTO_TCP, TCP_KEEPCNT, &v, sizeof v) || errno != EINVAL) fail("TCP_KEEPCNT of 128");
    v = 5;
    if (setsockopt(l, IPPROTO_TCP, TCP_KEEPCNT, &v, sizeof v)) fail("TCP_KEEPCNT");
    if (getsockopt(l, IPPROTO_TCP, TCP_KEEPCNT, &v, &len) || v != 5) fail("TCP_KEEPCNT of 5");

    // Addresses: too short, of the other family, not ours.
    struct sockaddr_in f4 = four("127.0.0.1", 0);
    if (!bind(l, (void *)&any, 23) || errno != EINVAL) fail("a short sockaddr_in6");
    if (!bind(l, (void *)&f4, sizeof f4) || errno != EINVAL) fail("bind to an IPv4 address, too short");
    a = six("::", 0), a.sin6_family = AF_INET;
    if (!bind(l, (void *)&a, sizeof a) || errno != EAFNOSUPPORT) fail("bind to an IPv4 address");
    if (!bind(f, (void *)&any, sizeof any) || errno != EAFNOSUPPORT) fail("an IPv6 address for an IPv4 socket");
    a = six("2001:db8::99", 0);
    if (!bind(l, (void *)&a, sizeof a) || errno != EADDRNOTAVAIL) fail("an address that is not ours");

    // One for both.
    if (bind(l, (void *)&any, 24) || listen(l, 5)) fail("bind and listen on ::");
    v = 1;
    if (!setsockopt(l, IPPROTO_IPV6, IPV6_V6ONLY, &v, sizeof v) || errno != EINVAL) fail("IPV6_V6ONLY after bind");
    int port = port_of(l);
    in6 to6 = six("::1", port), mapped = six("::ffff:127.0.0.1", port), to_any = six("::", port);
    struct sockaddr_in to4 = four("127.0.0.1", port);
    meet(l, AF_INET6, &to6, sizeof to6, "::1");
    meet(l, AF_INET6, &to_any, sizeof to_any, "::1");
    meet(l, AF_INET, &to4, sizeof to4, "::ffff:127.0.0.1");
    meet(l, AF_INET6, &mapped, sizeof mapped, "::ffff:127.0.0.1");
    if (!bind(f, (void *)&to4, sizeof to4) || errno != EADDRINUSE) fail("its port is taken for IPv4 too");
    close(l);

    // One for each, on the same port.
    l = sock6(SOCK_STREAM, 1);
    if (bind(l, (void *)&to6, sizeof to6) || listen(l, 5)) fail("listen on ::1 only");
    int c = socket(AF_INET, SOCK_STREAM, 0);
    if (!connect(c, (void *)&to4, sizeof to4) || errno != ECONNREFUSED) fail("nobody listens over IPv4");
    if (bind(f, (void *)&to4, sizeof to4) || listen(f, 5)) fail("the same port over IPv4");
    meet(l, AF_INET6, &to6, sizeof to6, "::1");
    if (connect(c, (void *)&to4, sizeof to4)) fail("connect over IPv4");
    close(c);
    c = sock6(SOCK_STREAM, 1);
    if (!connect(c, (void *)&mapped, sizeof mapped) || errno != ENETUNREACH) fail("a mapped address with IPV6_V6ONLY");
    if (!connect(c, (void *)&to4, sizeof to4) || errno != EINVAL) fail("a sockaddr_in for TCP over IPv6");
    close(c), close(l), close(f);

    // Datagrams, answered to where they came from.
    int u = sock6(SOCK_DGRAM, 0), u4 = socket(AF_INET, SOCK_DGRAM, 0), u6 = sock6(SOCK_DGRAM, 0);
    if (bind(u, (void *)&any, sizeof any)) fail("UDP bind");
    port = port_of(u);
    to4 = four("127.0.0.1", port), to6 = six("::1", port);
    char b[16];
    if (sendto(u4, "four", 4, 0, (void *)&to4, sizeof to4) != 4) fail("sendto over IPv4");
    len = sizeof a;
    if (recvfrom(u, b, 16, 0, (void *)&a, &len) != 4 || len != 28 || !is(&a, "::ffff:127.0.0.1")) fail("a datagram over IPv4");
    if (sendto(u, "back", 4, 0, (void *)&a, len) != 4 || recv(u4, b, 16, 0) != 4) fail("the answer over IPv4");
    if (connect(u6, (void *)&to6, sizeof to6) || send(u6, "six", 3, 0) != 3) fail("send over IPv6");
    if (recvfrom(u, b, 16, 0, (void *)&a, &len) != 3 || !is(&a, "::1") || ntohs(a.sin6_port) != port_of(u6)) fail("a datagram over IPv6");
    if (sendto(u, "back", 4, 0, (void *)&a, len) != 4 || recv(u6, b, 16, 0) != 4) fail("the answer over IPv6");
    // connect gives it its address, and connect to nowhere takes it back.
    len = sizeof a;
    if (getsockname(u6, (void *)&a, &len) || !is(&a, "::1")) fail("the address connect chose");
    int u7 = sock6(SOCK_DGRAM, 0);
    in6 none = {.sin6_family = AF_UNSPEC};
    if (connect(u7, (void *)&mapped, sizeof mapped) || getsockname(u7, (void *)&a, &len) || !is(&a, "::ffff:127.0.0.1")) fail("connect over IPv4");
    if (connect(u7, (void *)&to6, sizeof to6) || getsockname(u7, (void *)&a, &len) || !is(&a, "::1")) fail("connect to another address");
    if (connect(u7, (void *)&none, sizeof none) || getsockname(u7, (void *)&a, &len) || !is(&a, "::")) fail("connect to nowhere");
    close(u7);
    // The one connected to the sender hears it, not the other.
    int u2 = sock6(SOCK_DGRAM, 1), v4 = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in all4 = four("0.0.0.0", port);
    if (bind(v4, (void *)&all4, sizeof all4) == 0 || errno != EADDRINUSE) fail("a UDP port for both is taken");
    close(u);
    any.sin6_port = htons(port);
    if (bind(v4, (void *)&all4, sizeof all4) || bind(u2, (void *)&any, sizeof any)) fail("a UDP port for each");
    if (sendto(u4, "4", 1, 0, (void *)&to4, sizeof to4) != 1 || recv(v4, b, 16, MSG_DONTWAIT) != 1 || b[0] != '4') fail("IPv4's datagram");
    if (send(u6, "6", 1, 0) != 1 || recv(u2, b, 16, MSG_DONTWAIT) != 1 || b[0] != '6') fail("IPv6's datagram");

    struct addrinfo hints = {.ai_socktype = SOCK_STREAM}, *r;
    int kinds = 0;
    if (getaddrinfo("localhost", "80", &hints, &r)) fail("getaddrinfo localhost");
    for (; r; r = r->ai_next) kinds |= r->ai_family == AF_INET6 ? 2 : 1;
    if (kinds != 3) fail("localhost has both addresses");
    printf("inet6: local ok\n");
}

static int call(const char *name, const char *port, int family, in6 *to) {
    struct addrinfo hints = {.ai_socktype = SOCK_STREAM, .ai_family = family}, *r;
    int e = getaddrinfo(name, port, &hints, &r);
    if (e) printf("inet6: %s: %s\n", name, gai_strerror(e)), exit(1);
    int s = socket(r->ai_family, SOCK_STREAM, 0);
    if (connect(s, r->ai_addr, r->ai_addrlen)) fail(name);
    if (to) memcpy(to, r->ai_addr, r->ai_addrlen);
    freeaddrinfo(r);
    return s;
}

static void net(void) {
    // What it sends must be cut smaller on the way.
    static char big[40000];
    long sum = 0;
    for (int i = 0; i < (int)sizeof big; i++) sum += (unsigned char)(big[i] = i * 7 % 251);
    int s = call("small.test", "9", AF_INET6, NULL);
    in6 me;
    socklen_t len = sizeof me;
    if (getsockname(s, (void *)&me, &len) || strncmp(text(&me), "2001:db8:6:", 11)) fail("our address");
    if (write(s, big, sizeof big) != sizeof big || shutdown(s, SHUT_WR)) fail("sending 40000 bytes");
    char want[64], got[64] = "";
    snprintf(want, sizeof want, "%d bytes, sum %ld", (int)sizeof big, sum);
    for (int n = 0, k; (k = read(s, got + n, sizeof got - 1 - n)) > 0;) n += k;
    if (strcmp(got, want)) printf("inet6: '%s', not '%s'\n", got, want), exit(1);
    close(s);
    // One whose peer goes away without a word (six.py's /gone).
    s = call("both.test", "80", AF_INET6, NULL);
    int on = 1, one = 1, two = 2;
    if (setsockopt(s, SOL_SOCKET, SO_KEEPALIVE, &on, 4) || setsockopt(s, IPPROTO_TCP, TCP_KEEPIDLE, &two, 4) ||
        setsockopt(s, IPPROTO_TCP, TCP_KEEPINTVL, &one, 4) || setsockopt(s, IPPROTO_TCP, TCP_KEEPCNT, &two, 4)) fail("SO_KEEPALIVE");
    if (write(s, "GET /gone HTTP/1.0\r\nHost: x\r\n\r\n", 34) != 34) fail("GET /gone");
    if (read(s, got, sizeof got) != -1 || errno != ETIMEDOUT) fail("the end of a silent peer");
    close(s);
    int u = sock6(SOCK_DGRAM, 0);
    in6 small = six("2001:db8:77::1300", 5000), wide = six("2001:db8:77::80", 5000);
    if (sendto(u, big, 1300, 0, (void *)&small, sizeof small) != -1 || errno != EMSGSIZE) fail("a datagram too big for the way");
    if (sendto(u, big, 1452, 0, (void *)&wide, sizeof wide) != 1452) fail("the largest datagram");
    if (sendto(u, big, 1453, 0, (void *)&wide, sizeof wide) != -1 || errno != EMSGSIZE) fail("one more byte");

    // The network calls us, over both.
    int l = sock6(SOCK_STREAM, 0), d = sock6(SOCK_DGRAM, 0);
    in6 at = six("::", 8080);
    if (bind(l, (void *)&at, sizeof at) || listen(l, 5) || bind(d, (void *)&at, sizeof at)) fail("listening on 8080");
    const char *from[] = {"2001:db8:77::80", "::ffff:203.0.113.80"};
    for (int i = 0; i < 2; i++) {
        in6 ask = six(from[i], 7), peer;
        char b[64];
        struct pollfd p = {.fd = l, .events = POLLIN};
        if (sendto(u, "tcp 8080", 8, 0, (void *)&ask, sizeof ask) != 8) fail("asking to be called");
        // (as long as it takes to let them in)
        if (poll(&p, 1, 40000) != 1) fail("being called");
        len = sizeof peer;
        int c = accept4(l, (void *)&peer, &len, SOCK_CLOEXEC);
        if (c < 0 || !is(&peer, from[i])) fail("who called");
        ssize_t n = read(c, b, sizeof b);
        printf("inet6: %.*s", (int)n, b);
        n = snprintf(b, sizeof b, "served to %s", text(&peer));
        if (write(c, b, n) != n || close(c)) fail("the answer");
        if (sendto(u, "udp 8080", 8, 0, (void *)&ask, sizeof ask) != 8) fail("asking for a datagram");
        p.fd = d;
        if (poll(&p, 1, 10000) != 1) fail("the datagram");
        len = sizeof peer;
        n = recvfrom(d, b, sizeof b, 0, (void *)&peer, &len);
        if (n != 25 || !is(&peer, from[i])) fail("who sent it");
        if (sendto(d, "thanks", 6, 0, (void *)&peer, len) != 6) fail("answering the datagram");
    }
    sleep(1);
    printf("inet6: net ok\n");
}

static void serve(int port, int n) {
    int l = sock6(SOCK_STREAM, 0), d = sock6(SOCK_DGRAM, 0);
    in6 at = six("::", port), peer;
    if (bind(l, (void *)&at, sizeof at) || listen(l, 5) || bind(d, (void *)&at, sizeof at)) fail("listening");
    struct pollfd p[2] = {{.fd = l, .events = POLLIN}, {.fd = d, .events = POLLIN}};
    printf("inet6: serving on %d\n", port);
    fflush(stdout);
    while (n > 0) {
        static char b[2048];
        socklen_t len = sizeof peer;
        if (poll(p, 2, 60000) < 1) fail("waiting for a request");
        if (p[1].revents) {
            ssize_t k = recvfrom(d, b, sizeof b, 0, (void *)&peer, &len);
            if (k < 0 || sendto(d, b, k, 0, (void *)&peer, len) != k) fail("UDP echo");
        }
        if (!p[0].revents) continue;
        int c = accept(l, (void *)&peer, &len);
        if (c < 0) fail("accept");
        if (read(c, b, sizeof b) > 0) {
            int k = snprintf(b, sizeof b, "HTTP/1.0 200 OK\r\n\r\nserved by arcane to %s\n", text(&peer));
            if (write(c, b, k) != k) fail("the page");
        }
        shutdown(c, SHUT_WR);
        while (read(c, b, sizeof b) > 0);
        close(c);
        n--;
    }
    printf("inet6: served\n");
}

static void wall(void) {
    const char *file = "/arcane/system/firewall.txt", *mine = "/arcane/home/wall.txt";
    int f = open(mine, O_CREAT | O_TRUNC | O_WRONLY, 0644);
    if (f < 0 || write(f, "firewall 1\nwall off\n", 20) != 20) fail("a file of its own");
    close(f);
    if (access(file, R_OK)) fail("the firewall's file is there");
    if (open(file, O_WRONLY) >= 0 || open(file, O_RDWR | O_APPEND) >= 0 || open(file, O_CREAT | O_TRUNC | O_WRONLY, 0644) >= 0) fail("it is not for writing: that");
    if (!rename(mine, file) || !link(mine, file) || !symlink(mine, file) || !unlink(file) || !truncate(file, 0) || !rename(file, mine)) fail("it stays: that");
    unlink(mine);
    printf("inet6: the wall stands\n");
}

int main(int argc, char **argv) {
    if (argc > 3 && !strcmp(argv[1], "serve")) serve(atoi(argv[2]), atoi(argv[3]));
    else if (argc > 1 && !strcmp(argv[1], "net")) net();
    else if (argc > 1 && !strcmp(argv[1], "wall")) wall();
    else local();
    return 0;
}
