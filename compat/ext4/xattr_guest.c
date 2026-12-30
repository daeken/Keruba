/* SPDX-License-Identifier: MIT */
/* AArch64 Linux ABI probe for small, inline user extended attributes. */
#include "raw-call.h"

enum {
    SETXATTR = 5, LSETXATTR = 6, FSETXATTR = 7,
    GETXATTR = 8, LGETXATTR = 9, FGETXATTR = 10,
    LISTXATTR = 11, LLISTXATTR = 12, FLISTXATTR = 13,
    REMOVEXATTR = 14, LREMOVEXATTR = 15, FREMOVEXATTR = 16,
    MKDIRAT = 34, LINKAT = 37, FCHMOD = 52, OPENAT = 56, CLOSE = 57,
    WRITE = 64, FSYNC = 82, AT_FDCWD = -100,
    EEXIST = 17, EBADF = 9, ERANGE = 34, EROFS = 30, ENODATA = 61,
    XATTR_CREATE = 1, XATTR_REPLACE = 2,
};

static const char file[] = "/mnt/xf";
static const char link[] = "/mnt/xh";
static const char dir[] = "/mnt/xd";
static const char one[] = "user.one";
static const char two[] = "user.two";
static const char missing[] = "user.missing";
static const unsigned char initial_file[] = {0x00, 0x01, 0xff, 0x7f, 0x41};
static const unsigned char initial_dir[] = {0x44, 0x00, 0x81};
static const unsigned char middle_file[] = {0x9a, 0x00, 0x42};
static const unsigned char middle_dir[] = {0x64, 0x65, 0x66, 0xff};
static const unsigned char final_file[] = {0x43, 0x00, 0x52, 0x7f};
static const unsigned char final_two[] = {0x80};
static const unsigned char final_dir[] = {0x61, 0x00, 0x62, 0x63};
static const unsigned char empty[] = {0};

static long fail(int stage) {
    char msg[] = "xattr-fail-000\n";
    msg[11] = (char)('0' + stage / 100 % 10);
    msg[12] = (char)('0' + stage / 10 % 10);
    msg[13] = (char)('0' + stage % 10);
    call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(expr, stage) do { if (!(expr)) return fail(stage); } while (0)

static long open_file(const char *path, long flags, long mode) {
    return call(OPENAT, AT_FDCWD, (long)path, flags, mode, 0, 0);
}
static long set(long nr, long target, const char *name, const unsigned char *value,
                usize len, long flags) {
    return call(nr, target, (long)name, (long)value, (long)len, flags, 0);
}
static long get(long nr, long target, const char *name, void *value, usize len) {
    return call(nr, target, (long)name, (long)value, (long)len, 0, 0);
}
static long list(long nr, long target, void *value, usize len) {
    return call(nr, target, (long)value, (long)len, 0, 0, 0);
}
static long remove_attr(long nr, long target, const char *name) {
    return call(nr, target, (long)name, 0, 0, 0, 0);
}
static int equal_bytes(const unsigned char *a, const unsigned char *b, usize n) {
    for (usize i = 0; i < n; ++i)
        if (a[i] != b[i]) return 0;
    return 1;
}
static int value_is(long nr, long target, const char *name, const unsigned char *expected, usize n) {
    unsigned char buffer[32];
    if (n > sizeof(buffer) || get(nr, target, name, 0, 0) != (long)n) return 0;
    if (n > 1 && get(nr, target, name, buffer, n - 1) != -ERANGE) return 0;
    if (get(nr, target, name, buffer, sizeof(buffer)) != (long)n) return 0;
    return equal_bytes(buffer, expected, n);
}
static int name_is(const char *a, usize n, const char *b) {
    usize i = 0;
    while (i < n && b[i] && a[i] == b[i]) ++i;
    return i == n && b[i] == 0;
}
static int names_are(long nr, long target, int both) {
    char buffer[32];
    long expected = both ? 18 : 9;
    if (list(nr, target, 0, 0) != expected) return 0;
    if (list(nr, target, buffer, (usize)expected - 1) != -ERANGE) return 0;
    if (list(nr, target, buffer, sizeof(buffer)) != expected) return 0;
    int seen_one = 0, seen_two = 0;
    for (long pos = 0; pos < expected;) {
        long end = pos;
        while (end < expected && buffer[end]) ++end;
        if (end == expected) return 0;
        if (name_is(buffer + pos, (usize)(end - pos), one)) ++seen_one;
        else if (name_is(buffer + pos, (usize)(end - pos), two)) ++seen_two;
        else return 0;
        pos = end + 1;
    }
    return seen_one == 1 && seen_two == both;
}

static long verify(long fd, long hardfd, long dirfd, const unsigned char *fv, usize fn,
                   const unsigned char *dv, usize dn, const unsigned char *tv, usize tn,
                   int both, int phase) {
    CHECK(value_is(GETXATTR, (long)file, one, fv, fn), 100 + phase);
    CHECK(value_is(LGETXATTR, (long)link, one, fv, fn), 110 + phase);
    CHECK(value_is(FGETXATTR, fd, one, fv, fn), 120 + phase);
    CHECK(value_is(FGETXATTR, hardfd, one, fv, fn), 130 + phase);
    CHECK(value_is(GETXATTR, (long)dir, one, dv, dn), 140 + phase);
    CHECK(value_is(FGETXATTR, dirfd, one, dv, dn), 150 + phase);
    CHECK(names_are(LISTXATTR, (long)file, both), 160 + phase);
    CHECK(names_are(FLISTXATTR, hardfd, both), 170 + phase);
    CHECK(names_are(LLISTXATTR, (long)dir, both), 180 + phase);
    CHECK(names_are(FLISTXATTR, dirfd, both), 190 + phase);
    if (both) {
        CHECK(value_is(FGETXATTR, fd, two, tv, tn), 200 + phase);
        CHECK(value_is(GETXATTR, (long)link, two, tv, tn), 210 + phase);
        CHECK(value_is(LGETXATTR, (long)dir, two, empty, 0), 220 + phase);
    } else {
        CHECK(get(GETXATTR, (long)file, two, 0, 0) == -ENODATA, 230 + phase);
        CHECK(get(FGETXATTR, dirfd, two, 0, 0) == -ENODATA, 240 + phase);
    }
    return 0;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && argv[1][1] == 0 && argv[1][0] >= '0' && argv[1][0] <= '3', 1);
    int phase = argv[1][0] - '0';
    long fd;
    if (phase == 0) {
        CHECK(call(MKDIRAT, AT_FDCWD, (long)dir, 0750, 0, 0, 0) == 0, 2);
        fd = open_file(file, 0302, 0640); /* O_CREAT|O_EXCL|O_RDWR */
        CHECK(fd >= 0, 3);
        static const char data[] = "xattr-data\n";
        CHECK(call(WRITE, fd, (long)data, sizeof(data) - 1, 0, 0, 0) == (long)(sizeof(data) - 1), 4);
        CHECK(call(LINKAT, AT_FDCWD, (long)file, AT_FDCWD, (long)link, 0, 0) == 0, 5);
    } else {
        fd = open_file(file, phase == 3 ? 0 : 2, 0);
        CHECK(fd >= 0, 6);
    }
    long hardfd = open_file(link, 0, 0);
    long dirfd = open_file(dir, 0, 0);
    long rootfd = open_file("/mnt", 0, 0);
    CHECK(hardfd >= 0 && dirfd >= 0 && rootfd >= 0, 7);
    CHECK(get(FGETXATTR, 999, one, 0, 0) == -EBADF, 8);
    CHECK(list(FLISTXATTR, 999, 0, 0) == -EBADF, 9);
    CHECK(set(FSETXATTR, 999, one, empty, 0, 0) == -EBADF, 10);
    CHECK(remove_attr(FREMOVEXATTR, 999, one) == -EBADF, 11);

    if (phase == 0) {
        CHECK(set(SETXATTR, (long)file, one, initial_file, sizeof(initial_file), XATTR_CREATE) == 0, 12);
        CHECK(set(FSETXATTR, fd, two, empty, 0, XATTR_CREATE) == 0, 13);
        CHECK(set(LSETXATTR, (long)dir, one, initial_dir, sizeof(initial_dir), XATTR_CREATE) == 0, 14);
        CHECK(set(FSETXATTR, dirfd, two, empty, 0, XATTR_CREATE) == 0, 15);
        CHECK(set(SETXATTR, (long)link, one, empty, 0, XATTR_CREATE) == -EEXIST, 16);
        CHECK(set(FSETXATTR, fd, missing, empty, 0, XATTR_REPLACE) == -ENODATA, 17);
        CHECK(remove_attr(REMOVEXATTR, (long)file, missing) == -ENODATA, 18);
        CHECK(call(FCHMOD, fd, 0640, 0, 0, 0, 0) == 0, 19);
        CHECK(call(FCHMOD, dirfd, 0750, 0, 0, 0, 0) == 0, 20);
        CHECK(verify(fd, hardfd, dirfd, initial_file, sizeof(initial_file), initial_dir,
                     sizeof(initial_dir), empty, 0, 1, phase) == 0, 21);
    } else if (phase == 1) {
        CHECK(verify(fd, hardfd, dirfd, initial_file, sizeof(initial_file), initial_dir,
                     sizeof(initial_dir), empty, 0, 1, phase) == 0, 22);
        CHECK(set(FSETXATTR, fd, one, middle_file, sizeof(middle_file), XATTR_REPLACE) == 0, 23);
        CHECK(remove_attr(REMOVEXATTR, (long)link, two) == 0, 24);
        CHECK(set(SETXATTR, (long)dir, one, middle_dir, sizeof(middle_dir), XATTR_REPLACE) == 0, 25);
        CHECK(remove_attr(LREMOVEXATTR, (long)dir, two) == 0, 26);
        CHECK(call(FCHMOD, fd, 0600, 0, 0, 0, 0) == 0, 27);
        CHECK(call(FCHMOD, dirfd, 0700, 0, 0, 0, 0) == 0, 28);
        CHECK(verify(fd, hardfd, dirfd, middle_file, sizeof(middle_file), middle_dir,
                     sizeof(middle_dir), empty, 0, 0, phase) == 0, 29);
    } else if (phase == 2) {
        CHECK(verify(fd, hardfd, dirfd, middle_file, sizeof(middle_file), middle_dir,
                     sizeof(middle_dir), empty, 0, 0, phase) == 0, 30);
        CHECK(remove_attr(FREMOVEXATTR, fd, one) == 0, 31);
        CHECK(get(GETXATTR, (long)link, one, 0, 0) == -ENODATA, 32);
        CHECK(remove_attr(LREMOVEXATTR, (long)dir, one) == 0, 33);
        CHECK(get(FGETXATTR, dirfd, one, 0, 0) == -ENODATA, 34);
        CHECK(set(FSETXATTR, fd, one, final_file, sizeof(final_file), XATTR_CREATE) == 0, 35);
        CHECK(set(SETXATTR, (long)file, two, final_two, sizeof(final_two), XATTR_CREATE) == 0, 36);
        CHECK(set(LSETXATTR, (long)dir, one, final_dir, sizeof(final_dir), XATTR_CREATE) == 0, 37);
        CHECK(set(FSETXATTR, dirfd, two, empty, 0, XATTR_CREATE) == 0, 38);
        CHECK(call(FCHMOD, fd, 0644, 0, 0, 0, 0) == 0, 39);
        CHECK(call(FCHMOD, dirfd, 0755, 0, 0, 0, 0) == 0, 40);
        CHECK(verify(fd, hardfd, dirfd, final_file, sizeof(final_file), final_dir,
                     sizeof(final_dir), final_two, sizeof(final_two), 1, phase) == 0, 41);
    } else {
        CHECK(verify(fd, hardfd, dirfd, final_file, sizeof(final_file), final_dir,
                     sizeof(final_dir), final_two, sizeof(final_two), 1, phase) == 0, 42);
        CHECK(set(FSETXATTR, fd, one, empty, 0, 0) == -EROFS, 43);
        CHECK(remove_attr(FREMOVEXATTR, fd, one) == -EROFS, 44);
        CHECK(set(SETXATTR, (long)dir, one, empty, 0, 0) == -EROFS, 45);
        CHECK(remove_attr(REMOVEXATTR, (long)dir, one) == -EROFS, 46);
    }
    if (phase != 3) {
        CHECK(call(FSYNC, fd, 0, 0, 0, 0, 0) == 0, 47);
        CHECK(call(FSYNC, dirfd, 0, 0, 0, 0, 0) == 0, 48);
        CHECK(call(FSYNC, rootfd, 0, 0, 0, 0, 0) == 0, 49);
    }
    CHECK(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0, 50);
    CHECK(call(CLOSE, hardfd, 0, 0, 0, 0, 0) == 0, 51);
    CHECK(call(CLOSE, dirfd, 0, 0, 0, 0, 0) == 0, 52);
    CHECK(call(CLOSE, rootfd, 0, 0, 0, 0, 0) == 0, 53);
    static const char ok[] = "xattr-ok\n";
    CHECK(call(WRITE, 1, (long)ok, sizeof(ok) - 1, 0, 0, 0) == (long)(sizeof(ok) - 1), 54);
    return 0;
}
