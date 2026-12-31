/* SPDX-License-Identifier: MIT */
/* Native Linux termios and winsize round trip. */
#include "tty-abi.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    const unsigned output = OPOST | ONLCR;
    const unsigned local = ISIG | ICANON | ECHO;
    struct termios first, observed;
    if (terminal(TCGETS, &first) || (first.output & output) != output ||
        (first.local & local) != local)
        return 1;
    struct termios modified = first;
    modified.local &= ~local;
    modified.output &= ~OPOST;
    if (terminal(TCSETS, &modified) || terminal(TCGETS, &observed))
        return 2;
    for (usize i = 0; i < sizeof(modified); ++i) {
        if (((unsigned char *)&modified)[i] != ((unsigned char *)&observed)[i])
            return 3;
    }
    unsigned short size[4] = {24, 80, 0, 0};
    unsigned short after[4];
    if (terminal(TCSETS, &first) || terminal(TIOCSWINSZ, size) || terminal(TIOCGWINSZ, after) ||
        after[0] != 24 || after[1] != 80)
        return 4;
    return SAY("tty-ok\n") != 7;
}
