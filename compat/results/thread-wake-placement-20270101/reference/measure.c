// SPDX-License-Identifier: MIT
// Bounded private futex wake cases for the Ubuntu Base fixture.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT_S = 6, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024, VALUE = 57 };
typedef _Atomic uint32_t futex_word;
_Static_assert(sizeof(futex_word) == 4, "futex words are 32-bit");

static unsigned case_id;
static size_t page_size;

static _Noreturn void fail(unsigned line, const char *what, long result, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld errno=%d %s\n",
            case_id, line, result, error, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long result_ = (expr); \
    int error_ = result_ == -1 ? errno : 0; \
    if (result_ != (expected)) fail(__LINE__, #expr, result_, error_); \
} while (0)
#define ERROR(expr, expected) do { \
    long result_ = (expr); \
    int error_ = result_ == -1 ? errno : 0; \
    if (result_ != -1 || error_ != (expected)) fail(__LINE__, #expr, result_, error_); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0, 0); } while (0)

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

static void retry_before(struct timespec limit, const char *operation)
{
    struct timespec time = now(CLOCK_MONOTONIC);
    if (time.tv_sec > limit.tv_sec
        || (time.tv_sec == limit.tv_sec && time.tv_nsec >= limit.tv_nsec))
        fail(__LINE__, operation, 0, ETIMEDOUT);
    EXPECT(sched_yield(), 0);
}

static futex_word *map_word(int sharing)
{
    void *page = mmap(NULL, page_size, PROT_READ | PROT_WRITE,
                      sharing | MAP_ANONYMOUS, -1, 0);
    if (page == MAP_FAILED) fail(__LINE__, "mmap", -1, errno);
    futex_word *word = page;
    atomic_init(word, VALUE);
    return word;
}

static void protect(futex_word *word)
{
    EXPECT(mprotect(word, page_size, PROT_NONE), 0);
}

static void restore(futex_word *word)
{
    EXPECT(mprotect(word, page_size, PROT_READ | PROT_WRITE), 0);
    EXPECT(atomic_load_explicit(word, memory_order_relaxed), VALUE);
}

static long wake(futex_word *word, int operation, uint32_t mask)
{
    return syscall(SYS_futex, word, operation, 1, 0UL, NULL, mask);
}

static long wait_private(futex_word *word, uint32_t expected, const struct timespec *limit,
                         uint32_t mask)
{
    return syscall(SYS_futex, word, FUTEX_WAIT_BITSET_PRIVATE, expected, limit, NULL, mask);
}

struct waiter {
    futex_word *word;
    struct timespec limit;
    uint32_t mask;
    long result;
    int error;
};

static void *waiter_main(void *opaque)
{
    struct waiter *waiter = opaque;
    waiter->result = wait_private(waiter->word, VALUE, &waiter->limit, waiter->mask);
    waiter->error = waiter->result == -1 ? errno : 0;
    return waiter;
}

static pthread_t launch(struct waiter *waiter, futex_word *word, uint32_t mask)
{
    *waiter = (struct waiter){.word = word, .limit = deadline(CLOCK_MONOTONIC), .mask = mask};
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, waiter_main, waiter), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void joined(pthread_t thread, const struct waiter *waiter)
{
    struct timespec limit = deadline(CLOCK_REALTIME);
    void *returned = NULL;
    EXPECT(pthread_timedjoin_np(thread, &returned, &limit), 0);
    CHECK(returned == waiter);
    if (waiter->result != 0) fail(__LINE__, "FUTEX_WAIT_BITSET_PRIVATE", waiter->result, waiter->error);
}

static void private_wake_protected(void)
{
    futex_word *word = map_word(MAP_PRIVATE);
    protect(word);
    EXPECT(wake(word, FUTEX_WAKE_PRIVATE, 0), 0);
    EXPECT(wake(word, FUTEX_WAKE_BITSET_PRIVATE, 1), 0);
    step(1, "private wake and private bitset wake returned zero on a protected page");

    restore(word);
    EXPECT(munmap(word, page_size), 0);
}

static void private_wait_protected(void)
{
    futex_word *word = map_word(MAP_PRIVATE);
    struct timespec limit = deadline(CLOCK_MONOTONIC);
    protect(word);
    ERROR(wait_private(word, VALUE, &limit, FUTEX_BITSET_MATCH_ANY), EFAULT);
    step(1, "private bitset wait returned EFAULT on a protected page");

    restore(word);
    limit = deadline(CLOCK_MONOTONIC);
    ERROR(wait_private(word, VALUE + 1, &limit, FUTEX_BITSET_MATCH_ANY), EAGAIN);
    step(2, "private bitset wait returned EAGAIN for a mismatched readable word");
    EXPECT(munmap(word, page_size), 0);
}

static void shared_wake_protected(void)
{
    futex_word *word = map_word(MAP_SHARED);
    protect(word);
    ERROR(wake(word, FUTEX_WAKE, 0), EFAULT);
    ERROR(wake(word, FUTEX_WAKE_BITSET, 1), EFAULT);
    step(1, "non-private wake and bitset wake returned EFAULT on a protected shared page");

    restore(word);
    EXPECT(wake(word, FUTEX_WAKE, 0), 0);
    EXPECT(wake(word, FUTEX_WAKE_BITSET, 1), 0);
    step(2, "both non-private wakes returned zero after restoring page access");
    EXPECT(munmap(word, page_size), 0);
}

static void transfer_waiter(futex_word *source, futex_word *destination, struct timespec limit)
{
    for (;;) {
        // The only source waiter was queued when this reports one move.
        long moved = syscall(SYS_futex, source, FUTEX_REQUEUE_PRIVATE, 0, 1UL, destination, 0);
        if (moved == 1) return;
        if (moved != 0)
            fail(__LINE__, "FUTEX_REQUEUE_PRIVATE", moved, moved == -1 ? errno : 0);
        retry_before(limit, "waiting for FUTEX_REQUEUE_PRIVATE to move one waiter");
    }
}

static long long left_us(struct timespec deadline) {
    struct timespec t = now(CLOCK_MONOTONIC);
    return 1000000LL * (deadline.tv_sec - t.tv_sec) + (deadline.tv_nsec - t.tv_nsec)/1000;
}
static unsigned iteration, missed;
static int report_late;

static void wake_requeued(int operation)
{
    futex_word *source = map_word(MAP_PRIVATE);
    futex_word *destination = map_word(MAP_PRIVATE);
    protect(destination);
    struct waiter waiter;
    pthread_t thread = launch(&waiter, source, 1);

    transfer_waiter(source, destination, waiter.limit);
    long long at_move = left_us(waiter.limit);
    long first = wake(source, FUTEX_WAKE_PRIVATE, 0);
    if (!(report_late & 1)) step(1, "private requeue moved one waiter to the protected page and left the source empty");

    if (operation == FUTEX_WAKE_BITSET_PRIVATE) {
        EXPECT(wake(destination, FUTEX_WAKE_BITSET_PRIVATE, 2), 0);
        if (!(report_late & 1)) step(2, "a disjoint private bitset wake left the moved waiter queued");
    }
    long long before = left_us(waiter.limit);
    long matched = wake(destination, operation, 1);
    long long after = left_us(waiter.limit);
    if (matched == 0) {
        ++missed;
        long original = wake(source, FUTEX_WAKE_PRIVATE, 0);
        long retried = wake(destination, operation, 1);
        long seen = 0;
        for (unsigned i = 0; !first && !original && !retried && !seen && i < 200; ++i) {
            EXPECT(sched_yield(), 0);
            seen = wake(source, FUTEX_WAKE_PRIVATE, 0);
        }
        void *result = NULL;
        EXPECT(pthread_join(thread, &result), 0);
        EXPECT(result == &waiter, 1);
        printf("OBSERVE miss n=%u late=%d at_move_us=%lld before_us=%lld after_us=%lld first=%ld source=%ld retry=%ld later=%ld waiter=%ld error=%d joined_us=%lld\n", iteration, report_late, at_move, before, after, first, original, retried, seen, waiter.result, waiter.error, left_us(waiter.limit));
    } else {
        EXPECT(matched, 1);
        EXPECT(first, 0);
        joined(thread, &waiter);
    }
    if (report_late & 1) {
        step(1, "private requeue moved one waiter to the protected page and left the source empty");
        step(2, "a disjoint private bitset wake left the moved waiter queued");
    }
    EXPECT(wake(destination, operation, 1), 0);
    step(operation == FUTEX_WAKE_BITSET_PRIVATE ? 3 : 2,
         "private wake released the moved waiter and the destination became empty");

    restore(destination);
    EXPECT(munmap(destination, page_size), 0);
    EXPECT(munmap(source, page_size), 0);
}

static void private_requeue_protected(void)
{
    wake_requeued(FUTEX_WAKE_PRIVATE);
}

static void private_bitset_protected(void)
{
    wake_requeued(FUTEX_WAKE_BITSET_PRIVATE);
}

static void private_wake_restored(void)
{
    futex_word *word = map_word(MAP_PRIVATE);
    protect(word);
    restore(word);
    struct waiter waiter;
    pthread_t thread = launch(&waiter, word, FUTEX_BITSET_MATCH_ANY);
    for (;;) {
        long count = wake(word, FUTEX_WAKE_PRIVATE, 0);
        if (count == 1) break;
        if (count != 0)
            fail(__LINE__, "FUTEX_WAKE_PRIVATE", count, count == -1 ? errno : 0);
        retry_before(waiter.limit, "waiting for FUTEX_WAKE_PRIVATE to wake one waiter");
    }
    joined(thread, &waiter);
    EXPECT(wake(word, FUTEX_WAKE_PRIVATE, 0), 0);
    step(1, "private wait and wake succeeded after restoring page access");
    EXPECT(munmap(word, page_size), 0);
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"private-wake-protected", private_wake_protected},
    {"private-wait-protected", private_wait_protected},
    {"shared-wake-protected", shared_wake_protected},
    {"private-requeue-protected", private_requeue_protected},
    {"private-bitset-protected", private_bitset_protected},
    {"private-wake-restored", private_wake_restored},
};

int main(int argc, char **argv)
{
    unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..06]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    alarm(WATCHDOG_S);
    long size = sysconf(_SC_PAGESIZE);
    CHECK(size > 0);
    page_size = (size_t)size;
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    for (report_late = 0; report_late < 4; ++report_late) {
        if (report_late == 2) {
            cpu_set_t set;
            CPU_ZERO(&set);
            CPU_SET(0, &set);
            EXPECT(sched_setaffinity(0, sizeof(set), &set), 0);
        }
        missed = 0;
        for (iteration = 0; iteration < 500; ++iteration) {
            alarm(WATCHDOG_S);
            cases[case_id - 1].run();
        }
        printf("OBSERVE total=%u missed=%u late=%d\n", iteration, missed, report_late);
    }
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
