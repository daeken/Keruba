// SPDX-License-Identifier: MIT
// A successful requeue proves that the target was asleep before SIGUSR1.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { MASK = 4, VALUE = 17, LIMIT = 8, STACK_BYTES = 128 * 1024 };
typedef _Atomic uint32_t word;
_Static_assert(sizeof(word) == 4, "Linux uses a 32-bit futex word");

struct test {
    const char *name;
    int op, restart;
    int timed;
    int expected;
};

static const struct test cases[] = {
    { "wait-interrupt", FUTEX_WAIT_PRIVATE, 0, 0, EINTR },
    { "wait-recheck", FUTEX_WAIT_PRIVATE, SA_RESTART, 0, EAGAIN },
    { "wait-restart", FUTEX_WAIT_PRIVATE, SA_RESTART, 0, 0 },
    { "bitset-restart", FUTEX_WAIT_BITSET_PRIVATE, SA_RESTART, 0, 0 },
    { "relative-interrupt", FUTEX_WAIT_PRIVATE, SA_RESTART, 1, EINTR },
    { "monotonic-interrupt", FUTEX_WAIT_BITSET_PRIVATE, SA_RESTART, 1, EINTR },
    { "realtime-interrupt", FUTEX_WAIT_BITSET_PRIVATE | FUTEX_CLOCK_REALTIME, SA_RESTART, 1, EINTR },
};

static unsigned id;
static word original = VALUE, moved, again;
static volatile sig_atomic_t caught;

static _Noreturn void fail(unsigned line, const char *what, long got, long want)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u got=%ld wanted=%ld %s\n",
            id, line, got, want, what);
    _Exit(1);
}

#define EXPECT(call, want) do { \
    long got_ = (call), want_ = (want); \
    if (got_ != want_) fail(__LINE__, #call, got_, want_); \
} while (0)

static void step(unsigned i, const char *text)
{
    EXPECT(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", id, i, text) > 0, 1);
}

static void handler(int signo)
{
    caught = signo;
}

static struct timespec now(clockid_t clock)
{
    struct timespec time;
    EXPECT(clock_gettime(clock, &time), 0);
    return time;
}

static void *waiter(void *unused)
{
    (void)unused;
    const struct test *t = &cases[id - 1];
    struct timespec limit = {0};
    if (t->timed) {
        if (t->op != FUTEX_WAIT_PRIVATE)
            limit = now(t->op & FUTEX_CLOCK_REALTIME ? CLOCK_REALTIME : CLOCK_MONOTONIC);
        limit.tv_sec += LIMIT;
    }
    long result = syscall(SYS_futex, &original, t->op, VALUE,
                          t->timed ? &limit : NULL, NULL, MASK);
    int error = result < 0 ? errno : 0;
    EXPECT(caught, SIGUSR1);
    EXPECT(error, t->expected);
    EXPECT(result, t->expected ? -1 : 0);
    return &original;
}

static void move_one(word *to)
{
    struct timespec until = now(CLOCK_MONOTONIC);
    until.tv_sec += LIMIT;
    for (;;) {
        long n = syscall(SYS_futex, &original, FUTEX_REQUEUE_PRIVATE, 0, 1L, to, 0);
        if (n == 1) return;
        EXPECT(n, 0);
        struct timespec t = now(CLOCK_MONOTONIC);
        EXPECT(t.tv_sec < until.tv_sec ||
               (t.tv_sec == until.tv_sec && t.tv_nsec < until.tv_nsec), 1);
        EXPECT(sched_yield(), 0);
    }
}

static long wake(word *address, unsigned bit)
{
    return syscall(SYS_futex, address, FUTEX_WAKE_BITSET_PRIVATE, 1, NULL, NULL, bit);
}

static void run(const struct test *t)
{
    struct sigaction act = { .sa_handler = handler, .sa_flags = t->restart };
    EXPECT(sigemptyset(&act.sa_mask), 0);
    EXPECT(sigaction(SIGUSR1, &act, NULL), 0);
    sigset_t mask;
    EXPECT(sigemptyset(&mask), 0);
    EXPECT(sigaddset(&mask, SIGUSR1), 0);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &mask, NULL), 0);

    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, waiter, NULL), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    move_one(&moved);
    step(1, "one waiter moved off its original word before the signal");
    // No wake accompanies this store. A restarted call must compare again.
    if (t->expected) atomic_store(&original, VALUE + 1);
    EXPECT(pthread_kill(thread, SIGUSR1), 0);
    if (!t->expected) {
        // Before the signal, the original queue had no waiter. This second
        // move is possible only after the syscall has been re-entered.
        move_one(&again);
        EXPECT(wake(&moved, FUTEX_BITSET_MATCH_ANY), 0);
        if (t->op == FUTEX_WAIT_BITSET_PRIVATE) {
            EXPECT(wake(&again, MASK << 1), 0);
            step(2, "the restarted wait kept its mask and ignored a disjoint wake");
        } else {
            step(2, "the original word acquired a new waiter after the signal");
        }
        EXPECT(wake(&again, MASK), 1);
    }
    void *result;
    EXPECT(pthread_join(thread, &result), 0);
    EXPECT(result == &original, 1);
    EXPECT(atomic_load(&original), VALUE + !!t->expected);
    EXPECT(wake(&original, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&moved, FUTEX_BITSET_MATCH_ANY), 0);
    EXPECT(wake(&again, FUTEX_BITSET_MATCH_ANY), 0);
    if (!t->expected)
        step(3, "one matching wake completed the restarted wait and all queues emptied");
    else if (t->expected == EAGAIN)
        step(2, "the handler ran and the restarted wait saw the new value and returned EAGAIN");
    else
        step(2, "the handler ran and the wait returned EINTR without another comparison");
}

int main(int argc, char **argv)
{
    unsigned n = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && !strcmp(argv[1], "--list")) {
        for (unsigned i = 0; i < n; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0' ||
        argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > n) return 2;
    id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    alarm(20);
    const struct test *t = &cases[id - 1];
    EXPECT(printf("KERUBA-PTHREAD %02u BEGIN %s\n", id, t->name) > 0, 1);
    run(t);
    alarm(0);
    EXPECT(printf("KERUBA-PTHREAD %02u PASS %s\n", id, t->name) > 0, 1);
    return 0;
}
