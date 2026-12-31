/* SPDX-License-Identifier: MIT */
/* Exercise RX, NX and the page immediately below Keruba's user stack. */
#include "raw-call.h"

extern void _start(void);

static long access_forbidden(int check) {
    if (check == 0) {
        __asm__ volatile("movb $0, (%0)" : : "r"(_start) : "memory");
    } else if (check == 1) {
        unsigned char ret = 0xc3;
        __asm__ volatile("sub $128, %%rsp; call *%0; add $128, %%rsp"
                         : : "r"(&ret) : "cc", "memory");
    } else {
        __asm__ volatile("movb (%0), %%al" : : "r"(0x3fe7ffffUL) : "rax", "memory");
    }
    return 1;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    for (int check = 0; check < 3; ++check) {
        int status;
        long child = CALL0(fork);
        if (child < 0)
            return 1;
        if (child == 0)
            return access_forbidden(check);
        if (wait_status(child, &status) != child || (status & 0x7f) != 11)
            return 1;
    }
    return SAY("guard-ok\n") != 9;
}
