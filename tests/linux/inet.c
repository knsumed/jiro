// IPv4 for Linux programs on jinxed's network stack: names (/etc/hosts,
// /etc/resolv.conf, DNS through getaddrinfo), a non-blocking TCP connect
// to a web server on the host and its reply through poll and epoll, a
// refused connection, UDP to an echo server on the host, 127.0.0.1 (UDP
// and TCP), and IPv6 refused cleanly.
//
//   inet PORT UDPPORT [NAME]
//
// PORT: a web server on the host (10.0.2.2) serving hello.txt and big.bin
// (1 MiB, byte i is i * 7 % 251); UDPPORT: a
// UDP echo server there; NAME: a name to look up through DNS (its result
// is printed, as the test machine may have no DNS). Prints
// "inet: ok (...)" or the first thing wrong.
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
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static void fail(const char *what) {
    printf("inet: %s failed (errno %d)\n", what, errno);
    exit(1);
}

static struct sockaddr_in addr(const char *ip, int port) {
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port)};
    inet_pton(AF_INET, ip, &a.sin_addr);
    return a;
}

static const char *text(struct sockaddr_in *a) {
    static char b[32];
    inet_ntop(AF_INET, &a->sin_addr, b, sizeof b);
    return b;
}

// Names: /etc/hosts, /etc/resolv.conf, and DNS if NAME is given.
static void names(const char *name) {
    struct addrinfo hints = {.ai_family = AF_INET, .ai_socktype = SOCK_STREAM}, *r;
    int e = getaddrinfo("arcane", "80", &hints, &r);
    if (e) {
        printf("inet: getaddrinfo arcane: %s\n", gai_strerror(e));
        exit(1);
    }
    if (strcmp(text((struct sockaddr_in *)r->ai_addr), "127.0.0.1")) fail("arcane is 127.0.0.1 in /etc/hosts");
    freeaddrinfo(r);
    // AI_ADDRCONFIG: musl tries a UDP socket of each family, connected to
    // its loopback address; IPv6 must fail the way it expects.
    struct addrinfo cfg = {.ai_flags = AI_ADDRCONFIG, .ai_socktype = SOCK_STREAM};
    e = getaddrinfo("arcane", "80", &cfg, &r);
    if (e) {
        printf("inet: getaddrinfo arcane with AI_ADDRCONFIG: %s\n", gai_strerror(e));
        exit(1);
    }
    if (r->ai_family != AF_INET || r->ai_next) fail("AI_ADDRCONFIG gives one IPv4 address");
    freeaddrinfo(r);
    FILE *f = fopen("/etc/resolv.conf", "r");
    if (!f) fail("open /etc/resolv.conf");
    char line[128], ns[64] = "";
    while (fgets(line, sizeof line, f)) sscanf(line, "nameserver %63s", ns);
    fclose(f);
    printf("inet: nameserver %s\n", ns);
    if (open("/etc/hosts", O_WRONLY) >= 0 || errno != EACCES) fail("/etc/hosts is read-only");
    if (!name) return;
    struct addrinfo any = {.ai_flags = AI_ADDRCONFIG, .ai_socktype = SOCK_STREAM};
    e = getaddrinfo(name, "443", &any, &r);
    if (e) {
        printf("inet: dns %s: %s\n", name, gai_strerror(e));
        return;
    }
    int n = 0;
    for (struct addrinfo *p = r; p; p = p->ai_next) n += p->ai_family == AF_INET;
    printf("inet: dns %s is %s (%d IPv4 addresses)\n", name, text((struct sockaddr_in *)r->ai_addr), n);
    freeaddrinfo(r);
}

// GET /hello.txt from the host: non-blocking connect, poll, epoll.
static int http(int port) {
    int s = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (s < 0) fail("socket");
    int one = 1;
    if (setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one)) fail("TCP_NODELAY");
    if (setsockopt(s, SOL_SOCKET, SO_KEEPALIVE, &one, sizeof one)) fail("SO_KEEPALIVE");
    if (setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one)) fail("SO_REUSEADDR");
    int tos = 0x10;
    if (setsockopt(s, IPPROTO_IP, IP_TOS, &tos, sizeof tos)) fail("IP_TOS");
    struct sockaddr_in a = addr("10.0.2.2", port);
    if (connect(s, (void *)&a, sizeof a) == 0 || errno != EINPROGRESS) fail("non-blocking connect gives EINPROGRESS");
    struct pollfd p = {.fd = s, .events = POLLOUT};
    if (poll(&p, 1, 10000) != 1 || !(p.revents & POLLOUT)) fail("poll for the connection");
    int err = -1;
    socklen_t len = sizeof err;
    if (getsockopt(s, SOL_SOCKET, SO_ERROR, &err, &len) || err) fail("SO_ERROR after connecting");
    struct sockaddr_in me, peer;
    len = sizeof me;
    if (getsockname(s, (void *)&me, &len) || len != sizeof me || strcmp(text(&me), "10.0.2.15") || ntohs(me.sin_port) < 1024)
        fail("getsockname");
    len = sizeof peer;
    if (getpeername(s, (void *)&peer, &len) || strcmp(text(&peer), "10.0.2.2") || ntohs(peer.sin_port) != port) fail("getpeername");
    int got = 0;
    len = sizeof got;
    if (getsockopt(s, IPPROTO_TCP, TCP_NODELAY, &got, &len) || got != 1) fail("reading TCP_NODELAY back");
    const char *req = "GET /hello.txt HTTP/1.0\r\nHost: 10.0.2.2\r\n\r\n";
    struct iovec io[2] = {{(void *)req, 16}, {(void *)(req + 16), strlen(req) - 16}};
    struct msghdr m = {.msg_iov = io, .msg_iovlen = 2};
    if (sendmsg(s, &m, MSG_NOSIGNAL) != (ssize_t)strlen(req)) fail("sendmsg");
    // An empty socket has nothing to read yet, or a little.
    int ep = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event ev = {.events = EPOLLIN | EPOLLRDHUP, .data.u32 = 7};
    if (epoll_ctl(ep, EPOLL_CTL_ADD, s, &ev)) fail("epoll_ctl");
    char reply[4096];
    int total = 0, peeked = 0;
    for (;;) {
        struct epoll_event out;
        int n = epoll_wait(ep, &out, 1, 10000);
        if (n != 1 || out.data.u32 != 7) fail("epoll_wait for the reply");
        int waiting = -1;
        if (ioctl(s, FIONREAD, &waiting) || waiting < 0) fail("FIONREAD");
        if (!peeked && waiting > 0) {
            char c;
            if (recv(s, &c, 1, MSG_PEEK) != 1 || c != 'H') fail("MSG_PEEK");
            peeked = 1;
        }
        ssize_t k = read(s, reply + total, sizeof reply - 1 - total);
        if (k == 0) break;
        if (k < 0 && errno == EAGAIN) continue;
        if (k < 0) fail("read");
        total += k;
    }
    reply[total] = 0;
    if (!strstr(reply, " 200 ") || !strstr(reply, "hello from the host")) {
        printf("inet: reply was '%.60s'\n", reply);
        fail("the web server's reply");
    }
    if (shutdown(s, SHUT_WR)) fail("shutdown");
    if (send(s, "x", 1, MSG_NOSIGNAL) != -1 || errno != EPIPE) fail("send after shutdown gives EPIPE");
    close(ep);
    close(s);
    return total;
}

static long now_ms(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000 + t.tv_nsec / 1000000;
}

// GET /big.bin with a blocking socket; checks every byte. Returns the ms.
static long download(int port) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = addr("10.0.2.2", port);
    long t0 = now_ms();
    if (connect(s, (void *)&a, sizeof a)) fail("blocking connect");
    const char *req = "GET /big.bin HTTP/1.0\r\n\r\n";
    if (write(s, req, strlen(req)) != (ssize_t)strlen(req)) fail("write");
    static char buf[1 << 16];
    long body = -1, at = 0;
    int head = 0;
    for (;;) {
        ssize_t n = read(s, buf + head, sizeof buf - head);
        if (n < 0) fail("read big.bin");
        if (n == 0) break;
        char *p = buf;
        if (body < 0) {
            head += n;
            char *end = memmem(buf, head, "\r\n\r\n", 4);
            if (!end) continue;
            body = 0;
            p = end + 4;
            n = buf + head - p;
            head = 0;
        }
        for (ssize_t k = 0; k < n; k++, at++)
            if ((unsigned char)p[k] != at * 7 % 251) fail("big.bin's bytes");
    }
    close(s);
    if (at != 1 << 20) {
        printf("inet: got %ld bytes of big.bin\n", at);
        fail("big.bin's length");
    }
    return now_ms() - t0;
}

// A port nothing listens on: refused, blocking or not.
static void refused(void) {
    int s = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = addr("10.0.2.2", 1);
    if (connect(s, (void *)&a, sizeof a) == 0 || errno != ECONNREFUSED) fail("blocking connect refused");
    close(s);
    s = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (connect(s, (void *)&a, sizeof a) == 0 || errno != EINPROGRESS) fail("non-blocking connect to a closed port");
    struct pollfd p = {.fd = s, .events = POLLOUT};
    if (poll(&p, 1, 10000) != 1 || !(p.revents & (POLLERR | POLLHUP))) fail("poll on a refused connection");
    int err = 0;
    socklen_t len = sizeof err;
    if (getsockopt(s, SOL_SOCKET, SO_ERROR, &err, &len) || err != ECONNREFUSED) fail("SO_ERROR is ECONNREFUSED");
    close(s);
}

// UDP to the host's echo server: sendto and recvfrom, then connected.
static void udp(int port) {
    int s = socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, IPPROTO_UDP);
    if (s < 0) fail("UDP socket");
    struct sockaddr_in any = {.sin_family = AF_INET};
    if (bind(s, (void *)&any, sizeof any)) fail("UDP bind to port 0");
    struct sockaddr_in a = addr("10.0.2.2", port), from;
    if (sendto(s, "ping one", 8, MSG_NOSIGNAL, (void *)&a, sizeof a) != 8) fail("sendto");
    struct pollfd p = {.fd = s, .events = POLLIN};
    if (poll(&p, 1, 5000) != 1) fail("poll for the echo");
    char b[64];
    socklen_t len = sizeof from;
    memset(&from, 0xff, sizeof from);
    ssize_t n = recvfrom(s, b, sizeof b, 0, (void *)&from, &len);
    if (n != 8 || memcmp(b, "ping one", 8) || len != sizeof from || strcmp(text(&from), "10.0.2.2") || ntohs(from.sin_port) != port ||
        memcmp(from.sin_zero, "\0\0\0\0\0\0\0\0", 8))
        fail("recvfrom the echo");
    if (connect(s, (void *)&a, sizeof a)) fail("UDP connect");
    if (send(s, "ping two", 8, 0) != 8) fail("UDP send");
    p.revents = 0;
    if (poll(&p, 1, 5000) != 1) fail("poll for the second echo");
    struct iovec io = {b, 4};
    struct msghdr m = {.msg_name = &from, .msg_namelen = sizeof from, .msg_iov = &io, .msg_iovlen = 1};
    if (recvmsg(s, &m, 0) != 4 || memcmp(b, "ping", 4) || !(m.msg_flags & MSG_TRUNC)) fail("recvmsg cuts a long datagram");
    if (recv(s, b, sizeof b, MSG_DONTWAIT) != -1 || errno != EAGAIN) fail("nothing more to read");
    close(s);
}

// 127.0.0.1: UDP between two sockets, then TCP through listen and accept.
static void loopback(void) {
    int a = socket(AF_INET, SOCK_DGRAM, 0), b = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in la = addr("127.0.0.1", 0), got;
    if (bind(a, (void *)&la, sizeof la)) fail("loopback UDP bind");
    socklen_t len = sizeof got;
    if (getsockname(a, (void *)&got, &len) || !got.sin_port) fail("loopback UDP getsockname");
    if (sendto(b, "local", 5, 0, (void *)&got, sizeof got) != 5) fail("loopback sendto");
    char buf[32];
    if (recv(a, buf, sizeof buf, 0) != 5 || memcmp(buf, "local", 5)) fail("loopback UDP recv");
    close(a);
    close(b);

    int l = socket(AF_INET, SOCK_STREAM, 0);
    if (bind(l, (void *)&la, sizeof la) || listen(l, 4)) fail("loopback listen");
    len = sizeof got;
    getsockname(l, (void *)&got, &len);
    int c = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (connect(c, (void *)&got, sizeof got) && errno != EINPROGRESS) fail("loopback connect");
    struct pollfd p = {.fd = l, .events = POLLIN};
    if (poll(&p, 1, 2000) != 1) fail("poll on the listening socket");
    struct sockaddr_in peer;
    len = sizeof peer;
    int s = accept4(l, (void *)&peer, &len, SOCK_CLOEXEC);
    if (s < 0 || strcmp(text(&peer), "127.0.0.1")) fail("accept4");
    p = (struct pollfd){.fd = c, .events = POLLOUT};
    if (poll(&p, 1, 2000) != 1) fail("loopback connection writable");
    if (write(c, "to server", 9) != 9 || read(s, buf, sizeof buf) != 9 || memcmp(buf, "to server", 9)) fail("loopback client to server");
    if (write(s, "to client", 9) != 9) fail("loopback write");
    p = (struct pollfd){.fd = c, .events = POLLIN};
    if (poll(&p, 1, 2000) != 1 || read(c, buf, sizeof buf) != 9 || memcmp(buf, "to client", 9)) fail("loopback server to client");
    close(s);
    p.revents = 0;
    if (poll(&p, 1, 2000) != 1 || read(c, buf, sizeof buf) != 0) fail("end of stream when the server closes");
    close(c);
    close(l);
}

int main(int argc, char **argv) {
    if (argc < 3) {
        printf("inet: PORT UDPPORT [NAME]\n");
        return 2;
    }
    int s6 = socket(AF_INET6, SOCK_STREAM, 0);
    if (s6 >= 0 || errno != EAFNOSUPPORT) fail("IPv6 refused with EAFNOSUPPORT");
    names(argc > 3 ? argv[3] : NULL);
    int bytes = http(atoi(argv[1]));
    long took = download(atoi(argv[1]));
    printf("inet: 1 MiB in %ld ms\n", took);
    refused();
    udp(atoi(argv[2]));
    loopback();
    printf("inet: ok (http %d bytes, refused, udp echo, loopback udp and tcp, no ipv6)\n", bytes);
    return 0;
}
