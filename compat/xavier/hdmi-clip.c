// SPDX-License-Identifier: MIT
// Sample eight seconds of the physical 1080p loopback at 8 Hz.
// The first argument is a fresh Y4M file. Use a RAM filesystem with
// at least 200 MiB free. Measure elapsed time separately for each read.
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/videodev2.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>

enum { WIDTH = 1920, HEIGHT = 1080, BYTES = WIDTH * HEIGHT * 3 / 2, FRAMES = 64 };
static const char header[] =
    "YUV4MPEG2 W1920 H1080 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n";

static void die(const char *what)
{
    perror(what);
    exit(EXIT_FAILURE);
}

static int64_t now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t))
        die("clock_gettime");
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void wait_until(int64_t when)
{
    for (;;) {
        int64_t left = when - now();
        if (left <= 0)
            return;
        struct timespec t = { .tv_sec = left / 1000000000, .tv_nsec = left % 1000000000 };
        if (nanosleep(&t, NULL) == -1 && errno != EINTR)
            die("nanosleep");
    }
}

static void put(FILE *out, const void *bytes, size_t count)
{
    if (fwrite(bytes, 1, count, out) != count)
        die("write clip");
}

int main(int argc, char **argv)
{
    if (argc != 2) {
        fputs("usage: hdmi-clip new-file.y4m\n", stderr);
        return 2;
    }
    int fd = open("/dev/video0", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        die("open video0");
    struct v4l2_format fmt = {.type = V4L2_BUF_TYPE_VIDEO_CAPTURE};
    if (ioctl(fd, VIDIOC_G_FMT, &fmt))
        die("VIDIOC_G_FMT");
    struct v4l2_pix_format *p = &fmt.fmt.pix;
    if (p->width != WIDTH || p->height != HEIGHT || p->sizeimage != BYTES ||
        p->pixelformat != V4L2_PIX_FMT_YUV420 || p->bytesperline != WIDTH ||
        p->field != V4L2_FIELD_NONE || p->quantization != V4L2_QUANTIZATION_LIM_RANGE ||
        p->ycbcr_enc != V4L2_YCBCR_ENC_709) {
        fputs("expected progressive 1080p I420, BT.709 limited range\n", stderr);
        return 1;
    }

    // Delay file output until sampling is over. Neither disk performance
    // nor serial output should determine when the client reads video0.
    uint8_t *buffer = malloc((size_t)FRAMES * BYTES);
    if (!buffer)
        die("allocate clip");
    FILE *out = fopen(argv[1], "wbx");
    if (!out)
        die("open clip");
    int64_t arrival[FRAMES];
    int64_t start = now();
    for (int i = 0; i < FRAMES; ++i) {
        wait_until(start + (int64_t)i * 125000000);
        ssize_t n = read(fd, buffer + (size_t)i * BYTES, BYTES);
        if (n < 0)
            die("read video0");
        if (n != BYTES) {
            fprintf(stderr, "frame %d got %zd bytes\n", i, n);
            return 1;
        }
        arrival[i] = (now() - start) / 1000;
    }
    if (close(fd))
        die("close video0");
    put(out, header, sizeof header - 1);
    for (int i = 0; i < FRAMES; ++i) {
        put(out, "FRAME\n", 6);
        put(out, buffer + (size_t)i * BYTES, BYTES);
    }
    if (fclose(out))
        die("close clip");
    free(buffer);
    for (int i = 0; i < FRAMES; i += 8) {
        printf("clip %02d us", i);
        for (int j = i; j < i + 8; ++j)
            printf(" %" PRId64, arrival[j]);
        putchar('\n');
    }
    printf("clip frames=%d bytes=%zu\n", FRAMES, sizeof header - 1 + FRAMES * (BYTES + 6));
    return 0;
}
