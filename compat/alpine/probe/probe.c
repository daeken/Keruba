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

// The PIE's link-time symbol gives an independent reference for AT_PHDR
// and AT_ENTRY on both fixed-bias Keruba and relocated Linux.
struct elf64_header {
    unsigned char ident[16];
    unsigned short type, machine;
    unsigned version;
    unsigned long entry, phoff, shoff;
    unsigned flags;
    unsigned short ehsize, phentsize, phnum, shentsize, shnum, shstrndx;
};
_Static_assert(sizeof(struct elf64_header) == 64, "ELF64");
extern const struct elf64_header __ehdr_start __attribute__((visibility("hidden")));
extern ssize_t readlink(const char *, char *, size_t);
extern int memcmp(const void *, const void *, size_t);
extern int strcmp(const char *, const char *);

#if defined(__x86_64__)
enum { ELF_MACHINE = 62 };
#elif defined(__aarch64__)
enum { ELF_MACHINE = 183 };
#else
#error unsupported Alpine probe architecture
#endif

static int native_pie(const struct elf64_header *h) {
    return h && !memcmp(h->ident, "\177ELF\2\1\1", 7) && h->type == 3 &&
           h->machine == ELF_MACHINE && h->ehsize == 64 && h->phentsize == 56 && h->phnum;
}

static int exec_identity(const char *arg0) {
    const struct elf64_header *main_image = &__ehdr_start;
    const struct elf64_header *loader = (const void *)getauxval(7);
    unsigned long base = (unsigned long)main_image;
    const char *execfn = (const void *)getauxval(31);
    static const char expected[] = "/usr/local/bin/keruba-probe";
    char actual[sizeof(expected)];
    ssize_t count = readlink("/proc/self/exe", actual, sizeof(actual));
    return loader != main_image && native_pie(main_image) && native_pie(loader) &&
           getauxval(3) == base + main_image->phoff &&
           getauxval(4) == main_image->phentsize && getauxval(5) == main_image->phnum &&
           getauxval(9) == base + main_image->entry &&
           execfn && !strcmp(arg0, expected) && !strcmp(execfn, expected) &&
           count == sizeof(expected) - 1 && !memcmp(actual, expected, sizeof(expected) - 1);
}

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
    (void)envp;
    REQUIRE(argc == 1 && exec_identity(argv[0]), "PIE, loader and executable path");
    SAY("PASS PIE interpreter identity\n");
    REQUIRE(getauxval(6) == 4096 && aux_identity(11, getuid()) &&
            aux_identity(12, geteuid()) && aux_identity(13, getgid()) &&
            aux_identity(14, getegid()), "auxv");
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
