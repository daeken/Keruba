# Recursive priority-inheritance mutex probe

This program exercises the public pthread API used by Ubuntu glibc 2.33. It sets PTHREAD_MUTEX_RECURSIVE and PTHREAD_PRIO_INHERIT and reports the return code of each operation. The default mode locks the mutex twice in the same thread, unlocks it twice, and destroys it.

The --contended mode uses a child thread. It first observes EBUSY while the parent owns the mutex, then acquires and releases it after the parent unlocks. The --timeout mode keeps the parent lock held while the child waits for its deadline and must return ETIMEDOUT. The optional modes use bounded waits and pthread_timedjoin_np. The probe leaves Linux futex calls to glibc.

Build and run dynamically on the Linux target from the checkout root.

    cc -std=c11 -pthread -O2 -Wall -Wextra -Werror \
        compat/xavier/cuda/pi-mutex/pi-mutex.c -o pi-mutex
    ./pi-mutex
    ./pi-mutex --contended
    ./pi-mutex --timeout

Each successful run ends with PASS pi-mutex and the selected mode. A failed operation exits nonzero.
