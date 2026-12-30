/* SPDX-License-Identifier: MIT */
/* AArch64 Linux ABI probe for synchronous ext4 capacity accounting. */
#include "raw-call.h"

enum {
    FSTATFS = 44, FTRUNCATE = 46, OPENAT = 56, CLOSE = 57, LSEEK = 62,
    WRITE = 64, PREAD = 67, PWRITE = 68, FSYNC = 82, AT_FDCWD = -100,
    ENOSPC = 28, O_RDWR = 2, O_CREAT = 0100, O_EXCL = 0200, O_APPEND = 02000,
    SEEK_CUR = 1, SEEK_END = 2, BLOCK = 4096, CHUNK = 4 * BLOCK,
    RECLAIM = 2 * BLOCK, MAX_FREE_BLOCKS = 3 * 1024,
    FILL = 0x41, FIRST = 0x92, REUSE = 0x37, FAILED = 0xe3,
};

static const char filler_path[] = "/mnt/cap-fill";
static const char victim_path[] = "/mnt/cap-victim";
static const char record_path[] = "/mnt/cap-record";

struct counts {
    usize initial_free;
    usize free_inodes;
    usize filled;
    usize accepted;
    usize kept;
    usize reused;
};

static long fail(int stage) {
    char message[] = "capacity-fail-000\n";
    message[14] = (char)('0' + stage / 100 % 10);
    message[15] = (char)('0' + stage / 10 % 10);
    message[16] = (char)('0' + stage % 10);
    call(WRITE, 1, (long)message, sizeof(message) - 1, 0, 0, 0);
    return 1;
}
#define CHECK(expr, stage) do { if (!(expr)) return fail(stage); } while (0)

static long open_file(const char *path, long flags) {
    return call(OPENAT, AT_FDCWD, (long)path, flags, 0600, 0, 0);
}

static long seek(long fd, long kind) {
    return call(LSEEK, fd, 0, kind, 0, 0, 0);
}

static long read_at(long fd, void *buffer, usize count, usize offset) {
    return call(PREAD, fd, (long)buffer, (long)count, (long)offset, 0, 0);
}

static long write_bytes(long fd, const void *buffer, usize count) {
    return call(WRITE, fd, (long)buffer, (long)count, 0, 0, 0);
}

static int sync_file(long fd) {
    return call(FSYNC, fd, 0, 0, 0, 0, 0) == 0;
}

static int close_file(long fd) {
    return call(CLOSE, fd, 0, 0, 0, 0, 0) == 0;
}

static int space(long fd, usize *free, usize *free_inodes) {
    /* AArch64 LP64 statfs begins with 64-bit words. */
    usize stat[15];
    if (call(FSTATFS, fd, (long)stat, 0, 0, 0, 0) != 0 ||
        stat[0] != 0xef53 || stat[1] != BLOCK || stat[9] != BLOCK ||
        stat[3] > stat[2] || stat[4] > stat[3] || stat[6] >= stat[5])
        return 0;
    *free = stat[3];
    *free_inodes = stat[6];
    return 1;
}

static int space_is(long fd, usize expected, usize expected_inodes) {
    usize free, free_inodes;
    return space(fd, &free, &free_inodes) && free == expected && free_inodes == expected_inodes;
}

static unsigned char pattern(usize offset, unsigned tag) {
    /* Mix the in-block position and both bytes of the logical block index. */
    usize block = offset / BLOCK;
    usize word = (offset & 1) ? block >> 8 : block;
    return (unsigned char)(tag ^ offset ^ (offset >> 8) ^ word);
}

static void fill(unsigned char *buffer, usize count, usize offset, unsigned tag) {
    for (usize i = 0; i < count; ++i)
        buffer[i] = pattern(offset + i, tag);
}

static int bytes_match(long fd, usize offset, usize count, unsigned tag) {
    unsigned char buffer[CHUNK];
    while (count != 0) {
        usize chunk = count < sizeof(buffer) ? count : sizeof(buffer);
        if (read_at(fd, buffer, chunk, offset) != (long)chunk)
            return 0;
        for (usize i = 0; i < chunk; ++i)
            if (buffer[i] != pattern(offset + i, tag))
                return 0;
        offset += chunk;
        count -= chunk;
    }
    return 1;
}

static int exact_eof(long fd, usize size) {
    unsigned char untouched = 0x7a;
    return seek(fd, SEEK_END) == (long)size &&
           read_at(fd, &untouched, 1, size) == 0 && untouched == 0x7a;
}

static long fill_disk(struct counts *head) {
    long root = open_file("/mnt", 0);
    long filler = open_file(filler_path, O_RDWR | O_CREAT | O_EXCL | O_APPEND);
    long victim = open_file(victim_path, O_RDWR | O_CREAT | O_EXCL | O_APPEND);
    long record = open_file(record_path, O_RDWR | O_CREAT | O_EXCL);
    CHECK(root >= 0 && filler >= 0 && victim >= 0 && record >= 0, 101);

    /* Reserve the result record before data fills the remaining blocks. */
    unsigned char buffer[CHUNK];
    fill(buffer, BLOCK, 0, FILL);
    CHECK(write_bytes(record, buffer, BLOCK) == BLOCK && sync_file(root), 102);
    CHECK(space(root, &head->initial_free, &head->free_inodes), 103);
    CHECK(head->initial_free >= 4 && head->initial_free <= MAX_FREE_BLOCKS, 104);

    usize target = (head->initial_free - 1) * BLOCK;
    head->filled = 0;
    while (head->filled < target) {
        usize remaining = target - head->filled;
        usize chunk = remaining < sizeof(buffer) ? remaining : sizeof(buffer);
        fill(buffer, chunk, head->filled, FILL);
        long written = write_bytes(filler, buffer, chunk);
        CHECK(written == (long)chunk, 105);
        head->filled += (usize)written;
    }
    CHECK(exact_eof(filler, head->filled), 106);
    CHECK(space_is(root, 1, head->free_inodes) && sync_file(filler), 107);
    CHECK(space_is(root, 1, head->free_inodes), 108);

    /* The 8 KiB request fits the syscall staging buffer, with one block free. */
    fill(buffer, 2 * BLOCK, 0, FIRST);
    long accepted = write_bytes(victim, buffer, 2 * BLOCK);
    CHECK(accepted == BLOCK, 109);
    head->accepted = (usize)accepted;
    CHECK(seek(victim, SEEK_CUR) == accepted && space_is(root, 0, head->free_inodes), 110);
    fill(buffer, BLOCK, head->accepted, FAILED);
    CHECK(write_bytes(victim, buffer, BLOCK) == -ENOSPC, 111);
    CHECK(seek(victim, SEEK_CUR) == accepted && exact_eof(victim, head->accepted), 112);
    CHECK(bytes_match(victim, 0, head->accepted, FIRST), 113);
    CHECK(space_is(root, 0, head->free_inodes) && sync_file(victim), 114);
    CHECK(space_is(root, 0, head->free_inodes), 115);

    head->kept = head->filled - RECLAIM;
    CHECK(call(FTRUNCATE, filler, (long)head->kept, 0, 0, 0, 0) == 0, 116);
    CHECK(exact_eof(filler, head->kept) && space_is(root, RECLAIM / BLOCK, head->free_inodes), 117);
    CHECK(sync_file(filler) && space_is(root, RECLAIM / BLOCK, head->free_inodes), 118);
    fill(buffer, RECLAIM, head->accepted, REUSE);
    long reused = write_bytes(victim, buffer, RECLAIM);
    CHECK(reused == RECLAIM, 119);
    head->reused = (usize)reused;
    CHECK(exact_eof(victim, head->accepted + head->reused), 120);
    CHECK(bytes_match(victim, 0, head->accepted, FIRST) &&
          bytes_match(victim, head->accepted, head->reused, REUSE), 121);
    CHECK(space_is(root, 0, head->free_inodes) && sync_file(victim), 122);
    CHECK(call(PWRITE, record, (long)head, sizeof(*head), 0, 0, 0) == (long)sizeof(*head), 123);
    CHECK(sync_file(record) && sync_file(root) && space_is(root, 0, head->free_inodes), 124);
    CHECK(close_file(record) && close_file(victim) && close_file(filler) && close_file(root), 125);
    return 0;
}

static long verify_disk(struct counts *head) {
    long root = open_file("/mnt", 0);
    long filler = open_file(filler_path, 0);
    long victim = open_file(victim_path, 0);
    long record = open_file(record_path, 0);
    CHECK(root >= 0 && filler >= 0 && victim >= 0 && record >= 0, 201);
    CHECK(exact_eof(record, BLOCK) && read_at(record, head, sizeof(*head), 0) == (long)sizeof(*head), 202);
    CHECK(head->initial_free >= 4 && head->initial_free <= MAX_FREE_BLOCKS, 203);
    CHECK(head->filled == (head->initial_free - 1) * BLOCK && head->kept == head->filled - RECLAIM &&
          head->accepted == BLOCK && head->reused == RECLAIM, 204);
    CHECK(exact_eof(filler, head->kept) && exact_eof(victim, head->accepted + head->reused), 205);
    CHECK(bytes_match(filler, 0, head->kept, FILL), 206);
    CHECK(bytes_match(victim, 0, head->accepted, FIRST) &&
          bytes_match(victim, head->accepted, head->reused, REUSE), 207);
    CHECK(space_is(root, 0, head->free_inodes), 208);
    CHECK(close_file(record) && close_file(victim) && close_file(filler) && close_file(root), 209);
    return 0;
}

static char *decimal(char *out, usize value) {
    char reverse[20];
    usize n = 0;
    do {
        reverse[n++] = (char)('0' + value % 10);
        value /= 10;
    } while (value != 0);
    while (n != 0)
        *out++ = reverse[--n];
    return out;
}

long guest_main(long argc, char **argv) {
    CHECK(argc == 2 && (argv[1][0] == '0' || argv[1][0] == '1') && argv[1][1] == 0, 1);
    struct counts head;
    long result = argv[1][0] == '0' ? fill_disk(&head) : verify_disk(&head);
    if (result != 0)
        return result;
    static const char label[] = "capacity-bytes";
    char line[112];
    char *end = line;
    for (usize i = 0; i < sizeof(label) - 1; ++i)
        *end++ = label[i];
    const usize fields[] = {head.filled, head.accepted, head.kept, head.reused};
    for (usize i = 0; i < sizeof(fields) / sizeof(fields[0]); ++i) {
        *end++ = ' ';
        end = decimal(end, fields[i]);
    }
    *end++ = '\n';
    CHECK(write_bytes(1, line, (usize)(end - line)) == end - line, 2);
    static const char ok[] = "capacity-ok\n";
    CHECK(write_bytes(1, ok, sizeof(ok) - 1) == (long)(sizeof(ok) - 1), 3);
    return 0;
}
