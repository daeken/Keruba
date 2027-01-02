// SPDX-License-Identifier: MIT
#include "orbit.h"
#include "window.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

_Static_assert((int)ORBIT_WIDTH == (int)RGBA_WIDTH && (int)ORBIT_HEIGHT == (int)RGBA_HEIGHT,
               "Orbit and Wayland frame sizes differ");

static bool present_frame(void *context, const uint8_t *rgba, unsigned width, unsigned height,
                          size_t stride, uint32_t frame)
{
    (void)context;
    return window_present(rgba, width, height, stride, frame);
}

static bool number(const char *text, uint32_t *out)
{
    if (!*text || strspn(text, "0123456789") != strlen(text))
        return false;
    errno = 0;
    unsigned long long n = strtoull(text, NULL, 10);
    if (errno || n > UINT32_MAX)
        return false;
    *out = (uint32_t)n;
    return true;
}

static void usage(FILE *file)
{
    fputs("Usage nvk-orbit-wayland [--frame N] [--frames N] [--hold-ms N] [--ppm PATH]\n"
          "      nvk-orbit-wayland --rgba-stdin [--frames N] [--hold-ms N]\n", file);
}

int main(int argc, char **argv)
{
    struct orbit_options options = {.frames = 1};
    uint32_t hold_ms = 3000;
    bool first = false, frames = false, delay = false, rgba_stdin = false;
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        usage(stdout);
        return 0;
    }
    for (int i = 1; i < argc; ++i) {
        const char *arg = argv[i];
        if (!strcmp(arg, "--frame") && !first && i + 1 < argc && number(argv[i + 1], &options.first_frame)) {
            first = true;
            ++i;
        } else if (!strcmp(arg, "--frames") && !frames && i + 1 < argc &&
                   number(argv[i + 1], &options.frames) && options.frames != 0) {
            frames = true;
            ++i;
        } else if (!strcmp(arg, "--hold-ms") && !delay && i + 1 < argc && number(argv[i + 1], &hold_ms)) {
            delay = true;
            ++i;
        } else if (!strcmp(arg, "--rgba-stdin") && !rgba_stdin) {
            rgba_stdin = true;
        } else if (!strcmp(arg, "--ppm") && !options.ppm && i + 1 < argc && argv[i + 1][0]) {
            options.ppm = argv[++i];
        } else {
            usage(stderr);
            return 2;
        }
    }
    if ((rgba_stdin && (first || options.ppm)) || options.frames - 1 > UINT32_MAX - options.first_frame) {
        usage(stderr);
        return 2;
    }
    int status = window_open(rgba_stdin ? "Keruba • CUDA on Wayland" : "Orbital Dawn",
                             rgba_stdin ? "org.keruba.Tide" : "org.keruba.Orbit");
    if (status)
        return status;
    status = rgba_stdin ? window_stream(options.frames) : orbit_run(&options, present_frame, NULL);
    return window_finish(status, hold_ms);
}
