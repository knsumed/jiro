// Gamepads as games look for them: the files of /dev/input, asked what they
// are, then their events, until "start" or the pad is taken out; inotify
// tells of one plugged in. Keyboards and mice must not be there.
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/inotify.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <time.h>
#include <unistd.h>

static int has(const unsigned char *b, int n) { return b[n / 8] >> (n % 8) & 1; }

static void look(const char *name) {
  char path[300], text[64];
  unsigned char bits[KEY_MAX / 8 + 1] = {0}, axes[ABS_MAX / 8 + 1] = {0};
  struct input_id id;
  struct input_absinfo a;
  struct stat st;
  snprintf(path, sizeof path, "/dev/input/%s", name);
  int fd = open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
  if (fd < 0 || fstat(fd, &st)) { printf("pad: %s: %s\n", path, strerror(errno)); return; }
  if (!S_ISCHR(st.st_mode) || major(st.st_rdev) != 13) printf("pad: not an input device\n");
  int n = ioctl(fd, EVIOCGNAME(sizeof text), text);
  ioctl(fd, EVIOCGID, &id);
  ioctl(fd, EVIOCGBIT(EV_KEY, sizeof bits), bits);
  ioctl(fd, EVIOCGBIT(EV_ABS, sizeof axes), axes);
  int keys = 0, abs = 0;
  for (int i = 0; i < KEY_MAX; i++) keys += has(bits, i);
  for (int i = 0; i < ABS_MAX; i++) abs += has(axes, i);
  printf("pad: %s is '%s' (%zu), %04x:%04x, %d buttons, %d axes\n", name, text, n - strlen(text), id.vendor, id.product, keys, abs);
  if (!ioctl(fd, EVIOCGABS(ABS_X), &a)) printf("pad: x %d in %d..%d\n", a.value, a.minimum, a.maximum);
  struct input_event e;
  if (read(fd, &e, sizeof e) != -1 || errno != EAGAIN) printf("pad: events before any\n");
  if (read(fd, &e, 5) != -1 || errno != EINVAL) printf("pad: half an event\n");
  if (ioctl(fd, EVIOCGNAME(64), (void *)1) != -1 || errno != EFAULT) printf("pad: a name nowhere\n");
  if (ioctl(fd, 0x80FF45FF, bits) != -1) printf("pad: answers anything\n");
  int clock = CLOCK_MONOTONIC;
  ioctl(fd, EVIOCSCLOCKID, &clock);
  int ep = epoll_create1(0);
  struct epoll_event ev = {.events = EPOLLIN};
  epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev);
  for (int round = 0;; round++) {
    // Each way of waiting in turn.
    struct pollfd p = {fd, POLLIN, 0};
    int r = round % 3 == 0 ? poll(&p, 1, 20000) : round % 3 == 1 ? epoll_wait(ep, &ev, 1, 20000) : 1;
    if (r <= 0) { printf("pad: nothing came\n"); break; }
    fcntl(fd, F_SETFL, round % 3 == 2 ? 0 : O_NONBLOCK);
    struct input_event all[8];
    ssize_t got = read(fd, all, sizeof all);
    if (got < 0) { printf("pad: %s\n", errno == ENODEV ? "gone" : strerror(errno)); break; }
    for (int i = 0; i < got / (ssize_t)sizeof *all; i++) {
      struct timespec now;
      clock_gettime(CLOCK_MONOTONIC, &now);
      if (now.tv_sec - all[i].input_event_sec > 5 || now.tv_sec < all[i].input_event_sec) printf("pad: a wrong time\n");
      if (all[i].type) printf("pad: %s %x = %d\n", all[i].type == EV_KEY ? "button" : "axis", all[i].code, all[i].value);
      if (all[i].type == EV_KEY && (all[i].code == BTN_START || all[i].code == BTN_BASE4)) goto end;
    }
    fflush(stdout);
  }
end:
  close(fd);
}

int main(void) {
  setvbuf(stdout, 0, _IOLBF, 0);
  int in = inotify_init1(0);
  if (inotify_add_watch(in, "/dev/input", IN_CREATE | IN_DELETE) < 0) printf("pad: no inotify: %s\n", strerror(errno));
  for (int found = 0; !found;) {
    DIR *d = opendir("/dev/input");
    for (struct dirent *e; d && (e = readdir(d));)
      if (!strncmp(e->d_name, "event", 5)) { look(e->d_name); found++; }
    if (d) closedir(d);
    if (found) break;
    printf("pad: none yet\n");
    char b[512];
    ssize_t n = read(in, b, sizeof b);
    if (n > 0) printf("pad: inotify says %s\n", ((struct inotify_event *)b)->name);
  }
  printf("pad: done\n");
  return 0;
}
