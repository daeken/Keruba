// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include "orbit.h"
#include "present.h"

#include <errno.h>
#include <inttypes.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

struct options {
    struct orbit_options orbit;
    uint32_t hold_ms;
    bool display_first;
};

struct session {
    struct present *display;
    uint32_t frames;
    bool primed;
    bool restore_failed;
    uint64_t start_ns;
};

static struct session current;
static volatile sig_atomic_t interrupted;

static void stop(int signal_number)
{
    interrupted = signal_number;
}

static uint64_t now_ns(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return 0;
    return (uint64_t)now.tv_sec * UINT64_C(1000000000) + (uint64_t)now.tv_nsec;
}

static void restore(void)
{
    if (!current.display)
        return;
    struct present *display = current.display;
    current.display = NULL;
    if (present_close(display)) {
        perror("Restore HDMI display");
        current.restore_failed = true;
    }
    uint64_t end = now_ns();
    double elapsed_ms = end >= current.start_ns ? (double)(end - current.start_ns) / 1000000.0 : 0.0;
    printf("hdmi_frames=%" PRIu32 " priming_frames=%u elapsed_ms=%.3f restore=%s\n",
           current.frames, (unsigned)current.primed, elapsed_ms,
           current.restore_failed ? "failed" : "ok");
}

static bool show_frame(void *context, const uint8_t *rgba, unsigned width, unsigned height,
                       size_t stride, uint32_t frame)
{
    struct session *session = context;
    if (interrupted)
        return false;
    const size_t row_bytes = ORBIT_WIDTH * PRESENT_RGBA32;
    if (width != ORBIT_WIDTH || height != ORBIT_HEIGHT || stride < row_bytes ||
        height - 1 > (SIZE_MAX - row_bytes) / stride) {
        fputs("Invalid RGBA8 frame geometry\n", stderr);
        return false;
    }
    const size_t bytes = (height - 1) * stride + row_bytes;
    if (present_frame(session->display, rgba, bytes, stride, width, height, PRESENT_RGBA32)) {
        int error = errno;
        fprintf(stderr, "HDMI presentation failed at frame=%" PRIu32 " (%s)\n", frame, strerror(error));
        return false;
    }
    if (++session->frames == 1)
        printf("hdmi_first_frame=%" PRIu32 " operation=%s\n", frame, session->primed ? "page-flip" : "modeset");
    return !interrupted;
}

static int hold(uint32_t ms)
{
    struct timespec delay = {.tv_sec = ms / 1000, .tv_nsec = ms % 1000 * 1000000L};
    while (!interrupted && nanosleep(&delay, &delay) < 0) {
        if (errno != EINTR)
            return -1;
    }
    return 0;
}

static void usage(FILE *file)
{
    fputs("Usage nvk-orbit-kms [--frame N] [--frames N] [--hold-ms N] [--ppm PATH] [--display-first]\n", file);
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

static bool parse(int argc, char **argv, struct options *options)
{
    bool first = false, frames = false, hold_ms = false;
    for (int i = 1; i < argc; i++) {
        const char *arg = argv[i];
        if (!strcmp(arg, "--display-first") && !options->display_first) {
            options->display_first = true;
        } else if (!strcmp(arg, "--frame") && !first && i + 1 < argc &&
                   number(argv[i + 1], &options->orbit.first_frame)) {
            first = true;
            i++;
        } else if (!strcmp(arg, "--frames") && !frames && i + 1 < argc &&
                   number(argv[i + 1], &options->orbit.frames) && options->orbit.frames != 0) {
            frames = true;
            i++;
        } else if (!strcmp(arg, "--hold-ms") && !hold_ms && i + 1 < argc &&
                   number(argv[i + 1], &options->hold_ms)) {
            hold_ms = true;
            i++;
        } else if (!strcmp(arg, "--ppm") && !options->orbit.ppm && i + 1 < argc && argv[i + 1][0]) {
            options->orbit.ppm = argv[++i];
        } else {
            return false;
        }
    }
    return options->orbit.frames - 1 <= UINT32_MAX - options->orbit.first_frame;
}

int main(int argc, char **argv)
{
    struct options options = {.orbit = {.frames = 1}, .hold_ms = 3000};
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        usage(stdout);
        return 0;
    }
    if (!parse(argc, argv, &options)) {
        usage(stderr);
        return 2;
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGINT, &action, NULL) || sigaction(SIGTERM, &action, NULL) ||
        sigaction(SIGHUP, &action, NULL)) {
        perror("Install HDMI interruption handlers");
        return 2;
    }
    // The renderer exits directly on a fatal Vulkan failure. Its normal
    // return paths also close explicitly so restoration errors get a status.
    if (atexit(restore)) {
        fputs("Could not register HDMI restoration\n", stderr);
        return 2;
    }
    current.start_ns = now_ns();
    if (!current.start_ns) {
        perror("Read monotonic clock");
        return 2;
    }
    printf("hdmi_node=/dev/dri/card0 first_scanout=%s requested_frames=%" PRIu32 " hold_ms=%" PRIu32 "\n",
           options.display_first ? "black-before-vulkan" : "render-callback",
           options.orbit.frames, options.hold_ms);
    if (present_open(&current.display, NULL)) {
        perror("Open 1080p HDMI display");
        return 1;
    }
    puts("hdmi_open=ok");
    if (options.display_first && !interrupted) {
        static const uint8_t black[] = {0, 0, 0, 255};
        if (present_frame(current.display, black, sizeof(black), sizeof(black), 1, 1, PRESENT_RGBA32)) {
            perror("Present initial HDMI black frame");
            restore();
            return 1;
        }
        current.primed = true;
        puts("hdmi_black_before_vulkan=ok");
    }
    int status = interrupted ? 1 : orbit_run(&options.orbit, show_frame, &current);
    if (status == 0 && !interrupted && hold(options.hold_ms)) {
        perror("Hold final HDMI frame");
        status = 1;
    }
    restore();
    if (interrupted)
        return 128 + interrupted;
    return status ? status : current.restore_failed;
}
