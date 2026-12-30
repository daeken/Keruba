/* SPDX-License-Identifier: MIT */
#include "raw-call.h"

static unsigned groups[4];
static char name[16];
static int same(const char *a, const char *b) {
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
long guest_main(long argc, char **argv) {
    if (argc == 3) {
        if (!same(argv[0], "/via") || !same(argv[1], "/dev/fd/3") || !same(argv[2], "s"))
            return 18;
        if (call(167, 16, (long)name, 0, 0, 0, 0) != 0 || !same(name, "alias"))
            return 19;
        return 0;
    }
    if (argc != 2)
        return 10;
    long fd = call(25, 3, 1, 0, 0, 0, 0); /* fcntl(F_GETFD) */
    if (argv[1][0] == 'c') {
        if (fd != -9)
            return 11;
    } else if (argv[1][0] == 'o') {
        if (fd != 0)
            return 12;
    } else
        return 13;
    if (call(158, 4, (long)groups, 0, 0, 0, 0) != 2 || groups[0] != 7 || groups[1] != 42)
        return 14;
    if (call(167, 16, (long)name, 0, 0, 0, 0) != 0 || !same(name, "renamed"))
        return 15;
    /* argv[0], comm and AT_EXECFN have three different sources. */
    if (!same(argv[0], "helper") || argv[2] || argv[3])
        return 16;
    const usize *aux = (const usize *)&argv[4]; /* argc 2, empty envp */
    while (aux[0] && aux[0] != 31)
        aux += 2;
    if (aux[0] != 31 || !same((const char *)aux[1], "/dev/fd/3"))
        return 17;
    return 0;
}
