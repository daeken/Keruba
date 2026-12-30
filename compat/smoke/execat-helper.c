/* SPDX-License-Identifier: MIT */
#include "raw-call.h"

static unsigned groups[4];
static char name[16];
static const char *const replay[] = {"helper", "again", 0};
static const char *const refused[] = {"helper", "unexpected", 0};
static const char *const empty_env[] = {0};
static int same(const char *a, const char *b) {
    while (*a && *a == *b) {
        ++a;
        ++b;
    }
    return *a == *b;
}
static int executable_is(const char *expected) {
    char link[64], magic[4];
    long length = call(78, -100, (long)"/proc/self/exe", (long)link, sizeof(link), 0, 0);
    int n = 0;
    while (expected[n])
        ++n;
    if (length != n)
        return 0;
    for (int i = 0; i < n; ++i)
        if (link[i] != expected[i])
            return 0;
    long file = call(56, -100, (long)"/proc/self/exe", 0, 0, 0, 0);
    if (file < 0)
        return 0;
    long count = call(63, file, (long)magic, sizeof(magic), 0, 0, 0);
    long closed = call(57, file, 0, 0, 0, 0, 0);
    return count == 4 && closed == 0 && magic[0] == 0x7f && magic[1] == 'E' &&
           magic[2] == 'L' && magic[3] == 'F';
}
long guest_main(long argc, char **argv) {
    if (argc == 3) {
        if (!same(argv[0], "/via") || !same(argv[1], "/dev/fd/3") || !same(argv[2], "s"))
            return 18;
        if (call(167, 16, (long)name, 0, 0, 0, 0) != 0 || !same(name, "alias"))
            return 19;
        if (!executable_is("/alias"))
            return 20;
        /* The live executable follows a rename, while comm stays fixed. */
        if (call(38, -100, (long)"/alias", -100, (long)"/moved", 0, 0) != 0 ||
            !executable_is("/moved") ||
            call(167, 16, (long)name, 0, 0, 0, 0) != 0 || !same(name, "alias") ||
            call(38, -100, (long)"/moved", -100, (long)"/alias", 0, 0) != 0)
            return 22;
        return 0;
    }
    if (argc != 2)
        return 10;
    if (same(argv[1], "again"))
        return executable_is("/renamed (deleted)") ? 0 : 23;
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
    if (!executable_is("/renamed (deleted)"))
        return 21;
    /* argv[0], comm and AT_EXECFN have three different sources. */
    if (!same(argv[0], "helper") || argv[2] || argv[3])
        return 16;
    const usize *aux = (const usize *)&argv[4]; /* argc 2, empty envp */
    while (aux[0] && aux[0] != 31)
        aux += 2;
    if (aux[0] != 31 || !same((const char *)aux[1], "/dev/fd/3"))
        return 17;
    /* Both sources still designate the same deleted executable. The
     * closed case has only the running image's own reference. */
    const char *path = fd == -9 ? "/proc/self/exe" : "/proc/self/fd/3";
    if (call(281, -100, (long)path, (long)refused, (long)empty_env, 0x100, 0) != -40)
        return 24; /* AT_SYMLINK_NOFOLLOW */
    call(221, (long)path, (long)replay, (long)empty_env, 0, 0, 0);
    return 25;
}
