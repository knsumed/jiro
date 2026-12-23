/* The application of the test repository (tools/make-flat-repo.sh): says
 * how it was started, then opens a window on Wayland, with no library, until
 * it is closed. With the word "quick" it opens none. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

enum { DISPLAY = 1, REGISTRY, SYNC, COMPOSITOR, SHM, BASE, SURFACE, XDG, TOPLEVEL, POOL, BUFFER };
enum { W = 240, H = 140, SIZE = W * H * 4 };

static int fd;
static uint32_t out[256];
static size_t n;

static void begin(uint32_t object, uint32_t op) { out[0] = object; out[1] = op; n = 2; }
static void word(uint32_t v) { out[n++] = v; }
static void text(const char *s)
{
	size_t len = strlen(s) + 1;
	word(len);
	out[n + (len - 1) / 4] = 0;
	memcpy(&out[n], s, len);
	n += (len + 3) / 4;
}
static void end(int pass)
{
	out[1] |= n * 4 << 16;
	struct iovec io = { out, n * 4 };
	char control[CMSG_SPACE(sizeof(int))] = { 0 };
	struct msghdr m = { .msg_iov = &io, .msg_iovlen = 1 };
	if (pass >= 0) {
		m.msg_control = control;
		m.msg_controllen = sizeof control;
		struct cmsghdr *c = CMSG_FIRSTHDR(&m);
		c->cmsg_level = SOL_SOCKET;
		c->cmsg_type = SCM_RIGHTS;
		c->cmsg_len = CMSG_LEN(sizeof(int));
		memcpy(CMSG_DATA(c), &pass, sizeof pass);
	}
	if (sendmsg(fd, &m, 0) != (ssize_t)n * 4)
		exit(2);
}
static void all(void *to, size_t size)
{
	for (size_t got = 0; got < size;) {
		ssize_t k = read(fd, (char *)to + got, size - got);
		if (k <= 0) {
			puts("window: cut off");
			exit(1);
		}
		got += k;
	}
}

static void bind_to(const uint32_t *global)
{
	static const struct { const char *name; uint32_t id; } want[] = { { "wl_compositor", COMPOSITOR }, { "wl_shm", SHM }, { "xdg_wm_base", BASE } };
	for (int i = 0; i < 3; i++)
		if (!strcmp((const char *)&global[2], want[i].name)) {
			begin(REGISTRY, 0);
			word(global[0]);
			text(want[i].name);
			word(1);
			word(want[i].id);
			end(-1);
		}
}

static void draw(void)
{
	int m = memfd_create("window", 0);
	uint32_t *px;
	if (m < 0 || ftruncate(m, SIZE) || (px = mmap(0, SIZE, PROT_WRITE, MAP_SHARED, m, 0)) == MAP_FAILED)
		exit(3);
	for (int i = 0; i < W * H; i++)
		px[i] = 0x2a6fb0;
	begin(SHM, 0), word(POOL), word(SIZE), end(m);
	begin(POOL, 0), word(BUFFER), word(0), word(W), word(H), word(W * 4), word(1), end(-1);
	begin(SURFACE, 1), word(BUFFER), word(0), word(0), end(-1);
	begin(SURFACE, 2), word(0), word(0), word(W), word(H), end(-1);
	begin(SURFACE, 6), end(-1);
	puts("window: shown");
}

int main(int argc, char **argv)
{
	setvbuf(stdout, 0, _IOLBF, 0);
	printf("window: LANG=%s", getenv("LANG"));
	for (int i = 1; i < argc; i++)
		printf(" [%s]", argv[i]);
	puts("");
	static const char *said[] = { "/app/share/hello.txt", "/usr/share/hello.txt" };
	for (int i = 0; i < 2; i++) {
		char line[80] = "nothing\n";
		FILE *f = fopen(said[i], "r");
		if (f && fgets(line, sizeof line, f))
			fclose(f);
		printf("window: %s", line);
	}
	if (argc > 1 && !strcmp(argv[argc - 1], "quick"))
		return 0;
	struct sockaddr_un a = { AF_UNIX, "" };
	snprintf(a.sun_path, sizeof a.sun_path, "%s/%s", getenv("XDG_RUNTIME_DIR"), getenv("WAYLAND_DISPLAY"));
	fd = socket(AF_UNIX, SOCK_STREAM, 0);
	if (connect(fd, (void *)&a, sizeof a)) {
		puts("window: no Wayland");
		return 1;
	}
	begin(DISPLAY, 1), word(REGISTRY), end(-1);
	begin(DISPLAY, 0), word(SYNC), end(-1);
	for (int shown = 0;;) {
		uint32_t head[2], body[1024];
		all(head, 8);
		uint32_t op = head[1] & 0xffff, size = (head[1] >> 16) - 8;
		if (size > sizeof body)
			return 4;
		all(body, size);
		if (head[0] == DISPLAY && op == 0) {
			printf("window: error %u %s\n", body[1], (char *)&body[3]);
			return 5;
		} else if (head[0] == REGISTRY && op == 0) {
			bind_to(body);
		} else if (head[0] == SYNC) {
			begin(COMPOSITOR, 0), word(SURFACE), end(-1);
			begin(BASE, 2), word(XDG), word(SURFACE), end(-1);
			begin(XDG, 1), word(TOPLEVEL), end(-1);
			begin(TOPLEVEL, 2), text("Hello window"), end(-1);
			begin(SURFACE, 6), end(-1);
		} else if (head[0] == BASE) {
			begin(BASE, 3), word(body[0]), end(-1);
		} else if (head[0] == XDG) {
			begin(XDG, 4), word(body[0]), end(-1);
			if (!shown++)
				draw();
		} else if (head[0] == TOPLEVEL && op == 1) {
			puts("window: closed");
			return 0;
		}
	}
}
