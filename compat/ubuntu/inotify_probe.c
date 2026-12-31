// SPDX-License-Identifier: MIT
// Guest ABI probe for named inotify events and cgroup populated changes.
typedef unsigned long word;
typedef unsigned int u32;
typedef int i32;

#if defined(__aarch64__)
#define NR(arm, x86) arm
#define EPOLL_LAYOUT
__asm__(".text\n.global _start\n_start:\n"
        "bl guest_main\nmov x8, #93\nsvc #0\nbrk #0\n");
#elif defined(__x86_64__)
#define NR(arm, x86) x86
#define EPOLL_LAYOUT __attribute__((packed))
__asm__(".text\n.global _start\n_start:\n"
        "call guest_main\nmov %eax, %edi\nmov $60, %eax\nsyscall\nud2\n");
#endif

enum syscall_number {
    SYS_READ = NR(63, 0),
    SYS_WRITE = NR(64, 1),
    SYS_CLOSE = NR(57, 3),
    SYS_IOCTL = NR(29, 16),
    SYS_DUP = NR(23, 32),
    SYS_MOUNT = NR(40, 165),
    SYS_EPOLL_CTL = NR(21, 233),
    SYS_INOTIFY_ADD = NR(27, 254),
    SYS_INOTIFY_REMOVE = NR(28, 255),
    SYS_OPENAT = NR(56, 257),
    SYS_MKDIRAT = NR(34, 258),
    SYS_UNLINKAT = NR(35, 263),
    SYS_RENAMEAT = NR(38, 264),
    SYS_EPOLL_WAIT = NR(22, 281),
    SYS_EPOLL_CREATE = NR(20, 291),
    SYS_INOTIFY_INIT = NR(26, 294),
};

enum {
    ACCESS_WRITE = 1,
    OPEN_CREATE = 64,
    OPEN_TRUNCATE = 512,
    OPEN_NONBLOCK = 0x800,
    OPEN_CLOEXEC = 0x80000,
    REMOVE_DIRECTORY = 0x200,
    CURRENT_DIRECTORY = -100,
    MODIFY = 0x002,
    MOVED_FROM = 0x040,
    MOVED_TO = 0x080,
    CREATE = 0x100,
    IGNORED = 0x8000,
};

struct EPOLL_LAYOUT epoll_event {
    u32 events;
    word data;
};

struct inotify_event {
    i32 wd;
    u32 mask;
    u32 cookie;
    u32 len;
    char name[];
};

static long syscall(long n, word a, word b, word c, word d, word e, word f)
{
#if defined(__aarch64__)
    register word x0 __asm__("x0") = a;
    register word x1 __asm__("x1") = b;
    register word x2 __asm__("x2") = c;
    register word x3 __asm__("x3") = d;
    register word x4 __asm__("x4") = e;
    register word x5 __asm__("x5") = f;
    register long x8 __asm__("x8") = n;
    __asm__ volatile("svc #0" : "+r"(x0)
                     : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8)
                     : "memory");
    return (long)x0;
#elif defined(__x86_64__)
    register word r10 __asm__("r10") = d;
    register word r8 __asm__("r8") = e;
    register word r9 __asm__("r9") = f;
    __asm__ volatile("syscall" : "+a"(n)
                     : "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return n;
#endif
}

static long call(long n, word a, word b, word c)
{
    return syscall(n, a, b, c, 0, 0, 0);
}

static int same(const char *a, const char *b)
{
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

static int event(long fd, i32 wd, u32 mask, const char *name)
{
    _Alignas(16) char bytes[512];
    long len = call(SYS_READ, fd, (word)bytes, sizeof(bytes));
    for (long i = 0; len - i >= 16;) {
        const struct inotify_event *e = (const void *)(bytes + i);
        if (e->len > 256 || 16 + e->len > len - i)
            return 0;
        if (e->wd == wd && e->mask == mask
            && ((!name && !e->len) || (name && e->len && same(e->name, name))))
            return 1;
        i += 16 + e->len;
    }
    return 0;
}

#define CHECK(condition, step) do { \
    if (!(condition)) { \
        static const char message[] = "inotify probe failed: " #step "\n"; \
        call(SYS_WRITE, 1, (word)message, sizeof(message) - 1); \
        return 1; \
    } \
} while (0)

#if defined(__aarch64__)
static long move_self(const char *path)
{
    long fd = call(SYS_OPENAT, CURRENT_DIRECTORY, (word)path,
                   ACCESS_WRITE | OPEN_TRUNCATE);
    if (fd < 0)
        return fd;
    long n = call(SYS_WRITE, fd, (word)"0", 1);
    call(SYS_CLOSE, fd, 0, 0);
    return n;
}

static int cgroup_events(long fd)
{
    CHECK(call(SYS_MKDIRAT, CURRENT_DIRECTORY, (word)"/cgroups", 0755) == 0, cgroup_mountpoint);
    CHECK(syscall(SYS_MOUNT, (word)"none", (word)"/cgroups", (word)"cgroup2",
                  0, 0, 0) == 0, cgroup_mount);
    CHECK(call(SYS_MKDIRAT, CURRENT_DIRECTORY, (word)"/cgroups/probe", 0755) == 0, cgroup_mkdir);
    long watch = call(SYS_INOTIFY_ADD, fd, (word)"/cgroups/probe/cgroup.events", MODIFY);
    CHECK(watch > 0, cgroup_watch);
    CHECK(move_self("/cgroups/probe/cgroup.procs") == 1, enter_cgroup);
    CHECK(event(fd, watch, MODIFY, 0), populated_event);
    CHECK(move_self("/cgroups/probe/cgroup.procs") == 1, remain_in_cgroup);
    char empty[32];
    CHECK(call(SYS_READ, fd, (word)empty, sizeof(empty)) == -11, no_duplicate_event);
    CHECK(call(SYS_UNLINKAT, CURRENT_DIRECTORY, (word)"/cgroups/probe",
               REMOVE_DIRECTORY) == -16, populated_rmdir);
    CHECK(move_self("/cgroups/cgroup.procs") == 1, leave_cgroup);
    CHECK(event(fd, watch, MODIFY, 0), empty_event);
    CHECK(call(SYS_UNLINKAT, CURRENT_DIRECTORY, (word)"/cgroups/probe",
               REMOVE_DIRECTORY) == 0, empty_rmdir);
    CHECK(event(fd, watch, IGNORED, 0), cgroup_watch_removed);
    return 0;
}
#endif

int guest_main(void)
{
    CHECK(call(SYS_MKDIRAT, CURRENT_DIRECTORY, (word)"/watched", 0755) == 0, mkdir);
    long fd = call(SYS_INOTIFY_INIT, OPEN_CLOEXEC | OPEN_NONBLOCK, 0, 0);
    CHECK(fd >= 0, inotify_init);
    long watch = call(SYS_INOTIFY_ADD, fd, (word)"/watched",
                      CREATE | MODIFY | MOVED_FROM | MOVED_TO);
    CHECK(watch > 0, inotify_add);
    long poller = call(SYS_EPOLL_CREATE, 0, 0, 0);
    CHECK(poller >= 0, epoll_create);
    struct epoll_event ready = { 1, 0xcafe };
    CHECK(syscall(SYS_EPOLL_CTL, poller, 1, fd, (word)&ready, 0, 0) == 0, epoll_ctl);

    long file = syscall(SYS_OPENAT, CURRENT_DIRECTORY, (word)"/watched/a",
                        ACCESS_WRITE | OPEN_CREATE | OPEN_TRUNCATE, 0600, 0, 0);
    CHECK(file >= 0, create_file);
    CHECK(syscall(SYS_EPOLL_WAIT, poller, (word)&ready, 1, 0, 0, 0) == 1
          && ready.events == 1 && ready.data == 0xcafe, epoll_readiness);
    i32 bytes = 0;
    CHECK(call(SYS_IOCTL, fd, 0x541b, (word)&bytes) == 0 && bytes == 32, pending_bytes);
    CHECK(event(fd, watch, CREATE, "a"), create_event);
    CHECK(call(SYS_WRITE, file, (word)"x", 1) == 1, write_file);
    CHECK(event(fd, watch, MODIFY, "a"), modify_event);
    CHECK(syscall(SYS_RENAMEAT, CURRENT_DIRECTORY, (word)"/watched/a",
                  CURRENT_DIRECTORY, (word)"/watched/b", 0, 0) == 0, rename_file);
    _Alignas(16) char moves[64];
    CHECK(call(SYS_READ, fd, (word)moves, sizeof(moves)) == 64, move_events);
    const struct inotify_event *from = (const void *)moves;
    const struct inotify_event *to = (const void *)(moves + 32);
    CHECK(from->mask == MOVED_FROM && to->mask == MOVED_TO
          && from->cookie != 0 && from->cookie == to->cookie, move_cookie);
    CHECK(call(SYS_CLOSE, file, 0, 0) == 0, close_file);
    long alias = call(SYS_DUP, fd, 0, 0);
    CHECK(alias >= 0 && call(SYS_CLOSE, fd, 0, 0) == 0, dup_close);
    CHECK(call(SYS_INOTIFY_REMOVE, alias, watch, 0) == 0
          && event(alias, watch, IGNORED, 0), remove_watch);
#if defined(__aarch64__)
    if (cgroup_events(alias))
        return 1;
#endif
    static const char pass[] = "KERUBA-INOTIFY-PASS\n";
    call(SYS_WRITE, 1, (word)pass, sizeof(pass) - 1);
    return 0;
}
