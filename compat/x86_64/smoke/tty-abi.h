/* SPDX-License-Identifier: MIT */
#include "raw-call.h"

struct termios {
    unsigned input, output, control, local;
    unsigned char line, cc[19];
};
_Static_assert(sizeof(struct termios) == 36, "native termios size");

enum { TCGETS = 0x5401, TCSETS = 0x5402, TIOCGWINSZ = 0x5413, TIOCSWINSZ = 0x5414 };
enum { OPOST = 1, ONLCR = 4, ISIG = 1, ICANON = 2, ECHO = 8, VMIN = 6 };

static inline long terminal(long request, void *argument) {
    return CALL3(ioctl, 0, request, argument);
}
