// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include "image.h"

#include <errno.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static volatile sig_atomic_t interrupted;

static void stop(int number)
{
    interrupted = number;
}

static void usage(FILE *stream)
{
    fputs("usage: kms-present [--ms N] IMAGE.ppm\n", stream);
}

static int hold(unsigned ms)
{
    struct timespec delay = {.tv_sec = ms / 1000, .tv_nsec = ms % 1000 * 1000000L};
    while (!interrupted && nanosleep(&delay, &delay) < 0)
        if (errno != EINTR)
            return -1;
    return 0;
}

int main(int argc, char **argv)
{
    unsigned ms = 8000;
    int arg = 1;
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        usage(stdout);
        return 0;
    }
    if (argc >= 3 && !strcmp(argv[arg], "--ms")) {
        const char *value = argv[++arg];
        char *end = NULL;
        errno = 0;
        unsigned long parsed = strtoul(value, &end, 10);
        if (*value < '0' || *value > '9' || *end || errno || parsed > 600000) {
            usage(stderr);
            return 2;
        }
        ms = (unsigned)parsed;
        ++arg;
    }
    if (argc != arg + 1 || argv[arg][0] == '-') {
        usage(stderr);
        return 2;
    }

    FILE *file = fopen(argv[arg], "rb");
    if (!file) {
        perror(argv[arg]);
        return 1;
    }
    struct ppm_image image;
    int status = ppm_read(file, &image);
    if (status)
        perror("read P6 image");
    fclose(file);
    if (status)
        return 1;

    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    struct present *display = NULL;
    if (sigaction(SIGINT, &action, NULL) < 0 || sigaction(SIGTERM, &action, NULL) < 0) {
        perror("sigaction");
        status = -1;
    } else if (present_open(&display, NULL)) {
        perror("open 1080p HDMI display");
        status = -1;
    } else {
        // Show the same image through the initial modeset and one event-driven flip.
        for (int frame = 0; frame < 2 && !interrupted; ++frame) {
            if (present_frame(display, image.rgb, image.bytes,
                              (size_t)image.width * PRESENT_RGB24,
                              image.width, image.height, PRESENT_RGB24)) {
                perror("present HDMI frame");
                status = -1;
                break;
            }
        }
        if (!status && !interrupted) {
            printf("displayed %ux%u, holding for %u ms\n", image.width, image.height, ms);
            fflush(stdout);
            if (hold(ms)) {
                perror("hold HDMI frame");
                status = -1;
            }
        }
    }
    if (present_close(display)) {
        perror("restore HDMI display");
        status = -1;
    }
    free(image.rgb);
    if (interrupted)
        return 128 + interrupted;
    if (status)
        return 1;
    puts("HDMI restored");
    return 0;
}
