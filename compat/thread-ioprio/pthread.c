// SPDX-License-Identifier: MIT
// Native glibc pthread observations of Linux task I/O priorities.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <linux/ioprio.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT_S = 6, WATCHDOG_S = 20, STACK_BYTES = 256 * 1024 };
static unsigned case_id;

#define TASK IOPRIO_WHO_PROCESS
#define GROUP IOPRIO_WHO_PGRP
#define BE(level) ((int)IOPRIO_PRIO_VALUE(IOPRIO_CLASS_BE, (level)))
#define IDLE ((int)IOPRIO_PRIO_VALUE(IOPRIO_CLASS_IDLE, 0))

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
    EXPECT(expr, -1); \
    if (errno != (expected)) fail(__LINE__, #expr, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message) > 0);
}

static long io_get(int which, pid_t who)
{
    return syscall(SYS_ioprio_get, which, who);
}

static long io_set(int which, pid_t who, int priority)
{
    return syscall(SYS_ioprio_set, which, who, priority);
}

static struct timespec deadline(void)
{
    struct timespec until;
    SYSTEM(clock_gettime(CLOCK_REALTIME, &until));
    until.tv_sec += LIMIT_S;
    return until;
}

static void take(sem_t *semaphore)
{
    struct timespec until = deadline();
    int result;
    do {
        result = sem_timedwait(semaphore, &until);
    } while (result == -1 && errno == EINTR);
    SYSTEM(result);
}

static pthread_t launch(void *(*worker)(void *), void *argument)
{
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, worker, argument), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void join(pthread_t thread)
{
    struct timespec until = deadline();
    EXPECT(pthread_timedjoin_np(thread, NULL, &until), 0);
}

static void reap(pid_t child)
{
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited == -1 && errno == EINTR);
    SYSTEM(waited);
    EXPECT(waited, child);
    if (!WIFEXITED(status)) fail(__LINE__, "child wait status", status);
    EXPECT(WEXITSTATUS(status), 0);
}

static void self_priority(void)
{
    pid_t tid = gettid();
    EXPECT(io_get(TASK, 0), 0);
    EXPECT(io_get(TASK, tid), 0);
    SYSTEM(io_set(TASK, 0, IDLE));
    EXPECT(io_get(TASK, tid), IDLE);
    SYSTEM(io_set(TASK, tid, BE(6)));
    EXPECT(io_get(TASK, 0), BE(6));
    SYSTEM(io_set(TASK, 0, 0));
    EXPECT(io_get(TASK, tid), 0);
    step(1, "raw task priority reported the default and round-tripped idle and best effort");

    ERROR(io_get(0, 0), EINVAL);
    ERROR(io_set(0, 0, IDLE), EINVAL);
    ERROR(io_set(TASK, 0, 4 << IOPRIO_CLASS_SHIFT), EINVAL);
    ERROR(io_set(TASK, 0, IOPRIO_PRIO_VALUE(IOPRIO_CLASS_NONE, 1)), EINVAL);
    ERROR(io_get(TASK, INT_MAX), ESRCH);
    ERROR(io_set(TASK, INT_MAX, IDLE), ESRCH);
    EXPECT(io_get(TASK, 0), 0);
    step(2, "invalid selectors and classes failed and missing task IDs returned ESRCH");
}

struct parked {
    sem_t ready, release;
    pid_t tid;
    int inherited, updated;
};

static void *parked_worker(void *opaque)
{
    struct parked *worker = opaque;
    worker->tid = gettid();
    EXPECT(io_get(TASK, 0), worker->inherited);
    SYSTEM(sem_post(&worker->ready));
    take(&worker->release);
    EXPECT(io_get(TASK, 0), worker->updated);
    return NULL;
}

static pthread_t start_worker(struct parked *worker)
{
    SYSTEM(sem_init(&worker->ready, 0, 0));
    SYSTEM(sem_init(&worker->release, 0, 0));
    pthread_t thread = launch(parked_worker, worker);
    take(&worker->ready);
    CHECK(worker->tid > 0 && worker->tid != gettid());
    return thread;
}

static void finish_worker(pthread_t thread, struct parked *worker)
{
    SYSTEM(sem_post(&worker->release));
    join(thread);
    SYSTEM(sem_destroy(&worker->release));
    SYSTEM(sem_destroy(&worker->ready));
}

static void thread_priorities(void)
{
    struct parked worker = {.inherited = BE(1), .updated = IDLE};
    SYSTEM(io_set(TASK, 0, worker.inherited));
    pthread_t thread = start_worker(&worker);
    EXPECT(io_get(TASK, worker.tid), worker.inherited);
    step(1, "the worker inherited the leader's explicit priority");

    SYSTEM(io_set(TASK, gettid(), BE(6)));
    EXPECT(io_get(TASK, worker.tid), worker.inherited);
    SYSTEM(io_set(TASK, worker.tid, worker.updated));
    EXPECT(io_get(TASK, worker.tid), worker.updated);
    EXPECT(io_get(TASK, 0), BE(6));
    finish_worker(thread, &worker);
    step(2, "directed updates kept the two live task priorities independent");
}

static void group_priorities(void)
{
    SYSTEM(setpgid(0, 0));
    const pid_t group = getpid();
    EXPECT(getpgrp(), group);
    SYSTEM(io_set(TASK, 0, 0));
    int gate[2];
    SYSTEM(pipe(gate));
    pid_t child = fork();
    SYSTEM(child);
    if (child == 0) {
        alarm(WATCHDOG_S);
        SYSTEM(close(gate[1]));
        char token;
        EXPECT(read(gate[0], &token, 1), 1);
        EXPECT(token, 'x');
        EXPECT(getpgrp(), group);
        EXPECT(io_get(TASK, 0), IDLE);
        _Exit(0);
    }
    SYSTEM(close(gate[0]));
    struct parked worker = {.updated = BE(2)};
    pthread_t thread = start_worker(&worker);
    SYSTEM(io_set(GROUP, group, BE(6)));
    EXPECT(io_get(TASK, 0), BE(6));
    EXPECT(io_get(TASK, worker.tid), BE(6));
    EXPECT(io_get(TASK, child), BE(6));
    SYSTEM(io_set(GROUP, 0, IDLE));
    EXPECT(io_get(TASK, 0), IDLE);
    EXPECT(io_get(TASK, worker.tid), IDLE);
    EXPECT(io_get(TASK, child), IDLE);
    EXPECT(io_get(GROUP, group), IDLE);
    step(1, "both group selectors updated the leader a live worker and a child");

    SYSTEM(setpriority(PRIO_PROCESS, 0, 19));
    SYSTEM(io_set(TASK, 0, 0));
    EXPECT(io_get(TASK, 0), 0);
    EXPECT(io_get(GROUP, 0), BE(7));
    SYSTEM(io_set(TASK, worker.tid, worker.updated));
    EXPECT(io_get(GROUP, group), worker.updated);
    finish_worker(thread, &worker);
    EXPECT(write(gate[1], "x", 1), 1);
    SYSTEM(close(gate[1]));
    reap(child);
    step(2, "the group reported the nice fallback and then the better explicit worker priority");
}

static void isolated_group(void)
{
    long original = io_get(TASK, 0);
    SYSTEM(original);
    pid_t leader = fork();
    SYSTEM(leader);
    if (leader == 0) {
        alarm(WATCHDOG_S);
        group_priorities();
        _Exit(0);
    }
    reap(leader);
    EXPECT(io_get(TASK, 0), original);
}

static void *fork_worker(void *unused)
{
    (void)unused;
    CHECK(gettid() != getpid());
    SYSTEM(io_set(TASK, 0, BE(2)));
    pid_t child = fork();
    SYSTEM(child);
    if (child == 0) {
        // Keep this path safe after a fork from a multithreaded process.
        alarm(WATCHDOG_S);
        if (io_get(TASK, 0) != BE(2)) _exit(21);
        if (io_set(TASK, 0, IDLE) != 0) _exit(22);
        char *const argv[] = {"pthread", "--after-exec", NULL};
        execv("/proc/self/exe", argv);
        _exit(23);
    }
    reap(child);
    EXPECT(io_get(TASK, 0), BE(2));
    return NULL;
}

static void fork_exec_priority(void)
{
    SYSTEM(io_set(TASK, 0, BE(6)));
    join(launch(fork_worker, NULL));
    EXPECT(io_get(TASK, 0), BE(6));
    step(1, "the child inherited the calling worker's priority at fork");
    step(2, "the child retained its own priority across exec and both parent priorities stayed independent");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"ioprio-self", self_priority},
    {"ioprio-threads", thread_priorities},
    {"ioprio-group", isolated_group},
    {"ioprio-fork-exec", fork_exec_priority},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--after-exec") == 0) {
        case_id = 4;
        EXPECT(io_get(TASK, 0), IDLE);
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..04]\n", stderr);
        return 2;
    }

    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL), 0);
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
