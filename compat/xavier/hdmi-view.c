// SPDX-License-Identifier: MIT
// Live Y4M over stdout or a compact timing trace of the 1080p test card.
// Keep the original I420 frame on the board. Never write logs to the pipe.
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/videodev2.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

enum {
    WIDTH = 1920, HEIGHT = 1080, Y_BYTES = WIDTH * HEIGHT,
    FRAME_BYTES = Y_BYTES * 3 / 2, SCALE = 3, RATE = 8, MAX_COUNT = 10000,
    OUT_BYTES = FRAME_BYTES / (SCALE * SCALE)
};
static const char header[] =
    "YUV4MPEG2 W640 H360 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n";
static const char delimiter[] = "FRAME\n";
static uint8_t image[FRAME_BYTES];
static uint8_t preview[sizeof delimiter - 1 + OUT_BYTES];
_Static_assert(WIDTH == 640 * SCALE && HEIGHT == 360 * SCALE && RATE == 8, "Y4M header");

static void sysfail(const char *name)
{
    perror(name);
    exit(EXIT_FAILURE);
}

static int64_t now_us(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t))
        sysfail("clock_gettime");
    return (int64_t)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}

static void wait_until(int64_t when)
{
    for (;;) {
        int64_t left = when - now_us();
        if (left <= 0)
            return;
        struct timespec t = {.tv_sec = left / 1000000, .tv_nsec = left % 1000000 * 1000};
        if (nanosleep(&t, NULL) && errno != EINTR)
            sysfail("nanosleep");
    }
}

// Average an exact 3 by 3 square separately in each of the three planes.
static void reduce(const uint8_t *src, int width, int height, uint8_t *dst)
{
    for (int y = 0; y < height; y += SCALE) {
        for (int x = 0; x < width; x += SCALE) {
            unsigned sum = 0;
            for (int j = 0; j < SCALE; ++j) {
                const uint8_t *p = src + (y + j) * width + x;
                sum += p[0] + p[1] + p[2];
            }
            *dst++ = (uint8_t)((sum + 4) / 9);
        }
    }
}

static void send_preview(void)
{
    const int out_y = Y_BYTES / (SCALE * SCALE);
    uint8_t *dst = preview + sizeof delimiter - 1;
    reduce(image, WIDTH, HEIGHT, dst);
    for (int c = 0; c < 2; ++c)
        reduce(image + Y_BYTES + c * (Y_BYTES / 4), WIDTH / 2, HEIGHT / 2,
               dst + out_y + c * (out_y / 4));
    if (fwrite(preview, 1, sizeof preview, stdout) != sizeof preview || fflush(stdout))
        sysfail("write preview");
}

// Independent observations only. The receiver checks the expected swatches,
// gray ramp and motion sequence after capture. Each sample is two hex digits.
static void trace(int64_t elapsed)
{
    uint8_t samples[56];
    for (int i = 0; i < 8; ++i) {
        int x = 225 + 210 * i, y = 474;
        int uv = Y_BYTES + (y / 2) * (WIDTH / 2) + x / 2;
        samples[i * 3] = image[y * WIDTH + x];
        samples[i * 3 + 1] = image[uv];
        samples[i * 3 + 2] = image[uv + Y_BYTES / 4];
    }
    for (int i = 0; i < 16; ++i) {
        int x = 165 + 105 * i;
        samples[24 + i] = image[698 * WIDTH + x];
        samples[40 + i] = image[850 * WIDTH + x];
    }
    const char digits[] = "0123456789abcdef";
    char encoded[sizeof samples * 2 + 1];
    for (size_t i = 0; i < sizeof samples; ++i) {
        encoded[2 * i] = digits[samples[i] >> 4];
        encoded[2 * i + 1] = digits[samples[i] & 15];
    }
    encoded[sizeof samples * 2] = '\0';
    if (printf("%" PRId64 " %s\n", elapsed, encoded) < 0)
        sysfail("write samples");
}

static int open_capture(void)
{
    int fd = open("/dev/video0", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        sysfail("open /dev/video0");
    struct v4l2_format fmt = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    if (ioctl(fd, VIDIOC_G_FMT, &fmt))
        sysfail("VIDIOC_G_FMT");
    const struct v4l2_pix_format *p = &fmt.fmt.pix;
    if (p->width != WIDTH || p->height != HEIGHT || p->sizeimage != FRAME_BYTES ||
        p->bytesperline != WIDTH || p->pixelformat != V4L2_PIX_FMT_YUV420 ||
        p->field != V4L2_FIELD_NONE || p->ycbcr_enc != V4L2_YCBCR_ENC_709 ||
        p->quantization != V4L2_QUANTIZATION_LIM_RANGE) {
        fputs("expected progressive 1080p I420, BT.709 limited range\n", stderr);
        exit(EXIT_FAILURE);
    }
    return fd;
}

int main(int argc, char **argv)
{
    bool samples = argc == 3 && !strcmp(argv[1], "--samples");
    const char *arg = samples || argc == 2 ? argv[argc - 1] : "";
    char *end;
    errno = 0;
    long count = strtol(arg, &end, 10);
    if (errno || *end || count < 1 || count > MAX_COUNT || isatty(STDOUT_FILENO)) {
        fprintf(stderr, "usage: hdmi-view [--samples] N > file (1 <= N <= %d)\n", MAX_COUNT);
        return 2;
    }
    int fd = open_capture();
    if (!samples) {
        memcpy(preview, delimiter, sizeof delimiter - 1);
        if (fwrite(header, 1, sizeof header - 1, stdout) != sizeof header - 1)
            sysfail("write header");
    }
    const int64_t period = 1000000 / RATE;
    int64_t start = now_us(), due = start, last = start, max_gap = 0;
    for (long i = 0; i < count; ++i) {
        if (!samples)
            wait_until(due);
        ssize_t bytes;
        do {
            bytes = read(fd, image, sizeof image);
        } while (bytes < 0 && errno == EINTR);
        if (bytes < 0)
            sysfail("read /dev/video0");
        if ((size_t)bytes != sizeof image) {
            fprintf(stderr, "short frame %ld (%zd bytes)\n", i + 1, bytes);
            return 1;
        }
        int64_t at = now_us();
        if (at - last > max_gap)
            max_gap = at - last;
        last = at;
        if (samples) {
            trace(at - start);
        } else {
            send_preview();
            due += period;
            // Avoid a burst of catch-up reads after a slow consumer.
            if (at > due)
                due = at + period;
        }
    }
    if (fflush(stdout) || ferror(stdout))
        sysfail("finish output");
    if (close(fd))
        sysfail("close video");
    fprintf(stderr, "%s frames=%ld elapsed_us=%" PRId64 " max_gap_us=%" PRId64 "\n",
            samples ? "samples" : "preview", count, last - start, max_gap);
    return 0;
}
