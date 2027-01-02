// SPDX-License-Identifier: MIT
// Exercise libdrm's legacy vblank interface on Xavier's first CRTC.
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>
#include <xf86drm.h>

enum { RELATIVE_WAITS = 30, SLEEP_MS = 120 };
static const uint64_t second_ns = UINT64_C(1000000000);
static const uint64_t min_frame_ns = UINT64_C(16200000);
static const uint64_t max_frame_ns = UINT64_C(17200000);
static const uint64_t max_age_ns = UINT64_C(100000000);
static const uint64_t max_future_ns = UINT64_C(2000000);
static const uint64_t event_timeout_ns = UINT64_C(2000000000);

struct sample {
    uint32_t sequence;
    uint64_t ns;
};

static struct {
    int fd;
    unsigned int hits;
    struct sample sample;
} event;
static char event_cookie;

static void check(bool ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "kms-vblank: %s\n", what);
        exit(EXIT_FAILURE);
    }
}

static void sysfail(const char *what)
{
    fprintf(stderr, "kms-vblank: %s: %s\n", what, strerror(errno));
    exit(EXIT_FAILURE);
}

static uint64_t monotonic(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) < 0)
        sysfail("clock_gettime");
    return (uint64_t)ts.tv_sec * second_ns + (uint64_t)ts.tv_nsec;
}

static uint64_t stamp(uint64_t sec, uint64_t usec)
{
    check(usec < 1000000 && sec <= (UINT64_MAX - usec * 1000) / second_ns,
          "invalid vblank timestamp");
    return sec * second_ns + usec * 1000;
}

static void check_clock(struct sample sample)
{
    uint64_t seen = monotonic();
    check(sample.ns != 0 &&
          (sample.ns > seen ? sample.ns - seen <= max_future_ns
                            : seen - sample.ns <= max_age_ns),
          "vblank timestamp outside the local monotonic clock window");
}

static drmVBlank request(drmVBlankSeqType flags, uint32_t sequence, void *cookie)
{
    return (drmVBlank){.request = {
        .type = flags,
        .sequence = sequence,
        .signal = (unsigned long)(uintptr_t)cookie,
    }};
}

static struct sample wait_vblank(int fd, drmVBlankSeqType flags,
                                 uint32_t sequence, const char *what)
{
    drmVBlank value = request(flags, sequence, NULL);
    if (drmWaitVBlank(fd, &value) != 0)
        sysfail(what);
    check(value.reply.tval_sec >= 0 && value.reply.tval_usec >= 0,
          "negative vblank timestamp");
    struct sample sample = {
        .sequence = value.reply.sequence,
        .ns = stamp((uint64_t)value.reply.tval_sec, (uint64_t)value.reply.tval_usec),
    };
    check_clock(sample);
    return sample;
}

static uint32_t check_timeline(struct sample previous, struct sample current,
                               uint32_t minimum)
{
    uint32_t frames = current.sequence - previous.sequence;
    check(frames >= minimum && frames <= INT32_MAX, "vblank sequence failed to advance");
    check(current.ns >= previous.ns, "vblank timestamp went backwards");
    uint64_t elapsed = current.ns - previous.ns;
    if (elapsed < (uint64_t)frames * min_frame_ns || elapsed > (uint64_t)frames * max_frame_ns) {
        fprintf(stderr, "kms-vblank: %" PRIu32 " frames in %" PRIu64 " ns outside 1080p59.94 tolerance\n",
                frames, elapsed);
        exit(EXIT_FAILURE);
    }
    return frames;
}

static void expect_einval(int fd, drmVBlankSeqType flags, const char *what)
{
    drmVBlank value = request(flags, 0, NULL);
    errno = 0;
    int rc = drmWaitVBlank(fd, &value);
    if (rc == -EINVAL || (rc == -1 && errno == EINVAL))
        return;
    fprintf(stderr, "kms-vblank: %s: expected EINVAL, got %d (errno=%d)\n", what, rc, errno);
    exit(EXIT_FAILURE);
}

static uint64_t sleep_for_frames(void)
{
    struct timespec delay = {.tv_nsec = SLEEP_MS * 1000000L};
    uint64_t start = monotonic();
    while (nanosleep(&delay, &delay) < 0) {
        if (errno != EINTR)
            sysfail("nanosleep");
    }
    return monotonic() - start;
}

static void timed_out(int signo)
{
    (void)signo;
    static const char message[] = "kms-vblank: test deadline expired\n";
    (void)write(STDERR_FILENO, message, sizeof(message) - 1);
    _exit(124);
}

static void vblank_handler(int fd, unsigned int sequence, unsigned int sec,
                           unsigned int usec, void *cookie)
{
    check(fd == event.fd && cookie == &event_cookie && event.hits == 0,
          "unexpected vblank event or cookie");
    event.sample = (struct sample){.sequence = sequence, .ns = stamp(sec, usec)};
    event.hits++;
}

static struct sample get_event(int fd, struct sample before)
{
    drmEventContext context = {
        .version = DRM_EVENT_CONTEXT_VERSION,
        .vblank_handler = vblank_handler,
    };
    event.fd = fd;
    drmVBlank queued = request(DRM_VBLANK_RELATIVE | DRM_VBLANK_EVENT, 2, &event_cookie);
    if (drmWaitVBlank(fd, &queued) != 0)
        sysfail("queue vblank event");

    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    uint64_t deadline = monotonic() + event_timeout_ns;
    while (event.hits == 0) {
        uint64_t now = monotonic();
        check(now < deadline, "vblank event timed out");
        int remaining_ms = (int)((deadline - now + 999999) / 1000000);
        int rc = poll(&pfd, 1, remaining_ms);
        if (rc < 0 && errno == EINTR)
            continue;
        if (rc < 0)
            sysfail("poll vblank event");
        check(rc == 1 && (pfd.revents & POLLIN) &&
              !(pfd.revents & (POLLERR | POLLHUP | POLLNVAL)), "vblank event was not readable");
        if (drmHandleEvent(fd, &context) != 0)
            sysfail("drmHandleEvent");
    }
    check_clock(event.sample);
    check_timeline(before, event.sample, 2);
    return event.sample;
}

int main(int argc, char **argv)
{
    bool idle = argc == 2 && !strcmp(argv[1], "--idle");
    check(argc == 1 || idle, "expected zero arguments or --idle");
    struct sigaction watchdog = {.sa_handler = timed_out};
    if (sigemptyset(&watchdog.sa_mask) < 0 || sigaction(SIGALRM, &watchdog, NULL) < 0)
        sysfail("sigaction");
    struct itimerval limit = {.it_value = {.tv_sec = idle ? 75 : 15}};
    if (setitimer(ITIMER_REAL, &limit, NULL) < 0)
        sysfail("arm watchdog");

    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0)
        sysfail("open /dev/dri/card0");
    uint64_t cap = 0;
    if (drmGetCap(fd, DRM_CAP_TIMESTAMP_MONOTONIC, &cap) != 0)
        sysfail("DRM_CAP_TIMESTAMP_MONOTONIC");
    check(cap == 1, "driver did not advertise monotonic DRM timestamps");

    expect_einval(fd, DRM_VBLANK_RELATIVE | DRM_VBLANK_SIGNAL, "unsupported signal flag");
    expect_einval(fd, DRM_VBLANK_RELATIVE | (1U << 23), "unknown vblank flag");
    expect_einval(fd, DRM_VBLANK_RELATIVE | DRM_VBLANK_SECONDARY, "secondary CRTC");
    expect_einval(fd, DRM_VBLANK_RELATIVE | (1U << DRM_VBLANK_HIGH_CRTC_SHIFT),
                  "encoded nonzero CRTC index");

    struct sample initial = wait_vblank(fd, DRM_VBLANK_RELATIVE, 0, "initial vblank query");
    struct sample previous = initial;
    for (unsigned int i = 0; i < RELATIVE_WAITS; i++) {
        struct sample next = wait_vblank(fd, DRM_VBLANK_RELATIVE, 1, "relative-one vblank");
        check_timeline(previous, next, 1);
        previous = next;
    }
    uint32_t frames = check_timeline(initial, previous, RELATIVE_WAITS);
    printf("kms-vblank: %d relative waits, %" PRIu32 " frames, %" PRIu64 " ns per frame\n",
           RELATIVE_WAITS, frames, (previous.ns - initial.ns) / frames);

    for (unsigned int i = 0; i < 2; i++) {
        struct sample next = wait_vblank(fd, DRM_VBLANK_ABSOLUTE, previous.sequence + 2,
                                        "absolute vblank");
        check_timeline(previous, next, 2);
        previous = next;
    }
    struct sample current = wait_vblank(fd, DRM_VBLANK_RELATIVE, 0, "relative-zero vblank");
    check_timeline(previous, current, 0);
    previous = wait_vblank(fd, DRM_VBLANK_ABSOLUTE | DRM_VBLANK_NEXTONMISS,
                           current.sequence - 1, "missed absolute vblank");
    check_timeline(current, previous, 1);

    uint64_t slept = sleep_for_frames();
    current = wait_vblank(fd, DRM_VBLANK_RELATIVE, 0, "query after missing frames");
    uint64_t missed = slept / max_frame_ns;
    check(missed >= 3 && missed <= INT32_MAX, "unexpected sleep duration");
    frames = check_timeline(previous, current, (uint32_t)(missed - 1));
    printf("kms-vblank: %" PRIu32 " frames across %" PRIu64 " ns asleep\n", frames, slept);

    struct sample delivered = get_event(fd, current);
    struct sample latest = wait_vblank(fd, DRM_VBLANK_RELATIVE, 0, "query after vblank event");
    check_timeline(delivered, latest, 0);
    printf("kms-vblank: event sequence=%" PRIu32 " monotonic_ns=%" PRIu64 "\n",
           delivered.sequence, delivered.ns);

    if (close(fd) < 0)
        sysfail("close card");
    if (idle) {
        // Let both the original time calibration and its maximum gap
        // expire with no owner. The independent display keeps refreshing.
        struct timespec gap = {.tv_sec = 50};
        while (nanosleep(&gap, &gap) < 0)
            if (errno != EINTR)
                sysfail("idle wait");
        fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC | O_NONBLOCK);
        if (fd < 0)
            sysfail("reopen after idle");
        struct sample resumed = wait_vblank(fd, DRM_VBLANK_RELATIVE, 0, "idle query");
        uint32_t ticks = check_timeline(latest, resumed, 2990);
        uint64_t elapsed = resumed.ns - latest.ns;
        uint64_t expected = ((elapsed + 8341706) / 16683413);
        printf("kms-vblank: idle frames=%" PRIu32 " elapsed_ns=%" PRIu64
               " expected=%" PRIu64 "\n", ticks, elapsed, expected);
        check(ticks == expected, "lost frame count while the display was closed");
        if (close(fd) < 0)
            sysfail("close after idle");
    }
    limit.it_value.tv_sec = 0;
    if (setitimer(ITIMER_REAL, &limit, NULL) < 0)
        sysfail("disarm watchdog");
    puts("kms-vblank ok");
    return EXIT_SUCCESS;
}
