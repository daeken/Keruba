/* SPDX-License-Identifier: MIT */
/* Fixed-work CPU blocks and periodic timer latency on the same monotonic clock. */
#ifdef __linux__
#define _GNU_SOURCE
#else
#define _POSIX_C_SOURCE 200809L
#endif
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define NS_PER_MS UINT64_C(1000000)
#define NS_PER_SEC (1000 * NS_PER_MS)
#define STEPS_PER_BLOCK (1u << 20)

struct window {
    uint64_t start;
    uint64_t end;
    uint64_t period;
};

struct heartbeat {
    uint64_t wakes;
    uint64_t missed;
    uint64_t max_late_ns;
};

struct burner {
    uint64_t blocks;
    uint64_t checksum;
    uint64_t start_late_ns;
    uint64_t wall_ns;
    uint64_t cpu_ns;
};

struct sibling {
    int ready;
    int release;
};

static void fail(const char *name)
{
    perror(name);
    exit(1);
}

static uint64_t time_ns(clockid_t clock)
{
    struct timespec value;
    if (clock_gettime(clock, &value) != 0)
        fail("clock_gettime");
    return (uint64_t)value.tv_sec * NS_PER_SEC + (uint64_t)value.tv_nsec;
}

static struct timespec timespec_ns(uint64_t value)
{
    return (struct timespec){(time_t)(value / NS_PER_SEC), (long)(value % NS_PER_SEC)};
}

static void sleep_until(uint64_t deadline)
{
#ifdef __linux__
    const struct timespec target = timespec_ns(deadline);
    int error;
    do {
        error = clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &target, NULL);
    } while (error == EINTR);
    if (error != 0) {
        errno = error;
        fail("clock_nanosleep");
    }
#else
    /* The portable host smoke uses the same monotonic deadlines. */
    for (;;) {
        const uint64_t now = time_ns(CLOCK_MONOTONIC);
        if (now >= deadline)
            return;
        const struct timespec remaining = timespec_ns(deadline - now);
        if (nanosleep(&remaining, NULL) < 0 && errno != EINTR)
            fail("nanosleep");
    }
#endif
}

static void pin_cpu(int cpu, const char *name)
{
    if (cpu < 0)
        return;
#ifdef __linux__
    cpu_set_t mask;
    if (cpu >= CPU_SETSIZE) {
        errno = EINVAL;
        fail(name);
    }
    CPU_ZERO(&mask);
    CPU_SET(cpu, &mask);
    if (sched_setaffinity(0, sizeof(mask), &mask) != 0)
        fail(name);
#else
    errno = ENOTSUP;
    fail(name);
#endif
}

static void exact_read(int fd, void *data, size_t size)
{
    unsigned char *next = data;
    while (size != 0) {
        const ssize_t n = read(fd, next, size);
        if (n < 0 && errno == EINTR)
            continue;
        if (n == 0)
            errno = EPIPE;
        if (n <= 0)
            fail("read control pipe");
        next += n;
        size -= (size_t)n;
    }
}

static void exact_write(int fd, const void *data, size_t size)
{
    const unsigned char *next = data;
    while (size != 0) {
        const ssize_t n = write(fd, next, size);
        if (n < 0 && errno == EINTR)
            continue;
        if (n == 0)
            errno = EIO;
        if (n <= 0)
            fail("write control pipe");
        next += n;
        size -= (size_t)n;
    }
}

static uint64_t lateness(uint64_t now, uint64_t deadline)
{
    if (now < deadline) {
        fputs("timer returned before its monotonic deadline\n", stderr);
        exit(1);
    }
    return now - deadline;
}

static struct heartbeat heartbeat(struct window window)
{
    struct heartbeat result = {0};
    uint64_t next = window.start + window.period;
    while (next <= window.end) {
        sleep_until(next);
        const uint64_t now = time_ns(CLOCK_MONOTONIC);
        const uint64_t late = lateness(now, next);
        if (late > result.max_late_ns)
            result.max_late_ns = late;
        ++result.wakes;
        const uint64_t through = now < window.end ? now : window.end;
        const uint64_t missed = (through - next) / window.period;
        result.missed += missed;
        next += (1 + missed) * window.period;
    }
    return result;
}

static struct burner burn(struct window window)
{
    struct burner result = {.checksum = UINT64_C(0x4d595df4d0f33173)};
    sleep_until(window.start);
    const uint64_t start_cpu = time_ns(CLOCK_THREAD_CPUTIME_ID);
    const uint64_t start = time_ns(CLOCK_MONOTONIC);
    uint64_t now = start;
    while (now < window.end) {
        for (unsigned i = 0; i < STEPS_PER_BLOCK; ++i) {
            result.checksum ^= result.checksum << 13;
            result.checksum ^= result.checksum >> 7;
            result.checksum ^= result.checksum << 17;
        }
        ++result.blocks;
        now = time_ns(CLOCK_MONOTONIC);
    }
    result.cpu_ns = time_ns(CLOCK_THREAD_CPUTIME_ID) - start_cpu;
    result.wall_ns = now - start;
    result.start_late_ns = lateness(start, window.start);
    return result;
}

static void *wait_as_sibling(void *arg)
{
    const struct sibling *fds = arg;
    char byte = 1;
    exact_write(fds->ready, &byte, sizeof(byte));
    exact_read(fds->release, &byte, sizeof(byte));
    return NULL;
}

static void check_pthread(int error, const char *name)
{
    if (error != 0) {
        errno = error;
        fail(name);
    }
}

static void usage(const char *program)
{
    fprintf(stderr, "usage: %s [-s seconds] [-i heartbeat-ms] [-c burner-cpu]\n"
                    "       [-t heartbeat-cpu] [-S | -H]\n", program);
}

static int number(const char *value, int min, int max, const char *name)
{
    char *end;
    const long parsed = strtol(value, &end, 10);
    if (end == value || *end != '\0' || parsed < min || parsed > max) {
        fprintf(stderr, "%s must be in %d..%d\n", name, min, max);
        exit(2);
    }
    return (int)parsed;
}

int main(int argc, char **argv)
{
    int seconds = 3, period_ms = 20, burner_cpu = -1, heartbeat_cpu = -1;
    bool sibling = false, heartbeat_only = false;
    int option;
    while ((option = getopt(argc, argv, "s:i:c:t:SHh")) != -1) {
        switch (option) {
        case 's': seconds = number(optarg, 1, 10, "seconds"); break;
        case 'i': period_ms = number(optarg, 2, 1000, "heartbeat-ms"); break;
        case 'c': burner_cpu = number(optarg, 0, 1023, "burner-cpu"); break;
        case 't': heartbeat_cpu = number(optarg, 0, 1023, "heartbeat-cpu"); break;
        case 'S': sibling = true; break;
        case 'H': heartbeat_only = true; break;
        case 'h': usage(argv[0]); return 0;
        default: usage(argv[0]); return 2;
        }
    }
    if (optind != argc || (heartbeat_only && (sibling || burner_cpu >= 0))) {
        usage(argv[0]);
        return 2;
    }
    if (signal(SIGPIPE, SIG_IGN) == SIG_ERR)
        fail("signal");
    int plan[2], report[2];
    if (pipe(plan) != 0 || pipe(report) != 0)
        fail("pipe");
    const pid_t child = fork();
    if (child < 0)
        fail("fork heartbeat");
    if (child == 0) {
        close(plan[1]);
        close(report[0]);
        pin_cpu(heartbeat_cpu, "heartbeat sched_setaffinity");
        char ready = 1;
        exact_write(report[1], &ready, sizeof(ready));
        struct window window;
        exact_read(plan[0], &window, sizeof(window));
        const struct heartbeat stats = heartbeat(window);
        exact_write(report[1], &stats, sizeof(stats));
        _exit(0);
    }

    close(plan[0]);
    close(report[1]);
    pin_cpu(burner_cpu, "burner sched_setaffinity");
    char ready;
    exact_read(report[0], &ready, sizeof(ready));

    pthread_t thread;
    int sibling_ready[2], sibling_release[2];
    struct sibling fds;
    if (sibling) {
        if (pipe(sibling_ready) != 0 || pipe(sibling_release) != 0)
            fail("sibling pipe");
        fds = (struct sibling){sibling_ready[1], sibling_release[0]};
        check_pthread(pthread_create(&thread, NULL, wait_as_sibling, &fds), "pthread_create");
        exact_read(sibling_ready[0], &ready, sizeof(ready));
    }

    const uint64_t start = time_ns(CLOCK_MONOTONIC) + 100 * NS_PER_MS;
    const struct window window = {start, start + (uint64_t)seconds * NS_PER_SEC,
                                  (uint64_t)period_ms * NS_PER_MS};
    exact_write(plan[1], &window, sizeof(window));
    close(plan[1]);
    struct burner work = {0};
    if (!heartbeat_only)
        work = burn(window);

    struct heartbeat stats;
    exact_read(report[0], &stats, sizeof(stats));
    close(report[0]);
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (waited < 0)
        fail("waitpid heartbeat");
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 0) {
        fputs("heartbeat child failed\n", stderr);
        return 1;
    }
    if (sibling) {
        exact_write(sibling_release[1], &ready, sizeof(ready));
        check_pthread(pthread_join(thread, NULL), "pthread_join");
        close(sibling_ready[0]);
        close(sibling_ready[1]);
        close(sibling_release[0]);
        close(sibling_release[1]);
    }

    const uint64_t expected = (window.end - window.start) / window.period;
    printf("CPU-TIMING mode=%s seconds=%d period_ms=%d burner_cpu=%d heartbeat_cpu=%d sibling=%d\n",
           heartbeat_only ? "heartbeat" : "burn", seconds, period_ms, burner_cpu,
           heartbeat_cpu, (int)sibling);
    printf("CPU-TIMING heartbeat expected=%" PRIu64 " wakes=%" PRIu64 " missed=%" PRIu64
           " max_late_ns=%" PRIu64 "\n", expected, stats.wakes, stats.missed, stats.max_late_ns);
    if (!heartbeat_only)
        printf("CPU-TIMING burner steps=%" PRIu64 " checksum=%016" PRIx64
               " start_late_ns=%" PRIu64 " wall_ns=%" PRIu64 " thread_cpu_ns=%" PRIu64 "\n",
               work.blocks * STEPS_PER_BLOCK, work.checksum, work.start_late_ns,
               work.wall_ns, work.cpu_ns);
    return stats.wakes + stats.missed != expected || (!heartbeat_only && work.blocks == 0);
}
