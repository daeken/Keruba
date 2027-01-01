// SPDX-License-Identifier: MIT
// Exercise Linux single-word typed futex calls in the Ubuntu Base fixture.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

// The pinned toolchains can predate the named single-word calls. The
// native AArch64 and x86-64 syscall tables use the same three numbers.
#ifndef SYS_futex_wake
#define SYS_futex_wake 454
#endif
#ifndef SYS_futex_wait
#define SYS_futex_wait 455
#endif
#ifndef SYS_futex_requeue
#define SYS_futex_requeue 456
#endif
#ifndef FUTEX2_SIZE_U32
#define FUTEX2_SIZE_U32 0x02
#endif
#ifndef FUTEX2_PRIVATE
#define FUTEX2_PRIVATE FUTEX_PRIVATE_FLAG
#endif

enum {
    LIMIT_S = 6,
    WATCHDOG_S = 20,
    STACK_BYTES = 128 * 1024,
    SHARED_WORD = FUTEX2_SIZE_U32,
    PRIVATE_WORD = FUTEX2_SIZE_U32 | FUTEX2_PRIVATE,
};
static const uint32_t initial = UINT32_C(0x71ab6319);
static const uint32_t published = UINT32_C(0x843f1705);
typedef _Atomic uint32_t futex_word;
_Static_assert(sizeof(futex_word) == 4, "futex words are 32-bit");
_Static_assert(sizeof(struct futex_waitv) == 24, "the futex descriptor occupies 24 bytes");
_Static_assert(sizeof(struct timespec) == 16 && sizeof(time_t) == 8,
               "the guest uses native 64-bit timespecs");

static unsigned case_id;
static int pinned_cpu;

static _Noreturn void fail(unsigned line, const char *what, long result, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld errno=%d %s\n",
            case_id, line, result, error, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long result_ = (expr); \
    if (result_ != (long)(expected)) \
        fail(__LINE__, #expr, result_, result_ == -1 ? errno : 0); \
} while (0)
#define ERROR(expr, expected) do { \
    long result_ = (expr); \
    int error_ = result_ == -1 ? errno : 0; \
    if (result_ != -1 || error_ != (expected)) fail(__LINE__, #expr, result_, error_); \
} while (0)
#define CHECK(expr) EXPECT(!!(expr), 1)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message) > 0);
}

static struct timespec now(clockid_t clock)
{
    struct timespec time;
    EXPECT(clock_gettime(clock, &time), 0);
    return time;
}

static struct timespec deadline(clockid_t clock)
{
    struct timespec time = now(clock);
    time.tv_sec += LIMIT_S;
    return time;
}

static bool before_deadline(struct timespec limit)
{
    struct timespec time = now(CLOCK_MONOTONIC);
    return time.tv_sec < limit.tv_sec
        || (time.tv_sec == limit.tv_sec && time.tv_nsec < limit.tv_nsec);
}

static void pin_here(void)
{
    cpu_set_t mask;
    EXPECT(pthread_getaffinity_np(pthread_self(), sizeof(mask), &mask), 0);
    int cpu = 0;
    while (cpu < CPU_SETSIZE && !CPU_ISSET(cpu, &mask))
        ++cpu;
    CHECK(cpu < CPU_SETSIZE);
    CPU_ZERO(&mask);
    CPU_SET(cpu, &mask);
    EXPECT(pthread_setaffinity_np(pthread_self(), sizeof(mask), &mask), 0);
    EXPECT(sched_getcpu(), cpu);
    pinned_cpu = cpu;
}

static long wait_typed(futex_word *word, uint32_t value, uint32_t mask, unsigned flags,
                       const struct timespec *limit, clockid_t clock)
{
    return syscall(SYS_futex_wait, word, (unsigned long)value, (unsigned long)mask,
                   flags, limit, clock);
}

static long wake_typed(futex_word *word, uint32_t mask, unsigned flags)
{
    return syscall(SYS_futex_wake, word, (unsigned long)mask, 1, flags);
}

static long wake_legacy(futex_word *word, uint32_t mask, unsigned flags)
{
    return syscall(SYS_futex, word, FUTEX_WAKE_BITSET | (flags & FUTEX2_PRIVATE),
                   1, 0UL, NULL, mask);
}

struct waiter {
    futex_word *staging;
    futex_word *readback;
    unsigned flags;
    uint32_t mask;
    bool typed;
    bool timed;
    long result;
    int error;
    uint32_t observed;
};

static void *wait_on_staging(void *arg)
{
    struct waiter *waiter = arg;
    struct timespec limit = deadline(CLOCK_MONOTONIC);
    EXPECT(sched_getcpu(), pinned_cpu);
    if (waiter->typed) {
        waiter->result = wait_typed(waiter->staging, initial, waiter->mask,
                                    waiter->flags, &limit, CLOCK_MONOTONIC);
    } else {
        unsigned operation = FUTEX_WAIT_BITSET | (waiter->flags & FUTEX2_PRIVATE);
        waiter->result = syscall(SYS_futex, waiter->staging, operation, initial,
                                 &limit, NULL, waiter->mask);
    }
    waiter->error = waiter->result == -1 ? errno : 0;
    if (waiter->result == 0 && waiter->readback)
        waiter->observed = atomic_load_explicit(waiter->readback, memory_order_acquire);
    return waiter;
}

static pthread_t launch_waiter(struct waiter *waiter, futex_word *staging)
{
    waiter->staging = staging;
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, wait_on_staging, waiter), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return thread;
}

static void enroll(futex_word *staging, futex_word *target, unsigned flags)
{
    // The only waiter on staging has reached target once requeue reports one.
    struct timespec limit = deadline(CLOCK_MONOTONIC);
    unsigned operation = FUTEX_REQUEUE | (flags & FUTEX2_PRIVATE);
    for (;;) {
        long moved = syscall(SYS_futex, staging, operation, 0, 1UL, target, 0U);
        if (moved == 1)
            return;
        EXPECT(moved, 0);
        CHECK(before_deadline(limit));
        EXPECT(sched_yield(), 0);
    }
}

static void join_waiter(pthread_t thread, struct waiter *waiter)
{
    struct timespec limit = deadline(CLOCK_REALTIME);
    void *returned = NULL;
    EXPECT(pthread_timedjoin_np(thread, &returned, &limit), 0);
    CHECK(returned == waiter);
    if (waiter->result != 0)
        fail(__LINE__, "futex wait", waiter->result, waiter->error);
}

static void private_handoff(void)
{
    pin_here();
    futex_word staging = initial, target = initial;
    EXPECT(wake_typed(&target, 1, PRIVATE_WORD), 0);
    struct waiter typed = {.flags = PRIVATE_WORD, .mask = 1, .typed = true};
    struct waiter legacy = {.flags = PRIVATE_WORD, .mask = 4};
    pthread_t first = launch_waiter(&typed, &staging);
    enroll(&staging, &target, PRIVATE_WORD);
    pthread_t second = launch_waiter(&legacy, &staging);
    enroll(&staging, &target, PRIVATE_WORD);

    EXPECT(syscall(SYS_futex_wake, &target, 1UL, 0, PRIVATE_WORD), 0);
    EXPECT(wake_typed(&target, 2, PRIVATE_WORD), 0);
    EXPECT(wake_legacy(&target, 2, PRIVATE_WORD), 0);
    step(1, "disjoint masks left both private waiters queued");

    EXPECT(wake_typed(&target, 4, PRIVATE_WORD), 1);
    join_waiter(second, &legacy);
    EXPECT(wake_legacy(&target, 1, PRIVATE_WORD), 1);
    join_waiter(first, &typed);
    EXPECT(wake_typed(&target, FUTEX_BITSET_MATCH_ANY, PRIVATE_WORD), 0);
    step(2, "typed and legacy wakes released each other's matching waiter");
}

struct shared_words {
    futex_word staging;
    futex_word target;
};

static struct shared_words *map_shared(int fd)
{
    struct shared_words *words = mmap(NULL, sizeof(*words), PROT_READ | PROT_WRITE,
                                      MAP_SHARED, fd, 0);
    if (words == MAP_FAILED)
        fail(__LINE__, "mmap shared words", -1, errno);
    return words;
}

static void shared_handoff(void)
{
    pin_here();
    int fd = memfd_create("futex2", MFD_CLOEXEC);
    if (fd == -1)
        fail(__LINE__, "memfd_create", -1, errno);
    EXPECT(ftruncate(fd, sizeof(struct shared_words)), 0);
    struct shared_words *first = map_shared(fd);
    struct shared_words *alias = map_shared(fd);
    CHECK(first != alias);
    EXPECT(close(fd), 0);
    atomic_init(&first->staging, initial);
    atomic_init(&first->target, initial);
    EXPECT(wake_typed(&alias->target, 8, SHARED_WORD), 0);

    struct waiter waiter = {
        .readback = &first->target, .flags = SHARED_WORD, .mask = 8, .typed = true,
    };
    pthread_t thread = launch_waiter(&waiter, &first->staging);
    enroll(&alias->staging, &first->target, SHARED_WORD);
    EXPECT(wake_typed(&alias->target, 8, PRIVATE_WORD), 0);
    step(1, "a private wake left the shared waiter on its backing offset");

    atomic_store_explicit(&alias->target, published, memory_order_release);
    EXPECT(wake_typed(&alias->target, 8, SHARED_WORD), 1);
    join_waiter(thread, &waiter);
    EXPECT(waiter.observed, published);
    EXPECT(wake_typed(&first->target, 8, SHARED_WORD), 0);
    EXPECT(munmap(alias, sizeof(*alias)), 0);
    EXPECT(munmap(first, sizeof(*first)), 0);
    step(2, "the shared typed wake crossed aliases and the waiter saw the published word");
}

static long requeue_typed(futex_word *source, futex_word *target, uint32_t expected)
{
    struct futex_waitv words[] = {
        {.val = expected, .uaddr = (uintptr_t)source, .flags = PRIVATE_WORD},
        {.val = initial, .uaddr = (uintptr_t)target, .flags = PRIVATE_WORD},
    };
    return syscall(SYS_futex_requeue, words, 0U, 1, 1);
}

static void requeue_exchange(void)
{
    pin_here();
    futex_word staging = initial, source = initial, target = initial;
    ERROR(requeue_typed(&source, &target, published), EAGAIN);
    struct waiter typed = {.flags = PRIVATE_WORD, .mask = 1, .typed = true};
    struct waiter legacy = {.flags = PRIVATE_WORD, .mask = 1};
    pthread_t first = launch_waiter(&typed, &staging);
    enroll(&staging, &source, PRIVATE_WORD);
    pthread_t second = launch_waiter(&legacy, &staging);
    enroll(&staging, &source, PRIVATE_WORD);

    ERROR(requeue_typed(&source, &target, published), EAGAIN);
    step(1, "a changed source value made typed requeue return EAGAIN");

    EXPECT(requeue_typed(&source, &target, initial), 2);
    EXPECT(wake_typed(&source, 1, PRIVATE_WORD), 0);
    EXPECT(wake_typed(&target, 2, PRIVATE_WORD), 0);
    EXPECT(wake_typed(&target, 1, PRIVATE_WORD), 1);
    join_waiter(first, &typed);
    join_waiter(second, &legacy);
    EXPECT(wake_typed(&target, 1, PRIVATE_WORD), 0);
    step(2, "typed requeue woke one waiter and moved the other with its original mask");
}

static void wait_deadlines(void)
{
    futex_word word = published;
    struct timespec future = deadline(CLOCK_MONOTONIC);
    ERROR(wait_typed(&word, initial, 1, PRIVATE_WORD, &future, CLOCK_MONOTONIC), EAGAIN);
    step(1, "a typed wait returned EAGAIN after the expected word had changed");

    struct timespec past = now(CLOCK_MONOTONIC);
    ERROR(wait_typed(&word, published, 1, PRIVATE_WORD, &past, CLOCK_MONOTONIC), ETIMEDOUT);
    past = now(CLOCK_REALTIME);
    ERROR(wait_typed(&word, published, 1, PRIVATE_WORD, &past, CLOCK_REALTIME), ETIMEDOUT);
    step(2, "expired absolute monotonic and realtime waits returned ETIMEDOUT");
}

static void typed_arguments(void)
{
    futex_word source = initial, target = published;
    struct timespec end = deadline(CLOCK_MONOTONIC);
    ERROR(syscall(SYS_futex_wake, &source, 0UL, 1, PRIVATE_WORD), EINVAL);
    ERROR(syscall(SYS_futex_wake, &source, 1UL << 32, 1, PRIVATE_WORD), EINVAL);
    ERROR(syscall(SYS_futex_wake, &source, 1UL, 1, FUTEX2_PRIVATE), EINVAL);
    ERROR(syscall(SYS_futex_wait, &source, 1UL << 32, 1UL, PRIVATE_WORD,
                  &end, CLOCK_MONOTONIC), EINVAL);
    ERROR(syscall(SYS_futex_wait, &source, 7UL, 1UL << 32, PRIVATE_WORD,
                  &end, CLOCK_MONOTONIC), EINVAL);
    ERROR(wait_typed(&source, 7, 1, PRIVATE_WORD, &end, CLOCK_PROCESS_CPUTIME_ID), EINVAL);
    ERROR(wait_typed(&source, 7, 1, PRIVATE_WORD, NULL, CLOCK_PROCESS_CPUTIME_ID), EAGAIN);
    step(1, "word widths and timed clock selection matched the 32-bit ABI");

    struct futex_waitv pair[] = {
        {.val = initial, .uaddr = (uintptr_t)&source, .flags = PRIVATE_WORD},
        {.val = initial, .uaddr = (uintptr_t)&target, .flags = PRIVATE_WORD},
    };
    // Only the source value is compared. The destination value still has a width.
    EXPECT(syscall(SYS_futex_requeue, pair, 0, 0, 1), 0);
    pair[1].val = 1UL << 32;
    ERROR(syscall(SYS_futex_requeue, pair, 0, 0, 1), EINVAL);
    pair[1].val = published;
    pair[1].flags = SHARED_WORD;
    ERROR(syscall(SYS_futex_requeue, pair, 0, 0, 1), EINVAL);
    pair[1].flags = PRIVATE_WORD;
    pair[1].__reserved = 1;
    ERROR(syscall(SYS_futex_requeue, pair, 0, 0, 1), EINVAL);
    step(2, "both requeue descriptors were checked before comparing the source");
}

static volatile sig_atomic_t received;

static void catch_signal(int signo)
{
    received = signo;
}

static void *interrupted_wait(void *opaque)
{
    struct waiter *w = opaque;
    struct timespec end = deadline(CLOCK_MONOTONIC);
    long result = wait_typed(w->staging, initial, 1, PRIVATE_WORD,
                             w->timed ? &end : NULL, CLOCK_MONOTONIC);
    w->error = result == -1 ? errno : 0;
    EXPECT(result, -1);
    EXPECT(received, SIGUSR1);
    return w;
}

static void interrupt_wait(bool timed, int expected)
{
    futex_word source = initial, moved = initial;
    struct waiter w = {.staging = &source, .timed = timed};
    received = 0;
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, interrupted_wait, &w), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    enroll(&source, &moved, PRIVATE_WORD);
    atomic_store_explicit(&source, published, memory_order_release);
    EXPECT(pthread_kill(thread, SIGUSR1), 0);
    struct timespec end = deadline(CLOCK_REALTIME);
    void *result = NULL;
    EXPECT(pthread_timedjoin_np(thread, &result, &end), 0);
    CHECK(result == &w);
    EXPECT(w.error, expected);
    EXPECT(wake_typed(&source, 1, PRIVATE_WORD), 0);
    EXPECT(wake_typed(&moved, 1, PRIVATE_WORD), 0);
}

static void typed_signals(void)
{
    pin_here();
    futex_word probe = initial;
    EXPECT(wake_typed(&probe, 1, PRIVATE_WORD), 0);
    struct sigaction action = {.sa_handler = catch_signal, .sa_flags = SA_RESTART};
    EXPECT(sigemptyset(&action.sa_mask), 0);
    EXPECT(sigaction(SIGUSR1, &action, NULL), 0);
    sigset_t set;
    EXPECT(sigemptyset(&set), 0);
    EXPECT(sigaddset(&set, SIGUSR1), 0);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &set, NULL), 0);
    interrupt_wait(false, EAGAIN);
    interrupt_wait(true, EAGAIN);
    step(1, "both typed waits restarted and rechecked the original word");
    action.sa_flags = 0;
    EXPECT(sigaction(SIGUSR1, &action, NULL), 0);
    interrupt_wait(false, EINTR);
    interrupt_wait(true, EINTR);
    step(2, "without restart both waits returned EINTR and both queues were empty");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"futex2-private", private_handoff},
    {"futex2-shared", shared_handoff},
    {"futex2-requeue", requeue_exchange},
    {"futex2-deadlines", wait_deadlines},
    {"futex2-arguments", typed_arguments},
    {"futex2-signals", typed_signals},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i)
            printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01 | 02 | 03 | 04]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    EXPECT(sigemptyset(&watchdog.sa_mask), 0);
    EXPECT(sigaction(SIGALRM, &watchdog, NULL), 0);
    EXPECT(sigaddset(&watchdog.sa_mask, SIGALRM), 0);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL), 0);
    alarm(WATCHDOG_S);

    const char *name = cases[case_id - 1].name;
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, name) > 0);
    return 0;
}
