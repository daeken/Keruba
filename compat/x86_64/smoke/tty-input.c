/* SPDX-License-Identifier: MIT */
/* Canonical erase and CR translation, followed by an un-echoed VINTR byte. */
#include "tty-abi.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    char bytes[8];
    if (SAY("TTY-READY\n") != 10 || CALL3(read, 0, bytes, 8) != 3 ||
        bytes[0] != 'a' || bytes[1] != 'c' || bytes[2] != '\n')
        return 1;
    struct termios original;
    if (terminal(TCGETS, &original))
        return 2;
    struct termios raw = original;
    raw.local &= ~(ISIG | ICANON | ECHO);
    raw.cc[VMIN] = 2;
    if (terminal(TCSETS, &raw))
        return 3;
    int passed = SAY("RAW-READY\n") == 10 && CALL3(read, 0, bytes, 2) == 2 &&
                 bytes[0] == 'Q' && bytes[1] == 3;
    if (terminal(TCSETS, &original) || !passed)
        return 4;
    return SAY("tty-input-ok\n") != 13;
}
