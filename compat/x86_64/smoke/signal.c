/* SPDX-License-Identifier: MIT */
/* Check that synchronous signal delivery restores general and SIMD state. */
#include "raw-call.h"

long signal_self(void);
void smoke_signal_handler(void);

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    return install_action(10, (usize)smoke_signal_handler, 0) || signal_self() ||
           SAY("signal-ok\n") != 10;
}
