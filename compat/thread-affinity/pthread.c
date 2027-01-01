// SPDX-License-Identifier: MIT
// Exercise Linux thread placement through the glibc pthread interface.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum { ROUNDS = 8, STACK_BYTES = 256 * 1024, WATCHDOG_S = 45 };
static unsigned case_id;
static int online;
static cpu_set_t initial;
static _Thread_local volatile sig_atomic_t cookie;

static _Noreturn void fail(unsigned line, const char *what, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld %s\n",
            case_id, line, value, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long expr_result = (expr); \
    if (expr_result != (expected)) fail(__LINE__, #expr, expr_result); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static void step(unsigned n, const char *text)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, n, text) > 0);
}

static cpu_set_t only(int cpu)
{
    cpu_set_t set;
    CPU_ZERO(&set);
    CPU_SET(cpu, &set);
    return set;
}

static void check_mask(pthread_t who, const cpu_set_t *expected)
{
    cpu_set_t actual;
    memset(&actual, 0xff, sizeof(actual));
    EXPECT(pthread_getaffinity_np(who, sizeof(actual), &actual), 0);
    CHECK(CPU_EQUAL(&actual, expected));
}

static void pin(pthread_t who, int cpu)
{
    cpu_set_t set = only(cpu);
    EXPECT(pthread_setaffinity_np(who, sizeof(set), &set), 0);
}

// Observe placement separately from reading the requested mask.
static void here(int cpu)
{
    cpu_set_t set = only(cpu);
    check_mask(pthread_self(), &set);
    EXPECT(sched_getcpu(), cpu);
    unsigned observed = ~0U;
    EXPECT(syscall(SYS_getcpu, &observed, NULL, NULL), 0);
    EXPECT(observed, cpu);
}

static pthread_t spawn(void *(*fn)(void *), void *arg, int cpu)
{
    pthread_attr_t attr;
    pthread_t t;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    if (cpu >= 0) {
        cpu_set_t set = only(cpu);
        EXPECT(pthread_attr_setaffinity_np(&attr, sizeof(set), &set), 0);
    }
    EXPECT(pthread_create(&t, &attr, fn, arg), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return t;
}

static void self_mask(void)
{
    cpu_set_t empty, outside = only(CPU_SETSIZE - 1);
    CPU_ZERO(&empty);
    EXPECT(pthread_setaffinity_np(pthread_self(), sizeof(empty), &empty), EINVAL);
    EXPECT(pthread_setaffinity_np(pthread_self(), sizeof(outside), &outside), EINVAL);
    check_mask(pthread_self(), &initial);
    step(1, "empty and offline-only masks leave the allowed CPUs unchanged");
    for (int i = 0; i < ROUNDS; ++i) {
        int cpu = i % online;
        pin(pthread_self(), cpu);
        here(cpu);
        EXPECT(sched_yield(), 0);
        here(cpu);
        EXPECT(cookie, 71);
    }
    EXPECT(pthread_setaffinity_np(pthread_self(), sizeof(initial), &initial), 0);
    check_mask(pthread_self(), &initial);
    step(2, "mask, sched_getcpu and getcpu agree before and after yield");
}

static void *first_entry(void *arg)
{
    EXPECT(cookie, 0);
    cookie = 37;
    int first = *(int *)arg;
    here(first);
    int next = (first + 1) % online;
    pin(pthread_self(), next);
    here(next);
    EXPECT(cookie, 37);
    return arg;
}

static void inherited_and_explicit(void)
{
    pin(pthread_self(), online - 1);
    for (int explicit = 0; explicit <= 1; ++explicit) {
        int first = explicit ? 0 : online - 1;
        pthread_t t = spawn(first_entry, &first, explicit ? first : -1);
        void *result = NULL;
        EXPECT(pthread_join(t, &result), 0);
        CHECK(result == &first);
        here(online - 1);
        EXPECT(cookie, 71);
    }
    step(1, "creation inherited the parent mask or installed the requested mask before entry");
    step(2, "moving the worker preserved both TLS values and the parent mask");
}

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
static int ready, request, answer;

static void *sleeper(void *unused)
{
    cookie = 53;
    EXPECT(pthread_mutex_lock(&lock), 0);
    ready = 1;
    EXPECT(pthread_cond_signal(&cond), 0);
    for (int i = 1; i <= ROUNDS; ++i) {
        while (request != i)
            EXPECT(pthread_cond_wait(&cond, &lock), 0);
        here(i % online);
        EXPECT(cookie, 53);
        answer = i;
        EXPECT(pthread_cond_signal(&cond), 0);
    }
    EXPECT(pthread_mutex_unlock(&lock), 0);
    return unused;
}

static void waiting_peer(void)
{
    pin(pthread_self(), 0);
    pthread_t t = spawn(sleeper, NULL, -1);
    EXPECT(pthread_mutex_lock(&lock), 0);
    while (!ready)
        EXPECT(pthread_cond_wait(&cond, &lock), 0);
    for (int i = 1; i <= ROUNDS; ++i) {
        int cpu = i % online;
        pin(t, cpu);
        cpu_set_t set = only(cpu);
        check_mask(t, &set);
        request = i;
        EXPECT(pthread_cond_signal(&cond), 0);
        while (answer != i)
            EXPECT(pthread_cond_wait(&cond, &lock), 0);
        here(0);
        EXPECT(cookie, 71);
    }
    EXPECT(pthread_mutex_unlock(&lock), 0);
    EXPECT(pthread_join(t, NULL), 0);
    step(1, "all eight condition waits resumed on the CPU selected by a sibling");
}

// No syscall in these spin loops. Progress on a single CPU needs preemption.
static atomic_int request_no, reply_no;

static void *spinner(void *unused)
{
    cookie = 83;
    atomic_store_explicit(&reply_no, 0, memory_order_release);
    for (int i = 1; i <= ROUNDS; ++i) {
        while (atomic_load_explicit(&request_no, memory_order_acquire) != i)
            ;
        here(i % online);
        EXPECT(cookie, 83);
        atomic_store_explicit(&reply_no, i, memory_order_release);
    }
    return unused;
}

static void busy_peer(void)
{
    pin(pthread_self(), 0);
    atomic_init(&reply_no, -1);
    pthread_t t = spawn(spinner, NULL, -1);
    for (int i = 1; i <= ROUNDS; ++i) {
        while (atomic_load_explicit(&reply_no, memory_order_acquire) != i - 1)
            ;
        pin(t, i % online);
        atomic_store_explicit(&request_no, i, memory_order_release);
    }
    EXPECT(pthread_join(t, NULL), 0);
    EXPECT(atomic_load(&reply_no), ROUNDS);
    here(0);
    EXPECT(cookie, 71);
    step(1, "a spinning sibling observed eight mask changes without a voluntary yield");
}

static sem_t armed;
static _Thread_local volatile sig_atomic_t delivered;

static void handler(int signum)
{
    int saved = errno;
    unsigned cpu;
    if (signum == SIGUSR1 && cookie == 91 && syscall(SYS_getcpu, &cpu, NULL, NULL) == 0)
        delivered = (sig_atomic_t)cpu + 1;
    errno = saved;
}

static void *signalled(void *unused)
{
    sigset_t wait;
    EXPECT(pthread_sigmask(SIG_SETMASK, NULL, &wait), 0);
    EXPECT(sigismember(&wait, SIGUSR1), 1);
    SYSTEM(sigdelset(&wait, SIGUSR1));
    cookie = 91;
    SYSTEM(sem_post(&armed));
    EXPECT(sigsuspend(&wait), -1);
    EXPECT(errno, EINTR);
    EXPECT(delivered, online);
    EXPECT(cookie, 91);
    here(online - 1);
    return unused;
}

static void signal_peer(void)
{
    pin(pthread_self(), 0);
    sigset_t blocked;
    struct sigaction action = {.sa_handler = handler};
    SYSTEM(sigemptyset(&action.sa_mask));
    SYSTEM(sigaction(SIGUSR1, &action, NULL));
    SYSTEM(sigemptyset(&blocked));
    SYSTEM(sigaddset(&blocked, SIGUSR1));
    EXPECT(pthread_sigmask(SIG_BLOCK, &blocked, NULL), 0);
    SYSTEM(sem_init(&armed, 0, 0));
    pthread_t t = spawn(signalled, NULL, -1);
    SYSTEM(sem_wait(&armed));
    pin(t, online - 1);
    EXPECT(pthread_kill(t, SIGUSR1), 0);
    EXPECT(pthread_join(t, NULL), 0);
    SYSTEM(sem_destroy(&armed));
    EXPECT(delivered, 0);
    EXPECT(cookie, 71);
    here(0);
    step(1, "the handler and sigsuspend return ran on the selected CPU with worker TLS");
}

static void *replace_image(void *unused)
{
    (void)unused;
    char target[] = {(char)('0' + online - 1), 0};
    char *args[] = {"pthread", "--after-exec", target, NULL};
    pin(pthread_self(), online - 1);
    here(online - 1);
    execv("/proc/self/exe", args);
    fail(__LINE__, "exec", errno);
}

static void exec_peer(void)
{
    pin(pthread_self(), 0);
    pid_t child = fork();
    SYSTEM(child);
    if (child == 0) {
        alarm(WATCHDOG_S);
        pthread_t t = spawn(replace_image, NULL, -1);
        pthread_join(t, NULL);
        _Exit(10);
    }
    int status;
    EXPECT(waitpid(child, &status, 0), child);
    EXPECT(status, 0);
    here(0);
    EXPECT(cookie, 71);
    step(1, "exec preserved the worker mask when it took the leader slot");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"affinity-self", self_mask},
    {"affinity-create", inherited_and_explicit},
    {"affinity-cond", waiting_peer},
    {"affinity-busy", busy_peer},
    {"affinity-signal", signal_peer},
    {"affinity-exec", exec_peer},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 3 && strcmp(argv[1], "--after-exec") == 0) {
        case_id = count;
        CHECK(strlen(argv[2]) == 1 && argv[2][0] >= '0' && argv[2][0] <= '3');
        EXPECT(gettid(), getpid());
        here(argv[2][0] - '0');
        EXPECT(cookie, 0);
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i)
            printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..06]\n", stderr);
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
    SYSTEM(sched_getaffinity(0, sizeof(initial), &initial));
    online = CPU_COUNT(&initial);
    CHECK(online == 1 || online == 4);
    for (int cpu = 0; cpu < online; ++cpu)
        CHECK(CPU_ISSET(cpu, &initial));
    CHECK(printf("K-AFFINITY %02u online=%d\n", case_id, online) > 0);
    cookie = 71;
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
