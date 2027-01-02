// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/utsname.h>
#include <unistd.h>

enum { CAPACITY = 64, STACK_BYTES = 128 * 1024, WATCHDOG_SECONDS = 90 };
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t arrivals = PTHREAD_COND_INITIALIZER;
static pthread_cond_t gate = PTHREAD_COND_INITIALIZER;
static int ready;
static bool released;

static void checked(int error, const char *operation)
{
    if (error) {
        fprintf(stderr, "FAIL %s error=%d\n", operation, error);
        _Exit(1);
    }
}

static void timeout_handler(int signo)
{
    static const char message[] = "FAIL pthread-slots watchdog\n";
    (void)signo;
    (void)write(STDERR_FILENO, message, sizeof(message) - 1);
    _exit(124);
}

static void *worker(void *slot)
{
    long tid = syscall(SYS_gettid);
    checked(pthread_mutex_lock(&lock), "lock worker");
    *(long *)slot = tid;
    ++ready;
    checked(pthread_cond_signal(&arrivals), "signal arrival");
    while (!released)
        checked(pthread_cond_wait(&gate, &lock), "wait for release");
    checked(pthread_mutex_unlock(&lock), "unlock worker");
    return slot;
}

// /proc lists leaders. Each /proc/PID/task lists the group's TIDs.
static int ids(const char *path, long out[CAPACITY])
{
    DIR *dir = opendir(path);
    if (!dir) {
        perror(path);
        return -1;
    }
    int n = 0;
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(dir);
        if (!entry) {
            if (errno) {
                perror(path);
                n = -1;
            }
            break;
        }
        const char *s = entry->d_name;
        if (*s < '0' || *s > '9')
            continue;
        char *end;
        long id = strtol(s, &end, 10);
        if (errno || *end || id <= 0 || id > INT_MAX || n == CAPACITY) {
            n = -1;
            break;
        }
        out[n++] = id;
    }
    if (closedir(dir))
        return -1;
    return n;
}

static int population(void)
{
    long leaders[CAPACITY], group[CAPACITY];
    int groups = ids("/proc", leaders);
    if (groups <= 0)
        return -1;
    int total = 0;
    for (int i = 0; i < groups; ++i) {
        char path[64];
        snprintf(path, sizeof(path), "/proc/%ld/task", leaders[i]);
        int n = ids(path, group);
        if (n <= 0 || n > CAPACITY - total)
            return -1;
        total += n;
    }
    return total;
}

static int compare(const void *a, const void *b)
{
    long x = *(const long *)a, y = *(const long *)b;
    return (x > y) - (x < y);
}

static bool own_tasks_match(const long *expected, int n)
{
    long actual[CAPACITY], sorted[CAPACITY];
    if (ids("/proc/self/task", actual) != n)
        return false;
    memcpy(sorted, expected, (size_t)n * sizeof(*sorted));
    qsort(sorted, (size_t)n, sizeof(*sorted), compare);
    qsort(actual, (size_t)n, sizeof(*actual), compare);
    for (int i = 0; i < n; ++i) {
        if (sorted[i] <= 0 || sorted[i] != actual[i] || (i && sorted[i] == sorted[i - 1]))
            return false;
    }
    return true;
}

static bool run_round(int round, const pthread_attr_t *attr, int base)
{
    long tids[CAPACITY] = { syscall(SYS_gettid) };
    pthread_t threads[CAPACITY - 1];
    int n = 0, error = 0;
    ready = 0;
    released = false;
    while (n < CAPACITY - 1) {
        error = pthread_create(&threads[n], attr, worker, &tids[n + 1]);
        if (error)
            break;
        ++n;
    }
    checked(pthread_mutex_lock(&lock), "lock main");
    while (ready != n)
        checked(pthread_cond_wait(&arrivals, &lock), "wait for arrivals");

    // The mutex acquisition follows each worker's publication and park.
    int peak = population();
    bool match = own_tasks_match(tids, n + 1);
    bool ok = error == EAGAIN && n > 32 && base + n == CAPACITY && peak == CAPACITY && match;
    printf("round=%d parked=%d task_count=%d create=%s errno=%d unique_proc_tids=%s\n",
           round, n, peak, error == EAGAIN ? "EAGAIN" : "unexpected", error, match ? "ok" : "fail");
    released = true;
    checked(pthread_cond_broadcast(&gate), "release workers");
    checked(pthread_mutex_unlock(&lock), "unlock main");

    for (int i = 0; i < n; ++i) {
        void *returned = NULL;
        checked(pthread_join(threads[i], &returned), "join");
        if (returned != &tids[i + 1])
            ok = false;
    }
    int after = population();
    bool alone = own_tasks_match(tids, 1);
    printf("round=%d joined=%d task_count=%d self_single=%s\n",
           round, n, after, alone ? "ok" : "fail");
    return ok && after == base && alone;
}

int main(int argc, char **argv)
{
    if (argc != 2 || strcmp(argv[1], "--isolated-xavier")) {
        fprintf(stderr, "usage: pthread-slots --isolated-xavier\n");
        return argc == 2 && !strcmp(argv[1], "--help") ? 0 : 2;
    }
    struct utsname u;
    struct rlimit limit;
    struct stat maps;
    if (uname(&u) || getrlimit(RLIMIT_NPROC, &limit)) {
        perror("guest identification");
        return 1;
    }
    if (strcmp(u.sysname, "Linux") || strcmp(u.version, "Keruba Linux personality") ||
        strcmp(u.machine, "aarch64") || limit.rlim_cur != CAPACITY ||
        limit.rlim_max != CAPACITY || stat("/proc/self/maps", &maps) || !S_ISREG(maps.st_mode)) {
        fprintf(stderr, "SKIP requires the 64-task AArch64 Keruba Xavier root guest\n");
        return 77;
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    struct sigaction sa = { .sa_handler = timeout_handler };
    sigset_t unblocked;
    sigemptyset(&sa.sa_mask);
    sigemptyset(&unblocked);
    sigaddset(&unblocked, SIGALRM);
    if (sigaction(SIGALRM, &sa, NULL)) {
        perror("sigaction");
        return 1;
    }
    checked(pthread_sigmask(SIG_UNBLOCK, &unblocked, NULL), "unblock watchdog");
    alarm(WATCHDOG_SECONDS);
    long self = syscall(SYS_gettid);
    int base = population();
    if (self != getpid() || !own_tasks_match(&self, 1) || base < 1) {
        fprintf(stderr, "FAIL initial proc task census, baseline=%d\n", base);
        return 1;
    }
    if (base < 2 || base > CAPACITY - 33) {
        fprintf(stderr, "SKIP needs a separate init and room for 33 workers, baseline=%d\n", base);
        return 77;
    }
    printf("pthread-slots limit=%llu baseline=%d stack=%d\n",
           (unsigned long long)limit.rlim_cur, base, STACK_BYTES);
    pthread_attr_t attr;
    checked(pthread_attr_init(&attr), "init attributes");
    checked(pthread_attr_setstacksize(&attr, STACK_BYTES), "stack size");
    bool ok = run_round(1, &attr, base) && run_round(2, &attr, base);
    checked(pthread_attr_destroy(&attr), "destroy attributes");
    alarm(0);
    puts(ok ? "PASS pthread-slots" : "FAIL pthread-slots");
    return ok ? 0 : 1;
}
