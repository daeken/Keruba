// SPDX-License-Identifier: MIT
// Exercise the default Linux scheduling policy through glibc and raw syscalls.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { STACK_BYTES = 256 * 1024, WATCHDOG_S = 20 };

static const char *number;

static _Noreturn void fail(unsigned line, const char *operation, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %s FAIL line=%u value=%ld %s\n",
            number, line, value, operation);
    _Exit(1);
}

#define EXPECT(operation, expected) do { \
    long result_ = (operation); \
    if (result_ != (long)(expected)) fail(__LINE__, #operation, result_); \
} while (0)
#define CHECK(condition) EXPECT(!!(condition), 1)
#define SYSTEM(operation) do { \
    if ((operation) == -1) fail(__LINE__, #operation, errno); \
} while (0)
#define ERROR(operation, expected) do { \
    EXPECT(operation, -1); \
    EXPECT(errno, expected); \
} while (0)

static void step(unsigned index, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %s STEP %02u %s\n", number, index, message) > 0);
}

static int read_nice(id_t who)
{
    errno = 0;
    int result = getpriority(PRIO_PROCESS, who);
    if (result == -1 && errno != 0)
        fail(__LINE__, "getpriority", errno);
    return result;
}

static void check_raw(pid_t tid)
{
    struct sched_param param = {.sched_priority = -1};
    EXPECT(syscall(SYS_sched_getscheduler, tid), SCHED_OTHER);
    EXPECT(syscall(SYS_sched_getparam, tid, &param), 0);
    EXPECT(param.sched_priority, 0);
}

static void check_pthread(pthread_t thread)
{
    int policy = -1;
    struct sched_param param = {.sched_priority = -1};
    EXPECT(pthread_getschedparam(thread, &policy, &param), 0);
    EXPECT(policy, SCHED_OTHER);
    EXPECT(param.sched_priority, 0);
}

static pthread_t launch(void *(*run)(void *), void *arg, bool explicit_policy)
{
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    if (explicit_policy) {
        const struct sched_param normal = {.sched_priority = 0};
        EXPECT(pthread_attr_setinheritsched(&attr, PTHREAD_EXPLICIT_SCHED), 0);
        EXPECT(pthread_attr_setschedpolicy(&attr, SCHED_OTHER), 0);
        EXPECT(pthread_attr_setschedparam(&attr, &normal), 0);
    }
    EXPECT(pthread_create(&thread, &attr, run, arg), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return thread;
}

struct worker {
    pthread_barrier_t gate;
    pid_t tid;
};

static void meet(pthread_barrier_t *gate)
{
    int result = pthread_barrier_wait(gate);
    if (result != 0 && result != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", result);
}

static void *check_sibling(void *arg)
{
    struct worker *worker = arg;
    worker->tid = gettid();
    CHECK(worker->tid > 0 && worker->tid != getpid());
    check_raw(0);
    check_raw(worker->tid);
    meet(&worker->gate);

    meet(&worker->gate);
    check_raw(0);
    check_raw(worker->tid);
    meet(&worker->gate);

    meet(&worker->gate);
    return NULL;
}

static void *check_explicit(void *arg)
{
    (void)arg;
    check_raw(0);
    check_pthread(pthread_self());
    return NULL;
}

static void check_retired(pid_t tid)
{
    // Linux can clear the pthread join word before removing the numeric TID.
    // Wait for removal before checking the other operations against that TID.
    for (;;) {
        long policy = syscall(SYS_sched_getscheduler, tid);
        if (policy == -1) {
            EXPECT(errno, ESRCH);
            break;
        }
        EXPECT(policy, SCHED_OTHER);
        SYSTEM(sched_yield());
    }
    struct sched_param normal = {.sched_priority = 0};
    ERROR(syscall(SYS_sched_getparam, tid, &normal), ESRCH);
    ERROR(syscall(SYS_sched_setparam, tid, &normal), ESRCH);
    ERROR(syscall(SYS_sched_setscheduler, tid, SCHED_OTHER, &normal), ESRCH);
}

static void normal_policy(void)
{
    const pid_t leader = gettid();
    check_pthread(pthread_self());
    check_raw(0);
    check_raw(leader);

    struct worker worker;
    EXPECT(pthread_barrier_init(&worker.gate, NULL, 2), 0);
    pthread_t sibling = launch(check_sibling, &worker, false);
    meet(&worker.gate);
    check_pthread(sibling);
    check_raw(worker.tid);
    step(1, "glibc and raw queries reported SCHED_OTHER with priority zero for both threads");

    int leader_nice = read_nice(0);
    int sibling_nice = read_nice(worker.tid);
    CHECK(sibling_nice < 19);
    SYSTEM(setpriority(PRIO_PROCESS, worker.tid, sibling_nice + 1));
    EXPECT(read_nice(worker.tid), sibling_nice + 1);
    EXPECT(read_nice(0), leader_nice);
    check_pthread(pthread_self());
    check_pthread(sibling);
    check_raw(0);
    check_raw(leader);
    check_raw(worker.tid);
    meet(&worker.gate);
    meet(&worker.gate);
    step(2, "raising the sibling's nice value preserved priority zero and SCHED_OTHER");

    const struct sched_param normal = {.sched_priority = 0};
    const struct sched_param invalid = {.sched_priority = 1};
    EXPECT(syscall(SYS_sched_setparam, 0, &normal), 0);
    EXPECT(syscall(SYS_sched_setscheduler, worker.tid, SCHED_OTHER, &normal), 0);
    ERROR(syscall(SYS_sched_setparam, worker.tid, &invalid), EINVAL);
    ERROR(syscall(SYS_sched_setscheduler, 0, SCHED_OTHER, &invalid), EINVAL);
    check_raw(0);
    check_raw(worker.tid);
    EXPECT(read_nice(0), leader_nice);
    EXPECT(read_nice(worker.tid), sibling_nice + 1);
    step(3, "priority zero could be set and nonzero priority was rejected");

    meet(&worker.gate);
    EXPECT(pthread_join(sibling, NULL), 0);
    EXPECT(pthread_barrier_destroy(&worker.gate), 0);
    check_retired(worker.tid);
    step(4, "policy queries and updates rejected the retired TID");

    EXPECT(pthread_join(launch(check_explicit, NULL, true), NULL), 0);
    step(5, "explicit SCHED_OTHER pthread creation used priority zero");
}

static void policy_arguments(void)
{
    // The range queries take a class number without selecting that class.
    const int normal[] = {SCHED_OTHER, SCHED_BATCH, SCHED_IDLE, 6, 7};
    for (size_t i = 0; i < sizeof(normal) / sizeof(*normal); i++) {
        EXPECT(sched_get_priority_min(normal[i]), 0);
        EXPECT(sched_get_priority_max(normal[i]), 0);
    }
    EXPECT(sched_get_priority_min(SCHED_RR), 1);
    EXPECT(sched_get_priority_max(SCHED_RR), 99);
    EXPECT(sched_get_priority_min(SCHED_FIFO), 1);
    EXPECT(sched_get_priority_max(SCHED_FIFO), 99);
    ERROR(sched_get_priority_min(4), EINVAL);
    ERROR(sched_get_priority_max(-1), EINVAL);
    ERROR(sched_get_priority_max(SCHED_RESET_ON_FORK), EINVAL);
    step(1, "priority ranges and invalid policy numbers matched Linux");

    const pid_t absent = INT_MAX;
    const struct sched_param param = {.sched_priority = 0};
    void *inaccessible = mmap(NULL, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(inaccessible != MAP_FAILED);
    ERROR(syscall(SYS_sched_getscheduler, -1), EINVAL);
    ERROR(syscall(SYS_sched_getscheduler, absent), ESRCH);
    ERROR(syscall(SYS_sched_getparam, 0, NULL), EINVAL);
    ERROR(syscall(SYS_sched_getparam, absent, NULL), EINVAL);
    ERROR(syscall(SYS_sched_getparam, absent, inaccessible), ESRCH);
    ERROR(syscall(SYS_sched_getparam, 0, inaccessible), EFAULT);
    ERROR(syscall(SYS_sched_setparam, absent, inaccessible), EFAULT);
    ERROR(syscall(SYS_sched_setparam, absent, &param), ESRCH);
    ERROR(syscall(SYS_sched_setparam, 0, NULL), EINVAL);
    ERROR(syscall(SYS_sched_setscheduler, 0, -1, inaccessible), EINVAL);
    ERROR(syscall(SYS_sched_setscheduler, 0, SCHED_OTHER, NULL), EINVAL);
    ERROR(syscall(SYS_sched_setscheduler, absent, 4, inaccessible), EFAULT);
    ERROR(syscall(SYS_sched_setscheduler, absent, 4, &param), ESRCH);
    ERROR(syscall(SYS_sched_setscheduler, 0, 4, &param), EINVAL);
    SYSTEM(munmap(inaccessible, 4096));
    step(2, "argument validation and TID lookup used Linux error ordering");

    unsigned char bytes[8];
    memset(bytes, 0xa5, sizeof(bytes));
    EXPECT(syscall(SYS_sched_getparam, 0, bytes + 1), 0);
    const unsigned char expected[] = {0xa5, 0, 0, 0, 0, 0xa5, 0xa5, 0xa5};
    CHECK(memcmp(bytes, expected, sizeof(bytes)) == 0);
    EXPECT(syscall(SYS_sched_setparam, 0, bytes + 1), 0);
    check_raw(0);
    step(3, "unaligned sched_param occupied exactly four bytes");
}

int main(int argc, char **argv)
{
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        puts("01 policy-other");
        puts("02 policy-arguments");
        return 0;
    }
    if (argc != 2 || (strcmp(argv[1], "01") != 0 && strcmp(argv[1], "02") != 0)) {
        fputs("usage: pthread [--list | 01 | 02]\n", stderr);
        return 2;
    }

    number = argv[1];
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL), 0);
    alarm(WATCHDOG_S);

    bool normal = strcmp(number, "01") == 0;
    const char *name = normal ? "policy-other" : "policy-arguments";
    CHECK(printf("KERUBA-PTHREAD %s BEGIN %s\n", number, name) > 0);
    if (normal)
        normal_policy();
    else
        policy_arguments();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %s PASS %s\n", number, name) > 0);
    return 0;
}
