/* The camera for Linux programs, by the host's own <linux/videodev2.h>:
 * `video` asks what there is, takes ten raw pictures of tests/usb/webcam.py's
 * (blocking, then with poll) and checks their colours, then JPEGs;
 * `video refused` expects EACCES. */
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) { printf("video: FAILED %s (line %d, errno %d)\n", #c, __LINE__, errno); exit(1); } } while (0)

static int fd;
static unsigned char *mem[8];
static unsigned count, size;

static void begin(unsigned fourcc, unsigned w, unsigned h) {
    struct v4l2_format f = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    f.fmt.pix.width = w, f.fmt.pix.height = h, f.fmt.pix.pixelformat = fourcc;
    CHECK(!ioctl(fd, VIDIOC_S_FMT, &f));
    CHECK(f.fmt.pix.pixelformat == fourcc && f.fmt.pix.width == w && f.fmt.pix.height == h);
    CHECK(f.fmt.pix.field == V4L2_FIELD_NONE && f.fmt.pix.sizeimage > 0);
    struct v4l2_streamparm p = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    p.parm.capture.timeperframe = (struct v4l2_fract){1, 30};
    CHECK(!ioctl(fd, VIDIOC_S_PARM, &p) && p.parm.capture.timeperframe.numerator == 1 && p.parm.capture.timeperframe.denominator == 30);
    struct v4l2_requestbuffers r = {.count = 4, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_USERPTR};
    CHECK(ioctl(fd, VIDIOC_REQBUFS, &r) == -1 && errno == EINVAL);
    r.memory = V4L2_MEMORY_MMAP;
    CHECK(!ioctl(fd, VIDIOC_REQBUFS, &r) && r.count >= 2 && r.count <= 8);
    count = r.count;
    for (unsigned i = 0; i < count; i++) {
        struct v4l2_buffer b = {.index = i, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
        CHECK(!ioctl(fd, VIDIOC_QUERYBUF, &b) && b.length >= f.fmt.pix.sizeimage && b.flags & V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC);
        size = b.length;
        CHECK(mmap(0, size + (1 << 20), PROT_READ, MAP_SHARED, fd, b.m.offset) == MAP_FAILED);
        mem[i] = mmap(0, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, b.m.offset);
        CHECK(mem[i] != MAP_FAILED);
        CHECK(!ioctl(fd, VIDIOC_QBUF, &b) && b.flags & V4L2_BUF_FLAG_QUEUED);
        CHECK(ioctl(fd, VIDIOC_QBUF, &b) == -1 && errno == EINVAL);
    }
}

static struct v4l2_buffer next(void) {
    struct v4l2_buffer b = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
    CHECK(!ioctl(fd, VIDIOC_DQBUF, &b));
    CHECK(b.index < count && b.bytesused <= size && b.flags & V4L2_BUF_FLAG_MAPPED && !(b.flags & V4L2_BUF_FLAG_ERROR));
    return b;
}

static void end(void) {
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    CHECK(!ioctl(fd, VIDIOC_STREAMOFF, &type));
    for (unsigned i = 0; i < count; i++) CHECK(!munmap(mem[i], size));
    struct v4l2_requestbuffers r = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
    CHECK(!ioctl(fd, VIDIOC_REQBUFS, &r));
}

/* The bars of webcam.py, of Y alone, with the darkest anywhere. */
static int bars(const unsigned char *p, int step, unsigned w, unsigned h) {
    static const unsigned char Y[8] = {235, 210, 170, 145, 106, 81, 41, 16};
    int dark = -1;
    for (int i = 0; i < 7; i++) if (p[(i * w / 8 + 1) * step] == 16) dark = i;
    if (dark < 0) return 0;
    for (unsigned y = 0; y < h; y++) for (unsigned x = 0; x < w; x++) {
        unsigned i = x * 8 / w, want = (int)i == dark ? 16 : i == 7 ? Y[dark] : Y[i];
        if (p[(y * w + x) * step] != want) return 0;
    }
    return 1;
}

int main(int argc, char **argv) {
    setvbuf(stdout, 0, _IOLBF, 0);
    fd = open("/dev/video0", O_RDWR);
    if (fd < 0) return printf("video: no camera (errno %d)\n", errno), 1;
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    struct stat st;
    CHECK(!fstat(fd, &st) && S_ISCHR(st.st_mode) && major(st.st_rdev) == 81);
    struct v4l2_capability cap;
    CHECK(!ioctl(fd, VIDIOC_QUERYCAP, &cap));
    CHECK(cap.capabilities & V4L2_CAP_DEVICE_CAPS && cap.device_caps & V4L2_CAP_VIDEO_CAPTURE && cap.device_caps & V4L2_CAP_STREAMING);
    CHECK(ioctl(fd, VIDIOC_G_STD, &(v4l2_std_id){0}) == -1 && errno == ENOTTY);
    struct v4l2_input in = {0};
    CHECK(!ioctl(fd, VIDIOC_ENUMINPUT, &in) && in.type == V4L2_INPUT_TYPE_CAMERA && !ioctl(fd, VIDIOC_S_INPUT, &(int){0}));
    unsigned raw = 0;
    for (struct v4l2_fmtdesc f = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE}; !ioctl(fd, VIDIOC_ENUM_FMT, &f); f.index++) {
        printf("video: %.4s %s", (char *)&f.pixelformat, f.description);
        if (!(f.flags & V4L2_FMT_FLAG_COMPRESSED)) raw = f.pixelformat;
        for (struct v4l2_frmsizeenum s = {.pixel_format = f.pixelformat}; !ioctl(fd, VIDIOC_ENUM_FRAMESIZES, &s); s.index++) {
            CHECK(s.type == V4L2_FRMSIZE_TYPE_DISCRETE);
            printf(" %ux%u", s.discrete.width, s.discrete.height);
            for (struct v4l2_frmivalenum v = {.pixel_format = f.pixelformat, .width = s.discrete.width, .height = s.discrete.height}; !ioctl(fd, VIDIOC_ENUM_FRAMEINTERVALS, &v); v.index++)
                printf(" %u/%u", v.discrete.numerator, v.discrete.denominator);
        }
        printf("\n");
    }
    CHECK(errno == EINVAL && raw);
    begin(raw, 320, 240);
    int other = open("/dev/video0", O_RDWR);
    CHECK(other >= 0 && !ioctl(other, VIDIOC_QUERYCAP, &cap));
    struct v4l2_requestbuffers r = {.count = 2, .type = V4L2_BUF_TYPE_VIDEO_CAPTURE, .memory = V4L2_MEMORY_MMAP};
    CHECK(ioctl(other, VIDIOC_REQBUFS, &r) == -1 && errno == EBUSY);
    close(other);
    if (argc > 1) {
        CHECK(ioctl(fd, VIDIOC_STREAMON, &type) == -1 && errno == EACCES);
        return printf("video: refused\n"), 0;
    }
    if (ioctl(fd, VIDIOC_STREAMON, &type)) return printf("video: not started (errno %d)\n", errno), 1;
    int step = raw == V4L2_PIX_FMT_YUYV ? 2 : 1, good = 0;
    long long last = 0;
    unsigned seq = 0;
    for (int i = 0; i < 10; i++) {
        if (i == 5) CHECK(!fcntl(fd, F_SETFL, O_RDWR | O_NONBLOCK));
        if (i >= 5) {
            struct pollfd p = {.fd = fd, .events = POLLIN};
            CHECK(poll(&p, 1, 5000) == 1 && p.revents & POLLIN);
        }
        struct v4l2_buffer b = next();
        long long at = b.timestamp.tv_sec * 1000000LL + b.timestamp.tv_usec;
        CHECK(at > last && (!i || b.sequence > seq));
        last = at, seq = b.sequence;
        CHECK(b.bytesused == 320 * 240 * (step == 2 ? 4 : 3) / 2);
        good += bars(mem[b.index], step, 320, 240);
        CHECK(!ioctl(fd, VIDIOC_QBUF, &b));
    }
    printf("video: %d of 10 raw pictures are right\n", good);
    CHECK(good == 10);
    fcntl(fd, F_SETFL, O_RDWR);
    end();
    begin(V4L2_PIX_FMT_MJPEG, 640, 480);
    CHECK(!ioctl(fd, VIDIOC_STREAMON, &type));
    for (int i = 0; i < 5; i++) {
        struct v4l2_buffer b = next();
        unsigned char *p = mem[b.index];
        CHECK(b.bytesused > 1000 && p[0] == 0xFF && p[1] == 0xD8 && p[b.bytesused - 2] == 0xFF && p[b.bytesused - 1] == 0xD9);
        CHECK(!ioctl(fd, VIDIOC_QBUF, &b));
    }
    end();
    close(fd);
    printf("video: ok\n");
    return 0;
}
