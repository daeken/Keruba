// SPDX-License-Identifier: MIT
// Native glibc pthread observations of Linux CPU niceness.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <unistd.h>

enum { WORKERS = 2, STACK_BYTES = 256 * 1024, UPDATES = 1 << 22, WATCHDOG_S = 20 };

static _Noreturn void fail(unsigned line, const char *operation, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD 01 FAIL line=%u value=%ld %s\n",
            line, value, operation);
    _Exit(1);
}

#define EXPECT(operation, expected) do { \
    long value_ = (operation); \
    if (value_ != (long)(expected)) fail(__LINE__, #operation, value_); \
} while (0)
#define CHECK(condition) EXPECT(!!(condition), 1)
#define SYSTEM(operation) do { \
    if ((operation) == -1) fail(__LINE__, #operation, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD 01 STEP %02u %s\n", number, message) > 0);
}

static int read_nice(int which, id_t who)
{
    errno = 0;
    int nice = getpriority(which, who);
    if (nice == -1 && errno != 0)
        fail(__LINE__, "getpriority", errno);
    return nice;
}

static pthread_t launch(void *(*run)(void *), void *argument)
{
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, run, argument), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return thread;
}

static void meet(pthread_barrier_t *gate)
{
    int result = pthread_barrier_wait(gate);
    if (result != 0 && result != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", result);
}

struct run {
    pthread_barrier_t setup, work;
    atomic_uint completed;
};

struct worker {
    struct run *run;
    int inherited, assigned;
    uint32_t seed, result;
    pid_t tid;
};

static void *check_inheritance(void *opaque)
{
    const struct worker *creator = opaque;
    EXPECT(read_nice(PRIO_PROCESS, 0), creator->assigned);
    EXPECT(read_nice(PRIO_PROCESS, gettid()), creator->assigned);
    return NULL;
}

static void *work(void *opaque)
{
    struct worker *worker = opaque;
    struct run *run = worker->run;
    worker->tid = gettid();
    CHECK(worker->tid > 0 && worker->tid != getpid());
    EXPECT(read_nice(PRIO_PROCESS, 0), worker->inherited);
    meet(&run->setup);
    meet(&run->setup);

    EXPECT(read_nice(PRIO_PROCESS, 0), worker->assigned);
    EXPECT(read_nice(PRIO_PROCESS, worker->tid), worker->assigned);
    if (worker->assigned != worker->inherited)
        EXPECT(pthread_join(launch(check_inheritance, worker), NULL), 0);

    meet(&run->work);
    uint32_t value = worker->seed;
    for (unsigned i = 0; i < UPDATES; ++i)
        value = (value ^ (value >> 16)) * UINT32_C(0x45d9f3b) + i;
    worker->result = value;

    // Keep each worker runnable until its peer finishes, even on one CPU.
    atomic_fetch_add_explicit(&run->completed, 1, memory_order_relaxed);
    while (atomic_load_explicit(&run->completed, memory_order_relaxed) != WORKERS) {
    }
    return NULL;
}

static void nice_threads(void)
{
    const pid_t group = getpid();
    const pid_t leader = gettid();
    EXPECT(leader, group);
    if (getpgrp() != group)
        SYSTEM(setpgid(0, 0));
    EXPECT(getpgrp(), group);

    int base = read_nice(PRIO_PROCESS, 0);
    if (base < 0)
        base = 0;
    CHECK(base <= 12);
    const int initial = base + 2;
    const int leader_nice = base + 4;
    const int directed = base + 7;
    SYSTEM(setpriority(PRIO_PROCESS, 0, initial));
    EXPECT(read_nice(PRIO_PROCESS, leader), initial);

    struct run run;
    atomic_init(&run.completed, 0);
    EXPECT(pthread_barrier_init(&run.setup, NULL, WORKERS + 1), 0);
    EXPECT(pthread_barrier_init(&run.work, NULL, WORKERS), 0);
    struct worker target = {.run = &run, .inherited = initial, .assigned = directed, .seed = 1};
    struct worker sibling = {.run = &run, .inherited = initial, .assigned = initial, .seed = 2};
    pthread_t target_thread = launch(work, &target);
    pthread_t sibling_thread = launch(work, &sibling);
    meet(&run.setup);
    CHECK(target.tid != sibling.tid);
    EXPECT(read_nice(PRIO_PROCESS, target.tid), initial);
    EXPECT(read_nice(PRIO_PROCESS, sibling.tid), initial);

    SYSTEM(setpriority(PRIO_PROCESS, target.tid, directed));
    EXPECT(read_nice(PRIO_PROCESS, target.tid), directed);
    EXPECT(read_nice(PRIO_PROCESS, sibling.tid), initial);
    EXPECT(read_nice(PRIO_PROCESS, leader), initial);
    step(1, "a directed CPU niceness change preserved the live sibling and leader values");

    // The sibling now has the best priority in this process group.
    SYSTEM(setpriority(PRIO_PROCESS, leader, leader_nice));
    EXPECT(read_nice(PRIO_PROCESS, 0), leader_nice);
    EXPECT(read_nice(PRIO_PGRP, 0), initial);
    EXPECT(read_nice(PRIO_PGRP, group), initial);
    step(2, "both process group selectors returned the best niceness from a nonleader");

    meet(&run.setup);
    EXPECT(pthread_join(target_thread, NULL), 0);
    EXPECT(pthread_join(sibling_thread, NULL), 0);
    EXPECT(pthread_barrier_destroy(&run.work), 0);
    EXPECT(pthread_barrier_destroy(&run.setup), 0);
    step(3, "pthread creation inherited the creator's niceness from the leader and a nonleader");

    // These constants are the recurrence above evaluated modulo 2^32.
    EXPECT(target.result, UINT32_C(0x6e50a180));
    EXPECT(sibling.result, UINT32_C(0x3a37cd22));
    step(4, "both runnable workers completed fixed CPU work with distinct nice values");
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        puts("01 nice-threads");
        return 0;
    }
    if (argc != 2 || strcmp(argv[1], "01") != 0) {
        fputs("usage: pthread [--list | 01]\n", stderr);
        return 2;
    }

    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL), 0);
    alarm(WATCHDOG_S);

    CHECK(puts("KERUBA-PTHREAD 01 BEGIN nice-threads") >= 0);
    nice_threads();
    alarm(0);
    CHECK(puts("KERUBA-PTHREAD 01 PASS nice-threads") >= 0);
    return 0;
}
