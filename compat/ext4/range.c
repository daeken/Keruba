/* SPDX-License-Identifier: MIT */
/* Sparse ext4 interoperability probe; all transfer sizes are bounded. */
#include "raw-call.h"

enum { DUP = 23, UNLINKAT = 35, LINKAT = 37, FTRUNCATE = 46, OPENAT = 56, CLOSE = 57, LSEEK = 62,
       WRITE = 64, PREAD = 67, PWRITE = 68, SENDFILE = 71, FSTAT = 80, FSYNC = 82,
       MUNMAP = 215, MMAP = 222,
       AT_FDCWD = -100, ENOENT = 2, ENXIO = 6, SEEK_DATA = 3, SEEK_HOLE = 4,
       BLOCK = 4096, D32 = 32 * 1024 * 1024, D64 = 64 * 1024 * 1024,
       GROWN = D64 + 2 * BLOCK + 7, FINAL = GROWN + 3 };
static const char primary[] = "/mnt/range-main";
static const char hard[] = "/mnt/range-link";
static const char second[] = "/mnt/range-second";
static const char unlinked[] = "/mnt/range-unlinked";
static unsigned char buf[128];

static long fail(int stage) {
    char msg[] = "range-fail-000\n";
    msg[11] = (char)('0' + stage / 100 % 10);
    msg[12] = (char)('0' + stage / 10 % 10);
    msg[13] = (char)('0' + stage % 10);
    call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(x, n) do { if (!(x)) return fail(n); } while (0)
static long open_file(const char *p, long flags) { return call(OPENAT, AT_FDCWD, (long)p, flags, 0644, 0, 0); }
static long close_file(long fd) { return call(CLOSE, fd, 0, 0, 0, 0, 0); }
static long seek(long fd, long pos, long how) { return call(LSEEK, fd, pos, how, 0, 0, 0); }
static long sync_file(long fd) { return call(FSYNC, fd, 0, 0, 0, 0, 0); }
static int transfer(long nr, long fd, void *data, usize n, long pos) {
    usize done = 0;
    while (done < n) {
        long ret = call(nr, fd, (long)((unsigned char *)data + done), (long)(n - done), pos + (long)done, 0, 0);
        if (ret <= 0 || (usize)ret > n - done) return 0;
        done += (usize)ret;
    }
    return 1;
}
static int put(long fd, const void *data, usize n, long pos) { return transfer(PWRITE, fd, (void *)data, n, pos); }
static int at(long fd, const void *data, usize n, long pos) {
    const unsigned char *expected = data;
    if (n > sizeof(buf) || !transfer(PREAD, fd, buf, n, pos)) return 0;
    for (usize i = 0; i < n; ++i) if (buf[i] != expected[i]) return 0;
    return 1;
}
static int zeros(long fd, long pos, usize n) {
    if (n > sizeof(buf) || !transfer(PREAD, fd, buf, n, pos)) return 0;
    for (usize i = 0; i < n; ++i) if (buf[i]) return 0;
    return 1;
}
static unsigned long le(const unsigned char *p, usize n) {
    unsigned long v = 0;
    for (usize i = 0; i < n; ++i) v |= (unsigned long)p[i] << (8 * i);
    return v;
}
static int metadata(long fd, unsigned long *ino, unsigned long *links, unsigned long *size) {
    unsigned char st[128];
    if (call(FSTAT, fd, (long)st, 0, 0, 0, 0) != 0) return 0;
    *ino = le(st + 8, 8); *links = le(st + 20, 4); *size = le(st + 48, 8);
    /* st_blocks counts 512-byte sectors; allow allocation policy variation. */
    unsigned long sectors = le(st + 64, 8);
    return sectors > 0 && sectors <= 128;
}
static int verify_main(long fd, int stage) {
    unsigned long ino, links, size;
    if (!metadata(fd, &ino, &links, &size) || links != (stage ? 2UL : 1UL) ||
        size != (stage ? FINAL : GROWN)) return 0;
    if (!at(fd, "start", 5, 64) || !zeros(fd, 20000000, 48) ||
        !zeros(fd, D64 - 16, 14)) return 0;
    if (stage == 0) {
        if (!at(fd, "mnopqr", 6, D64 - 2) || !zeros(fd, D64 + 4, 32)) return 0;
    } else {
        if (!at(fd, "ABC", 3, D64 - 2) || !zeros(fd, D64 + 1, 32) ||
            !zeros(fd, GROWN - 32, 32) || !at(fd, "end", 3, GROWN)) return 0;
    }
    if (stage >= 2 ? !at(fd, "linux", 5, 1000) : !zeros(fd, 1000, 5)) return 0;
    return call(PREAD, fd, (long)buf, 1, (long)size, 0, 0) == 0;
}
static int verify_second(long fd, int stage) {
    unsigned long ino, links, size;
    if (!metadata(fd, &ino, &links, &size) || links != 1 || size != D32 + 127) return 0;
    return zeros(fd, 1, 32) && zeros(fd, D32 + 100, 23) &&
           at(fd, stage >= 2 ? "K3L!" : "K32!", 4, D32 + 123) &&
           call(PREAD, fd, (long)buf, 1, D32 + 127, 0, 0) == 0;
}
static int private_map(long fd, int first) {
    long addr = call(MMAP, 0, 3 * BLOCK, 3, 2, fd, D64 - BLOCK);
    if (addr < 0) return 0;
    volatile unsigned char *mem = (volatile unsigned char *)addr;
    int ok = mem[0] == 0 && mem[BLOCK - 2] == (first ? 'm' : 'A') &&
             mem[BLOCK] == (first ? 'o' : 'C') && mem[2 * BLOCK + 44] == 0;
    mem[BLOCK] = 'Z';
    ok = ok && mem[BLOCK] == 'Z' && at(fd, first ? "o" : "C", 1, D64);
    return call(MUNMAP, addr, 3 * BLOCK, 0, 0, 0, 0) == 0 && ok;
}
static int copy_range(long fd) {
    long target = open_file("/mnt/from-range", 0302);
    long pos = D64 - 2;
    if (target < 0) return 0;
    long before = seek(fd, 0, 1);
    long count = call(SENDFILE, target, fd, (long)&pos, 6, 0, 0);
    int ok = count == 6 && pos == D64 + 4 && seek(fd, 0, 1) == before &&
             at(target, "mnopqr", 6, 0);
    return close_file(target) == 0 && ok;
}
static int same_link(long fd) {
    unsigned long ino, links, size, ino2, links2, size2;
    long other = open_file(hard, 0);
    if (other < 0) return 0;
    int ok = metadata(fd, &ino, &links, &size) && metadata(other, &ino2, &links2, &size2) &&
             ino == ino2 && links == 2 && links2 == 2 && size == size2;
    return close_file(other) == 0 && ok;
}

static long unlinked_lifetime(void) {
    unsigned long ino, links, size;
    long fd = open_file(unlinked, 0302);
    CHECK(fd >= 0 && put(fd, "sparse", 6, D32 + 17), 41);
    long alias = call(DUP, fd, 0, 0, 0, 0, 0);
    CHECK(alias >= 0 && call(UNLINKAT, AT_FDCWD, (long)unlinked, 0, 0, 0, 0) == 0, 42);
    CHECK(sync_file(fd) == 0 && open_file(unlinked, 0) == -ENOENT, 43);
    CHECK(metadata(alias, &ino, &links, &size) && links == 0 && size == D32 + 23, 44);
    CHECK(zeros(alias, 10000000, 32) && at(alias, "sparse", 6, D32 + 17), 45);
    CHECK(put(alias, "-tail", 5, D32 + 23) && close_file(fd) == 0, 46);
    CHECK(sync_file(alias) == 0 && metadata(alias, &ino, &links, &size) &&
          links == 0 && size == D32 + 28, 47);
    CHECK(at(alias, "sparse-tail", 11, D32 + 17) && zeros(alias, D32, 17), 48);
    CHECK(open_file(unlinked, 0) == -ENOENT && close_file(alias) == 0, 49);
    return 0;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && argv[1][1] == 0 && argv[1][0] >= '0' && argv[1][0] <= '3', 1);
    int phase = argv[1][0] - '0';
    long fd = open_file(primary, phase == 0 ? 0302 : phase == 3 ? 0 : 2);
    CHECK(fd >= 0, 2);
    if (phase == 0) {
        CHECK(put(fd, "start", 5, 64) && put(fd, "mnopqr", 6, D64 - 2), 3);
        CHECK(call(FTRUNCATE, fd, GROWN, 0, 0, 0, 0) == 0, 4);
        CHECK(sync_file(fd) == 0 && verify_main(fd, 0), 5);
    } else {
        CHECK(verify_main(fd, phase == 1 ? 0 : phase == 2 ? 1 : 2), 6);
        CHECK(private_map(fd, phase == 1), 39);
        if (phase == 1) {
            CHECK(unlinked_lifetime() == 0, 50);
            CHECK(copy_range(fd), 40);
            CHECK(seek(fd, 5000, SEEK_HOLE) == 5000, 7);
            CHECK(seek(fd, 5000, SEEK_DATA) == D64 - BLOCK, 8);
            CHECK(seek(fd, D64 - 4, SEEK_HOLE) == D64 + BLOCK, 9);
            CHECK(seek(fd, D64 + BLOCK, SEEK_DATA) == -ENXIO, 10);
            CHECK(put(fd, "ABCDEF", 6, D64 - 2), 11);
            CHECK(at(fd, "ABCDEF", 6, D64 - 2) && zeros(fd, D64 - 4, 2) && zeros(fd, D64 + 4, 2), 12);
            CHECK(call(FTRUNCATE, fd, D64 + 1, 0, 0, 0, 0) == 0, 13);
            CHECK(call(FTRUNCATE, fd, GROWN, 0, 0, 0, 0) == 0, 14);
            CHECK(at(fd, "ABC", 3, D64 - 2) && zeros(fd, D64 + 1, 32), 15);
            CHECK(sync_file(fd) == 0 && seek(fd, D64 + BLOCK, SEEK_DATA) == -ENXIO, 16);
            CHECK(seek(fd, D64 + 2 * BLOCK, SEEK_HOLE) == D64 + 2 * BLOCK, 17);
            long append = open_file(primary, 02001); /* O_APPEND | O_WRONLY */
            CHECK(append >= 0, 18);
            CHECK(call(WRITE, append, (long)"end", 3, 0, 0, 0) == 3, 19);
            CHECK(sync_file(append) == 0 && close_file(append) == 0, 20);
            CHECK(call(LINKAT, AT_FDCWD, (long)primary, AT_FDCWD, (long)hard, 0, 0) == 0, 21);
            CHECK(verify_main(fd, 1) && same_link(fd), 22);
            CHECK(seek(fd, D64 + BLOCK, SEEK_DATA) == D64 + 2 * BLOCK, 23);
            long second_fd = open_file(second, 0302);
            CHECK(second_fd >= 0 && put(second_fd, "K32!", 4, D32 + 123), 24);
            CHECK(sync_file(second_fd) == 0 && verify_second(second_fd, 1), 25);
            CHECK(seek(second_fd, 1, SEEK_HOLE) == 1 && seek(second_fd, 1, SEEK_DATA) == D32, 26);
            CHECK(close_file(second_fd) == 0, 27);
        } else {
            CHECK(open_file(unlinked, 0) == -ENOENT, 51);
            CHECK(same_link(fd), 28);
            long second_fd = open_file(second, phase == 3 ? 0 : 2);
            CHECK(second_fd >= 0 && verify_second(second_fd, phase == 2 ? 1 : 2), 29);
            if (phase == 2) {
                CHECK(put(fd, "linux", 5, 1000) && put(second_fd, "L", 1, D32 + 125), 30);
                CHECK(sync_file(fd) == 0 && sync_file(second_fd) == 0, 31);
                CHECK(verify_main(fd, 2) && verify_second(second_fd, 2), 32);
            } else {
                CHECK(seek(fd, D64 + BLOCK, SEEK_DATA) == D64 + 2 * BLOCK, 33);
                CHECK(seek(second_fd, 1, SEEK_DATA) == D32, 34);
            }
            CHECK(close_file(second_fd) == 0, 35);
        }
    }
    CHECK(close_file(fd) == 0, 36);
    if (phase != 3) {
        long root = open_file("/mnt", 0);
        CHECK(root >= 0 && sync_file(root) == 0 && close_file(root) == 0, 37);
    }
    static const char ok[] = "range-ok\n";
    CHECK(call(WRITE, 1, (long)ok, sizeof(ok) - 1, 0, 0, 0) == (long)(sizeof(ok) - 1), 38);
    return 0;
}
