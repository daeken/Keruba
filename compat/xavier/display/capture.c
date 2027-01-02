// SPDX-License-Identifier: MIT
// Stream the looped-back HDMI output to one authenticated client. The
// receiver gets a standard Y4M file after one streaming zstd decompression.
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>
#include <linux/videodev2.h>
#include <zstd.h>

enum { WIDTH = 1920, HEIGHT = 1080, RATE = 8, MAX_FRAMES = 14400 };
static const char header[] =
    "YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n";
static uint8_t picture[6 + WIDTH * HEIGHT * 3 / 2];
static uint8_t output[128 * 1024];
static uint64_t sent;

static void fail(const char *what)
{
    perror(what);
    exit(1);
}

static int64_t now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) fail("clock_gettime");
    return t.tv_sec * 1000000LL + t.tv_nsec / 1000;
}

static void pause_until(int64_t due)
{
    int64_t delay;
    while ((delay = due - now()) > 0) {
        struct timespec t = {.tv_sec = delay / 1000000, .tv_nsec = delay % 1000000 * 1000};
        if (nanosleep(&t, NULL) && errno != EINTR) fail("nanosleep");
    }
}

static void checked(size_t code)
{
    if (ZSTD_isError(code)) {
        fprintf(stderr, "zstd: %s\n", ZSTD_getErrorName(code));
        exit(1);
    }
}

static void emit(ZSTD_CCtx *ctx, const void *data, size_t len, ZSTD_EndDirective mode)
{
    ZSTD_inBuffer in = {data, len, 0};
    size_t pending;
    do {
        ZSTD_outBuffer out = {output, sizeof output, 0};
        pending = ZSTD_compressStream2(ctx, &out, &in, mode);
        checked(pending);
        size_t pos = 0;
        while (pos < out.pos) {
            ssize_t n = write(STDOUT_FILENO, output + pos, out.pos - pos);
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) fail("write display stream");
            pos += (size_t)n;
        }
        sent += out.pos;
    } while (in.pos < in.size || pending);
}

static int capture_device(void)
{
    int fd = open("/dev/video0", O_RDONLY | O_CLOEXEC);
    if (fd < 0) fail("open /dev/video0");
    struct v4l2_format f = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    if (ioctl(fd, VIDIOC_G_FMT, &f)) fail("VIDIOC_G_FMT");
    const struct v4l2_pix_format *p = &f.fmt.pix;
    if (p->width != WIDTH || p->height != HEIGHT || p->sizeimage != sizeof picture - 6 ||
        p->bytesperline != WIDTH || p->pixelformat != V4L2_PIX_FMT_YUV420 ||
        p->field != V4L2_FIELD_NONE || p->ycbcr_enc != V4L2_YCBCR_ENC_709 ||
        p->quantization != V4L2_QUANTIZATION_LIM_RANGE) {
        fputs("expected progressive 1080p I420, BT.709 limited range\n", stderr);
        exit(1);
    }
    return fd;
}

static void frame(int fd, int test)
{
    size_t have = 6;
    do {
        ssize_t n = read(fd, picture + have, sizeof picture - have);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) fail("read capture");
        if (!n) break;
        have += (size_t)n;
        // One read per camera frame. Only stdin may fragment a single image.
        if (!test) break;
    } while (have < sizeof picture);
    if (have != sizeof picture) {
        fprintf(stderr, "short display frame (%zu bytes)\n", have - 6);
        exit(1);
    }
}

int main(int argc, char **argv)
{
    int test = argc == 3 && !strcmp(argv[1], "--stdin");
    const char *count = argc == 3 ? argv[2] : "";
    char *end;
    long limit = strtol(count, &end, 10);
    if (argc != 3 || *end || limit < 1 || limit > MAX_FRAMES ||
        (!test && strcmp(argv[1], "--console")) || isatty(STDOUT_FILENO)) {
        fputs("usage: display-capture --console|--stdin FRAMES > recording.y4m.zst\n", stderr);
        return 2;
    }
    const char *lock = "/run/keruba-console.lock";
    if (!test) {
        int64_t deadline = now() + 90000000;
        while (access(lock, F_OK)) {
            if (errno != ENOENT || now() > deadline) fail("waiting for console");
            pause_until(now() + 100000);
        }
    }
    memcpy(picture, "FRAME\n", 6);
    int fd = test ? STDIN_FILENO : capture_device();
    ZSTD_CCtx *ctx = ZSTD_createCCtx();
    if (!ctx) return 1;
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_compressionLevel, 1));
    // Keep more than one 3.1 MB frame in history so unchanged text and
    // backgrounds cost very little. Flush each frame for low latency.
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_windowLog, 23));
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_checksumFlag, 1));
    emit(ctx, header, sizeof(header) - 1, ZSTD_e_flush);
    int64_t started = now(), next = started, largest = 0, previous = started;
    long count_out = 0;
    for (; count_out < limit; ++count_out) {
        if (!test) {
            pause_until(next);
            if (access(lock, F_OK)) {
                if (errno == ENOENT) break;
                fail("console status");
            }
        }
        frame(fd, test);
        int64_t at = now();
        if (at - previous > largest) largest = at - previous;
        previous = at;
        next = at + 1000000 / RATE;
        emit(ctx, picture, sizeof picture, ZSTD_e_flush);
    }
    emit(ctx, NULL, 0, ZSTD_e_end);
    checked(ZSTD_freeCCtx(ctx));
    if (close(fd)) fail("close capture");
    fprintf(stderr, "display frames=%ld bytes=%" PRIu64 " elapsed_us=%" PRId64
            " max_gap_us=%" PRId64 "\n", count_out, sent, now() - started, largest);
    return count_out > 0 ? 0 : 1;
}
