// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>

extern pid_t waitpid(pid_t, int *, int);
extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

enum { TLS_INITIAL = 37, WATCHDOG_SECONDS = 15, WAITERS = 3, ROUNDS = 3, CHURN = 128 };
static _Thread_local volatile int tls_initial = TLS_INITIAL;
static _Thread_local volatile int tls_zero;
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
    dprintf(STDERR_FILENO, "MUSL-THREAD %02u FAIL line=%u error=%d %s\n", case_id, line, error, operation);
    _exit(1);
}

#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define PTHREAD(expr) do { int error = (expr); if (error) fail(__LINE__, #expr, error); } while (0)
#define CALL(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static void step(unsigned number, const char *text)
{
    CALL(dprintf(STDOUT_FILENO, "MUSL-THREAD %02u STEP %02u %s\n", case_id, number, text));
}

static void take(sem_t *sem)
{
    int result;
    do {
        result = sem_wait(sem);
    } while (result == -1 && errno == EINTR);
    CALL(result);
}

static pthread_t start(void *(*routine)(void *), void *argument)
{
    pthread_t thread;
    PTHREAD(pthread_create(&thread, NULL, routine, argument));
    return thread;
}

static void join(pthread_t thread, const void *expected)
{
    void *result;
    PTHREAD(pthread_join(thread, &result));
    CHECK(result == expected);
}

struct tls_worker {
    sem_t *ready, *leave;
    int value;
    volatile int *address;
    int *errno_address;
    pthread_t self;
};

static void *tls_member(void *argument)
{
    struct tls_worker *worker = argument;
    CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
    tls_initial = tls_zero = worker->value;
    worker->address = &tls_initial;
    worker->errno_address = &errno;
    worker->self = pthread_self();
    CALL(sem_post(worker->ready));
    take(worker->leave);
    CHECK(tls_initial == worker->value && tls_zero == worker->value);
    return worker;
}

static void create_join_tls(void)
{
    CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
    tls_initial = 51;
    tls_zero = 52;
    sem_t ready, leave;
    CALL(sem_init(&ready, 0, 0));
    CALL(sem_init(&leave, 0, 0));
    struct tls_worker workers[] = {{.ready = &ready, .leave = &leave, .value = 61},
                                  {.ready = &ready, .leave = &leave, .value = 62}};
    pthread_t first = start(tls_member, &workers[0]), second = start(tls_member, &workers[1]);
    take(&ready);
    take(&ready);
    CHECK(workers[0].address != workers[1].address && workers[0].address != &tls_initial &&
          workers[1].address != &tls_initial);
    CHECK(workers[0].errno_address != workers[1].errno_address && workers[0].errno_address != &errno &&
          workers[1].errno_address != &errno);
    CHECK(pthread_equal(first, workers[0].self) && pthread_equal(second, workers[1].self) &&
          !pthread_equal(first, second));
    step(1, "two live workers had distinct initialized TLS and errno storage");
    CALL(sem_post(&leave));
    CALL(sem_post(&leave));
    join(first, &workers[0]);
    join(second, &workers[1]);
    CHECK(tls_initial == 51 && tls_zero == 52);
    CALL(sem_destroy(&leave));
    CALL(sem_destroy(&ready));
    step(2, "both joins returned their own token and kept the leader TLS");
}

struct handoff {
    pthread_mutex_t lock;
    pthread_cond_t changed;
    sem_t ready;
    int value, acknowledgement;
};

static void *handoff_member(void *argument)
{
    struct handoff *state = argument;
    PTHREAD(pthread_mutex_lock(&state->lock));
    CALL(sem_post(&state->ready));
    while (!state->value)
        PTHREAD(pthread_cond_wait(&state->changed, &state->lock));
    CHECK(state->value == 19);
    state->acknowledgement = 23;
    PTHREAD(pthread_mutex_unlock(&state->lock));
    return state;
}

static void condition_handoff(void)
{
    struct handoff state = {.lock = PTHREAD_MUTEX_INITIALIZER, .changed = PTHREAD_COND_INITIALIZER};
    CALL(sem_init(&state.ready, 0, 0));
    pthread_t thread = start(handoff_member, &state);
    take(&state.ready);
    PTHREAD(pthread_mutex_lock(&state.lock));
    CHECK(state.value == 0 && state.acknowledgement == 0);
    step(1, "condition waiter released its mutex before the leader published");
    state.value = 19;
    PTHREAD(pthread_cond_signal(&state.changed));
    PTHREAD(pthread_mutex_unlock(&state.lock));
    join(thread, &state);
    CHECK(state.acknowledgement == 23);
    CALL(sem_destroy(&state.ready));
    PTHREAD(pthread_cond_destroy(&state.changed));
    PTHREAD(pthread_mutex_destroy(&state.lock));
    step(2, "condition signal delivered the value and waiter acknowledged under the mutex");
}

struct broadcast {
    pthread_mutex_t lock;
    pthread_cond_t changed;
    sem_t ready;
    unsigned generation;
};

static void *broadcast_member(void *argument)
{
    struct broadcast *state = argument;
    PTHREAD(pthread_mutex_lock(&state->lock));
    for (unsigned round = 1; round <= ROUNDS; ++round) {
        CALL(sem_post(&state->ready));
        while (state->generation < round)
            PTHREAD(pthread_cond_wait(&state->changed, &state->lock));
        CHECK(state->generation == round);
    }
    PTHREAD(pthread_mutex_unlock(&state->lock));
    return state;
}

static void condition_broadcast(void)
{
    struct broadcast state = {.lock = PTHREAD_MUTEX_INITIALIZER, .changed = PTHREAD_COND_INITIALIZER};
    CALL(sem_init(&state.ready, 0, 0));
    pthread_t threads[WAITERS];
    for (unsigned i = 0; i < WAITERS; ++i) threads[i] = start(broadcast_member, &state);
    for (unsigned round = 1; round <= ROUNDS; ++round) {
        for (unsigned i = 0; i < WAITERS; ++i) take(&state.ready);
        PTHREAD(pthread_mutex_lock(&state.lock));
        if (round == 1) step(1, "three condition waiters released the shared mutex");
        state.generation = round;
        PTHREAD(pthread_cond_broadcast(&state.changed));
        PTHREAD(pthread_mutex_unlock(&state.lock));
    }
    for (unsigned i = 0; i < WAITERS; ++i) join(threads[i], &state);
    CALL(sem_destroy(&state.ready));
    PTHREAD(pthread_cond_destroy(&state.changed));
    PTHREAD(pthread_mutex_destroy(&state.lock));
    step(2, "every waiter observed all three broadcast generations");
}

static void condition_timeout(void)
{
    pthread_mutex_t mutex;
    pthread_cond_t condition;
    pthread_mutexattr_t mutex_attr;
    pthread_condattr_t clock_attr;
    PTHREAD(pthread_mutexattr_init(&mutex_attr));
    PTHREAD(pthread_mutexattr_settype(&mutex_attr, PTHREAD_MUTEX_ERRORCHECK));
    PTHREAD(pthread_mutex_init(&mutex, &mutex_attr));
    PTHREAD(pthread_mutexattr_destroy(&mutex_attr));
    PTHREAD(pthread_condattr_init(&clock_attr));
    PTHREAD(pthread_condattr_setclock(&clock_attr, CLOCK_MONOTONIC));
    PTHREAD(pthread_cond_init(&condition, &clock_attr));
    PTHREAD(pthread_condattr_destroy(&clock_attr));
    PTHREAD(pthread_mutex_lock(&mutex));
    struct timespec deadline;
    CALL(clock_gettime(CLOCK_MONOTONIC, &deadline));
    deadline.tv_nsec += 25 * 1000 * 1000;
    if (deadline.tv_nsec >= 1000000000) {
        ++deadline.tv_sec;
        deadline.tv_nsec -= 1000000000;
    }
    step(1, "empty condition wait began with an absolute monotonic deadline");
    int result;
    do {
        result = pthread_cond_timedwait(&condition, &mutex, &deadline);
    } while (result == 0);
    if (result != ETIMEDOUT) fail(__LINE__, "pthread_cond_timedwait expected ETIMEDOUT", result);
    struct timespec now;
    CALL(clock_gettime(CLOCK_MONOTONIC, &now));
    CHECK(now.tv_sec > deadline.tv_sec || (now.tv_sec == deadline.tv_sec && now.tv_nsec >= deadline.tv_nsec));
    PTHREAD(pthread_mutex_unlock(&mutex));
    PTHREAD(pthread_cond_destroy(&condition));
    PTHREAD(pthread_mutex_destroy(&mutex));
    step(2, "wait returned ETIMEDOUT after the deadline with its mutex reacquired");
}

static void *fork_member(void *argument)
{
    const pid_t process = *(const pid_t *)argument;
    CHECK(getpid() == process && tls_initial == TLS_INITIAL);
    tls_initial = 71;
    int channel[2];
    CALL(pipe(channel));
    step(1, "musl worker forked with the original leader still live");
    pid_t child = fork();
    CALL(child);
    if (child == 0) {
        // Post-fork calls are async-signal-safe in a multithreaded process.
        if (getpid() == process || getppid() != process || close(channel[0]) != 0)
            _exit(1);
        _exit(write(channel[1], "m", 1) == 1 ? 47 : 1);
    }
    CALL(close(channel[1]));
    char marker;
    ssize_t count;
    do {
        count = read(channel[0], &marker, 1);
    } while (count == -1 && errno == EINTR);
    CHECK(count == 1 && marker == 'm');
    CALL(close(channel[0]));
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited == -1 && errno == EINTR);
    CALL(waited);
    CHECK(waited == child && status == (47 << 8) && tls_initial == 71);
    return argument;
}

static void worker_fork(void)
{
    pid_t process = getpid();
    join(start(fork_member, &process), &process);
    CHECK(tls_initial == TLS_INITIAL);
    step(2, "worker reaped its child and joined with the leader TLS intact");
}

static void *churn_member(void *argument)
{
    unsigned value = *(const unsigned *)argument;
    CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
    tls_initial = tls_zero = (int)value;
    if (value % 2 == 0) pthread_exit(argument);
    return argument;
}

static void repeat_join(void)
{
    step(1, "start 128 create and join iterations with fresh TLS");
    for (unsigned i = 1; i <= CHURN; ++i) join(start(churn_member, &i), &i);
    CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
    step(2, "all natural returns and explicit pthread_exit values reached the joiner");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"create-join-tls", create_join_tls},
    {"condition-handoff", condition_handoff},
    {"condition-broadcast", condition_broadcast},
    {"condition-timeout", condition_timeout},
    {"worker-fork", worker_fork},
    {"repeat-join", repeat_join},
};

static int main_probe(int argc, char **argv, char **envp)
{
    (void)envp;
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc != 2 || argv[1][0] != '0' || argv[1][1] < '1' || argv[1][2] != '\0'
        || (unsigned)(argv[1][1] - '0') > count)
        return 2;
    case_id = (unsigned)(argv[1][1] - '0');
    const char *name = cases[case_id - 1].name;
    alarm(WATCHDOG_SECONDS);
    CALL(dprintf(STDOUT_FILENO, "MUSL-THREAD %02u BEGIN %s\n", case_id, name));
    cases[case_id - 1].run();
    CALL(dprintf(STDOUT_FILENO, "MUSL-THREAD %02u PASS %s\n", case_id, name));
    alarm(0);
    return 0;
}

_Noreturn void probe_start(unsigned long *stack)
{
    int argc = (int)stack[0];
    char **argv = (char **)(stack + 1);
    __libc_start_main(main_probe, argc, argv, NULL, NULL, NULL);
    __builtin_unreachable();
}
