/* SPDX-License-Identifier: MIT */
/* Disk-backed Linux ABI probe: shared offsets, truncation and open lifetimes. */
#include "raw-call.h"

enum {
    DUP = 23, UNLINKAT = 35, RENAMEAT = 38, FSTATFS = 44, FTRUNCATE = 46,
    OPENAT = 56, CLOSE = 57, LSEEK = 62, READ = 63, WRITE = 64,
    PREAD = 67, PWRITE = 68, FSTAT = 80, FSYNC = 82,
    AT_FDCWD = -100, ENOENT = 2, EBADF = 9,
    BLOCK = 4096, TOTAL = 3 * BLOCK, SHORT = BLOCK + 5,
};

static const char data_path[] = "/mnt/fileio-data";
static const char k_life[] = "/mnt/fileio-k-life";
static const char k_target[] = "/mnt/fileio-k-target";
static const char k_temp[] = "/mnt/fileio-k-temp";
static const char l_life[] = "/mnt/fileio-l-life";
static const char l_target[] = "/mnt/fileio-l-target";
static const char l_temp[] = "/mnt/fileio-l-temp";
static const unsigned char patch[] = {0xde, 0xad, 0x00, 0xbe, 0xef, 0x42};
static const unsigned char linux_patch[] = {'L', 'I', 'N', 'U', 'X'};
static const char initial_life[] = "old-open";
static const char appended_life[] = "-tail";
static const char new_life[] = "live-new\n";
static const char old_target[] = "old-target\n";
static const char new_target[] = "rename-new\n";
static unsigned char buffer[TOTAL];

static long fail(int stage) {
    char msg[] = "fileio-fail-000\n";
    msg[12] = (char)('0' + stage / 100 % 10);
    msg[13] = (char)('0' + stage / 10 % 10);
    msg[14] = (char)('0' + stage % 10);
    call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(expr, stage) do { if (!(expr)) return fail(stage); } while (0)

static long open_file(const char *path, long flags, long mode) {
    return call(OPENAT, AT_FDCWD, (long)path, flags, mode, 0, 0);
}
static long close_file(long fd) { return call(CLOSE, fd, 0, 0, 0, 0, 0); }
static long seek(long fd, long offset, long whence) { return call(LSEEK, fd, offset, whence, 0, 0, 0); }
static long read_at(long fd, void *out, usize n, long offset) {
    return call(PREAD, fd, (long)out, (long)n, offset, 0, 0);
}
static long write_at(long fd, const void *data, usize n, long offset) {
    return call(PWRITE, fd, (long)data, (long)n, offset, 0, 0);
}
static long write_file(long fd, const void *data, usize n) {
    return call(WRITE, fd, (long)data, (long)n, 0, 0, 0);
}
static long sync_file(long fd) { return call(FSYNC, fd, 0, 0, 0, 0, 0); }
static int read_exact_at(long fd, unsigned char *out, usize n, long offset) {
    usize done = 0;
    while (done < n) {
        long got = read_at(fd, out + done, n - done, offset + (long)done);
        if (got <= 0 || (usize)got > n - done) return 0;
        done += (usize)got;
    }
    return 1;
}
static int write_all(long fd, const void *data, usize n) {
    const unsigned char *bytes = data;
    usize done = 0;
    while (done < n) {
        long wrote = write_file(fd, bytes + done, n - done);
        if (wrote <= 0 || (usize)wrote > n - done) return 0;
        done += (usize)wrote;
    }
    return 1;
}
static int write_all_at(long fd, const void *data, usize n, long offset) {
    const unsigned char *bytes = data;
    usize done = 0;
    while (done < n) {
        long wrote = write_at(fd, bytes + done, n - done, offset + (long)done);
        if (wrote <= 0 || (usize)wrote > n - done) return 0;
        done += (usize)wrote;
    }
    return 1;
}
static int same(const unsigned char *a, const void *value, usize n) {
    const unsigned char *b = value;
    for (usize i = 0; i < n; ++i)
        if (a[i] != b[i]) return 0;
    return 1;
}
static unsigned long le_value(const unsigned char *bytes, usize n) {
    unsigned long value = 0;
    for (usize i = 0; i < n; ++i) value |= (unsigned long)bytes[i] << (i * 8);
    return value;
}
static int metadata(long fd, unsigned long *ino, unsigned long *links, unsigned long *size) {
    unsigned char stat[128];
    if (call(FSTAT, fd, (long)stat, 0, 0, 0, 0) != 0) return 0;
    *ino = le_value(stat + 8, 8);
    *links = le_value(stat + 20, 4);
    *size = le_value(stat + 48, 8);
    return 1;
}
static unsigned char pattern(usize pos) { return (unsigned char)((pos * 7 + 3) & 255); }
static unsigned char expected(usize pos, int phase) {
    if (phase >= 2 && pos >= 10 && pos < 10 + sizeof(linux_patch)) return linux_patch[pos - 10];
    if (phase >= 1 && pos >= SHORT) return 0;
    if (phase >= 1 && pos >= BLOCK - 2 && pos < BLOCK - 2 + sizeof(patch))
        return patch[pos - (BLOCK - 2)];
    return pattern(pos);
}
static int data_is(long fd, int phase) {
    unsigned long ino, links, size;
    if (!metadata(fd, &ino, &links, &size) || size != TOTAL || links != 1) return 0;
    if (!read_exact_at(fd, buffer, TOTAL, 0)) return 0;
    for (usize i = 0; i < TOTAL; ++i)
        if (buffer[i] != expected(i, phase)) return 0;
    return read_at(fd, buffer, 1, TOTAL) == 0;
}
static int named_is(const char *path, const void *value, usize n) {
    long fd = open_file(path, 0, 0);
    unsigned long ino, links, size;
    if (fd < 0) return 0;
    int ok = metadata(fd, &ino, &links, &size) && size == n && links == 1 &&
             read_exact_at(fd, buffer, n, 0) && same(buffer, value, n);
    return close_file(fd) == 0 && ok;
}
static long shared_offsets(long fd, int phase) {
    long other = call(DUP, fd, 0, 0, 0, 0, 0);
    CHECK(other >= 0, 100 + phase);
    CHECK(seek(fd, 17, 0) == 17, 110 + phase);
    CHECK(call(READ, fd, (long)buffer, 3, 0, 0, 0) == 3, 120 + phase);
    for (usize i = 0; i < 3; ++i) CHECK(buffer[i] == expected(17 + i, phase), 130 + phase);
    CHECK(seek(other, 0, 1) == 20, 140 + phase);
    CHECK(call(READ, other, (long)buffer, 2, 0, 0, 0) == 2, 150 + phase);
    CHECK(buffer[0] == expected(20, phase) && buffer[1] == expected(21, phase), 160 + phase);
    CHECK(seek(fd, 0, 1) == 22, 170 + phase);
    CHECK(read_at(other, buffer, 4, BLOCK - 3) == 4, 180 + phase);
    for (usize i = 0; i < 4; ++i) CHECK(buffer[i] == expected(BLOCK - 3 + i, phase), 190 + phase);
    CHECK(seek(fd, 0, 1) == 22, 200 + phase);
    CHECK(close_file(other) == 0, 210 + phase);
    return 0;
}

static int space(long fd, usize *blocks, usize *inodes) {
    usize st[15];
    if (call(FSTATFS, fd, (long)st, 0, 0, 0, 0) != 0 || st[0] != 0xef53 || st[1] != BLOCK)
        return 0;
    *blocks = st[3];
    *inodes = st[6];
    return 1;
}

static long lifetimes(const char *life, const char *target, const char *temp, int phase) {
    unsigned long old_ino, old_links, size, new_ino, new_links, new_size;
    long old = open_file(life, 0302, 0600); /* O_CREAT|O_EXCL|O_RDWR */
    CHECK(old >= 0, 300 + phase);
    CHECK(write_all(old, initial_life, sizeof(initial_life) - 1), 310 + phase);
    usize baseline, slots, available, free_slots;
    CHECK(sync_file(old) == 0 && space(old, &baseline, &slots), 315 + phase);
    long alias = call(DUP, old, 0, 0, 0, 0, 0);
    CHECK(alias >= 0 && seek(alias, 0, 0) == 0, 320 + phase);
    CHECK(call(UNLINKAT, AT_FDCWD, (long)life, 0, 0, 0, 0) == 0, 330 + phase);
    CHECK(metadata(old, &old_ino, &old_links, &size) && old_links == 0, 340 + phase);
    CHECK(open_file(life, 0, 0) == -ENOENT, 350 + phase);
    CHECK(call(READ, alias, (long)buffer, sizeof(initial_life) - 1, 0, 0, 0) == (long)(sizeof(initial_life) - 1), 360 + phase);
    CHECK(same(buffer, initial_life, sizeof(initial_life) - 1), 370 + phase);
    CHECK(seek(old, 0, 1) == (long)(sizeof(initial_life) - 1), 380 + phase);
    CHECK(write_all(old, appended_life, sizeof(appended_life) - 1), 390 + phase);
    CHECK(sync_file(old) == 0, 400 + phase);
    CHECK(space(alias, &available, &free_slots) && available == baseline &&
          free_slots == slots, 405 + phase);
    long replacement = open_file(life, 0302, 0600);
    CHECK(replacement >= 0, 410 + phase);
    CHECK(metadata(replacement, &new_ino, &new_links, &new_size) && new_ino != old_ino && new_links == 1, 420 + phase);
    CHECK(write_all(replacement, new_life, sizeof(new_life) - 1), 430 + phase);
    CHECK(sync_file(replacement) == 0 && close_file(old) == 0, 440 + phase);
    CHECK(read_exact_at(alias, buffer, sizeof(initial_life) - 1, 0), 450 + phase);
    CHECK(same(buffer, initial_life, sizeof(initial_life) - 1), 460 + phase);
    CHECK(read_exact_at(alias, buffer, sizeof(appended_life) - 1, sizeof(initial_life) - 1), 470 + phase);
    CHECK(same(buffer, appended_life, sizeof(appended_life) - 1), 480 + phase);
    CHECK(space(replacement, &available, &free_slots) && available + 1 == baseline &&
          free_slots + 1 == slots, 485 + phase);
    CHECK(close_file(alias) == 0, 490 + phase);
    CHECK(space(replacement, &available, &free_slots) && available == baseline &&
          free_slots == slots, 495 + phase);
    CHECK(call(READ, alias, (long)buffer, 1, 0, 0, 0) == -EBADF, 500 + phase);
    CHECK(close_file(replacement) == 0 && named_is(life, new_life, sizeof(new_life) - 1), 510 + phase);

    old = open_file(target, 0302, 0600);
    long incoming = open_file(temp, 0302, 0600);
    CHECK(old >= 0 && incoming >= 0, 520 + phase);
    CHECK(write_all(old, old_target, sizeof(old_target) - 1), 530 + phase);
    CHECK(write_all(incoming, new_target, sizeof(new_target) - 1), 540 + phase);
    CHECK(sync_file(incoming) == 0, 550 + phase);
    CHECK(call(RENAMEAT, AT_FDCWD, (long)temp, AT_FDCWD, (long)target, 0, 0) == 0, 560 + phase);
    CHECK(metadata(old, &old_ino, &old_links, &size) && old_links == 0, 570 + phase);
    CHECK(metadata(incoming, &new_ino, &new_links, &new_size) && new_ino != old_ino && new_links == 1, 580 + phase);
    CHECK(read_exact_at(old, buffer, sizeof(old_target) - 1, 0), 590 + phase);
    CHECK(same(buffer, old_target, sizeof(old_target) - 1), 600 + phase);
    CHECK(write_all(old, "!", 1) && sync_file(old) == 0, 610 + phase);
    CHECK(read_exact_at(incoming, buffer, sizeof(new_target) - 1, 0), 620 + phase);
    CHECK(same(buffer, new_target, sizeof(new_target) - 1), 630 + phase);
    CHECK(close_file(old) == 0 && close_file(incoming) == 0, 640 + phase);
    CHECK(open_file(temp, 0, 0) == -ENOENT && named_is(target, new_target, sizeof(new_target) - 1), 650 + phase);
    return 0;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && argv[1][1] == 0 && argv[1][0] >= '0' && argv[1][0] <= '3', 1);
    int phase = argv[1][0] - '0';
    long fd = open_file(data_path, phase == 0 ? 0302 : phase == 3 ? 0 : 2, 0644);
    CHECK(fd >= 0, 2);
    if (phase == 0) {
        for (usize i = 0; i < TOTAL; ++i) buffer[i] = pattern(i);
        CHECK(write_all(fd, buffer, TOTAL), 3);
        CHECK(sync_file(fd) == 0 && data_is(fd, 0), 4);
    } else {
        CHECK(data_is(fd, phase == 1 ? 0 : phase == 2 ? 1 : 2), 5);
        CHECK(shared_offsets(fd, phase == 1 ? 0 : phase == 2 ? 1 : 2) == 0, 6);
        if (phase == 1) {
            CHECK(write_all_at(fd, patch, sizeof(patch), BLOCK - 2), 7);
            CHECK(seek(fd, 0, 1) == 22, 8);
            CHECK(call(FTRUNCATE, fd, SHORT, 0, 0, 0, 0) == 0, 9);
            CHECK(call(FTRUNCATE, fd, TOTAL, 0, 0, 0, 0) == 0, 10);
            CHECK(seek(fd, 0, 1) == 22, 11);
            CHECK(sync_file(fd) == 0 && data_is(fd, 1), 12);
            CHECK(lifetimes(k_life, k_target, k_temp, phase) == 0, 13);
        } else {
            CHECK(named_is(k_life, new_life, sizeof(new_life) - 1), 14);
            CHECK(named_is(k_target, new_target, sizeof(new_target) - 1), 15);
            if (phase == 2) {
                CHECK(write_all_at(fd, linux_patch, sizeof(linux_patch), 10), 16);
                CHECK(seek(fd, 0, 1) == 22, 17);
                CHECK(sync_file(fd) == 0 && data_is(fd, 2), 18);
                CHECK(lifetimes(l_life, l_target, l_temp, phase) == 0, 19);
            } else {
                CHECK(named_is(l_life, new_life, sizeof(new_life) - 1), 20);
                CHECK(named_is(l_target, new_target, sizeof(new_target) - 1), 21);
            }
        }
    }
    CHECK(close_file(fd) == 0, 22);
    if (phase != 3) {
        long root = open_file("/mnt", 0, 0);
        CHECK(root >= 0 && sync_file(root) == 0 && close_file(root) == 0, 23);
    }
    static const char ok[] = "fileio-ok\n";
    CHECK(write_file(1, ok, sizeof(ok) - 1) == (long)(sizeof(ok) - 1), 24);
    return 0;
}
