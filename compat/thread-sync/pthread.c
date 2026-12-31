// SPDX-License-Identifier: MIT
// One bounded POSIX synchronization scenario per Ubuntu Base process.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum {
    LIMIT_MS = 6000, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024,
    BARRIER_PARTIES = 4, BARRIER_GENERATIONS = 24,
    BROADCAST_WAITERS = 3, BROADCAST_GENERATIONS = 3,
};
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *what, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u error=%d %s\n", case_id, line, error, what);
    _Exit(1);
}

#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define EXPECT(expr, expected) do { \
    int actual = (expr); \
    if (actual != (expected)) fail(__LINE__, #expr, actual); \
} while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static void step(unsigned number, const char *text)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, text) > 0);
}

static struct timespec later(clockid_t clock, long milliseconds)
{
    struct timespec value;
    SYSTEM(clock_gettime(clock, &value));
    value.tv_sec += milliseconds / 1000;
    value.tv_nsec += (milliseconds % 1000) * 1000000;
    if (value.tv_nsec >= 1000000000L) {
        ++value.tv_sec;
        value.tv_nsec -= 1000000000L;
    }
    return value;
}

static void take(sem_t *sem)
{
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    int status;
    do {
        status = sem_timedwait(sem, &until);
    } while (status == -1 && errno == EINTR);
    if (status == -1) fail(__LINE__, "sem_timedwait", errno);
}

static void empty(sem_t *sem)
{
    CHECK(sem_trywait(sem) == -1 && errno == EAGAIN);
}

static pthread_t launch(void *(*function)(void *), void *argument)
{
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, function, argument), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void joined(pthread_t thread, const void *expected)
{
    void *value = NULL;
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    EXPECT(pthread_timedjoin_np(thread, &value, &until), 0);
    CHECK(value == expected);
}

static void lock(pthread_mutex_t *mutex)
{
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    EXPECT(pthread_mutex_timedlock(mutex, &until), 0);
}

static struct {
    pthread_once_t control;
    sem_t in_callback, callers, release;
    atomic_uint executions, value, returns;
} once = {.control = PTHREAD_ONCE_INIT};

static void initialize_once(void)
{
    CHECK(atomic_fetch_add_explicit(&once.executions, 1, memory_order_relaxed) == 0);
    SYSTEM(sem_post(&once.in_callback));
    take(&once.release);
    atomic_store_explicit(&once.value, 0x623719, memory_order_relaxed);
}

static void *call_once(void *argument)
{
    if (argument) SYSTEM(sem_post(&once.callers));
    EXPECT(pthread_once(&once.control, initialize_once), 0);
    CHECK(atomic_load_explicit(&once.value, memory_order_relaxed) == 0x623719);
    atomic_fetch_add_explicit(&once.returns, 1, memory_order_relaxed);
    return argument;
}

static void once_contention(void)
{
    SYSTEM(sem_init(&once.in_callback, 0, 0));
    SYSTEM(sem_init(&once.callers, 0, 0));
    SYSTEM(sem_init(&once.release, 0, 0));
    pthread_t initial = launch(call_once, NULL);
    take(&once.in_callback);
    char tokens[2];
    pthread_t first = launch(call_once, &tokens[0]);
    pthread_t second = launch(call_once, &tokens[1]);
    take(&once.callers);
    take(&once.callers);
    CHECK(atomic_load_explicit(&once.value, memory_order_relaxed) == 0);
    CHECK(atomic_load_explicit(&once.returns, memory_order_relaxed) == 0);
    step(1, "initializer held and two peers reached call site");
    SYSTEM(sem_post(&once.release));
    joined(initial, NULL);
    joined(first, &tokens[0]);
    joined(second, &tokens[1]);
    EXPECT(pthread_once(&once.control, initialize_once), 0);
    CHECK(atomic_load_explicit(&once.executions, memory_order_relaxed) == 1);
    CHECK(atomic_load_explicit(&once.returns, memory_order_relaxed) == 3);
    CHECK(atomic_load_explicit(&once.value, memory_order_relaxed) == 0x623719);
    step(2, "all callers observed one initialization");
    SYSTEM(sem_destroy(&once.release));
    SYSTEM(sem_destroy(&once.callers));
    SYSTEM(sem_destroy(&once.in_callback));
}

struct barrier_state {
    pthread_barrier_t barrier;
    atomic_uint values[BARRIER_PARTIES];
    atomic_uint serial[BARRIER_GENERATIONS][2];
};
struct barrier_participant { struct barrier_state *state; unsigned slot; };

static void barrier_arrive(struct barrier_state *state, unsigned generation, unsigned stage)
{
    int outcome = pthread_barrier_wait(&state->barrier);
    if (outcome == PTHREAD_BARRIER_SERIAL_THREAD) {
        atomic_fetch_add_explicit(&state->serial[generation][stage], 1, memory_order_relaxed);
    } else if (outcome != 0) {
        fail(__LINE__, "pthread_barrier_wait", outcome);
    }
}

static void *barrier_member(void *opaque)
{
    struct barrier_participant *member = opaque;
    struct barrier_state *state = member->state;
    for (unsigned generation = 0; generation < BARRIER_GENERATIONS; ++generation) {
        unsigned base = (generation + 1) * BARRIER_PARTIES;
        atomic_store_explicit(&state->values[member->slot], base + member->slot, memory_order_relaxed);
        barrier_arrive(state, generation, 0);
        for (unsigned slot = 0; slot < BARRIER_PARTIES; ++slot) {
            CHECK(atomic_load_explicit(&state->values[slot], memory_order_relaxed) == base + slot);
        }
        barrier_arrive(state, generation, 1);
    }
    return opaque;
}

static void barrier_generations(void)
{
    struct barrier_state state = {0};
    EXPECT(pthread_barrier_init(&state.barrier, NULL, BARRIER_PARTIES), 0);
    struct barrier_participant members[BARRIER_PARTIES];
    pthread_t workers[BARRIER_PARTIES - 1];
    for (unsigned i = 0; i < BARRIER_PARTIES; ++i) {
        members[i] = (struct barrier_participant){&state, i};
        if (i > 0) workers[i - 1] = launch(barrier_member, &members[i]);
    }
    CHECK(barrier_member(&members[0]) == &members[0]);
    for (unsigned i = 1; i < BARRIER_PARTIES; ++i) joined(workers[i - 1], &members[i]);
    step(1, "24 generations transferred all four participant values");
    for (unsigned generation = 0; generation < BARRIER_GENERATIONS; ++generation) {
        for (unsigned stage = 0; stage < 2; ++stage) {
            CHECK(atomic_load_explicit(&state.serial[generation][stage], memory_order_relaxed) == 1);
        }
    }
    step(2, "all 48 waits elected exactly one serial participant");
    EXPECT(pthread_barrier_destroy(&state.barrier), 0);
}

struct rw_state {
    pthread_rwlock_t lock;
    sem_t reading, release, writing;
    atomic_uint readers, value;
};

static void *read_owner(void *opaque)
{
    struct rw_state *state = opaque;
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    EXPECT(pthread_rwlock_timedrdlock(&state->lock, &until), 0);
    CHECK(atomic_load_explicit(&state->value, memory_order_relaxed) == 11);
    atomic_fetch_add_explicit(&state->readers, 1, memory_order_relaxed);
    SYSTEM(sem_post(&state->reading));
    take(&state->release);
    CHECK(atomic_load_explicit(&state->value, memory_order_relaxed) == 11);
    atomic_fetch_sub_explicit(&state->readers, 1, memory_order_relaxed);
    EXPECT(pthread_rwlock_unlock(&state->lock), 0);
    return opaque;
}

static void *write_owner(void *opaque)
{
    struct rw_state *state = opaque;
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    SYSTEM(sem_post(&state->writing));
    EXPECT(pthread_rwlock_timedwrlock(&state->lock, &until), 0);
    CHECK(atomic_load_explicit(&state->readers, memory_order_relaxed) == 0);
    CHECK(atomic_load_explicit(&state->value, memory_order_relaxed) == 11);
    atomic_store_explicit(&state->value, 29, memory_order_relaxed);
    EXPECT(pthread_rwlock_unlock(&state->lock), 0);
    return opaque;
}

static void rwlock_transfer(void)
{
    struct rw_state state = {.value = 11};
    EXPECT(pthread_rwlock_init(&state.lock, NULL), 0);
    SYSTEM(sem_init(&state.reading, 0, 0));
    SYSTEM(sem_init(&state.release, 0, 0));
    SYSTEM(sem_init(&state.writing, 0, 0));
    pthread_t first = launch(read_owner, &state);
    pthread_t second = launch(read_owner, &state);
    take(&state.reading);
    take(&state.reading);
    CHECK(atomic_load_explicit(&state.readers, memory_order_relaxed) == 2);
    EXPECT(pthread_rwlock_trywrlock(&state.lock), EBUSY);
    step(1, "two simultaneous readers excluded a writer");
    pthread_t writer = launch(write_owner, &state);
    take(&state.writing);
    SYSTEM(sem_post(&state.release));
    SYSTEM(sem_post(&state.release));
    joined(first, &state);
    joined(second, &state);
    joined(writer, &state);
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    EXPECT(pthread_rwlock_timedrdlock(&state.lock, &until), 0);
    CHECK(atomic_load_explicit(&state.value, memory_order_relaxed) == 29);
    EXPECT(pthread_rwlock_unlock(&state.lock), 0);
    step(2, "writer transferred its value to the next reader");
    SYSTEM(sem_destroy(&state.writing));
    SYSTEM(sem_destroy(&state.release));
    SYSTEM(sem_destroy(&state.reading));
    EXPECT(pthread_rwlock_destroy(&state.lock), 0);
}

struct semaphore_state { sem_t ready, tokens; };

static void *semaphore_waiter(void *opaque)
{
    struct semaphore_state *state = opaque;
    SYSTEM(sem_post(&state->ready));
    take(&state->tokens);
    return opaque;
}

static void semaphore_timed(void)
{
    struct semaphore_state state;
    SYSTEM(sem_init(&state.ready, 0, 0));
    SYSTEM(sem_init(&state.tokens, 0, 0));
    pthread_t thread = launch(semaphore_waiter, &state);
    take(&state.ready);
    empty(&state.tokens);
    SYSTEM(sem_post(&state.tokens));
    joined(thread, &state);
    empty(&state.tokens);
    step(1, "one post released one timed waiter");

    const struct timespec timeout = later(CLOCK_REALTIME, 25);
    CHECK(sem_timedwait(&state.tokens, &timeout) == -1 && errno == ETIMEDOUT);
    const struct timespec observed = later(CLOCK_REALTIME, 0);
    CHECK(observed.tv_sec > timeout.tv_sec ||
          (observed.tv_sec == timeout.tv_sec && observed.tv_nsec >= timeout.tv_nsec));
    SYSTEM(sem_post(&state.tokens));
    SYSTEM(sem_timedwait(&state.tokens, &timeout));
    empty(&state.tokens);
    step(2, "empty wait timed out and a posted token remained usable");
    SYSTEM(sem_destroy(&state.tokens));
    SYSTEM(sem_destroy(&state.ready));
}

struct broadcast_state {
    pthread_mutex_t mutex;
    pthread_cond_t condition;
    sem_t arriving;
    unsigned generation, arrived[BROADCAST_GENERATIONS], seen[BROADCAST_GENERATIONS];
};
struct broadcast_member { struct broadcast_state *state; unsigned bit; };

static void *broadcast_waiter(void *opaque)
{
    struct broadcast_member *member = opaque;
    struct broadcast_state *state = member->state;
    for (unsigned i = 0; i < BROADCAST_GENERATIONS; ++i) {
        lock(&state->mutex);
        ++state->arrived[i];
        SYSTEM(sem_post(&state->arriving));
        const struct timespec until = later(CLOCK_MONOTONIC, LIMIT_MS);
        while (state->generation <= i) {
            EXPECT(pthread_cond_timedwait(&state->condition, &state->mutex, &until), 0);
        }
        CHECK(state->generation == i + 1 && !(state->seen[i] & member->bit));
        state->seen[i] |= member->bit;
        EXPECT(pthread_mutex_unlock(&state->mutex), 0);
    }
    return opaque;
}

static void condition_broadcast(void)
{
    struct broadcast_state state = {0};
    pthread_condattr_t attributes;
    EXPECT(pthread_condattr_init(&attributes), 0);
    EXPECT(pthread_condattr_setclock(&attributes, CLOCK_MONOTONIC), 0);
    EXPECT(pthread_cond_init(&state.condition, &attributes), 0);
    EXPECT(pthread_condattr_destroy(&attributes), 0);
    EXPECT(pthread_mutex_init(&state.mutex, NULL), 0);
    SYSTEM(sem_init(&state.arriving, 0, 0));
    pthread_t threads[BROADCAST_WAITERS];
    struct broadcast_member members[BROADCAST_WAITERS];
    for (unsigned i = 0; i < BROADCAST_WAITERS; ++i) {
        members[i] = (struct broadcast_member){&state, 1u << i};
        threads[i] = launch(broadcast_waiter, &members[i]);
    }
    for (unsigned i = 0; i < BROADCAST_GENERATIONS; ++i) {
        for (unsigned waiter = 0; waiter < BROADCAST_WAITERS; ++waiter) take(&state.arriving);
        lock(&state.mutex);
        CHECK(state.arrived[i] == BROADCAST_WAITERS && state.seen[i] == 0);
        state.generation = i + 1;
        EXPECT(pthread_cond_broadcast(&state.condition), 0);
        EXPECT(pthread_mutex_unlock(&state.mutex), 0);
    }
    for (unsigned i = 0; i < BROADCAST_WAITERS; ++i) joined(threads[i], &members[i]);
    for (unsigned i = 0; i < BROADCAST_GENERATIONS; ++i) CHECK(state.seen[i] == (1u << BROADCAST_WAITERS) - 1);
    step(1, "every broadcast released all three waiters");
    step(2, "all three predicate generations completed once per waiter");
    SYSTEM(sem_destroy(&state.arriving));
    EXPECT(pthread_mutex_destroy(&state.mutex), 0);
    EXPECT(pthread_cond_destroy(&state.condition), 0);
}

struct signal_recipient { const sigset_t *signals; sem_t *ready; int expected; };

static void *signal_waiter(void *opaque)
{
    struct signal_recipient *target = opaque;
    int received = 0;
    SYSTEM(sem_post(target->ready));
    EXPECT(sigwait(target->signals, &received), 0);
    CHECK(received == target->expected);
    return opaque;
}

static void sigwait_directed(void)
{
    sigset_t set, previous;
    SYSTEM(sigemptyset(&set));
    SYSTEM(sigaddset(&set, SIGUSR1));
    SYSTEM(sigaddset(&set, SIGUSR2));
    EXPECT(pthread_sigmask(SIG_BLOCK, &set, &previous), 0);
    sem_t ready;
    SYSTEM(sem_init(&ready, 0, 0));
    struct signal_recipient one = {&set, &ready, SIGUSR1}, two = {&set, &ready, SIGUSR2};
    pthread_t first = launch(signal_waiter, &one);
    pthread_t second = launch(signal_waiter, &two);
    take(&ready);
    take(&ready);
    EXPECT(pthread_kill(first, SIGUSR1), 0);
    joined(first, &one);
    EXPECT(pthread_kill(second, SIGUSR2), 0);
    joined(second, &two);
    sigset_t pending;
    SYSTEM(sigpending(&pending));
    EXPECT(sigismember(&pending, SIGUSR1), 0);
    EXPECT(sigismember(&pending, SIGUSR2), 0);
    step(1, "each sigwait received its directed blocked signal");
    step(2, "neither signal was left pending on the leader");
    EXPECT(pthread_sigmask(SIG_SETMASK, &previous, NULL), 0);
    SYSTEM(sem_destroy(&ready));
}

struct shared_state {
    pthread_mutex_t mutex;
    sem_t ready, request, reply;
    uint32_t value;
};

static void process_shared(void)
{
    struct shared_state *state = mmap(NULL, sizeof(*state), PROT_READ | PROT_WRITE,
                                      MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (state == MAP_FAILED) fail(__LINE__, "mmap MAP_SHARED", errno);
    pthread_mutexattr_t attributes;
    EXPECT(pthread_mutexattr_init(&attributes), 0);
    EXPECT(pthread_mutexattr_setpshared(&attributes, PTHREAD_PROCESS_SHARED), 0);
    EXPECT(pthread_mutexattr_settype(&attributes, PTHREAD_MUTEX_ERRORCHECK), 0);
    EXPECT(pthread_mutex_init(&state->mutex, &attributes), 0);
    EXPECT(pthread_mutexattr_destroy(&attributes), 0);
    SYSTEM(sem_init(&state->ready, 1, 0));
    SYSTEM(sem_init(&state->request, 1, 0));
    SYSTEM(sem_init(&state->reply, 1, 0));
    pid_t child = fork();
    if (child == -1) fail(__LINE__, "fork", errno);
    if (child == 0) {
        alarm(WATCHDOG_S);
        SYSTEM(sem_post(&state->ready));
        take(&state->request);
        lock(&state->mutex);
        CHECK(state->value == 0x12345678);
        state->value ^= UINT32_MAX;
        EXPECT(pthread_mutex_unlock(&state->mutex), 0);
        SYSTEM(sem_post(&state->reply));
        _Exit(37);
    }
    take(&state->ready);
    lock(&state->mutex);
    empty(&state->reply);
    state->value = 0x12345678;
    SYSTEM(sem_post(&state->request));
    EXPECT(pthread_mutex_unlock(&state->mutex), 0);
    take(&state->reply);
    lock(&state->mutex);
    CHECK(state->value == UINT32_C(0xedcba987));
    EXPECT(pthread_mutex_unlock(&state->mutex), 0);
    int status = 0;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 37);
    empty(&state->request);
    empty(&state->reply);
    step(1, "process-shared semaphores transferred request and reply");
    step(2, "process-shared mutex protected the exchanged memory value");
    SYSTEM(sem_destroy(&state->reply));
    SYSTEM(sem_destroy(&state->request));
    SYSTEM(sem_destroy(&state->ready));
    EXPECT(pthread_mutex_destroy(&state->mutex), 0);
    SYSTEM(munmap(state, sizeof(*state)));
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"once-contention", once_contention},
    {"barrier-generations", barrier_generations},
    {"rwlock-transfer", rwlock_transfer},
    {"semaphore-timed", semaphore_timed},
    {"condition-broadcast", condition_broadcast},
    {"sigwait-directed", sigwait_directed},
    {"process-shared", process_shared},
};

int main(int argc, char **argv)
{
    unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..07]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
