// SPDX-License-Identifier: MIT
// Exercise process CPU interval timers with Ubuntu Base glibc pthreads.
#define _GNU_SOURCE
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { STACK_BYTES = 256 * 1024, WATCHDOG_S = 30 };
static const char *const names[] = {"itimer-virtual", "itimer-prof", "itimer-fork"};
static const struct itimerval stopped = {0};
static unsigned case_id;
static volatile sig_atomic_t caught;

static _Noreturn void fail(unsigned line, const char *operation, long result)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld %s\n",
            case_id, line, result, operation);
    _Exit(1);
}

#define EXPECT(operation, expected) do { \
    long result_ = (operation); \
    if (result_ != (long)(expected)) fail(__LINE__, #operation, result_); \
} while (0)
#define CHECK(condition) EXPECT(!!(condition), 1)

static void step(unsigned index, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, index, message) > 0);
}

static bool positive(struct timeval value)
{
    return value.tv_sec > 0 || value.tv_usec > 0;
}

static bool zero(struct timeval value)
{
    return value.tv_sec == 0 && value.tv_usec == 0;
}

static struct itimerval read_timer(int which)
{
    struct itimerval value;
    EXPECT(getitimer(which, &value), 0);
    return value;
}

static void check_stopped(int which)
{
    struct itimerval value = read_timer(which);
    CHECK(zero(value.it_value) && zero(value.it_interval));
}

static pthread_t launch(void *(*run)(void *), void *arg)
{
    pthread_attr_t attr;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attr, run, arg), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    return thread;
}

static void meet(pthread_barrier_t *gate)
{
    int result = pthread_barrier_wait(gate);
    if (result != 0 && result != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", result);
}

struct timer_run {
    pthread_barrier_t gate;
    sigset_t mask;
    int which;
    int signal;
};

static void on_timer(int signal)
{
    caught = signal;
}

static void wait_for_timer(const struct timer_run *run)
{
    // Only this thread unmasks the signal. Reset the flag while blocked.
    caught = 0;
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &run->mask, NULL), 0);
    while (caught == 0) {
    }
    EXPECT(pthread_sigmask(SIG_BLOCK, &run->mask, NULL), 0);
    EXPECT(caught, run->signal);
}

static void *arm_timers(void *arg)
{
    struct timer_run *run = arg;
    const struct itimerval single = {.it_value.tv_usec = 120000};
    const struct timespec idle = {.tv_nsec = 300000000};
    struct itimerval old;
    EXPECT(setitimer(run->which, &single, &old), 0);
    CHECK(zero(old.it_value) && zero(old.it_interval));

    // The consumer is blocked at the barrier and the leader is joining.
    EXPECT(nanosleep(&idle, NULL), 0);
    struct itimerval value = read_timer(run->which);
    CHECK(positive(value.it_value) && zero(value.it_interval));
    sigset_t pending;
    EXPECT(sigpending(&pending), 0);
    EXPECT(sigismember(&pending, run->signal), 0);
    step(1, "the one-shot timer stayed armed while the threads slept");

    meet(&run->gate); // Let the consumer run on the one-shot timer.
    meet(&run->gate); // Its handler has run and the one-shot timer is off.

    const struct itimerval repeating = {
        .it_value.tv_usec = 60000,
        .it_interval.tv_usec = 80000,
    };
    EXPECT(setitimer(run->which, &repeating, &old), 0);
    CHECK(zero(old.it_value) && zero(old.it_interval));
    meet(&run->gate); // Let the consumer observe periodic delivery.
    meet(&run->gate); // Both deliveries have happened and are now blocked.

    EXPECT(setitimer(run->which, &stopped, &old), 0);
    CHECK(positive(old.it_interval));
    check_stopped(run->which);
    meet(&run->gate);
    return NULL;
}

static void *consume_cpu(void *arg)
{
    struct timer_run *run = arg;
    meet(&run->gate);
    wait_for_timer(run);
    check_stopped(run->which);
    step(2, "sibling CPU work delivered the one-shot signal and cleared the timer");
    meet(&run->gate);

    meet(&run->gate);
    wait_for_timer(run);
    wait_for_timer(run);
    CHECK(positive(read_timer(run->which).it_interval));
    step(3, "the periodic timer delivered twice without rearming");
    meet(&run->gate);

    meet(&run->gate);
    check_stopped(run->which);
    step(4, "the armer disarmed the periodic timer and both threads observed zero");
    return NULL;
}

static void run_timer(int which, int signal)
{
    struct sigaction action = {.sa_handler = on_timer};
    EXPECT(sigemptyset(&action.sa_mask), 0);
    EXPECT(sigaction(signal, &action, NULL), 0);

    struct timer_run run = {.which = which, .signal = signal};
    EXPECT(sigemptyset(&run.mask), 0);
    EXPECT(sigaddset(&run.mask, signal), 0);
    EXPECT(pthread_barrier_init(&run.gate, NULL, 2), 0);
    pthread_t consumer = launch(consume_cpu, &run);
    pthread_t armer = launch(arm_timers, &run);
    EXPECT(pthread_join(armer, NULL), 0);
    EXPECT(pthread_join(consumer, NULL), 0);
    EXPECT(pthread_barrier_destroy(&run.gate), 0);
}

static void check_active(int which)
{
    struct itimerval value = read_timer(which);
    CHECK(positive(value.it_value) && positive(value.it_interval));
}

static void *arm_for_fork(void *arg)
{
    pthread_barrier_t *gate = arg;
    const struct itimerval repeating = {.it_value.tv_sec = 10, .it_interval.tv_sec = 2};
    EXPECT(setitimer(ITIMER_VIRTUAL, &repeating, NULL), 0);
    EXPECT(setitimer(ITIMER_PROF, &repeating, NULL), 0);
    meet(gate);
    meet(gate);
    check_stopped(ITIMER_VIRTUAL);
    check_active(ITIMER_PROF);
    EXPECT(setitimer(ITIMER_PROF, &stopped, NULL), 0);
    return NULL;
}

static _Noreturn void check_child_timers(void)
{
    // The child of a multithreaded fork checks the kernel ABI directly.
    struct itimerval value;
    if (syscall(SYS_getitimer, ITIMER_VIRTUAL, &value) != 0
        || !zero(value.it_value) || !zero(value.it_interval))
        _exit(1);
    if (syscall(SYS_getitimer, ITIMER_PROF, &value) != 0
        || !zero(value.it_value) || !zero(value.it_interval))
        _exit(2);
    _exit(0);
}

static void run_fork(void)
{
    pthread_barrier_t gate;
    EXPECT(pthread_barrier_init(&gate, NULL, 2), 0);
    pthread_t armer = launch(arm_for_fork, &gate);
    meet(&gate);
    check_active(ITIMER_VIRTUAL);
    check_active(ITIMER_PROF);
    step(1, "the leader queried both timers armed by its sibling");

    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0)
        check_child_timers();
    int status;
    EXPECT(waitpid(child, &status, 0), child);
    CHECK(WIFEXITED(status));
    EXPECT(WEXITSTATUS(status), 0);
    check_active(ITIMER_VIRTUAL);
    check_active(ITIMER_PROF);
    step(2, "the fork child inherited neither timer and the parent kept both");

    EXPECT(setitimer(ITIMER_VIRTUAL, &stopped, NULL), 0);
    meet(&gate);
    EXPECT(pthread_join(armer, NULL), 0);
    EXPECT(pthread_barrier_destroy(&gate), 0);
    check_stopped(ITIMER_VIRTUAL);
    check_stopped(ITIMER_PROF);
    step(3, "both threads observed each timer disarm independently");
}

int main(int argc, char **argv)
{
    const unsigned count = sizeof(names) / sizeof(names[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; i++)
            printf("%02u %s\n", i + 1, names[i]);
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
    sigset_t blocked;
    EXPECT(sigemptyset(&blocked), 0);
    EXPECT(sigaddset(&blocked, SIGVTALRM), 0);
    EXPECT(sigaddset(&blocked, SIGPROF), 0);
    EXPECT(pthread_sigmask(SIG_BLOCK, &blocked, NULL), 0);
    alarm(WATCHDOG_S);

    const char *name = names[case_id - 1];
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, name) > 0);
    if (case_id == 1)
        run_timer(ITIMER_VIRTUAL, SIGVTALRM);
    else if (case_id == 2)
        run_timer(ITIMER_PROF, SIGPROF);
    else
        run_fork();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, name) > 0);
    return 0;
}
