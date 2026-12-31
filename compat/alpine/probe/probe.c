// SPDX-License-Identifier: MIT
typedef unsigned long size_t;
typedef long ssize_t;
extern ssize_t write(int, const void *, size_t);
extern unsigned long getauxval(unsigned long);
extern int *__errno_location(void);
extern unsigned getuid(void), geteuid(void), getgid(void), getegid(void);
extern int fork(void), waitpid(int, int *, int);
extern void _exit(int);
extern void *dlopen(const char *, int), *dlsym(void *, const char *);
extern int dlclose(void *);
extern int open(const char *, int, ...), close(int);
extern void *mmap(void *, size_t, int, int, int, long);
extern int munmap(void *, size_t);
extern int probe_library(int);
extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

static int aux_identity(unsigned long key, unsigned value) {
    *__errno_location() = 0;
    unsigned long result = getauxval(key);
    return result == value && *__errno_location() == 0;
}

static volatile int bss[128];
static __thread volatile int tls = 23;
#define SAY(s) write(1, s, sizeof(s)-1)
#define REQUIRE(x, msg) do { if (!(x)) { SAY("FAIL " msg "\n"); return 1; } } while (0)

static int main_probe(int argc, char **argv, char **envp) {
    (void)argc; (void)argv; (void)envp;
    REQUIRE(getauxval(6) == 4096 && aux_identity(11, getuid()) &&
            aux_identity(12, geteuid()) && aux_identity(13, getgid()) &&
            aux_identity(14, getegid()) && getauxval(3) && getauxval(9), "auxv");
    SAY("PASS auxv\n");
    for (int i = 0; i < 128; i++) REQUIRE(bss[i] == 0, "bss");
    REQUIRE(tls == 23 && probe_library(3) == 25, "tls/dynamic");
    SAY("PASS tls bss dynamic\n");
    void *lib = dlopen("/usr/local/lib/libkeruba-plugin.so", 2);
    REQUIRE(lib != (void *)0, "dlopen");
    int (*fn)(int) = (int (*)(int))dlsym(lib, "probe_plugin");
    REQUIRE(fn && fn(4) == 41 && dlclose(lib) == 0, "dlsym");
    SAY("PASS dlopen dlsym\n");
    int status = 0, child = fork();
    REQUIRE(child >= 0, "fork");
    if (!child) { bss[0] = 41; tls = 42; _exit(37); }
    REQUIRE(waitpid(child, &status, 0) == child && status == (37 << 8) &&
            bss[0] == 0 && tls == 23, "fork isolation/status");
    SAY("PASS fork isolation status\n");
    char *p = mmap(0, 4096, 3, 0x22, -1, 0);
    REQUIRE(p != (void *)-1, "mmap anonymous");
    p[0] = 99;
    char *q = mmap(p, 4096, 3, 0x32, -1, 0);
    REQUIRE(q == p && q[0] == 0, "MAP_FIXED replacement");
    REQUIRE(munmap(q, 4096) == 0, "munmap");
    SAY("PASS MAP_FIXED replacement\n");
    int fd = open("/etc/inittab", 0);
    REQUIRE(fd >= 0, "open SIGBUS file");
    child = fork();
    REQUIRE(child >= 0, "fork SIGBUS");
    if (!child) {
        volatile char *m = mmap(0, 4096, 1, 2, fd, 4096);
        if (m == (void *)-1) _exit(90);
        volatile char c = *m; (void)c;
        _exit(91);
    }
    REQUIRE(waitpid(child, &status, 0) == child && (status & 127) == 7, "file mmap SIGBUS");
    close(fd);
    SAY("PASS file mmap SIGBUS\n");
    SAY("PROBE PASS exit=73\n");
    return 73;
}
void probe_start(long *sp) {
    int argc = (int)*sp;
    char **argv = (char **)(sp + 1);
    __libc_start_main(main_probe, argc, argv, 0, 0, 0);
    __builtin_trap();
}
