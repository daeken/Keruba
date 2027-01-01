// SPDX-License-Identifier: MIT
// Exercise ordinary FUTEX_WAKE_OP calls in the Ubuntu Base glibc fixture.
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

enum { LIMIT_S = 6, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024 };
typedef _Atomic uint32_t futex_word;
_Static_assert(sizeof(futex_word) == 4, "futex words are 32-bit");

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
#define CHECK(expr) EXPECT(!!(expr), 1)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message) > 0);
}

static struct timespec deadline(clockid_t clock)
{
    struct timespec time;
    EXPECT(clock_gettime(clock, &time), 0);
    time.tv_sec += LIMIT_S;
    return time;
}

static bool before_deadline(struct timespec limit)
{
    struct timespec time;
    EXPECT(clock_gettime(CLOCK_MONOTONIC, &time), 0);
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

static uint32_t encode(unsigned operation, int operand, unsigned compare, int threshold)
{
    return FUTEX_OP(operation, operand, compare, threshold);
}

static long wake_op(futex_word *first, int first_limit, futex_word *second,
                    int second_limit, int flags, uint32_t operation)
{
    return syscall(SYS_futex, first, FUTEX_WAKE_OP | flags, first_limit,
                   (uintptr_t)second_limit, second, operation);
}

static long wake(futex_word *word, int flags)
{
    return syscall(SYS_futex, word, FUTEX_WAKE | flags, 1, 0UL, NULL, 0U);
}

static void check_update(futex_word *first, futex_word *second, unsigned operation,
                         int operand, uint32_t expected)
{
    uint32_t encoded = encode(operation, operand, FUTEX_OP_CMP_EQ, 0);
    EXPECT(wake_op(first, 0, second, 0, FUTEX_PRIVATE_FLAG, encoded), 0);
    EXPECT(atomic_load(second), expected);
}

static void arithmetic(void)
{
    futex_word first = 91, second = 0x1234;
    check_update(&first, &second, FUTEX_OP_SET, -7, (uint32_t)-7);
    check_update(&first, &second, FUTEX_OP_ADD, -5, (uint32_t)-12);
    check_update(&first, &second, FUTEX_OP_ADD, 15, 3);
    step(1, "SET and ADD accepted signed operands and arithmetic wrapped at 32 bits");

    atomic_store(&second, 0x30);
    check_update(&first, &second, FUTEX_OP_OR, 0x45, 0x75);
    check_update(&first, &second, FUTEX_OP_ANDN, 0x11, 0x64);
    check_update(&first, &second, FUTEX_OP_XOR, 0x14, 0x70);
    step(2, "OR AND-NOT and XOR updated the second word");

    check_update(&first, &second, FUTEX_OP_OR | FUTEX_OP_OPARG_SHIFT, 9, 0x270);
    EXPECT(atomic_load(&first), 91);
    step(3, "the shifted operand selected bit nine and the first word was unchanged");
}

struct waiter {
    futex_word *staging;
    int flags;
    long result;
    int error;
};

static void *wait_on_staging(void *arg)
{
    struct waiter *waiter = arg;
    const struct timespec timeout = {.tv_sec = LIMIT_S};
    EXPECT(sched_getcpu(), pinned_cpu);
    waiter->result = syscall(SYS_futex, waiter->staging, FUTEX_WAIT | waiter->flags,
                             0, &timeout, NULL, 0U);
    waiter->error = waiter->result == -1 ? errno : 0;
    return waiter;
}

static pthread_t launch_waiter(struct waiter *waiter, futex_word *staging,
                               futex_word *target, int flags)
{
    *waiter = (struct waiter){.staging = staging, .flags = flags};
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, wait_on_staging, waiter), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);

    // Exactly one waiter uses staging. A successful move proves enrollment
    // on target without waking it or relying on how soon the thread runs.
    struct timespec limit = deadline(CLOCK_MONOTONIC);
    for (;;) {
        long moved = syscall(SYS_futex, staging, FUTEX_REQUEUE | flags,
                             0, 1UL, target, 0U);
        if (moved == 1)
            return thread;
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

static void check_two_queues(int old, int replacement, unsigned compare, int threshold,
                             bool condition)
{
    int flags = FUTEX_PRIVATE_FLAG;
    futex_word staging = 0, first = 73, second = (uint32_t)old;
    struct waiter one, two;
    pthread_t first_thread = launch_waiter(&one, &staging, &first, flags);
    pthread_t second_thread = launch_waiter(&two, &staging, &second, flags);

    uint32_t operation = encode(FUTEX_OP_SET, replacement, compare, threshold);
    EXPECT(wake_op(&first, 1, &second, 1, flags, operation), condition ? 2 : 1);
    EXPECT(atomic_load(&first), 73);
    EXPECT(atomic_load(&second), (uint32_t)replacement);
    EXPECT(wake(&first, flags), 0);
    EXPECT(wake(&second, flags), condition ? 0 : 1);
    join_waiter(first_thread, &one);
    join_waiter(second_thread, &two);
}

static void different_queues(void)
{
    pin_here();
    check_two_queues(0, 10, FUTEX_OP_CMP_GE, 1, false);
    step(1, "a false comparison woke the first queue and left the second waiter queued");
    check_two_queues(2, 3, FUTEX_OP_CMP_NE, 2, false);
    check_two_queues(-2, 3, FUTEX_OP_CMP_LT, 0, true);
    step(2, "a true comparison used the old signed word and woke both queues");
    check_two_queues(1, -5, FUTEX_OP_CMP_GT, -2, true);
    step(3, "a negative comparison operand was sign-extended");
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

static void check_same_queue(futex_word *staging, futex_word *target, futex_word *alias, int flags)
{
    atomic_init(staging, 0);
    atomic_init(target, 11);
    struct waiter one, two;
    pthread_t first = launch_waiter(&one, staging, target, flags);
    pthread_t second = launch_waiter(&two, staging, target, flags);
    uint32_t operation = encode(FUTEX_OP_OR, 0x20, FUTEX_OP_CMP_EQ, 11);
    EXPECT(wake_op(target, 1, alias, 1, flags, operation), 2);
    EXPECT(atomic_load(target), 43);
    EXPECT(atomic_load(alias), 43);
    EXPECT(wake(target, flags), 0);
    EXPECT(wake(alias, flags), 0);
    join_waiter(first, &one);
    join_waiter(second, &two);
}

static void same_queue(void)
{
    pin_here();
    struct shared_words private_words;
    check_same_queue(&private_words.staging, &private_words.target,
                     &private_words.target, FUTEX_PRIVATE_FLAG);
    step(1, "private wake-op counted two waiters on one address");

    int fd = memfd_create("wake-op", MFD_CLOEXEC);
    if (fd == -1)
        fail(__LINE__, "memfd_create", -1, errno);
    EXPECT(ftruncate(fd, sizeof(struct shared_words)), 0);
    struct shared_words *first = map_shared(fd);
    struct shared_words *alias = map_shared(fd);
    CHECK(first != alias);
    EXPECT(close(fd), 0);
    check_same_queue(&first->staging, &first->target, &alias->target, 0);
    EXPECT(munmap(alias, sizeof(*alias)), 0);
    EXPECT(munmap(first, sizeof(*first)), 0);
    step(2, "shared wake-op counted two waiters through aliases of one offset");
}

static void error_order(void)
{
    pin_here();
    futex_word staging = 0, first = 14, second = 5;
    struct waiter one, two;
    const int flags = FUTEX_PRIVATE_FLAG;
    pthread_t a = launch_waiter(&one, &staging, &first, flags);
    pthread_t b = launch_waiter(&two, &staging, &second, flags);

    // An unknown arithmetic operation cannot change the word.
    EXPECT(wake_op(&first, 1, &second, 1, flags, encode(7, 3, FUTEX_OP_CMP_EQ, 5)), -1);
    EXPECT(errno, ENOSYS);
    EXPECT(atomic_load(&second), 5);
    step(1, "an unknown arithmetic operation left the second word intact");

    // The comparison selector is decoded after completing the store.
    EXPECT(wake_op(&first, 1, &second, 1, flags, encode(FUTEX_OP_ADD, 3, 15, 5)), -1);
    EXPECT(errno, ENOSYS);
    EXPECT(atomic_load(&second), 8);
    step(2, "an unknown comparison left the completed update visible");

    // A successful wake with zero limits still selects the first match.
    EXPECT(wake_op(&first, 0, &second, 0, flags, encode(FUTEX_OP_ADD, 1, FUTEX_OP_CMP_LE, 8)), 2);
    EXPECT(atomic_load(&second), 9);
    join_waiter(a, &one);
    join_waiter(b, &two);
    step(3, "both waiters remained for a successful wake with zero limits");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"wake-op-arithmetic", arithmetic},
    {"wake-op-two-queues", different_queues},
    {"wake-op-same-queue", same_queue},
    {"wake-op-order", error_order},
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
        fputs("usage: pthread [--list | 01 | 02 | 03]\n", stderr);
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

    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
