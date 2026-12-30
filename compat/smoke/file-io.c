/* SPDX-License-Identifier: MIT */
/* Filesystem sync, in-kernel transfers, offsets and closed descriptors. */
#include "raw-call.h"
#define CHECK(expr, stage)                                                                     \
    do {                                                                                       \
        if (!(expr))                                                                           \
            return stage;                                                                      \
    } while (0)

static long openfile(const char *path, long flags) {
    return call(56, -100, (long)path, flags, 0644, 0, 0);
}
static long syncfd(long nr, long fd) { return call(nr, fd, 0, 0, 0, 0, 0); }
static long sendfile(long dst, long src, long *offset, long count) {
    return call(71, dst, src, (long)offset, count, 0, 0);
}
static long tell(long fd) { return call(62, fd, 0, 1, 0, 0, 0); }

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    int pipe[2];
    unsigned char buf[9];
    long input = openfile("/input", 0102);
    long output = openfile("/output", 0102);
    long root = openfile("/", 0);
    long path = openfile("/output", 010000000);
    CHECK(input >= 0 && output >= 0 && root >= 0 && path >= 0, 1);
    CHECK(call(59, (long)pipe, 0, 0, 0, 0, 0) == 0, 2);
    CHECK(call(64, input, (long)"a\0bcdef", 7, 0, 0, 0) == 7, 3);
    CHECK(syncfd(81, 0) == 0, 4);
    for (long nr = 82; nr <= 83; nr++) {
        CHECK(syncfd(nr, input) == 0 && syncfd(nr, root) == 0, 5);
        CHECK(syncfd(nr, pipe[0]) == -22 && syncfd(nr, 1) == -22, 6);
        CHECK(syncfd(nr, path) == -9 && syncfd(nr, 99) == -9, 7);
    }
    CHECK(syncfd(267, root) == 0 && syncfd(267, pipe[1]) == 0, 8);
    CHECK(syncfd(267, path) == -9 && syncfd(267, 99) == -9, 9);
    CHECK(call(62, input, 0, 0, 0, 0, 0) == 0, 10);
    long pos = 3;
    CHECK(sendfile(output, input, &pos, 3) == 3 && pos == 6, 11);
    CHECK(tell(input) == 0 && tell(output) == 3, 12);
    CHECK(sendfile(output, input, 0, 3) == 3, 13);
    CHECK(tell(input) == 3 && tell(output) == 6, 14);
    CHECK(call(67, output, (long)buf, 6, 0, 0, 0) == 6, 15);
    CHECK(buf[0] == 'c' && buf[1] == 'd' && buf[2] == 'e' && buf[3] == 'a' && !buf[4] &&
              buf[5] == 'b',
          16);
    CHECK(sendfile(pipe[1], input, 0, 16) == 4 && tell(input) == 7, 17);
    CHECK(call(63, pipe[0], (long)buf, 4, 0, 0, 0) == 4 && buf[0] == 'c' && buf[3] == 'f', 18);
    CHECK(sendfile(output, input, 0, 1) == 0 && tell(output) == 6, 19);
    CHECK(sendfile(output, input, (long *)1, 1) == -14, 20);
    pos = -1;
    CHECK(sendfile(output, input, &pos, 1) == -22 && pos == -1, 21);
    pos = 0;
    CHECK(sendfile(output, pipe[0], &pos, 1) == -29, 22);
    CHECK(sendfile(output, pipe[0], 0, 1) == -22, 23);
    CHECK(sendfile(output, 99, 0, 1) == -9 && sendfile(99, input, 0, 1) == -9, 24);
    CHECK(sendfile(output, path, 0, 1) == -9 && sendfile(root, input, 0, 1) == -9, 25);
    long append = openfile("/output", 02001);
    CHECK(append >= 0 && sendfile(append, input, &pos, 3) == -22 && pos == 0, 26);
    CHECK(tell(output) == 6 && tell(input) == 7, 27);
    CHECK(call(64, 1, (long)"file-io-ok\n", 11, 0, 0, 0) == 11, 28);
    return 0;
}
