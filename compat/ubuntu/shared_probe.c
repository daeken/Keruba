// SPDX-License-Identifier: MIT
/* Freestanding, positive AArch64 tmpfs mmap conformance probe. */
enum {
    AT_FDCWD = -100, O_RDWR = 2, O_CREAT = 64, O_EXCL = 128,
    PROT_READ = 1, PROT_WRITE = 2, MAP_SHARED = 1, MAP_PRIVATE = 2,
    MS_SYNC = 4, PAGE = 4096, TAIL = 24
};

enum {
    SYS_UNLINKAT = 35, SYS_MOUNT = 40, SYS_FTRUNCATE = 46,
    SYS_OPENAT = 56, SYS_CLOSE = 57, SYS_WRITE = 64,
    SYS_PREAD64 = 67, SYS_PWRITE64 = 68, SYS_EXIT = 93,
    SYS_REBOOT = 142, SYS_GETPID = 172, SYS_MUNMAP = 215, SYS_CLONE = 220,
    SYS_MMAP = 222, SYS_MPROTECT = 226, SYS_MSYNC = 227, SYS_WAIT4 = 260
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
    print("TMPFS-SHARED-FAIL ");
    print(stage);
    print(" actual=");
    print_hex(have);
    print(" expected=");
    print_hex(want);
    print("\n");
    if (CALL1(SYS_GETPID, 0) != parent_pid) exit_child(70);
    halt();
}

static long nonnegative(const char *stage, long result) {
    if (result < 0) expect(stage, result, 0);
    return result;
}

static long create_file(const char *path, long len) {
    const long fd = nonnegative("create file", CALL4(SYS_OPENAT, AT_FDCWD, path,
                                                     O_RDWR | O_CREAT | O_EXCL, 0600));
    expect("size file", CALL2(SYS_FTRUNCATE, fd, len), 0);
    return fd;
}

static volatile unsigned char *map(const char *stage, long fd, long flags, long len, long offset) {
    return (volatile unsigned char *)nonnegative(
        stage, CALL6(SYS_MMAP, 0, len, PROT_READ | PROT_WRITE, flags, fd, offset));
}

static void put(long fd, long offset, unsigned char byte) {
    expect("pwrite byte", CALL4(SYS_PWRITE64, fd, &byte, 1, offset), 1);
}

static void get(const char *stage, long fd, long offset, unsigned char byte) {
    unsigned char actual = 0xff;
    expect("pread byte", CALL4(SYS_PREAD64, fd, &actual, 1, offset), 1);
    expect(stage, actual, byte);
}

static void exact_24_byte_file(void) {
    print("TMPFS-SHARED-STAGE seqnum-24\n");
    const char *path = "/mnt/seqnum";
    const long fd = create_file(path, TAIL);
    volatile unsigned char *seq = map("map 24-byte seqnum", fd, MAP_SHARED, TAIL, 0);
    expect("seqnum starts zero", seq[0], 0);
    expect("seqnum zero page tail", seq[TAIL], 0);
    seq[0] = 0x31;
    seq[TAIL - 1] = 0x37;
    get("seqnum first byte", fd, 0, 0x31);
    get("seqnum last byte", fd, TAIL - 1, 0x37);
    unsigned char beyond;
    expect("mapped stores preserve file length", CALL4(SYS_PREAD64, fd, &beyond, 1, TAIL), 0);
    expect("unmap 24-byte seqnum", CALL2(SYS_MUNMAP, seq, TAIL), 0);
    expect("close seqnum", CALL1(SYS_CLOSE, fd), 0);
    expect("unlink seqnum", CALL3(SYS_UNLINKAT, AT_FDCWD, path, 0), 0);
}

__attribute__((noreturn)) void _start(void) {
    parent_pid = CALL1(SYS_GETPID, 0);
    expect("mount tmpfs", CALL5(SYS_MOUNT, "tmpfs", "/mnt", "tmpfs", 0, 0), 0);
    exact_24_byte_file();

    print("TMPFS-SHARED-STAGE aliases-and-io\n");
    const char *path = "/mnt/mapping";
    const long fd = create_file(path, PAGE + TAIL);
    put(fd, 0, 'a');
    put(fd, PAGE, 'b');
    volatile unsigned char *full = map("map both pages", fd, MAP_SHARED, PAGE + TAIL, 0);
    volatile unsigned char *alias = map("map alias at offset 4096", fd, MAP_SHARED, TAIL, PAGE);
    expect("distinct virtual aliases", alias != full + PAGE, 1);
    expect("read initial first page", full[0], 'a');
    expect("read initial second page", full[PAGE], 'b');
    expect("offset alias reads same page", alias[0], 'b');
    expect("mapped tail is zero", alias[TAIL], 0);
    expect("mapped end of tail page is zero", alias[PAGE - 1], 0);
    alias[1] = 'c';
    expect("offset alias writes propagate", full[PAGE + 1], 'c');
    get("read an alias write", fd, PAGE + 1, 'c');
    full[PAGE + 2] = 'd';
    expect("full mapping writes propagate", alias[2], 'd');
    put(fd, PAGE + 3, 'e');
    expect("pwrite updates full mapping", full[PAGE + 3], 'e');
    expect("pwrite updates alias", alias[3], 'e');

    print("TMPFS-SHARED-STAGE mprotect\n");
    expect("mprotect second page read-only", CALL3(SYS_MPROTECT, full + PAGE, TAIL, PROT_READ), 0);
    alias[4] = 'f';
    expect("protected view reads live alias", full[PAGE + 4], 'f');
    full[1] = 'g';
    get("adjacent page stayed writable", fd, 1, 'g');
    expect("mprotect second page writable",
           CALL3(SYS_MPROTECT, full + PAGE, TAIL, PROT_READ | PROT_WRITE), 0);
    full[PAGE + 5] = 'h';
    expect("restored view writes to alias", alias[5], 'h');

    print("TMPFS-SHARED-STAGE private\n");
    volatile unsigned char *private = map("map private page", fd, MAP_PRIVATE, TAIL, PAGE);
    expect("private view starts from file", private[5], 'h');
    private[5] = 'p';
    expect("private store stays private", alias[5], 'h');
    get("private store did not modify file", fd, PAGE + 5, 'h');
    alias[5] = 'i';
    expect("private COW isolates later shared write", private[5], 'p');

    print("TMPFS-SHARED-STAGE fork\n");
    long child = nonnegative("fork", CALL5(SYS_CLONE, 17, 0, 0, 0, 0));
    if (child == 0) {
        expect("child shared read", full[PAGE + 5], 'i');
        expect("child private read", private[5], 'p');
        full[PAGE + 6] = 'j';
        expect("child aliases share writes", alias[6], 'j');
        private[5] = 'q';
        exit_child(37);
    }
    int status = 0;
    expect("wait for child reply", CALL4(SYS_WAIT4, child, &status, 0, 0), child);
    expect("child successful exit", status, 37 << 8);
    expect("parent sees child reply through alias", alias[6], 'j');
    get("parent reads child reply from file", fd, PAGE + 6, 'j');
    expect("child private write stayed private", private[5], 'p');

    print("TMPFS-SHARED-STAGE msync\n");
    expect("msync partial alias", CALL3(SYS_MSYNC, alias, TAIL, MS_SYNC), 0);
    get("ordinary read after msync", fd, PAGE + 6, 'j');

    print("TMPFS-SHARED-STAGE unlink-close-unmap\n");
    expect("unlink mapped file", CALL3(SYS_UNLINKAT, AT_FDCWD, path, 0), 0);
    expect("name no longer resolves", CALL4(SYS_OPENAT, AT_FDCWD, path, O_RDWR, 0), -2);
    expect("close final descriptor", CALL1(SYS_CLOSE, fd), 0);
    expect("unmap private alias", CALL2(SYS_MUNMAP, private, TAIL), 0);
    expect("read after unlink and close", alias[6], 'j');
    alias[TAIL - 1] = 'k';
    expect("write after unlink and close", full[PAGE + TAIL - 1], 'k');
    expect("partial unmap of first page", CALL2(SYS_MUNMAP, full, PAGE), 0);
    full[PAGE + 8] = 'l';
    expect("remaining page still shares", alias[8], 'l');
    expect("unmap offset alias", CALL2(SYS_MUNMAP, alias, TAIL), 0);
    expect("surviving full view still works", full[PAGE + 8], 'l');
    expect("unmap last shared view", CALL2(SYS_MUNMAP, full + PAGE, TAIL), 0);

    print("TMPFS-SHARED-PASS\n");
    halt();
}
