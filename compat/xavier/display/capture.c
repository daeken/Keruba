// SPDX-License-Identifier: MIT
// Stream the looped-back HDMI output to one authenticated client. The
// receiver gets a standard Y4M file after one streaming zstd decompression.
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>
#include <linux/videodev2.h>
#include <zstd.h>

#ifdef __ARM_NEON
#include <arm_neon.h>
#endif

enum {
    WIDTH = 1920, HEIGHT = 1080, HALF_WIDTH = WIDTH / 2, HALF_HEIGHT = HEIGHT / 2,
    RATE = 8, MAX_FRAMES = 14400,
};
static const char full_header[] =
    "YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n";
static const char half_header[] =
    "YUV4MPEG2 W960 H540 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n";
static uint8_t picture[6 + WIDTH * HEIGHT * 3 / 2];
static uint8_t half_picture[6 + HALF_WIDTH * HALF_HEIGHT * 3 / 2];
static uint8_t output[128 * 1024];
static uint64_t sent;
#ifdef KERUBA_CAPTURE_TIMINGS
// Collect wall times without a second pipe write on the per-frame path.
// Scheduling delays are included in the operation that was interrupted.
struct sample {
    int64_t start, acquired, ready, done, output;
    uint64_t bytes;
    unsigned calls;
};
static struct sample samples[MAX_FRAMES];
static int64_t output_us;
static unsigned write_calls;
#endif

static void half_plane(const uint8_t *restrict src, uint8_t *restrict dst,
                       unsigned width, unsigned height)
{
    for (unsigned y = 0; y < height; y += 2) {
        const uint8_t *top = src + y * width;
        const uint8_t *bottom = top + width;
        unsigned x = 0;
#ifdef __ARM_NEON
        for (; x + 16 <= width; x += 16) {
            uint16x8_t a = vpaddlq_u8(vld1q_u8(top + x));
            uint16x8_t b = vpaddlq_u8(vld1q_u8(bottom + x));
            vst1_u8(dst, vrshrn_n_u16(vaddq_u16(a, b), 2));
            dst += 8;
        }
#endif
        for (; x < width; x += 2)
            *dst++ = (top[x] + top[x + 1] + bottom[x] + bottom[x + 1] + 2) / 4;
    }
}

static void downsample(void)
{
    const size_t luma = WIDTH * HEIGHT, half_luma = HALF_WIDTH * HALF_HEIGHT;
    half_plane(picture + 6, half_picture + 6, WIDTH, HEIGHT);
    for (size_t i = 0; i < 2; ++i)
        half_plane(picture + 6 + luma + i * luma / 4,
                   half_picture + 6 + half_luma + i * half_luma / 4, WIDTH / 2, HEIGHT / 2);
}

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
#ifdef KERUBA_CAPTURE_TIMINGS
        int64_t write_start = now();
#endif
        while (pos < out.pos) {
#ifdef KERUBA_CAPTURE_TIMINGS
            write_calls++;
#endif
            ssize_t n = write(STDOUT_FILENO, output + pos, out.pos - pos);
            if (n < 0 && errno == EINTR) continue;
            if (n <= 0) fail("write display stream");
            pos += (size_t)n;
        }
#ifdef KERUBA_CAPTURE_TIMINGS
        output_us += now() - write_start;
#endif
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
    const char *mode = argc == 3 ? argv[1] : "";
    bool test = !strcmp(mode, "--stdin") || !strcmp(mode, "--stdin-half");
    bool half = !strcmp(mode, "--stdin-half") || !strcmp(mode, "--console-half");
    const char *count = argc == 3 ? argv[2] : "";
    char *end;
    long limit = strtol(count, &end, 10);
    if (argc != 3 || *end || limit < 1 || limit > MAX_FRAMES ||
        (!test && !half && strcmp(mode, "--console")) || isatty(STDOUT_FILENO)) {
        fputs("usage: display-capture --console|--console-half|--stdin|--stdin-half "
              "FRAMES > recording.y4m.zst\n", stderr);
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
    memcpy(half_picture, picture, 6);
    const char *header = half ? half_header : full_header;
    const uint8_t *stream_picture = half ? half_picture : picture;
    size_t stream_size = half ? sizeof half_picture : sizeof picture;
    int fd = test ? STDIN_FILENO : capture_device();
    ZSTD_CCtx *ctx = ZSTD_createCCtx();
    if (!ctx) return 1;
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_compressionLevel, 1));
    // Keep more than one 3.1 MB frame in history so unchanged text and
    // backgrounds cost very little. Flush each frame for low latency.
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_windowLog, 23));
    // The window alone does not make an earlier picture findable. At
    // level 1 the default hash table can lose nearly all matches for a
    // paused, detailed 540p scene. Use 2^18 entries (1 MiB) for both modes.
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_hashLog, 18));
    checked(ZSTD_CCtx_setParameter(ctx, ZSTD_c_checksumFlag, 1));
    emit(ctx, header, strlen(header), ZSTD_e_flush);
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
#ifdef KERUBA_CAPTURE_TIMINGS
        struct sample *s = &samples[count_out];
        uint64_t before = sent;
        output_us = 0;
        write_calls = 0;
        s->start = now();
#endif
        frame(fd, test);
        int64_t at = now();
        if (at - previous > largest) largest = at - previous;
        previous = at;
        next = at + 1000000 / RATE;
        if (half) downsample();
#ifdef KERUBA_CAPTURE_TIMINGS
        s->acquired = at;
        s->ready = now();
#endif
        emit(ctx, stream_picture, stream_size, ZSTD_e_flush);
#ifdef KERUBA_CAPTURE_TIMINGS
        s->done = now();
        s->output = output_us;
        s->bytes = sent - before;
        s->calls = write_calls;
#endif
    }
    emit(ctx, NULL, 0, ZSTD_e_end);
    checked(ZSTD_freeCCtx(ctx));
    if (close(fd)) fail("close capture");
    fprintf(stderr, "display frames=%ld bytes=%" PRIu64 " elapsed_us=%" PRId64
            " max_gap_us=%" PRId64 "\n", count_out, sent, now() - started, largest);
#ifdef KERUBA_CAPTURE_TIMINGS
    for (long i = 0; i < count_out; i++) {
        const struct sample *s = &samples[i];
        fprintf(stderr, "display-timing %ld %" PRId64 " %" PRId64 " %" PRId64
                " %" PRId64 " %" PRId64 " %" PRIu64 " %u\n",
                i, s->start - started, s->acquired - s->start, s->ready - s->acquired,
                s->done - s->ready - s->output, s->output, s->bytes, s->calls);
    }
#endif
    return count_out > 0 ? 0 : 1;
}
