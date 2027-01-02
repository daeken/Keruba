// SPDX-License-Identifier: MIT
#define _GNU_SOURCE

#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static bool check(const char *step, int rc, int expected)
{
    printf("%s rc=%d expected=%d\n", step, rc, expected);
    if (rc == expected)
        return true;
    fprintf(stderr, "FAIL %s: %s\n", step, strerror(rc));
    return false;
}

static bool recursive(pthread_mutex_t *mutex)
{
    if (!check("lock first", pthread_mutex_lock(mutex), 0))
        return false;
    if (!check("lock recursive", pthread_mutex_lock(mutex), 0)) {
        check("unlock first after failure", pthread_mutex_unlock(mutex), 0);
        return false;
    }
    bool inner = check("unlock recursive", pthread_mutex_unlock(mutex), 0);
    bool outer = check("unlock first", pthread_mutex_unlock(mutex), 0);
    return inner && outer;
}

enum mode { RECURSIVE, CONTENDED, TIMEOUT };

struct attempt {
    pthread_mutex_t *mutex;
    enum mode mode;
    atomic_bool ready, acquired;
    int try_rc, clock_rc, lock_rc, unlock_rc;
};

static int deadline(struct timespec *end, unsigned int milliseconds)
{
    if (clock_gettime(CLOCK_REALTIME, end) < 0)
        return errno;
    end->tv_sec += milliseconds / 1000;
    end->tv_nsec += (long)(milliseconds % 1000) * 1000000L;
    if (end->tv_nsec >= 1000000000L) {
        end->tv_nsec -= 1000000000L;
        ++end->tv_sec;
    }
    return 0;
}

static void *child(void *arg)
{
    struct attempt *a = arg;
    a->try_rc = pthread_mutex_trylock(a->mutex);
    if (a->try_rc == 0)
        a->unlock_rc = pthread_mutex_unlock(a->mutex);
    struct timespec end;
    if (a->try_rc == EBUSY)
        a->clock_rc = deadline(&end, a->mode == TIMEOUT ? 150 : 2000);
    atomic_store_explicit(&a->ready, true, memory_order_release);
    if (a->try_rc == EBUSY && a->clock_rc == 0) {
        a->lock_rc = pthread_mutex_timedlock(a->mutex, &end);
        if (a->lock_rc == 0) {
            atomic_store_explicit(&a->acquired, true, memory_order_release);
            a->unlock_rc = pthread_mutex_unlock(a->mutex);
        }
    }
    return NULL;
}

static bool wait_ready(const struct attempt *a)
{
    const struct timespec pause = {.tv_nsec = 5000000};
    for (unsigned int i = 0; i < 200; ++i) {
        if (atomic_load_explicit(&a->ready, memory_order_acquire))
            return true;
        (void)nanosleep(&pause, NULL);
    }
    fputs("FAIL child did not start its mutex attempt\n", stderr);
    return false;
}

static bool threaded(pthread_mutex_t *mutex, enum mode mode)
{
    if (!check("parent lock", pthread_mutex_lock(mutex), 0))
        return false;
    struct attempt a = {.mutex = mutex, .mode = mode};
    atomic_init(&a.ready, false);
    atomic_init(&a.acquired, false);
    pthread_t thread;
    if (!check("pthread_create", pthread_create(&thread, NULL, child, &a), 0)) {
        check("parent unlock after create failure", pthread_mutex_unlock(mutex), 0);
        return false;
    }

    bool ready = wait_ready(&a);
    bool ok = ready, held = true;
    if (mode == CONTENDED || !ready) {
        if (ready) {
            const struct timespec pause = {.tv_nsec = 50000000};
            (void)nanosleep(&pause, NULL);
            if (atomic_load_explicit(&a.acquired, memory_order_acquire)) {
                fputs("FAIL child acquired the mutex before the parent released it\n", stderr);
                ok = false;
            }
        }
        held = !check("parent unlock before join", pthread_mutex_unlock(mutex), 0);
        ok = !held && ok;
    }

    struct timespec end;
    if (!check("join deadline", deadline(&end, 3000), 0) ||
        !check("pthread_timedjoin_np", pthread_timedjoin_np(thread, NULL, &end), 0)) {
        if (held)
            check("parent unlock after join failure", pthread_mutex_unlock(mutex), 0);
        // The thread may still reference the mutex and its stack-owned argument.
        exit(EXIT_FAILURE);
    }
    if (held)
        ok = check("parent unlock after join", pthread_mutex_unlock(mutex), 0) && ok;

    if (!check("child pthread_mutex_trylock", a.try_rc, EBUSY) ||
        !check("child lock deadline", a.clock_rc, 0))
        return false;
    bool lock_ok = check("child pthread_mutex_timedlock", a.lock_rc, mode == TIMEOUT ? ETIMEDOUT : 0);
    if (a.lock_rc == 0)
        lock_ok = check("child unlock", a.unlock_rc, 0) && lock_ok;
    return lock_ok && ok;
}

int main(int argc, char **argv)
{
    enum mode mode = RECURSIVE;
    const char *name = "recursive";
    if (argc == 2 && strcmp(argv[1], "--contended") == 0) {
        mode = CONTENDED;
        name = "contended";
    } else if (argc == 2 && strcmp(argv[1], "--timeout") == 0) {
        mode = TIMEOUT;
        name = "timeout";
    } else if (argc != 1) {
        fprintf(stderr, "usage: %s [--contended | --timeout]\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    pthread_mutexattr_t attr;
    if (!check("pthread_mutexattr_init", pthread_mutexattr_init(&attr), 0))
        return EXIT_FAILURE;

    pthread_mutex_t mutex;
    bool initialized =
        check("pthread_mutexattr_settype recursive",
              pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_RECURSIVE), 0) &&
        check("pthread_mutexattr_setprotocol PI",
              pthread_mutexattr_setprotocol(&attr, PTHREAD_PRIO_INHERIT), 0) &&
        check("pthread_mutex_init", pthread_mutex_init(&mutex, &attr), 0);
    bool ok = check("pthread_mutexattr_destroy", pthread_mutexattr_destroy(&attr), 0);
    if (!initialized)
        return EXIT_FAILURE;

    if (ok)
        ok = mode == RECURSIVE ? recursive(&mutex) : threaded(&mutex, mode);
    ok = check("pthread_mutex_destroy", pthread_mutex_destroy(&mutex), 0) && ok;
    if (ok)
        printf("PASS pi-mutex mode=%s\n", name);
    return ok ? EXIT_SUCCESS : EXIT_FAILURE;
}
