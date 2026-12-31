/* SPDX-License-Identifier: MIT */
/* O_TMPFILE publication and RENAME_EXCHANGE across guest boots. */
#include "raw-call.h"

enum { MKDIRAT = 34, UNLINKAT = 35, LINKAT = 37, FTRUNCATE = 46, FALLOCATE = 47,
       OPENAT = 56, CLOSE = 57,
       WRITE = 64, PREAD = 67, PWRITE = 68, FSTAT = 80, FSYNC = 82,
       RENAMEAT2 = 276, AT_FDCWD = -100, AT_EMPTY_PATH = 0x1000,
       EXCHANGE = 2, NOREPLACE = 1, ENOENT = 2, EINVAL = 22, EROFS = 30,
       AT_SYMLINK_FOLLOW = 0x400,
       DIRECTORY = 040000, TMPFILE = 020000000 | DIRECTORY,
       EXCL = 0200 };
static const char target[] = "/mnt/pub-target";
static const char stage[] = "/mnt/pub-stage";
static const char forbidden[] = "/mnt/pub-forbidden";
static const char removed[] = "/mnt/pub-removed";
static const char left[] = "/mnt/pub-left";
static const char right[] = "/mnt/pub-right";
static const char parent_a[] = "/mnt/pub-a";
static const char parent_b[] = "/mnt/pub-b";
static const char dir_slot[] = "/mnt/pub-a/dir";
static const char file_slot[] = "/mnt/pub-b/file";
static const char child_a[] = "/mnt/pub-a/dir/child";
static const char child_b[] = "/mnt/pub-b/file/child";
static unsigned char buf[64];

static long fail(int code) {
    char msg[] = "publish-fail-000\n";
    msg[13] = (char)('0' + code / 100 % 10);
    msg[14] = (char)('0' + code / 10 % 10);
    msg[15] = (char)('0' + code % 10);
    call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(x, n) do { if (!(x)) return fail(n); } while (0)
static long open_at(long dir, const char *path, long flags) {
    return call(OPENAT, dir, (long)path, flags, 0644, 0, 0);
}
static long open_file(const char *path, long flags) { return open_at(AT_FDCWD, path, flags); }
static long close_file(long fd) { return call(CLOSE, fd, 0, 0, 0, 0, 0); }
static long sync_file(long fd) { return call(FSYNC, fd, 0, 0, 0, 0, 0); }
static long link_empty(long fd, const char *path) {
    return call(LINKAT, fd, (long)"", AT_FDCWD, (long)path, AT_EMPTY_PATH, 0);
}
static long rename_paths(const char *a, const char *b, long flags) {
    return call(RENAMEAT2, AT_FDCWD, (long)a, AT_FDCWD, (long)b, flags, 0);
}
static int put(long fd, const char *data, usize n) {
    usize done = 0;
    while (done < n) {
        long v = call(PWRITE, fd, (long)(data + done), n - done, done, 0, 0);
        if (v <= 0 || (usize)v > n - done) return 0;
        done += (usize)v;
    }
    return 1;
}
static unsigned long le(const unsigned char *p, usize n) {
    unsigned long v = 0;
    for (usize i = 0; i < n; ++i) v |= (unsigned long)p[i] << (i * 8);
    return v;
}
static int meta(long fd, unsigned long *ino, unsigned long *links, unsigned long *size) {
    unsigned char st[128];
    if (call(FSTAT, fd, (long)st, 0, 0, 0, 0) != 0) return 0;
    *ino = le(st + 8, 8); *links = le(st + 20, 4); *size = le(st + 48, 8);
    return 1;
}
static int contents(long fd, const char *expected, usize n) {
    unsigned long ino, links, size;
    if (n > sizeof(buf) || !meta(fd, &ino, &links, &size) || size != n) return 0;
    usize done = 0;
    while (done < n) {
        long got = call(PREAD, fd, (long)(buf + done), n - done, done, 0, 0);
        if (got <= 0 || (usize)got > n - done) return 0;
        done += (usize)got;
    }
    for (usize i = 0; i < n; ++i) if (buf[i] != (unsigned char)expected[i]) return 0;
    return 1;
}
static int named(const char *path, const char *data, usize n) {
    long fd = open_file(path, 0);
    if (fd < 0) return 0;
    unsigned long ino, links, size;
    int ok = contents(fd, data, n) && meta(fd, &ino, &links, &size) && links == 1;
    return close_file(fd) == 0 && ok;
}
static int no_entry(const char *path) { return open_file(path, 0) == -ENOENT; }
static int create_file(const char *path, const char *data, usize n) {
    long fd = open_file(path, 0302);
    if (fd < 0) return 0;
    int ok = put(fd, data, n) && sync_file(fd) == 0;
    return close_file(fd) == 0 && ok;
}
static int inode_is(long fd, unsigned long expected, unsigned long nlinks) {
    unsigned long ino, links, size;
    return meta(fd, &ino, &links, &size) && ino == expected && links == nlinks;
}
/* Verify the directory's '..' resolves to its current parent after exchange. */
static int directory_parent(const char *directory, const char *parent) {
    long dir = open_file(directory, DIRECTORY), expected = open_file(parent, DIRECTORY);
    if (dir < 0 || expected < 0) return 0;
    long dotdot = open_at(dir, "..", DIRECTORY);
    unsigned long a, b, links, size;
    int ok = dotdot >= 0 && meta(expected, &a, &links, &size) && meta(dotdot, &b, &links, &size) && a == b;
    if (dotdot >= 0) ok = close_file(dotdot) == 0 && ok;
    return close_file(dir) == 0 && close_file(expected) == 0 && ok;
}
static int state(int phase) {
    int swapped = phase == 1;
    const char *published = phase == 0 ? "old" : phase == 1 ? "keruba" : "linux";
    usize len = phase == 0 ? 3 : phase == 1 ? 6 : 5;
    return named(target, published, len) &&
           named(left, swapped ? "right" : "left", swapped ? 5 : 4) &&
           named(right, swapped ? "left" : "right", swapped ? 4 : 5) &&
           named(swapped ? dir_slot : file_slot, "file", 4) &&
           named(swapped ? child_b : child_a, "child", 5) &&
           directory_parent(swapped ? file_slot : dir_slot, swapped ? parent_b : parent_a) &&
           no_entry(stage) && no_entry(forbidden) && no_entry(removed);
}

/* Keep the replaced descriptor open, and check both inode identities. */
static long publish(const char *old_data, usize old_len, const char *new_data, usize new_len) {
    unsigned long old_ino, new_ino, links, size;
    long old = open_file(target, 0);
    CHECK(old >= 0 && contents(old, old_data, old_len) && meta(old, &old_ino, &links, &size) && links == 1, 20);
    long tmp = open_file("/mnt", TMPFILE | 2);
    CHECK(tmp >= 0 && meta(tmp, &new_ino, &links, &size) && links == 0 && new_ino != old_ino, 21);
    CHECK(put(tmp, new_data, new_len) && sync_file(tmp) == 0 && contents(tmp, new_data, new_len), 22);
    CHECK(link_empty(tmp, stage) == 0 && inode_is(tmp, new_ino, 1), 23);
    long staged = open_file(stage, 0);
    CHECK(staged >= 0 && inode_is(staged, new_ino, 1) && close_file(staged) == 0, 24);
    CHECK(rename_paths(stage, target, 0) == 0, 25);
    CHECK(inode_is(old, old_ino, 0) && contents(old, old_data, old_len), 26);
    long current = open_file(target, 0);
    CHECK(current >= 0 && inode_is(current, new_ino, 1) && contents(current, new_data, new_len), 27);
    CHECK(close_file(current) == 0 && close_file(old) == 0 && close_file(tmp) == 0, 28);
    return 0;
}
/* Also exercise the alternate publication path through procfs. */
static long publish_proc(void) {
    long fd = open_file("/mnt", TMPFILE | 2);
    CHECK(fd >= 0 && fd < 1000 && put(fd, "proc", 4), 60);
    char path[] = "/proc/self/fd/000";
    usize i = sizeof(path) - 4;
    if (fd >= 100) path[i++] = (char)('0' + fd / 100);
    if (fd >= 10) path[i++] = (char)('0' + fd / 10 % 10);
    path[i++] = (char)('0' + fd % 10);
    path[i] = 0;
    CHECK(call(LINKAT, AT_FDCWD, (long)path, AT_FDCWD, (long)stage, AT_SYMLINK_FOLLOW, 0) == 0, 61);
    CHECK(named(stage, "proc", 4), 62);
    CHECK(call(UNLINKAT, AT_FDCWD, (long)stage, 0, 0, 0, 0) == 0, 63);
    CHECK(link_empty(fd, forbidden) == -ENOENT && close_file(fd) == 0, 64);
    return 0;
}
static long negative_links(void) {
    long fd = open_file("/mnt", TMPFILE | EXCL | 2);
    CHECK(fd >= 0, 30);
    CHECK(put(fd, "no", 2) && sync_file(fd) == 0, 31);
    CHECK(link_empty(fd, forbidden) == -ENOENT && no_entry(forbidden), 32);
    CHECK(close_file(fd) == 0, 33);
    fd = open_file(removed, 0302);
    CHECK(fd >= 0 && put(fd, "gone", 4) && sync_file(fd) == 0, 34);
    CHECK(call(UNLINKAT, AT_FDCWD, (long)removed, 0, 0, 0, 0) == 0, 35);
    CHECK(contents(fd, "gone", 4) && link_empty(fd, forbidden) == -ENOENT, 36);
    CHECK(sync_file(fd) == 0 && call(FALLOCATE, fd, 1, 4096, 4096, 0, 0) == 0, 38);
    CHECK(contents(fd, "gone", 4) && call(FTRUNCATE, fd, 64L << 20, 0, 0, 0, 0) == 0, 39);
    unsigned long ino, links, size;
    CHECK(meta(fd, &ino, &links, &size) && size == (64UL << 20) && links == 0, 51);
    CHECK(call(PREAD, fd, (long)buf, 1, (64L << 20) - 1, 0, 0) == 1 && buf[0] == 0, 52);
    CHECK(no_entry(removed) && no_entry(forbidden) && close_file(fd) == 0, 37);
    return 0;
}
static long exchange_all(int phase) {
    unsigned long a, b, links, size;
    long l = open_file(left, 0), r = open_file(right, 0);
    CHECK(l >= 0 && r >= 0 && meta(l, &a, &links, &size) && meta(r, &b, &links, &size) && a != b, 40);
    CHECK(rename_paths(left, right, EXCHANGE | NOREPLACE) == -EINVAL, 53);
    CHECK(rename_paths(left, stage, EXCHANGE) == -ENOENT, 54);
    CHECK(rename_paths(left, right, EXCHANGE) == 0, 41);
    CHECK(inode_is(l, a, 1) && inode_is(r, b, 1) &&
          contents(l, phase == 1 ? "left" : "right", phase == 1 ? 4 : 5) &&
          contents(r, phase == 1 ? "right" : "left", phase == 1 ? 5 : 4), 42);
    long new_l = open_file(left, 0), new_r = open_file(right, 0);
    CHECK(new_l >= 0 && new_r >= 0 && inode_is(new_l, b, 1) && inode_is(new_r, a, 1), 43);
    CHECK(close_file(l) == 0 && close_file(r) == 0 && close_file(new_l) == 0 && close_file(new_r) == 0, 44);
    const char *old_dir = phase == 1 ? dir_slot : file_slot;
    const char *old_file = phase == 1 ? file_slot : dir_slot;
    long dir = open_file(old_dir, DIRECTORY), file = open_file(old_file, 0);
    CHECK(dir >= 0 && file >= 0 && meta(dir, &a, &links, &size) && meta(file, &b, &links, &size), 45);
    CHECK(rename_paths(dir_slot, file_slot, EXCHANGE) == 0, 46);
    new_l = open_file(old_file, DIRECTORY); new_r = open_file(old_dir, 0);
    CHECK(new_l >= 0 && new_r >= 0 && inode_is(new_l, a, 2) && inode_is(new_r, b, 1), 47);
    CHECK(inode_is(dir, a, 2) && inode_is(file, b, 1) && contents(file, "file", 4), 48);
    CHECK(close_file(dir) == 0 && close_file(file) == 0 && close_file(new_l) == 0 && close_file(new_r) == 0, 49);
    return 0;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && argv[1][1] == 0 && argv[1][0] >= '0' && argv[1][0] <= '3', 1);
    int phase = argv[1][0] - '0';
    if (phase == 0) {
        CHECK(create_file(target, "old", 3) && create_file(left, "left", 4) && create_file(right, "right", 5), 2);
        CHECK(call(MKDIRAT, AT_FDCWD, (long)parent_a, 0755, 0, 0, 0) == 0, 3);
        CHECK(call(MKDIRAT, AT_FDCWD, (long)parent_b, 0755, 0, 0, 0) == 0, 4);
        CHECK(call(MKDIRAT, AT_FDCWD, (long)dir_slot, 0755, 0, 0, 0) == 0, 5);
        CHECK(create_file(child_a, "child", 5) && create_file(file_slot, "file", 4) && state(0), 6);
    } else if (phase == 1 || phase == 2) {
        CHECK(state(phase == 1 ? 0 : 1), 7);
        CHECK(publish(phase == 1 ? "old" : "keruba", phase == 1 ? 3 : 6,
                      phase == 1 ? "keruba" : "linux", phase == 1 ? 6 : 5) == 0, 8);
        CHECK(publish_proc() == 0 && negative_links() == 0 && exchange_all(phase) == 0 && state(phase), 9);
    } else {
        CHECK(state(2), 10);
        CHECK(open_file("/mnt", TMPFILE | 2) == -EROFS, 11);
        CHECK(rename_paths(left, right, EXCHANGE) == -EROFS, 12);
        CHECK(state(2), 13);
    }
    if (phase != 3) {
        long root = open_file("/mnt", DIRECTORY), a = open_file(parent_a, DIRECTORY), b = open_file(parent_b, DIRECTORY);
        CHECK(root >= 0 && a >= 0 && b >= 0, 14);
        CHECK(sync_file(a) == 0 && sync_file(b) == 0 && sync_file(root) == 0, 15);
        CHECK(close_file(a) == 0 && close_file(b) == 0 && close_file(root) == 0, 16);
    }
    static const char ok[] = "publish-ok\n";
    CHECK(call(WRITE, 1, (long)ok, sizeof(ok) - 1, 0, 0, 0) == (long)(sizeof(ok) - 1), 17);
    return 0;
}
