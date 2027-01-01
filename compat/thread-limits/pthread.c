// SPDX-License-Identifier: MIT
// Process limits as seen by Ubuntu's glibc, including the next image.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

enum { STACK = 192 * 1024, WATCHDOG = 45 };
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *what, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld %s\n",
            case_id, line, value, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long result_ = (expr); \
    if (result_ != (expected)) fail(__LINE__, #expr, result_); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static struct rlimit read_limit(pid_t id, int resource)
{
    struct rlimit p;
    SYSTEM(prlimit(id, resource, NULL, &p));
    CHECK(p.rlim_cur <= p.rlim_max);
    return p;
}

static void same(struct rlimit p, struct rlimit expected)
{
    CHECK(p.rlim_cur == expected.rlim_cur && p.rlim_max == expected.rlim_max);
}

static void set_stack(rlim_t size)
{
    struct rlimit p;
    SYSTEM(getrlimit(RLIMIT_STACK, &p));
    p.rlim_cur = size;
    SYSTEM(setrlimit(RLIMIT_STACK, &p));
    same(read_limit(0, RLIMIT_STACK), p);
}

static pthread_t spawn(void *(*entry)(void *), void *arg)
{
    pthread_t t;
    pthread_attr_t a;
    EXPECT(pthread_attr_init(&a), 0);
    EXPECT(pthread_attr_setstacksize(&a, STACK), 0);
    EXPECT(pthread_create(&t, &a, entry, arg), 0);
    EXPECT(pthread_attr_destroy(&a), 0);
    return t;
}

static void joined(pthread_t t)
{
    void *answer;
    EXPECT(pthread_join(t, &answer), 0);
    CHECK(answer == NULL);
}

static void waited(pid_t pid)
{
    int status;
    EXPECT(waitpid(pid, &status, 0), pid);
    EXPECT(status, 0);
}

static void self_limits(void)
{
    struct rlimit data;
    SYSTEM(getrlimit(RLIMIT_DATA, &data));
    same(read_limit(gettid(), RLIMIT_DATA), data);
    struct rlimit initial = read_limit(0, RLIMIT_STACK);
    CHECK(initial.rlim_cur >= STACK);
    struct rlimit small = {STACK, initial.rlim_max};
    struct rlimit old;
    SYSTEM(prlimit(getpid(), RLIMIT_STACK, &small, &old));
    same(old, initial);
    same(read_limit(gettid(), RLIMIT_STACK), small);
    struct rlimit invalid = {STACK + 1, STACK};
    EXPECT(setrlimit(RLIMIT_STACK, &invalid), -1);
    EXPECT(errno, EINVAL);
    same(read_limit(0, RLIMIT_STACK), small);
    SYSTEM(prlimit(0, RLIMIT_STACK, &initial, &old));
    same(old, small);
    same(read_limit(0, RLIMIT_STACK), initial);
}

struct exchange {
    sem_t sent, replied;
    pid_t tid;
};

static void *worker_set(void *opaque)
{
    struct exchange *state = opaque;
    state->tid = gettid();
    set_stack(STACK);
    SYSTEM(sem_post(&state->sent));
    SYSTEM(sem_wait(&state->replied));
    EXPECT(read_limit(0, RLIMIT_STACK).rlim_cur, STACK * 2);
    return NULL;
}

static void cross_thread(void)
{
    struct exchange state;
    SYSTEM(sem_init(&state.sent, 0, 0));
    SYSTEM(sem_init(&state.replied, 0, 0));
    pthread_t t = spawn(worker_set, &state);
    SYSTEM(sem_wait(&state.sent));
    CHECK(state.tid != getpid());
    struct rlimit prev = read_limit(0, RLIMIT_STACK);
    EXPECT(prev.rlim_cur, STACK);
    struct rlimit new = {STACK * 2, prev.rlim_max}, old;
    SYSTEM(prlimit(state.tid, RLIMIT_STACK, &new, &old));
    same(old, prev);
    same(read_limit(0, RLIMIT_STACK), new);
    SYSTEM(sem_post(&state.replied));
    joined(t);
    SYSTEM(sem_destroy(&state.sent));
    SYSTEM(sem_destroy(&state.replied));
}

static void *forker(void *unused)
{
    (void)unused;
    set_stack(STACK * 2);
    pid_t pid = fork();
    SYSTEM(pid);
    if (!pid) {
        alarm(WATCHDOG);
        EXPECT(read_limit(0, RLIMIT_STACK).rlim_cur, STACK * 2);
        set_stack(STACK);
        _Exit(0);
    }
    waited(pid);
    EXPECT(read_limit(0, RLIMIT_STACK).rlim_cur, STACK * 2);
    return NULL;
}

static void child_limits(void)
{
    joined(spawn(forker, NULL));
    EXPECT(read_limit(0, RLIMIT_STACK).rlim_cur, STACK * 2);
}

static void *default_worker(void *unused)
{
    (void)unused;
    pthread_attr_t attr;
    size_t bytes;
    EXPECT(pthread_getattr_np(pthread_self(), &attr), 0);
    EXPECT(pthread_attr_getstacksize(&attr, &bytes), 0);
    EXPECT(bytes, STACK);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return NULL;
}

static void after_exec(void)
{
    EXPECT(read_limit(0, RLIMIT_STACK).rlim_cur, STACK);
    EXPECT(gettid(), getpid());
    pthread_attr_t attr;
    size_t bytes;
    EXPECT(pthread_getattr_default_np(&attr), 0);
    EXPECT(pthread_attr_getstacksize(&attr, &bytes), 0);
    EXPECT(bytes, STACK);
    EXPECT(pthread_attr_destroy(&attr), 0);
    // glibc reads the process limit at program start. A later change
    // affects the next program but should not change this default.
    set_stack(STACK * 2);
    pthread_t t;
    EXPECT(pthread_create(&t, NULL, default_worker, NULL), 0);
    joined(t);
}

static void *replace(void *unused)
{
    (void)unused;
    CHECK(gettid() != getpid());
    set_stack(STACK);
    execl("/proc/self/exe", "pthread", "--restarted", (char *)NULL);
    fail(__LINE__, "execl", errno);
}

static void worker_exec(void)
{
    struct rlimit old = read_limit(0, RLIMIT_STACK);
    pid_t pid = fork();
    SYSTEM(pid);
    if (!pid) {
        alarm(WATCHDOG);
        joined(spawn(replace, NULL));
        _Exit(3);
    }
    waited(pid);
    same(read_limit(0, RLIMIT_STACK), old);
}

// The original main stack is no longer in use after pthread_join.
static pthread_t leader;
static void *survivor(void *unused)
{
    (void)unused;
    joined(leader);
    CHECK(gettid() != getpid());
    EXPECT(read_limit(getpid(), RLIMIT_STACK).rlim_cur, STACK);
    struct rlimit prev = read_limit(0, RLIMIT_NOFILE);
    CHECK(prev.rlim_cur > 4);
    struct rlimit lower = {prev.rlim_cur - 1, prev.rlim_max}, old;
    SYSTEM(prlimit(getpid(), RLIMIT_NOFILE, &lower, &old));
    same(old, prev);
    same(read_limit(gettid(), RLIMIT_NOFILE), lower);
    return NULL;
}

static void after_leader(void)
{
    pid_t pid = fork();
    SYSTEM(pid);
    if (!pid) {
        alarm(WATCHDOG);
        leader = pthread_self();
        set_stack(STACK);
        spawn(survivor, NULL);
        pthread_exit(NULL);
    }
    waited(pid);
}

static void before_wait(void)
{
    struct rlimit prev = read_limit(0, RLIMIT_NOFILE);
    CHECK(prev.rlim_cur > 4);
    struct rlimit lower = {prev.rlim_cur - 1, prev.rlim_max};
    pid_t pid = fork();
    SYSTEM(pid);
    if (!pid) {
        set_stack(STACK);
        SYSTEM(setrlimit(RLIMIT_NOFILE, &lower));
        _Exit(0);
    }
    siginfo_t info;
    SYSTEM(waitid(P_PID, pid, &info, WEXITED | WNOWAIT));
    EXPECT(info.si_pid, pid);
    EXPECT(info.si_status, 0);
    EXPECT(read_limit(pid, RLIMIT_STACK).rlim_cur, STACK);
    same(read_limit(pid, RLIMIT_NOFILE), lower);
    struct rlimit old;
    SYSTEM(prlimit(pid, RLIMIT_NOFILE, &prev, &old));
    same(old, lower);
    same(read_limit(pid, RLIMIT_NOFILE), prev);
    waited(pid);
    EXPECT(prlimit(pid, RLIMIT_NOFILE, NULL, &old), -1);
    EXPECT(errno, ESRCH);
    same(read_limit(0, RLIMIT_NOFILE), prev);
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"limits-self", self_limits},
    {"limits-siblings", cross_thread},
    {"limits-fork", child_limits},
    {"limits-exec", worker_exec},
    {"limits-leader", after_leader},
    {"limits-wait", before_wait},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && !strcmp(argv[1], "--restarted")) {
        case_id = 4;
        alarm(WATCHDOG);
        after_exec();
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "--list")) {
        for (unsigned i = 0; i < count; ++i)
            printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count)
        return 2;
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL), 0);
    alarm(WATCHDOG);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
