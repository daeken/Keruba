// SPDX-License-Identifier: MIT
/* AArch64 ext4 shared mapping and disk handoff probe. */
enum {
    AT_FDCWD = -100, O_RDONLY = 0, O_RDWR = 2, O_CREAT = 64, O_EXCL = 128,
    PROT_READ = 1, PROT_WRITE = 2, MAP_SHARED = 1, MAP_PRIVATE = 2, MS_SYNC = 4,
    PAGE = 4096, TAIL = 37, GROW_TO = 2 * PAGE, TAIL_OFFSET = 3 * PAGE,
    FINAL_SIZE = TAIL_OFFSET + TAIL
};

enum {
    SYS_UNLINKAT = 35, SYS_UMOUNT2 = 39, SYS_MOUNT = 40, SYS_FTRUNCATE = 46,
    SYS_FALLOCATE = 47, SYS_OPENAT = 56, SYS_CLOSE = 57, SYS_WRITE = 64,
    SYS_PREAD64 = 67, SYS_PWRITE64 = 68, SYS_SENDFILE = 71, SYS_FSYNC = 82,
    SYS_EXIT = 93, SYS_REBOOT = 142, SYS_GETPID = 172, SYS_MUNMAP = 215,
    SYS_CLONE = 220, SYS_MMAP = 222, SYS_MSYNC = 227, SYS_WAIT4 = 260
};

static long syscall6(long n, long a, long b, long c, long d, long e, long f) {
    register long x8 __asm__("x8") = n;
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x3 __asm__("x3") = d;
    register long x4 __asm__("x4") = e;
    register long x5 __asm__("x5") = f;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x8), "r"(x1), "r"(x2), "r"(x3),
                     "r"(x4), "r"(x5) : "memory");
    return x0;
}

#define CALL6(n,a,b,c,d,e,f) syscall6(n,(long)(a),(long)(b),(long)(c),(long)(d),(long)(e),(long)(f))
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
    CALL3(SYS_WRITE, 1, s, end - s);
}

static void print_hex(unsigned long word) {
    static const char digits[] = "0123456789abcdef";
    char hex[18];
    hex[0] = '0';
    hex[1] = 'x';
    for (unsigned int i = 0; i != 16; ++i)
        hex[i + 2] = digits[(word >> (60 - i * 4)) & 15];
    CALL3(SYS_WRITE, 1, hex, sizeof(hex));
}

__attribute__((noreturn)) static void halt(void) {
    CALL3(SYS_REBOOT, 0xfee1dead, 0x28121969, 0x4321fedc);
    for (;;) {}
}

__attribute__((noreturn)) static void exit_child(long status) {
    CALL1(SYS_EXIT, status);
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
    if (CALL1(SYS_GETPID, 0) != parent_pid) exit_child(70);
    halt();
}

static long checked(const char *stage, long result) {
    if (result < 0) expect(stage, result, 0);
    return result;
}

static volatile unsigned char *map(const char *stage, long fd, long prot,
                                   long flags, long len, long offset) {
    return (volatile unsigned char *)checked(
        stage, CALL6(SYS_MMAP, 0, len, prot, flags, fd, offset));
}

static void put(long fd, long offset, unsigned char byte) {
    expect("pwrite byte", CALL4(SYS_PWRITE64, fd, &byte, 1, offset), 1);
}

static void get(const char *stage, long fd, long offset, unsigned char byte) {
    unsigned char actual = 0xff;
    expect("pread byte", CALL4(SYS_PREAD64, fd, &actual, 1, offset), 1);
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
        expect("read complete data page", CALL4(SYS_PREAD64, fd, block, len, offset), len);
        for (long index = 0; index < len; ++index) {
            if (block[index] != final_byte(offset + index)) {
                print("EXT4-SHARED-OFFSET ");
                print_hex(offset + index);
                print("\n");
                expect("persisted file byte", block[index], final_byte(offset + index));
            }
        }
    }
    expect("exact file length", CALL4(SYS_PREAD64, fd, block, 1, FINAL_SIZE), 0);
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

    const long child = checked("fork mapped child", CALL5(SYS_CLONE, 17, 0, 0, 0, 0));
    if (child == 0) {
        expect("child sees shared header", header[3], 's');
        expect("child inherits private snapshot", private[3], 'p');
        header[4] = 'f';
        expect("shared alias in child", alias[4], 'f');
        private[3] = 'q';
        exit_child(37);
    }
    int status = 0;
    expect("wait for mapped child", CALL4(SYS_WAIT4, child, &status, 0, 0), child);
    expect("mapped child success", status, 37 << 8);
    expect("parent aliases see shared child store", alias[4], 'f');
    get("parent pread sees shared child store", fd, 4, 'f');
    expect("child left parent's private mapping intact", private[3], 'p');
    expect("unmap private snapshot", CALL2(SYS_MUNMAP, private, PAGE), 0);
}

static volatile unsigned char *grow_file(long fd, volatile unsigned char *header,
                                         volatile unsigned char *alias) {
    expect("ftruncate grows a still-mapped file", CALL2(SYS_FTRUNCATE, fd, GROW_TO), 0);
    get("truncated growth begins with zero", fd, PAGE, 0);
    get("truncated growth ends with zero", fd, GROW_TO - 1, 0);
    expect("fallocate grows a still-mapped file", CALL4(SYS_FALLOCATE, fd, 0, GROW_TO, PAGE + TAIL), 0);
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
                              CALL4(SYS_OPENAT, AT_FDCWD, temp, O_RDWR | O_CREAT | O_EXCL, 0600));
    long offset = 0;
    expect("sendfile reads current shared data", CALL4(SYS_SENDFILE, copy, fd, &offset, 8), 8);
    expect("sendfile advanced the input offset", offset, 8);
    for (long i = 0; i < 8; ++i)
        get("sendfile copied mapped bytes", copy, i, final_byte(i));

    volatile unsigned char *left = map("map copy first", copy, PROT_READ | PROT_WRITE, MAP_SHARED, 8, 0);
    volatile unsigned char *right = map("map copy second", copy, PROT_READ | PROT_WRITE, MAP_SHARED, 8, 0);
    expect("close final descriptor for the copy", CALL1(SYS_CLOSE, copy), 0);
    expect("mapping still readable after close", left[4], 'f');
    expect("unlink file with live mappings", CALL3(SYS_UNLINKAT, AT_FDCWD, temp, 0), 0);
    expect("unlinked name is gone", CALL4(SYS_OPENAT, AT_FDCWD, temp, O_RDONLY, 0), -2);
    left[7] = 'u';
    expect("aliases survive both close and unlink", right[7], 'u');
    expect("unmap first orphan alias", CALL2(SYS_MUNMAP, left, 8), 0);
    expect("surviving orphan alias remains readable", right[7], 'u');
    expect("unmap last orphan alias", CALL2(SYS_MUNMAP, right, 8), 0);
}

static void write_file(void) {
    print("EXT4-SHARED-STAGE aliases-and-io\n");
    const long fd = checked("create persistent data file",
                            CALL4(SYS_OPENAT, AT_FDCWD, file, O_RDWR | O_CREAT | O_EXCL, 0600));
    expect("create initial 4 KiB header", CALL2(SYS_FTRUNCATE, fd, PAGE), 0);
    put(fd, 0, 'a');
    const long second = checked("open a second description", CALL4(SYS_OPENAT, AT_FDCWD, file, O_RDWR, 0));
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
    expect("close secondary description", CALL1(SYS_CLOSE, second), 0);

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
    expect("msync header", CALL3(SYS_MSYNC, header, PAGE, MS_SYNC), 0);
    expect("msync partial tail", CALL3(SYS_MSYNC, tail, TAIL, MS_SYNC), 0);
    header[9] = 'x';
    expect("fsync persistent file", CALL1(SYS_FSYNC, fd), 0);
    verify_file(fd);
    expect("unmap partial tail", CALL2(SYS_MUNMAP, tail, TAIL), 0);
    expect("unmap second header", CALL2(SYS_MUNMAP, alias, PAGE), 0);
    expect("unmap first header", CALL2(SYS_MUNMAP, header, PAGE), 0);
    expect("close persistent file", CALL1(SYS_CLOSE, fd), 0);
}

static void read_file(long fd) {
    print("EXT4-SHARED-STAGE readback\n");
    verify_file(fd);
    const volatile unsigned char *header = map("map persisted header read-only", fd,
                                               PROT_READ, MAP_SHARED, PAGE, 0);
    expect("mapped persisted header sees fork store", header[4], 'f');
    expect("mapped persisted header sees post-growth store", header[PAGE - 1], 'h');
    expect("unmap persisted header", CALL2(SYS_MUNMAP, header, PAGE), 0);
    expect("close persisted file", CALL1(SYS_CLOSE, fd), 0);
}

__attribute__((noreturn)) void _start(void) {
    parent_pid = CALL1(SYS_GETPID, 0);
    print("EXT4-SHARED-STAGE mount-rw\n");
    expect("mount journaled ext4 read-write", CALL5(SYS_MOUNT, "/dev/vda", "/mnt", "ext4", 0, 0), 0);
    const long fd = CALL4(SYS_OPENAT, AT_FDCWD, file, O_RDONLY, 0);
    const int writer = fd == -2;
    if (writer) write_file();
    else read_file(checked("open persisted file", fd));

    print("EXT4-SHARED-STAGE unmount\n");
    expect("unmount ext4", CALL2(SYS_UMOUNT2, "/mnt", 0), 0);
    print(writer ? "EXT4-SHARED-WRITE-PASS\n" : "EXT4-SHARED-READ-PASS\n");
    halt();
}
