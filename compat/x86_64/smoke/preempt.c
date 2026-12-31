/* SPDX-License-Identifier: MIT */
/* Two syscall-free loops must both make progress before their signal. */
#include "raw-call.h"

_Noreturn void run_child(unsigned variant);
void preempt_handler(void);

static long fail(void) {
    SAY("preempt-fail\n");
    return 1;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    if (install_action(10, (usize)preempt_handler, SA_SIGINFO) != 0)
        return fail();
    long children[2];
    for (unsigned variant = 0; variant < 2; ++variant) {
        long child = CALL0(fork);
        if (child < 0)
            return fail();
        if (child == 0)
            run_child(variant);
        children[variant] = child;
    }
    const long delay[2] = {0, 300000000};
    if (CALL2(nanosleep, delay, 0) || CALL2(kill, children[0], 10) || CALL2(kill, children[1], 10))
        return fail();
    for (unsigned i = 0; i < 2; ++i) {
        int status;
        if (wait_status(children[i], &status) != children[i] || status)
            return fail();
    }
    return SAY("preempt-ok\n") != 11;
}
