// SPDX-License-Identifier: MIT
// Bounded, non-PI futex requeue cases for the Ubuntu Base fixture.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT_MS = 6000, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024 };
typedef _Atomic uint32_t futex_word;
_Static_assert(sizeof(futex_word) == 4, "futex words are 32-bit");
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *what, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld %s\n", case_id, line, value, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long actual = (expr); \
    if (actual != (expected)) fail(__LINE__, #expr, actual); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)
#define ERROR(expr, expected) do { \
    long actual = (expr); \
    if (actual != -1) fail(__LINE__, #expr, actual); \
    if (errno != (expected)) fail(__LINE__, #expr, errno); \
} while (0)

static void step(unsigned number, const char *text)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, text) > 0);
}

static struct timespec now(clockid_t clock)
{
    struct timespec time;
    SYSTEM(clock_gettime(clock, &time));
    return time;
}

static struct timespec plus_ms(struct timespec time, long milliseconds)
{
    time.tv_sec += milliseconds / 1000;
    time.tv_nsec += (milliseconds % 1000) * 1000000;
    if (time.tv_nsec >= 1000000000L) {
        ++time.tv_sec;
        time.tv_nsec -= 1000000000L;
    }
    return time;
}

static int before(struct timespec a, struct timespec b)
{
    return a.tv_sec < b.tv_sec || (a.tv_sec == b.tv_sec && a.tv_nsec < b.tv_nsec);
}

static long move(void *source, int operation, int wakes, int moves, void *destination, uint32_t compare)
{
    return syscall(SYS_futex, source, operation, wakes, (uintptr_t)moves, destination, compare);
}

static long wake(futex_word *word, int flags, int count, uint32_t mask)
{
    int command = mask == FUTEX_BITSET_MATCH_ANY ? FUTEX_WAKE : FUTEX_WAKE_BITSET;
    return syscall(SYS_futex, word, flags | command, count, 0UL, NULL, mask);
}

struct waiter {
    futex_word *word;
    int flags;
    uint32_t mask;
    const struct timespec *deadline;
    long result;
    int error;
    struct timespec finished;
};

static void *waiter_main(void *opaque)
{
    struct waiter *waiter = opaque;
    int command = waiter->deadline || waiter->mask != FUTEX_BITSET_MATCH_ANY
        ? FUTEX_WAIT_BITSET : FUTEX_WAIT;
    waiter->result = syscall(SYS_futex, waiter->word, waiter->flags | command, 0,
                             waiter->deadline, NULL, waiter->mask);
    waiter->error = waiter->result == -1 ? errno : 0;
    waiter->finished = now(CLOCK_MONOTONIC);
    return waiter;
}

static pthread_t launch(struct waiter *waiter, futex_word *staging, int flags, uint32_t mask,
                        const struct timespec *deadline)
{
    *waiter = (struct waiter){.word = staging, .flags = flags, .mask = mask, .deadline = deadline};
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, waiter_main, waiter), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void joined(pthread_t thread, struct waiter *waiter, int error)
{
    void *result = NULL;
    struct timespec deadline = plus_ms(now(CLOCK_REALTIME), LIMIT_MS);
    EXPECT(pthread_timedjoin_np(thread, &result, &deadline), 0);
    CHECK(result == waiter);
    EXPECT(waiter->result, error ? -1 : 0);
    EXPECT(waiter->error, error);
}

static void enroll(futex_word *staging, futex_word *target, int flags)
{
    // Only one thread uses staging at a time. A return of one proves that
    // its wait was queued and is now on target, without waking it.
    struct timespec deadline = plus_ms(now(CLOCK_MONOTONIC), LIMIT_MS);
    for (;;) {
        long count = move(staging, FUTEX_REQUEUE | flags, 0, 1, target, 0);
        if (count == 1) return;
        EXPECT(count, 0);
        CHECK(before(now(CLOCK_MONOTONIC), deadline));
        SYSTEM(sched_yield());
    }
}

static void requeue_arguments(void)
{
    futex_word queue[] = {17, 29};
    char *misaligned = (char *)queue + 1;
    int requeue = FUTEX_REQUEUE_PRIVATE, compare = FUTEX_CMP_REQUEUE_PRIVATE;
    EXPECT(move(queue, requeue, 0, 0, queue + 1, 0), 0);
    EXPECT(move(queue, requeue, 1, 1, queue + 1, 0), 0);
    EXPECT(move(queue, compare, 0, 0, queue + 1, 17), 0);
    ERROR(move(queue, compare, 0, 0, queue + 1, 29), EAGAIN);
    step(1, "empty queues returned zero and comparison used the source word");

    ERROR(move(queue, requeue, -1, 1, queue + 1, 0), EINVAL);
    ERROR(move(queue, compare, 1, -1, queue + 1, 17), EINVAL);
    ERROR(move(misaligned, requeue, 0, 1, queue + 1, 0), EINVAL);
    ERROR(move(queue, compare, 0, 1, misaligned, 17), EINVAL);
    EXPECT(atomic_load(&queue[0]), 17);
    EXPECT(atomic_load(&queue[1]), 29);
    step(2, "negative counts and misaligned words failed without modifying either word");
}

static void private_counts(void)
{
    futex_word staging = 0, source = 0, destination = 0;
    struct waiter waiters[4];
    pthread_t threads[4];
    for (unsigned i = 0; i < 4; ++i) {
        threads[i] = launch(&waiters[i], &staging, FUTEX_PRIVATE_FLAG, i == 3 ? 2 : 1, NULL);
        enroll(&staging, i == 3 ? &destination : &source, FUTEX_PRIVATE_FLAG);
    }
    int compare = FUTEX_CMP_REQUEUE_PRIVATE, key = FUTEX_PRIVATE_FLAG;
    ERROR(move(&source, compare, 1, 2, &destination, 1), EAGAIN);
    EXPECT(move(&source, compare, 0, 0, &destination, 0), 0);
    EXPECT(move(&source, FUTEX_REQUEUE_PRIVATE, 0, 2, &source, 0), 2);
    step(1, "compare mismatch and zero counts preserved the queues and same-key moves were counted");

    EXPECT(move(&source, compare, 1, 1, &destination, 0), 2);
    EXPECT(wake(&source, key, 4, FUTEX_BITSET_MATCH_ANY), 1);
    EXPECT(wake(&source, key, 4, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&destination, key, 4, 4), 0);
    EXPECT(wake(&destination, key, 4, 2), 1);
    EXPECT(wake(&destination, key, 4, 1), 1);
    EXPECT(wake(&destination, key, 4, FUTEX_BITSET_MATCH_ANY), 0);
    for (unsigned i = 0; i < 4; ++i) joined(threads[i], &waiters[i], 0);
    step(2, "one waiter woke one moved one stayed and the destination retained its original waiter");
}

static void timed_bitset(void)
{
    futex_word staging = 0, source = 0, destination = 0;
    struct timespec start = now(CLOCK_MONOTONIC);
    const struct timespec checkpoint = plus_ms(start, 1600);
    const struct timespec deadline = plus_ms(start, 3000);
    struct waiter timed, masked;
    int key = FUTEX_PRIVATE_FLAG;
    pthread_t first = launch(&timed, &staging, key, 1, &deadline);
    enroll(&staging, &source, key);
    pthread_t second = launch(&masked, &staging, key, 2, NULL);
    enroll(&staging, &source, key);

    // Enrollment is already proven. Wait for a clock checkpoint solely to
    // distinguish the original absolute deadline from one restarted here.
    EXPECT(clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &checkpoint, NULL), 0);
    CHECK(before(now(CLOCK_MONOTONIC), deadline));
    EXPECT(move(&source, FUTEX_REQUEUE_PRIVATE, 0, 2, &destination, 0), 2);
    EXPECT(wake(&source, key, 2, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&destination, key, 2, 4), 0);
    EXPECT(wake(&destination, key, 2, 2), 1);
    joined(second, &masked, 0);
    step(1, "moved waiters kept distinct wake masks at the destination");

    joined(first, &timed, ETIMEDOUT);
    CHECK(!before(timed.finished, deadline));
    CHECK(before(timed.finished, plus_ms(deadline, 1200)));
    EXPECT(wake(&destination, key, 2, 1), 0);
    step(2, "the moved timed waiter expired at its original deadline and left the destination empty");
}

struct shared_words { futex_word staging, source, destination; };

static void shared_aliases(void)
{
    size_t size = sizeof(struct shared_words);
    int fd = memfd_create("requeue", MFD_CLOEXEC);
    SYSTEM(fd);
    SYSTEM(ftruncate(fd, size));
    struct shared_words *first = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    struct shared_words *alias = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (first == MAP_FAILED || alias == MAP_FAILED) fail(__LINE__, "map shared aliases", errno);
    CHECK(first != alias);
    SYSTEM(close(fd));

    struct waiter waiter;
    pthread_t thread = launch(&waiter, &first->staging, 0, FUTEX_BITSET_MATCH_ANY, NULL);
    enroll(&alias->staging, &alias->source, 0);
    EXPECT(move(&first->source, FUTEX_CMP_REQUEUE, 0, 1, &alias->source, 0), 1);
    step(1, "shared aliases named one queue and counted a same-key compare requeue");

    EXPECT(move(&alias->source, FUTEX_CMP_REQUEUE, 0, 1, &first->destination, 0), 1);
    EXPECT(wake(&first->source, 0, 1, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&alias->destination, FUTEX_PRIVATE_FLAG, 1, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&alias->destination, 0, 1, FUTEX_BITSET_MATCH_ANY), 1);
    joined(thread, &waiter, 0);
    EXPECT(wake(&first->destination, 0, 1, FUTEX_BITSET_MATCH_ANY), 0);
    SYSTEM(munmap(alias, size));
    SYSTEM(munmap(first, size));
    step(2, "only a shared wake on the destination offset released the moved waiter");
}

static unsigned char *shared_map(int fd, size_t size, int prot)
{
    void *base = mmap(NULL, size, prot, MAP_SHARED, fd, 0);
    if (base == MAP_FAILED) fail(__LINE__, "mmap memfd", errno);
    return base;
}

static void reject_shared_write(int fd, size_t size)
{
    void *base = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(base == MAP_FAILED);
    EXPECT(errno, EPERM);
}

static void shared_memfd(void)
{
    long page = sysconf(_SC_PAGESIZE);
    CHECK(page > 2);
    size_t size = (size_t)page * 2;
    int fd = memfd_create("shared-backing", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    SYSTEM(fd);
    EXPECT(fcntl(fd, F_GET_SEALS), 0);
    SYSTEM(ftruncate(fd, size));
    unsigned char *first = shared_map(fd, size, PROT_READ | PROT_WRITE);
    unsigned char *second = shared_map(fd, size, PROT_READ | PROT_WRITE);
    CHECK(first != second);
    EXPECT(first[0], 0);
    EXPECT(second[size - 1], 0);

    const unsigned char initial[] = {17, 31, 47, 63};
    unsigned char readback[sizeof(initial)];
    off_t offset = page - 2;
    EXPECT(pwrite(fd, initial, sizeof(initial), offset), (ssize_t)sizeof(initial));
    CHECK(memcmp(first + offset, initial, sizeof(initial)) == 0);
    CHECK(memcmp(second + offset, initial, sizeof(initial)) == 0);
    ((volatile unsigned char *)first)[page - 1] = 91;
    ((volatile unsigned char *)second)[page] = 101;
    EXPECT(((volatile unsigned char *)second)[page - 1], 91);
    EXPECT(((volatile unsigned char *)first)[page], 101);
    EXPECT(pread(fd, readback, sizeof(readback), offset), (ssize_t)sizeof(readback));
    CHECK(memcmp(readback, (unsigned char[]){17, 91, 101, 63}, sizeof(readback)) == 0);
    step(1, "two writable aliases and file I/O shared data across a page boundary");

    ERROR(fcntl(fd, F_ADD_SEALS, F_SEAL_WRITE), EBUSY);
    EXPECT(fcntl(fd, F_GET_SEALS), 0);
    EXPECT(fcntl(fd, F_ADD_SEALS, F_SEAL_FUTURE_WRITE), 0);
    EXPECT(fcntl(fd, F_GET_SEALS), F_SEAL_FUTURE_WRITE);
    ERROR(pwrite(fd, initial, sizeof(initial), offset), EPERM);
    reject_shared_write(fd, size);
    unsigned char *reader = shared_map(fd, size, PROT_READ);
    ERROR(mprotect(reader, size, PROT_READ | PROT_WRITE), EACCES);
    ((volatile unsigned char *)first)[page - 2] = 137;
    ((volatile unsigned char *)second)[page + 1] = 151;
    const unsigned char sealed[] = {137, 91, 101, 151};
    CHECK(memcmp(reader + offset, sealed, sizeof(sealed)) == 0);
    EXPECT(pread(fd, readback, sizeof(readback), offset), (ssize_t)sizeof(readback));
    CHECK(memcmp(readback, sealed, sizeof(sealed)) == 0);
    step(2, "future-write sealing preserved existing writers and refused new writable access");

    SYSTEM(munmap(first, size));
    ERROR(fcntl(fd, F_ADD_SEALS, F_SEAL_WRITE), EBUSY);
    SYSTEM(munmap(second, size));
    EXPECT(fcntl(fd, F_ADD_SEALS, F_SEAL_WRITE), 0);
    EXPECT(fcntl(fd, F_GET_SEALS), F_SEAL_WRITE | F_SEAL_FUTURE_WRITE);
    CHECK(memcmp(reader + offset, sealed, sizeof(sealed)) == 0);
    SYSTEM(munmap(reader, size));
    EXPECT(pread(fd, readback, sizeof(readback), offset), (ssize_t)sizeof(readback));
    CHECK(memcmp(readback, sealed, sizeof(sealed)) == 0);
    ERROR(pwrite(fd, initial, sizeof(initial), offset), EPERM);
    reject_shared_write(fd, size);
    reader = shared_map(fd, size, PROT_READ);
    ERROR(mprotect(reader, size, PROT_READ | PROT_WRITE), EACCES);
    SYSTEM(close(fd));
    CHECK(memcmp(reader + offset, sealed, sizeof(sealed)) == 0);
    SYSTEM(munmap(reader, size));
    step(3, "write sealing waited for the last writable alias and retained bytes through unmap and close");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"requeue-arguments", requeue_arguments},
    {"private-counts", private_counts},
    {"timed-bitset", timed_bitset},
    {"shared-aliases", shared_aliases},
    {"shared-memfd", shared_memfd},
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
        fputs("usage: pthread [--list | 01..05]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
