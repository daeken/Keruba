// SPDX-License-Identifier: MIT
/* Ext4 shared mapping and disk handoff probe. */
#include "../ext4/ext4-abi.h"
enum {
    AT_FDCWD = -100, O_RDONLY = 0, O_RDWR = 2, O_CREAT = 64, O_EXCL = 128,
    PROT_READ = 1, PROT_WRITE = 2, MAP_SHARED = 1, MAP_PRIVATE = 2, MS_SYNC = 4,
    PAGE = 4096, TAIL = 37, GROW_TO = 2 * PAGE, TAIL_OFFSET = 3 * PAGE,
    FINAL_SIZE = TAIL_OFFSET + TAIL, LINKS = 513, NAME_BYTES = 255
};

#define CALL6(n,a,b,c,d,e,f) call(n,(long)(a),(long)(b),(long)(c),(long)(d),(long)(e),(long)(f))
#define CALL5(n,a,b,c,d,e) CALL6(n,a,b,c,d,e,0)
#define CALL4(n,a,b,c,d) CALL5(n,a,b,c,d,0)
#define CALL3(n,a,b,c) CALL4(n,a,b,c,0)
#define CALL2(n,a,b) CALL3(n,a,b,0)
#define CALL1(n,a) CALL2(n,a,0)

static long parent_pid;
static const char file[] = "/mnt/shared.bin";

static void print(const char *s) {
    const char *end = s;
    while (*end) ++end;
    CALL3(WRITE, 1, s, end - s);
}

static void print_hex(unsigned long word) {
    static const char digits[] = "0123456789abcdef";
    char hex[18];
    hex[0] = '0';
    hex[1] = 'x';
    for (unsigned int i = 0; i != 16; ++i)
        hex[i + 2] = digits[(word >> (60 - i * 4)) & 15];
    CALL3(WRITE, 1, hex, sizeof(hex));
}

__attribute__((noreturn)) static void halt(void) {
    CALL3(REBOOT, 0xfee1dead, 0x28121969, 0x4321fedc);
    for (;;) {}
}

__attribute__((noreturn)) static void exit_child(long status) {
    CALL1(EXIT, status);
    for (;;) {}
}

static void expect(const char *stage, long have, long want) {
    if (have == want) return;
    print("EXT4-SHARED-FAIL ");
    print(stage);
    print(" actual=");
    print_hex(have);
    print(" expected=");
    print_hex(want);
    print("\n");
    if (CALL1(GETPID, 0) != parent_pid) exit_child(70);
    halt();
}

static long checked(const char *stage, long result) {
    if (result < 0) expect(stage, result, 0);
    return result;
}

static volatile unsigned char *map(const char *stage, long fd, long prot,
                                   long flags, long len, long offset) {
    return (volatile unsigned char *)checked(
        stage, CALL6(MMAP, 0, len, prot, flags, fd, offset));
}

static void put(long fd, long offset, unsigned char byte) {
    expect("pwrite byte", CALL4(PWRITE, fd, &byte, 1, offset), 1);
}

static void get(const char *stage, long fd, long offset, unsigned char byte) {
    unsigned char actual = 0xff;
    expect("pread byte", CALL4(PREAD, fd, &actual, 1, offset), 1);
    expect(stage, actual, byte);
}

static unsigned char final_byte(long offset) {
    switch (offset) {
        case 0: return 'a';
        case 1: return 'b';
        case 2: return 'c';
        case 3: return 's';
        case 4: return 'f';
        case 5: return 'r';
        case 8: return 'y';
        case 9: return 'x';
        case PAGE - 1: return 'h';
        case PAGE: return 't';
        case GROW_TO: return 'g';
        case TAIL_OFFSET: return 'm';
        case FINAL_SIZE - 2: return 'd';
        case FINAL_SIZE - 1: return 'z';
        default: return 0;
    }
}

static void verify_file(long fd) {
    unsigned char block[PAGE];
    for (long offset = 0; offset < FINAL_SIZE; offset += PAGE) {
        const long len = FINAL_SIZE - offset < PAGE ? FINAL_SIZE - offset : PAGE;
        expect("read complete data page", CALL4(PREAD, fd, block, len, offset), len);
        for (long index = 0; index < len; ++index) {
            if (block[index] != final_byte(offset + index)) {
                print("EXT4-SHARED-OFFSET ");
                print_hex(offset + index);
                print("\n");
                expect("persisted file byte", block[index], final_byte(offset + index));
            }
        }
    }
    expect("exact file length", CALL4(PREAD, fd, block, 1, FINAL_SIZE), 0);
}

static void fork_aliases(long fd, volatile unsigned char *header, volatile unsigned char *alias) {
    volatile unsigned char *private = map("map a private header", fd, PROT_READ | PROT_WRITE,
                                          MAP_PRIVATE, PAGE, 0);
    expect("private mapping starts from file", private[2], 'c');
    private[3] = 'p';
    expect("private store leaves shared page unchanged", alias[3], 0);
    alias[3] = 's';
    expect("private copied page does not see later writes", private[3], 'p');
    get("private write did not change file", fd, 3, 's');

    const long child = checked("fork mapped child", CALL5(CLONE, 17, 0, 0, 0, 0));
    if (child == 0) {
        expect("child sees shared header", header[3], 's');
        expect("child inherits private snapshot", private[3], 'p');
        header[4] = 'f';
        expect("shared alias in child", alias[4], 'f');
        private[3] = 'q';
        exit_child(37);
    }
    int status = 0;
    expect("wait for mapped child", CALL4(WAIT4, child, &status, 0, 0), child);
    expect("mapped child success", status, 37 << 8);
    expect("parent aliases see shared child store", alias[4], 'f');
    get("parent pread sees shared child store", fd, 4, 'f');
    expect("child left parent's private mapping intact", private[3], 'p');
    expect("unmap private snapshot", CALL2(MUNMAP, private, PAGE), 0);
}

static volatile unsigned char *grow_file(long fd, volatile unsigned char *header,
                                         volatile unsigned char *alias) {
    expect("ftruncate grows a still-mapped file", CALL2(FTRUNCATE, fd, GROW_TO), 0);
    get("truncated growth begins with zero", fd, PAGE, 0);
    get("truncated growth ends with zero", fd, GROW_TO - 1, 0);
    expect("fallocate grows a still-mapped file", CALL4(FALLOCATE, fd, 0, GROW_TO, PAGE + TAIL), 0);
    get("allocated growth begins with zero", fd, GROW_TO, 0);
    get("allocated growth ends with zero", fd, FINAL_SIZE - 1, 0);
    expect("growth preserved shared header", header[4], 'f');
    header[PAGE - 1] = 'h';
    expect("growth preserved both header mappings", alias[PAGE - 1], 'h');
    put(fd, PAGE, 't');
    put(fd, GROW_TO, 'g');

    volatile unsigned char *tail = map("map the grown file tail", fd, PROT_READ | PROT_WRITE,
                                       MAP_SHARED, TAIL, TAIL_OFFSET);
    expect("grown tail begins with zero", tail[0], 0);
    expect("grown tail ends with zero", tail[TAIL - 1], 0);
    expect("bytes past EOF in the tail page are zero", tail[TAIL], 0);
    tail[0] = 'm';
    tail[TAIL - 1] = 'z';
    get("pread from mapped grown tail", fd, FINAL_SIZE - 1, 'z');
    return tail;
}

static void sendfile_lifetime(long fd) {
    static const char temp[] = "/mnt/transient";
    const long copy = checked("create sendfile destination",
                              CALL4(OPENAT, AT_FDCWD, temp, O_RDWR | O_CREAT | O_EXCL, 0600));
    long offset = 0;
    expect("sendfile reads current shared data", CALL4(SENDFILE, copy, fd, &offset, 8), 8);
    expect("sendfile advanced the input offset", offset, 8);
    for (long i = 0; i < 8; ++i)
        get("sendfile copied mapped bytes", copy, i, final_byte(i));

    volatile unsigned char *left = map("map copy first", copy, PROT_READ | PROT_WRITE, MAP_SHARED, 8, 0);
    volatile unsigned char *right = map("map copy second", copy, PROT_READ | PROT_WRITE, MAP_SHARED, 8, 0);
    expect("close final descriptor for the copy", CALL1(CLOSE, copy), 0);
    expect("mapping still readable after close", left[4], 'f');
    expect("unlink file with live mappings", CALL3(UNLINKAT, AT_FDCWD, temp, 0), 0);
    expect("unlinked name is gone", CALL4(OPENAT, AT_FDCWD, temp, O_RDONLY, 0), -2);
    left[7] = 'u';
    expect("aliases survive both close and unlink", right[7], 'u');
    expect("unmap first orphan alias", CALL2(MUNMAP, left, 8), 0);
    expect("surviving orphan alias remains readable", right[7], 'u');
    expect("unmap last orphan alias", CALL2(MUNMAP, right, 8), 0);
}

static unsigned long field(const unsigned char *p, int width) {
    unsigned long value = 0;
    for (int i = 0; i < width; ++i) value |= (unsigned long)p[i] << (8 * i);
    return value;
}

static unsigned long file_identity(long fd) {
    unsigned char st[STAT_BYTES];
    expect("stat persistent file", CALL2(FSTAT, fd, st), 0);
    expect("hard link count", field(st + STAT_NLINK_OFFSET, STAT_NLINK_BYTES), LINKS + 1);
    expect("linked file length", field(st + 48, 8), FINAL_SIZE);
    return field(st + 8, 8);
}

/* Force a directory larger than 128 KiB and check every entry after the
 * kernel handoff. Opening one name at a time also exercises descriptor reuse. */
static void directory(long fd, int create) {
    static const char path[] = "/mnt/links";
    char name[NAME_BYTES + 1];
    if (create) expect("create links directory", CALL3(MKDIRAT, AT_FDCWD, path, 0700), 0);
    const long dir = checked("open links directory", CALL4(OPENAT, AT_FDCWD, path, DIRECTORY, 0));
    const unsigned long ino = create ? 0 : file_identity(fd);
    for (int i = 3; i < NAME_BYTES; ++i) name[i] = 'a' + i % 26;
    name[NAME_BYTES] = 0;
    for (int i = 0; i < LINKS; ++i) {
        name[0] = '0' + (i / 100);
        name[1] = '0' + (i / 10) % 10;
        name[2] = '0' + i % 10;
        if (create) {
            expect("create hard link", CALL5(LINKAT, AT_FDCWD, file, dir, name, 0), 0);
        } else {
            const long link = checked("open hard link", CALL4(OPENAT, dir, name, O_RDONLY, 0));
            expect("same inode after handoff", file_identity(link), ino);
            expect("close hard link", CALL1(CLOSE, link), 0);
        }
    }
    if (create) {
        file_identity(fd);
        expect("sync links directory", CALL1(FSYNC, dir), 0);
    }
    expect("close links directory", CALL1(CLOSE, dir), 0);
}

static void write_file(void) {
    print("EXT4-SHARED-STAGE aliases-and-io\n");
    const long fd = checked("create persistent data file",
                            CALL4(OPENAT, AT_FDCWD, file, O_RDWR | O_CREAT | O_EXCL, 0600));
    expect("create initial 4 KiB header", CALL2(FTRUNCATE, fd, PAGE), 0);
    put(fd, 0, 'a');
    const long second = checked("open a second description", CALL4(OPENAT, AT_FDCWD, file, O_RDWR, 0));
    volatile unsigned char *header = map("map initial header", fd, PROT_READ | PROT_WRITE, MAP_SHARED, PAGE, 0);
    volatile unsigned char *alias = map("map independent alias", second, PROT_READ | PROT_WRITE, MAP_SHARED, PAGE, 0);
    expect("distinct virtual aliases", header != alias, 1);
    expect("mapping starts with ordinary file data", header[0], 'a');
    alias[1] = 'b';
    expect("first mapping sees second mapping store", header[1], 'b');
    get("pread sees mapped store", fd, 1, 'b');
    put(fd, 2, 'c');
    expect("header sees ordinary write", header[2], 'c');
    expect("alias sees ordinary write", alias[2], 'c');
    expect("close secondary description", CALL1(CLOSE, second), 0);

    print("EXT4-SHARED-STAGE private-and-fork\n");
    fork_aliases(fd, header, alias);
    print("EXT4-SHARED-STAGE grow-with-mapped-header\n");
    volatile unsigned char *tail = grow_file(fd, header, alias);
    print("EXT4-SHARED-STAGE sendfile-close-unlink\n");
    header[5] = 'r';
    sendfile_lifetime(fd);

    print("EXT4-SHARED-STAGE sync\n");
    header[8] = 'y';
    tail[TAIL - 2] = 'd';
    expect("msync header", CALL3(MSYNC, header, PAGE, MS_SYNC), 0);
    expect("msync partial tail", CALL3(MSYNC, tail, TAIL, MS_SYNC), 0);
    header[9] = 'x';
    expect("fsync persistent file", CALL1(FSYNC, fd), 0);
    verify_file(fd);
    expect("unmap partial tail", CALL2(MUNMAP, tail, TAIL), 0);
    expect("unmap second header", CALL2(MUNMAP, alias, PAGE), 0);
    expect("unmap first header", CALL2(MUNMAP, header, PAGE), 0);
    print("EXT4-SHARED-STAGE create-513-links\n");
    directory(fd, 1);
    expect("close persistent file", CALL1(CLOSE, fd), 0);
}

static void read_file(long fd) {
    print("EXT4-SHARED-STAGE readback\n");
    verify_file(fd);
    const volatile unsigned char *header = map("map persisted header read-only", fd,
                                               PROT_READ, MAP_SHARED, PAGE, 0);
    expect("mapped persisted header sees fork store", header[4], 'f');
    expect("mapped persisted header sees post-growth store", header[PAGE - 1], 'h');
    expect("unmap persisted header", CALL2(MUNMAP, header, PAGE), 0);
    print("EXT4-SHARED-STAGE verify-513-links\n");
    directory(fd, 0);
    expect("close persisted file", CALL1(CLOSE, fd), 0);
}

__attribute__((noreturn)) void guest_main(void) {
    parent_pid = CALL1(GETPID, 0);
    /* Emit the markers after the calls that also produce Linux console
     * messages, so a mount log cannot splice into a queued stage line. */
    expect("mount journaled ext4 read-write", CALL5(MOUNT, "/dev/vda", "/mnt", "ext4", 0, 0), 0);
    print("EXT4-SHARED-STAGE mounted-rw\n");
    const long fd = CALL4(OPENAT, AT_FDCWD, file, O_RDONLY, 0);
    const int writer = fd == -2;
    if (writer) write_file();
    else read_file(checked("open persisted file", fd));

    expect("unmount ext4", CALL2(UMOUNT2, "/mnt", 0), 0);
    print("EXT4-SHARED-STAGE unmounted\n");
    print(writer ? "EXT4-SHARED-WRITE-PASS\n" : "EXT4-SHARED-READ-PASS\n");
    halt();
}
