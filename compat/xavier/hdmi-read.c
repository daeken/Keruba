// SPDX-License-Identifier: MIT
/* Optional acceptance client for the Xavier's unencrypted boot splash. */
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/select.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

enum { WAIT_MS = 15000, MAX_FRAMES = 10000, REQUIRED_FRAMES = 4 };
enum wait_mode { VIA_POLL, VIA_SELECT };
static const char video_path[] = "/dev/video0";

static void fail(const char *what)
{
    fprintf(stderr, "hdmi-read: %s\n", what);
    exit(EXIT_FAILURE);
}

static void sysfail(const char *what)
{
    fprintf(stderr, "hdmi-read: %s: %s\n", what, strerror(errno));
    exit(EXIT_FAILURE);
}

static void expect_error(ssize_t result, int expected, const char *what)
{
    if (result == -1 && errno == expected)
        return;
    if (result < 0)
        sysfail(what);
    fprintf(stderr, "hdmi-read: %s returned %zd, expected %s\n",
            what, result, strerror(expected));
    exit(EXIT_FAILURE);
}

static void expect_count(ssize_t result, size_t length, const char *what)
{
    if (result < 0)
        sysfail(what);
    if ((size_t)result != length) {
        fprintf(stderr, "hdmi-read: %s returned %zd bytes, wanted %zu\n",
                what, result, length);
        exit(EXIT_FAILURE);
    }
}

static int open_video(int flags)
{
    int fd = open(video_path, O_RDONLY | O_CLOEXEC | flags);
    if (fd < 0)
        sysfail(video_path);
    return fd;
}

static void close_video(int fd)
{
    if (close(fd) < 0)
        sysfail("close video");
}

static void get(int fd, unsigned long request, void *data, const char *what)
{
    if (ioctl(fd, request, data) < 0)
        sysfail(what);
}

static bool native_format(const struct v4l2_format *format, uint32_t width, uint32_t height)
{
    const struct v4l2_pix_format *p = &format->fmt.pix;
    return format->type == V4L2_BUF_TYPE_VIDEO_CAPTURE && p->width == width &&
           p->height == height && p->pixelformat == V4L2_PIX_FMT_YUV420 &&
           p->field == V4L2_FIELD_NONE && p->bytesperline == width &&
           p->sizeimage == width * height * 3 / 2 &&
           p->colorspace == V4L2_COLORSPACE_REC709 &&
           p->priv == V4L2_PIX_FMT_PRIV_MAGIC && p->flags == 0 &&
           p->ycbcr_enc == V4L2_YCBCR_ENC_709 &&
           p->quantization == V4L2_QUANTIZATION_LIM_RANGE &&
           p->xfer_func == V4L2_XFER_FUNC_709;
}

static struct v4l2_pix_format check_ioctls(int fd)
{
    struct v4l2_capability cap = {0};
    get(fd, VIDIOC_QUERYCAP, &cap, "VIDIOC_QUERYCAP");
    const uint32_t required = V4L2_CAP_VIDEO_CAPTURE | V4L2_CAP_READWRITE |
                              V4L2_CAP_EXT_PIX_FORMAT;
    if (!(cap.capabilities & V4L2_CAP_DEVICE_CAPS) ||
        (cap.device_caps & required) != required ||
        (cap.capabilities & V4L2_CAP_STREAMING) ||
        (cap.device_caps & V4L2_CAP_STREAMING))
        fail("wrong capture capabilities");

    struct v4l2_fmtdesc desc = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    get(fd, VIDIOC_ENUM_FMT, &desc, "VIDIOC_ENUM_FMT");
    if (desc.pixelformat != V4L2_PIX_FMT_YUV420 || desc.flags)
        fail("wrong enumerated pixel format");
    desc.index = 1;
    expect_error(ioctl(fd, VIDIOC_ENUM_FMT, &desc), EINVAL, "VIDIOC_ENUM_FMT index 1");

    struct v4l2_format actual = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    get(fd, VIDIOC_G_FMT, &actual, "VIDIOC_G_FMT");
    const uint32_t width = actual.fmt.pix.width, height = actual.fmt.pix.height;
    if (!((width == 1920 && height == 1080) || (width == 1280 && height == 720)) ||
        !native_format(&actual, width, height))
        fail("wrong current I420 format");

    const struct v4l2_format requested = {
        .type = V4L2_BUF_TYPE_VIDEO_CAPTURE,
        .fmt.pix = {.width = 640, .height = 480, .pixelformat = V4L2_PIX_FMT_RGB24}
    };
    struct v4l2_format format = requested;
    get(fd, VIDIOC_TRY_FMT, &format, "VIDIOC_TRY_FMT");
    if (!native_format(&format, width, height))
        fail("VIDIOC_TRY_FMT did not return the current mode");
    format = requested;
    get(fd, VIDIOC_S_FMT, &format, "VIDIOC_S_FMT");
    if (!native_format(&format, width, height))
        fail("VIDIOC_S_FMT did not return the current mode");

    struct v4l2_streamparm parm = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    get(fd, VIDIOC_G_PARM, &parm, "VIDIOC_G_PARM");
    if (parm.parm.capture.timeperframe.numerator != 1 ||
        parm.parm.capture.timeperframe.denominator != 60)
        fail("wrong frame interval");
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    expect_error(ioctl(fd, VIDIOC_STREAMON, &type), ENOTTY, "VIDIOC_STREAMON");
    return actual.fmt.pix;
}

static int64_t now_ms(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) < 0)
        sysfail("clock_gettime");
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static void wait_ready(int fd, enum wait_mode mode, int64_t deadline)
{
    const char *what = mode == VIA_SELECT ? "select" : "poll";
    for (;;) {
        int64_t remain = deadline - now_ms();
        if (remain <= 0) {
            fprintf(stderr, "hdmi-read: %s deadline expired\n", what);
            exit(EXIT_FAILURE);
        }
        int rc;
        if (mode == VIA_SELECT) {
            if (fd >= FD_SETSIZE)
                fail("video descriptor exceeds select's fd_set");
            fd_set reads;
            FD_ZERO(&reads);
            FD_SET(fd, &reads);
            struct timeval timeout = {.tv_sec = remain / 1000,
                                      .tv_usec = remain % 1000 * 1000};
            rc = select(fd + 1, &reads, NULL, NULL, &timeout);
            if (rc > 0 && FD_ISSET(fd, &reads))
                return;
        } else {
            struct pollfd pfd = {.fd = fd, .events = POLLIN};
            rc = poll(&pfd, 1, (int)remain);
            if (rc > 0 && (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)))
                fail("poll reported a video descriptor error");
            if (rc > 0 && (pfd.revents & POLLIN))
                return;
        }
        if (rc < 0 && errno != EINTR)
            sysfail(what);
    }
}

static void nonblocking_frame(int fd, uint8_t *buf, size_t length,
                              enum wait_mode mode, bool wait_first)
{
    const int64_t deadline = now_ms() + WAIT_MS;
    if (wait_first)
        wait_ready(fd, mode, deadline);
    for (;;) {
        ssize_t got = read(fd, buf, length);
        if (got < 0 && (errno == EAGAIN || errno == EINTR)) {
            wait_ready(fd, mode, deadline);
            continue;
        }
        expect_count(got, length, "nonblocking frame read");
        return;
    }
}

static void blocking_read(int fd, void *buf, size_t length, const char *what)
{
    ssize_t got;
    do {
        got = read(fd, buf, length);
    } while (got < 0 && errno == EINTR);
    expect_count(got, length, what);
}

static void scatter_frame(int fd, uint8_t *frame, size_t length)
{
    const size_t split = length / 2 + 17, tail = length - split;
    uint8_t *second = calloc(tail, 1);
    if (!second)
        sysfail("allocate second iovec");
    struct iovec iov[2] = {{frame, split}, {second, tail}};
    ssize_t got;
    do {
        got = readv(fd, iov, 2);
    } while (got < 0 && errno == EINTR);
    expect_count(got, length, "scatter frame readv");
    // The final V-plane samples are nonzero at limited range on the splash.
    unsigned end = 0;
    for (size_t i = tail - 64; i < tail; ++i)
        end |= second[i];
    if (!end)
        fail("scatter readv did not fill the tail of the second iovec");
    memcpy(frame + split, second, tail);
    free(second);
}

static void check_luma(const uint8_t *frame, size_t pixels, unsigned number, unsigned total)
{
    if (number > 8 && number != total)
        return;
    size_t dark = 0, bright = 0;
    unsigned lo = 255, hi = 0;
    for (size_t i = 0; i < pixels; ++i) {
        unsigned y = frame[i];
        dark += y <= 48;
        bright += y >= 160;
        if (y < lo)
            lo = y;
        if (y > hi)
            hi = y;
    }
    if (dark < 64 || bright < 64) {
        fprintf(stderr, "hdmi-read: frame %u lacks splash contrast (Y=%u..%u dark=%zu bright=%zu)\n",
                number, lo, hi, dark, bright);
        exit(EXIT_FAILURE);
    }
    if (number == 1 || number == total)
        printf("frame %u luma=%u..%u dark=%zu bright=%zu\n", number, lo, hi, dark, bright);
}

static void save(const char *path, const struct v4l2_pix_format *p, const uint8_t *frame)
{
    char header[96];
    int bytes = snprintf(header, sizeof header,
                         "YUV4MPEG2 W%" PRIu32 " H%" PRIu32 " F60:1 Ip A1:1 "
                         "C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n", p->width, p->height);
    if (bytes < 0 || (size_t)bytes >= sizeof header)
        fail("Y4M header length");
    FILE *output = fopen(path, "wb");
    if (!output)
        sysfail(path);
    if (fwrite(header, 1, (size_t)bytes, output) != (size_t)bytes ||
        fwrite(frame, 1, p->sizeimage, output) != p->sizeimage)
        sysfail("write Y4M");
    if (fclose(output) == EOF)
        sysfail("close Y4M");
}

int main(int argc, char **argv)
{
    if (argc != 3) {
        fprintf(stderr, "usage: hdmi-read N output.y4m (1 <= N <= %d)\n", MAX_FRAMES);
        return EXIT_FAILURE;
    }
    char *end;
    errno = 0;
    unsigned long requested = strtoul(argv[1], &end, 10);
    if (errno || end == argv[1] || *end || !requested || requested > MAX_FRAMES)
        fail("N must be between 1 and 10000");
    // Run all four read paths even when the caller requests fewer samples.
    unsigned total = requested < REQUIRED_FRAMES ? REQUIRED_FRAMES : (unsigned)requested;
    setvbuf(stdout, NULL, _IOLBF, 0);

    int fd = open_video(O_NONBLOCK);
    const struct v4l2_pix_format format = check_ioctls(fd);
    const size_t bytes = format.sizeimage, pixels = (size_t)format.width * format.height;
    uint8_t *frame = malloc(bytes);
    if (!frame)
        sysfail("allocate frame");
    printf("video0 %" PRIu32 "x%" PRIu32 "p60 I420 bytes=%zu ioctls=ok\n",
           format.width, format.height, bytes);

    expect_count(read(fd, frame, 0), 0, "zero read");
    expect_error(pread(fd, frame, 1, 0), ESPIPE, "pread video");
    expect_error(lseek(fd, 0, SEEK_SET), ESPIPE, "lseek video");
    const int64_t start = now_ms();
    expect_error(read(fd, frame, bytes), EAGAIN, "initial nonblocking read");
    nonblocking_frame(fd, frame, bytes, VIA_POLL, true);
    check_luma(frame, pixels, 1, total);
    nonblocking_frame(fd, frame, bytes, VIA_SELECT, true);
    check_luma(frame, pixels, 2, total);
    close_video(fd);

    fd = open_video(0);
    blocking_read(fd, frame, bytes, "blocking frame read");
    check_luma(frame, pixels, 3, total);
    scatter_frame(fd, frame, bytes);
    check_luma(frame, pixels, 4, total);
    uint8_t short_buffer[4096];
    blocking_read(fd, short_buffer, sizeof short_buffer, "short frame read");
    close_video(fd);
    puts("zero/read/poll/idle-select/readv/short/ESPIPE/reopen=ok");

    if (total > REQUIRED_FRAMES) {
        fd = open_video(O_NONBLOCK);
        for (unsigned number = REQUIRED_FRAMES + 1; number <= total; ++number) {
            enum wait_mode mode = number % 2 ? VIA_POLL : VIA_SELECT;
            nonblocking_frame(fd, frame, bytes, mode, mode == VIA_SELECT);
            check_luma(frame, pixels, number, total);
        }
        close_video(fd);
    }
    const int64_t elapsed = now_ms() - start;
    save(argv[2], &format, frame);
    free(frame);
    printf("saved=%s frames=%u elapsed_ms=%" PRId64 "\n", argv[2], total, elapsed);
    return EXIT_SUCCESS;
}
