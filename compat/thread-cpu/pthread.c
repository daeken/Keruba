// SPDX-License-Identifier: MIT
// Native glibc pthread observations of thread and process CPU clocks.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdint.h>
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

// The low three bits select a CPU accounting mode and thread vs. process.
// Keep the target ID unsigned while complementing and shifting it.
enum { PROF = 0, VIRT = 1, SCHED = 2, THREAD = 4 };

static clockid_t cpu_clock(pid_t target, unsigned kind)
{
    return (clockid_t)((~(uint32_t)target << 3) | kind);
}

static int64_t ns(struct timespec t)
{
    CHECK(t.tv_sec >= 0 && t.tv_nsec >= 0 && t.tv_nsec < 1000000000);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int64_t sample(clockid_t id)
{
    struct timespec t;
    SYSTEM(clock_gettime(id, &t));
    return ns(t);
}

static void resolution(clockid_t id, long expected)
{
    struct timespec t;
    SYSTEM(clock_getres(id, &t));
    EXPECT(ns(t), expected);
}

static void absent(clockid_t id)
{
    struct timespec t;
    ERROR(clock_gettime(id, &t), EINVAL);
    ERROR(clock_getres(id, &t), EINVAL);
    ERROR(clock_getres(id, NULL), EINVAL);
}

static void self_clocks(void)
{
    clockid_t process, thread, self;
    EXPECT(clock_getcpuclockid(0, &self), 0);
    EXPECT(clock_getcpuclockid(getpid(), &process), 0);
    EXPECT(pthread_getcpuclockid(pthread_self(), &thread), 0);
    EXPECT(process, cpu_clock(getpid(), SCHED));
    EXPECT(thread, cpu_clock(gettid(), THREAD | SCHED));
    int64_t self_start = sample(self);
    int64_t process_start = sample(CLOCK_PROCESS_CPUTIME_ID);
    CHECK(process_start >= self_start);
    int64_t thread_start = sample(CLOCK_THREAD_CPUTIME_ID);
    CHECK(sample(process) >= process_start);
    CHECK(sample(thread) >= thread_start);
    step(1, "glibc resolves the calling process and pthread");
    resolution(process, 1);
    resolution(thread, 1);
    resolution(CLOCK_PROCESS_CPUTIME_ID, 1);
    resolution(CLOCK_THREAD_CPUTIME_ID, 1);
    EXPECT(clock_getcpuclockid(0x123456, &process), ESRCH);
    step(2, "scheduler resolution and a missing process");
}

struct spin {
    sem_t started;
    atomic_uint progress;
    atomic_int stop;
    int64_t used;
};

static void *no_syscalls(void *arg)
{
    struct spin *s = arg;
    SYSTEM(sem_post(&s->started));
    while (!atomic_load_explicit(&s->stop, memory_order_acquire))
        atomic_fetch_add_explicit(&s->progress, 1, memory_order_relaxed);
    struct rusage usage;
    SYSTEM(getrusage(RUSAGE_THREAD, &usage));
    s->used = sample(CLOCK_THREAD_CPUTIME_ID);
    CHECK(usage.ru_utime.tv_sec + usage.ru_utime.tv_usec > 0);
    return NULL;
}

static void preemption(void)
{
    struct spin s = {0};
    SYSTEM(sem_init(&s.started, 0, 0));
    int64_t start = sample(CLOCK_PROCESS_CPUTIME_ID);
    pthread_t thread = launch(no_syscalls, &s);
    take(&s.started);
    // Require the caller to regain control more than once while a sibling
    // makes progress without a syscall, lock operation or explicit yield.
    for (int i = 0; i != 3; ++i) {
        unsigned old = atomic_load_explicit(&s.progress, memory_order_relaxed);
        for (int retry = 0; retry != 100; ++retry) {
            SYSTEM(nanosleep(&(struct timespec){.tv_nsec = 8000000}, NULL));
            if (atomic_load_explicit(&s.progress, memory_order_relaxed) != old) break;
        }
        CHECK(atomic_load_explicit(&s.progress, memory_order_relaxed) != old);
    }
    atomic_store_explicit(&s.stop, 1, memory_order_release);
    join(thread);
    SYSTEM(sem_destroy(&s.started));
    step(1, "a CPU-bound sibling made progress between three timed sleeps");
    CHECK(s.used > 0);
    CHECK(sample(CLOCK_PROCESS_CPUTIME_ID) - start >= s.used);
    struct rusage usage;
    SYSTEM(getrusage(RUSAGE_SELF, &usage));
    CHECK(usage.ru_utime.tv_sec + usage.ru_utime.tv_usec > 0);
    step(2, "the joined worker still contributes to process CPU time");
}

struct worker {
    sem_t ready, finish;
    clockid_t leader;
    pid_t tid;
};

static void *sibling(void *arg)
{
    struct worker *s = arg;
    s->tid = gettid();
    CHECK(s->tid != getpid());
    sample(s->leader);
    // Linux allows the calling nonleader to read the process clock by
    // its own TID. The same selector cannot identify a process for getres.
    clockid_t own = cpu_clock(s->tid, SCHED);
    sample(own);
    ERROR(clock_getres(own, NULL), EINVAL);
    SYSTEM(sem_post(&s->ready));
    take(&s->finish);
    return NULL;
}

static void sibling_clock(void)
{
    struct worker s;
    SYSTEM(sem_init(&s.ready, 0, 0));
    SYSTEM(sem_init(&s.finish, 0, 0));
    EXPECT(pthread_getcpuclockid(pthread_self(), &s.leader), 0);
    pthread_t thread = launch(sibling, &s);
    take(&s.ready);
    clockid_t id;
    EXPECT(pthread_getcpuclockid(thread, &id), 0);
    EXPECT(id, cpu_clock(s.tid, THREAD | SCHED));
    resolution(id, 1);
    sample(id);
    absent(cpu_clock(s.tid, SCHED));
    step(1, "live siblings read each other's CPU clocks by TID");
    SYSTEM(sem_post(&s.finish));
    join(thread);
    SYSTEM(sem_destroy(&s.ready));
    SYSTEM(sem_destroy(&s.finish));
    // Linux can release the numeric TID just after clear_child_tid.
    for (int n = 0; n < 100 && clock_getres(id, NULL) == 0; ++n)
        SYSTEM(nanosleep(&(struct timespec){.tv_nsec = 1000000}, NULL));
    absent(id);
    step(2, "the saved thread clock no longer resolves after join");
}

static void child_clock(void)
{
    int release[2];
    SYSTEM(pipe(release));
    pid_t child = fork();
    SYSTEM(child);
    if (child == 0) {
        SYSTEM(close(release[1]));
        char c;
        EXPECT(read(release[0], &c, 1), 1);
        _Exit(17);
    }
    SYSTEM(close(release[0]));
    clockid_t process;
    EXPECT(clock_getcpuclockid(child, &process), 0);
    EXPECT(process, cpu_clock(child, SCHED));
    int64_t live = sample(process);
    absent(cpu_clock(child, THREAD | SCHED));
    step(1, "a child exposes a process clock outside its thread group");
    EXPECT(write(release[1], "x", 1), 1);
    SYSTEM(close(release[1]));
    siginfo_t info;
    SYSTEM(waitid(P_PID, child, &info, WEXITED | WNOWAIT));
    EXPECT(info.si_pid, child);
    EXPECT(info.si_status, 17);
    CHECK(sample(process) >= live);
    int status;
    EXPECT(waitpid(child, &status, 0), child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 17);
    absent(process);
    EXPECT(clock_getcpuclockid(child, &process), ESRCH);
    step(2, "the zombie clock remains visible only until reap");
}

static void clock_modes(void)
{
    for (unsigned scope = 0; scope <= THREAD; scope += THREAD) {
        for (unsigned kind = PROF; kind <= SCHED; ++kind) {
            clockid_t id = cpu_clock(0, kind | scope);
            resolution(id, kind == SCHED ? 1 : 4000000);
            int64_t last = sample(id);
            CHECK(sample(id) >= last);
        }
        int64_t user = sample(cpu_clock(0, VIRT | scope));
        CHECK(sample(cpu_clock(0, PROF | scope)) >= user);
        absent(cpu_clock(0, 3 | scope));
    }
    step(1, "user, profiling and scheduler clocks resolve in both scopes");
    step(2, "the fourth selector is not a CPU clock");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"clock-self", self_clocks},
    {"clock-preemption", preemption},
    {"clock-sibling", sibling_clock},
    {"clock-child", child_clock},
    {"clock-modes", clock_modes},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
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
