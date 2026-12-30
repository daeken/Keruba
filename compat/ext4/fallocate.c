/* SPDX-License-Identifier: MIT */
/* Cross-guest ext4 preallocation, punch, zero, and reclamation probe. */
#include "raw-call.h"

enum { FTRUNCATE = 46, FALLOCATE = 47, OPENAT = 56, CLOSE = 57, WRITE = 64,
       PREAD = 67, PWRITE = 68, FSTAT = 80, FSYNC = 82, AT_FDCWD = -100,
       KEEP_SIZE = 1, PUNCH_HOLE = 2, ZERO_RANGE = 16, B = 4096,
       BASE = 6 * B, FINAL = 8 * B + 200 };
static const char reserve_path[] = "/mnt/fallocate-reserve";
static const char data_path[] = "/mnt/fallocate-data";
static const char trim_path[] = "/mnt/fallocate-trim";
static unsigned char buffer[18 * B];

static long fail(int code) {
    char msg[] = "fallocate-fail-000\n";
    msg[15] = (char)('0' + code / 100 % 10);
    msg[16] = (char)('0' + code / 10 % 10);
    msg[17] = (char)('0' + code % 10);
    call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(x, n) do { if (!(x)) return fail(n); } while (0)
static long open_file(const char *path, long flags) { return call(OPENAT, AT_FDCWD, (long)path, flags, 0644, 0, 0); }
static long close_file(long fd) { return call(CLOSE, fd, 0, 0, 0, 0, 0); }
static long sync_file(long fd) { return call(FSYNC, fd, 0, 0, 0, 0, 0); }
static long allocate(long fd, long flags, long pos, long n) { return call(FALLOCATE, fd, flags, pos, n, 0, 0); }
static int transfer(long nr, long fd, void *data, usize n, long pos) {
    usize done = 0;
    while (done < n) {
        long amount = call(nr, fd, (long)((unsigned char *)data + done), n - done, pos + (long)done, 0, 0);
        if (amount <= 0 || (usize)amount > n - done) return 0;
        done += (usize)amount;
    }
    return 1;
}
static int put(long fd, const void *data, usize n, long pos) { return transfer(PWRITE, fd, (void *)data, n, pos); }
static unsigned long le(const unsigned char *p, usize n) {
    unsigned long v = 0;
    for (usize i = 0; i < n; ++i) v |= (unsigned long)p[i] << (i * 8);
    return v;
}
static int meta(long fd, unsigned long *size, unsigned long *sectors) {
    unsigned char st[128];
    if (call(FSTAT, fd, (long)st, 0, 0, 0, 0)) return 0;
    *size = le(st + 48, 8);
    *sectors = le(st + 64, 8); /* 512-byte sectors */
    return 1;
}
static unsigned char pattern(usize i) { return (unsigned char)((i * 29 + 37) & 255); }
static int verify_data(long fd, int stage) {
    unsigned long size, sectors;
    usize n = stage ? FINAL : BASE;
    if (!meta(fd, &size, &sectors) || size != n || sectors == 0 || sectors > 256 ||
        !transfer(PREAD, fd, buffer, n, 0)) return 0;
    for (usize i = 0; i < n; ++i) {
        unsigned char expected = i < BASE ? pattern(i) : 0;
        if (stage && ((i >= 512 && i < 3 * B + 512) ||
                      (i >= 4 * B + 512 && i < 5 * B + 512))) expected = 0;
        if (stage >= 2 && i == 6 * B + 100) expected = 'L';
        if (buffer[i] != expected) return 0;
    }
    return call(PREAD, fd, (long)buffer, 1, n, 0, 0) == 0;
}
static int verify_reserve(long fd, int stage) {
    unsigned long size, sectors;
    usize n = stage == 0 ? 5 : stage == 1 ? 18 * B : 3 * B;
    if (!meta(fd, &size, &sectors) || size != n || sectors == 0 || sectors > 256) return 0;
    if (stage == 0 && sectors < 32) return 0;
    if (stage == 1 && sectors < 80) return 0;
    if (stage == 2 && sectors < 56) return 0;
    if (!transfer(PREAD, fd, buffer, n, 0)) return 0;
    for (usize i = 0; i < n; ++i) {
        unsigned char expected = i < 5 ? (unsigned char)"linux"[i] : 0;
        if (stage && i == B + 4) expected = 'K';
        if (stage == 1 && i == 8 * B + 5) expected = 'Q';
        if (stage >= 2 && i == B + 5) expected = 'L';
        if (buffer[i] != expected) return 0;
    }
    return call(PREAD, fd, (long)buffer, 1, n, 0, 0) == 0;
}
static int verify_trim(long fd) {
    unsigned long size, sectors;
    if (!meta(fd, &size, &sectors) || size != B || sectors > 8 ||
        !transfer(PREAD, fd, buffer, B, 0)) return 0;
    for (usize i = 0; i < B; ++i) if (buffer[i]) return 0;
    return call(PREAD, fd, (long)buffer, 1, B, 0, 0) == 0;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && argv[1][1] == 0 && argv[1][0] >= '0' && argv[1][0] <= '3', 1);
    int phase = argv[1][0] - '0';
    long flags = phase == 0 ? 0302 : phase == 3 ? 0 : 2;
    long reserve = open_file(reserve_path, flags), data = open_file(data_path, flags);
    CHECK(reserve >= 0 && data >= 0, 2);
    unsigned long size, before, after;
    if (phase == 0) {
        CHECK(put(reserve, "linux", 5, 0), 3);
        CHECK(allocate(reserve, KEEP_SIZE, 8 * B, 4 * B) == 0, 4);
        for (usize i = 0; i < BASE; ++i) buffer[i] = pattern(i);
        CHECK(put(data, buffer, BASE, 0), 5);
        CHECK(sync_file(reserve) == 0 && sync_file(data) == 0, 6);
        CHECK(verify_reserve(reserve, 0) && verify_data(data, 0), 7);
    } else if (phase == 1) {
        CHECK(verify_reserve(reserve, 0) && verify_data(data, 0), 8);
        CHECK(meta(reserve, &size, &before) && before >= 32, 9);
        CHECK(put(reserve, "Q", 1, 8 * B + 5) && put(reserve, "K", 1, B + 4), 10);
        CHECK(sync_file(reserve) == 0 && meta(reserve, &size, &after), 11);
        CHECK(size == 8 * B + 6 && after >= before, 12);
        before = after;
        CHECK(allocate(reserve, 0, 16 * B, 2 * B) == 0 && sync_file(reserve) == 0, 13);
        CHECK(meta(reserve, &size, &after) && size == 18 * B && after >= before + 16, 14);
        before = after;
        CHECK(allocate(reserve, KEEP_SIZE, 20 * B, 4 * B) == 0 && sync_file(reserve) == 0, 15);
        CHECK(meta(reserve, &size, &after) && size == 18 * B && after >= before + 32, 16);
        CHECK(meta(data, &size, &before), 17);
        CHECK(allocate(data, PUNCH_HOLE | KEEP_SIZE, 512, 3 * B) == 0 && sync_file(data) == 0, 18);
        CHECK(meta(data, &size, &after) && size == BASE && before >= after + 8, 19);
        CHECK(allocate(data, ZERO_RANGE | KEEP_SIZE, 4 * B + 512, B) == 0, 20);
        CHECK(meta(data, &size, &after) && size == BASE, 21);
        CHECK(allocate(data, ZERO_RANGE, 7 * B + 100, B + 100) == 0, 22);
        CHECK(sync_file(data) == 0 && verify_reserve(reserve, 1) && verify_data(data, 1), 23);
        long trim = open_file(trim_path, 0302);
        CHECK(trim >= 0 && put(trim, "T", 1, 3 * B), 35);
        CHECK(allocate(trim, KEEP_SIZE, 8 * B, 4 * B) == 0 && sync_file(trim) == 0, 36);
        CHECK(meta(trim, &size, &before) && size == 3 * B + 1 && before >= 32, 37);
        CHECK(call(FTRUNCATE, trim, B, 0, 0, 0, 0) == 0 && sync_file(trim) == 0, 38);
        CHECK(meta(trim, &size, &after) && before >= after + 32 && verify_trim(trim), 39);
        CHECK(close_file(trim) == 0, 40);
    } else {
        CHECK(verify_reserve(reserve, phase == 2 ? 1 : 2) && verify_data(data, phase == 2 ? 1 : 2), 24);
        long trim = open_file(trim_path, 0);
        CHECK(trim >= 0 && verify_trim(trim) && close_file(trim) == 0, 41);
        if (phase == 2) {
            CHECK(meta(reserve, &size, &before), 25);
            CHECK(put(reserve, "L", 1, B + 5) && sync_file(reserve) == 0, 26);
            CHECK(meta(reserve, &size, &after) && size == 18 * B && after >= before, 27);
            CHECK(call(FTRUNCATE, reserve, 3 * B, 0, 0, 0, 0) == 0 && sync_file(reserve) == 0, 28);
            CHECK(meta(reserve, &size, &after) && size == 3 * B && before >= after + 32, 29);
            /* Reuse a leaf that Linux can retain after shrink. Verify that a
               multi-extent reservation past EOF survives the next boot. */
            for (int i = 0; i < 5; ++i)
                CHECK(allocate(reserve, KEEP_SIZE, (5 + 2*i) * B, B) == 0, 42);
            CHECK(sync_file(reserve) == 0, 43);
            CHECK(put(data, "L", 1, 6 * B + 100) && sync_file(data) == 0, 30);
            CHECK(verify_reserve(reserve, 2) && verify_data(data, 2), 31);
        }
    }
    CHECK(close_file(reserve) == 0 && close_file(data) == 0, 32);
    if (phase != 3) {
        long root = open_file("/mnt", 0);
        CHECK(root >= 0 && sync_file(root) == 0 && close_file(root) == 0, 33);
    }
    static const char ok[] = "fallocate-ok\n";
    CHECK(call(WRITE, 1, (long)ok, sizeof(ok) - 1, 0, 0, 0) == (long)(sizeof(ok) - 1), 34);
    return 0;
}
