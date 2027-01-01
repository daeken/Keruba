// SPDX-License-Identifier: MIT
// Split a deterministic image filter between two explicitly pinned pthreads.
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum {
    SIDE = 128,
    STRIDE = SIDE + 2,
    PASSES = 4096,
    WORKERS = 2,
    STACK_BYTES = 128 * 1024,
    WATCHDOG_SECONDS = 30,
};
#define MULTIPLIER UINT64_C(2862933555777941757)
#define TLS_INITIAL UINT64_C(0x14f0a16d)
#define TLS_LEADER UINT64_C(0x524c4541)
#define NAME "phase-filter"
#define FILTER_STEP "both workers published stripes matching the scalar filter"
#define STATE_STEP "worker affinity and all three TLS values were preserved"

_Static_assert(SIDE % WORKERS == 0, "each worker must receive an equal stripe");
_Static_assert(PASSES > 0 && (PASSES & (PASSES - 1)) == 0, "reference doubles the pass count");

static uint32_t image[STRIDE * STRIDE];
static uint64_t filtered[SIDE * SIDE];
static _Thread_local volatile uint64_t cookie = TLS_INITIAL;

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD 01 FAIL line=%u error=%d %s\n", line, error, operation);
    _Exit(1);
}

#define CHECK(condition) do { \
    if (!(condition)) fail(__LINE__, #condition, 0); \
} while (0)
#define PTHREAD(operation) do { \
    int error = (operation); \
    if (error != 0) fail(__LINE__, #operation, error); \
} while (0)
#define SYSTEM(operation) do { \
    if ((operation) == -1) fail(__LINE__, #operation, errno); \
} while (0)

struct worker {
    pthread_barrier_t *ready;
    unsigned stripe;
    int cpu;
    pid_t tid;
    uint64_t start, end;
    atomic_uint published;
};

static void singleton(cpu_set_t *mask, int cpu)
{
    CPU_ZERO(mask);
    CPU_SET(cpu, mask);
}

static void verify_cpu(int cpu)
{
    cpu_set_t expected, actual;
    singleton(&expected, cpu);
    CPU_ZERO(&actual);
    PTHREAD(pthread_getaffinity_np(pthread_self(), sizeof(actual), &actual));
    CHECK(CPU_EQUAL(&actual, &expected));
    CHECK(sched_getcpu() == cpu);
}

static uint64_t nanos(struct timespec stamp)
{
    const uint64_t second = UINT64_C(1000000000);
    CHECK(stamp.tv_sec >= 0 && stamp.tv_nsec >= 0 && (uint64_t)stamp.tv_nsec < second);
    CHECK((uint64_t)stamp.tv_sec <= (UINT64_MAX - (uint64_t)stamp.tv_nsec) / second);
    return (uint64_t)stamp.tv_sec * second + (uint64_t)stamp.tv_nsec;
}

static void *filter_stripe(void *opaque)
{
    struct worker *worker = opaque;
    unsigned begin = worker->stripe * (SIDE / WORKERS);
    unsigned limit = begin + SIDE / WORKERS;
    uint64_t expected = TLS_INITIAL + 1 + worker->stripe;
    CHECK(cookie == TLS_INITIAL);
    cookie = expected;
    worker->tid = gettid();
    CHECK(worker->tid > 0 && worker->tid != getpid());
    verify_cpu(worker->cpu);
    int ready = pthread_barrier_wait(worker->ready);
    if (ready != 0 && ready != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", ready);

    const uint32_t *input = image;
    struct timespec start, end;
    SYSTEM(clock_gettime(CLOCK_MONOTONIC, &start));
    atomic_signal_fence(memory_order_seq_cst);
    for (unsigned row = begin; row < limit; ++row) {
        for (unsigned col = 0; col < SIDE; ++col) {
            unsigned pixel = (row + 1) * STRIDE + col + 1;
            unsigned output = row * SIDE + col;
            uint64_t response = 7 * input[pixel] + 3 * input[pixel - 1]
                              + 5 * input[pixel + 1] + 11 * input[pixel - STRIDE]
                              + 13 * input[pixel + STRIDE];
            uint64_t value = output + 1;
            for (unsigned pass = 0; pass < PASSES; ++pass)
                value = MULTIPLIER * value + response;
            filtered[output] = value;
        }
    }
    atomic_signal_fence(memory_order_seq_cst);
    SYSTEM(clock_gettime(CLOCK_MONOTONIC, &end));

    worker->start = nanos(start);
    worker->end = nanos(end);
    CHECK(worker->start <= worker->end);
    CHECK(cookie == expected);
    verify_cpu(worker->cpu);
    atomic_store_explicit(&worker->published, 1, memory_order_release);
    return worker;
}

static void fill_image(void)
{
    for (unsigned row = 0; row < STRIDE; ++row) {
        for (unsigned col = 0; col < STRIDE; ++col) {
            unsigned pattern = 97 * row * row + 31 * col * col + 1709 * row * col + 7 * col;
            image[row * STRIDE + col] = pattern % 65521;
        }
    }
}

static void verify_filter(void)
{
    // Compose the affine update in powers of two for the scalar reference.
    // This checks the complete image without repeating the worker loops.
    uint64_t scale = MULTIPLIER, gain = 1;
    for (unsigned n = 1; n < PASSES; n *= 2) {
        gain *= scale + 1;
        scale *= scale;
    }
    const int offsets[] = {0, -1, 1, -STRIDE, STRIDE};
    const unsigned weights[] = {7, 3, 5, 11, 13};
    for (unsigned i = 0; i < SIDE * SIDE; ++i) {
        int pixel = (int)(i / SIDE + 1) * STRIDE + (int)(i % SIDE) + 1;
        uint64_t response = 0;
        for (unsigned tap = 0; tap < sizeof(weights) / sizeof(weights[0]); ++tap)
            response += (uint64_t)weights[tap] * image[pixel + offsets[tap]];
        CHECK(filtered[i] == scale * (i + 1) + gain * response);
    }
}

static void run_filter(void)
{
    cpu_set_t allowed;
    CPU_ZERO(&allowed);
    SYSTEM(sched_getaffinity(0, sizeof(allowed), &allowed));
    int cpus = CPU_COUNT(&allowed);
    CHECK(cpus >= 1 && cpus <= 4);
    for (int cpu = 0; cpu < cpus; ++cpu)
        CHECK(CPU_ISSET(cpu, &allowed));

    fill_image();
    pthread_barrier_t ready;
    pthread_attr_t attr;
    PTHREAD(pthread_barrier_init(&ready, NULL, WORKERS));
    PTHREAD(pthread_attr_init(&attr));
    PTHREAD(pthread_attr_setstacksize(&attr, STACK_BYTES));
    pthread_t threads[WORKERS];
    struct worker workers[WORKERS] = {
        {.ready = &ready, .stripe = 0, .cpu = 0},
        {.ready = &ready, .stripe = 1, .cpu = cpus - 1},
    };
    for (unsigned i = 0; i < WORKERS; ++i) {
        atomic_init(&workers[i].published, 0);
        cpu_set_t mask;
        singleton(&mask, workers[i].cpu);
        PTHREAD(pthread_attr_setaffinity_np(&attr, sizeof(mask), &mask));
        PTHREAD(pthread_create(&threads[i], &attr, filter_stripe, &workers[i]));
    }
    PTHREAD(pthread_attr_destroy(&attr));
    for (unsigned i = 0; i < WORKERS; ++i) {
        void *result;
        PTHREAD(pthread_join(threads[i], &result));
        CHECK(result == &workers[i]);
        CHECK(atomic_load_explicit(&workers[i].published, memory_order_acquire) == 1);
    }
    PTHREAD(pthread_barrier_destroy(&ready));
    CHECK(workers[0].tid != workers[1].tid);
    CHECK(cookie == TLS_LEADER);
    verify_filter();
    CHECK(printf("K-PHASE tid0=%ld tid1=%ld cpu0=%d cpu1=%d"
                 " start0=%" PRIu64 " end0=%" PRIu64 " start1=%" PRIu64 " end1=%" PRIu64 "\n",
                 (long)workers[0].tid, (long)workers[1].tid, workers[0].cpu, workers[1].cpu,
                 workers[0].start, workers[0].end, workers[1].start, workers[1].end) > 0);
    CHECK(puts("KERUBA-PTHREAD 01 STEP 01 " FILTER_STEP) >= 0);
    CHECK(puts("KERUBA-PTHREAD 01 STEP 02 " STATE_STEP) >= 0);
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        puts("01 " NAME);
        return 0;
    }
    if (argc != 2 || strcmp(argv[1], "01") != 0) {
        fputs("usage: pthread [--list | 01]\n", stderr);
        return 2;
    }
    CHECK(setvbuf(stdout, NULL, _IONBF, 0) == 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    PTHREAD(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL));
    alarm(WATCHDOG_SECONDS);

    CHECK(puts("KERUBA-PTHREAD 01 BEGIN " NAME) >= 0);
    CHECK(cookie == TLS_INITIAL);
    cookie = TLS_LEADER;
    run_filter();
    alarm(0);
    CHECK(puts("KERUBA-PTHREAD 01 PASS " NAME) >= 0);
    return 0;
}
