/* SPDX-License-Identifier: MIT */
/* A late exec ENOMEM must leave the old image and descriptors usable. */
#include "common-call.h"

enum {
    OPENAT = 56,
    CLOSE = 57,
    SEEK = 62,
    READ = 63,
    WRITE = 64,
    PREAD = 67,
    FCNTL = 25,
    EXECVE = 221,
    GETPID = 172,
    F_GETFD = 1,
    FD_CLOEXEC = 1,
    O_RDWR = 2,
    O_CREAT = 0x40,
    O_TRUNC = 0x200,
    O_CLOEXEC = 0x80000,
    EBADF = 9,
    ENOMEM = 12,
    PAGE = 4096,
};

struct ElfHeader {
    unsigned char ident[16];
    unsigned short type, machine;
    unsigned version;
    usize entry, phoff, shoff;
    unsigned flags;
    unsigned short ehsize, phentsize, phnum, shentsize, shnum, shstrndx;
};
struct ProgramHeader {
    unsigned type, flags;
    usize offset, va, pa, filesz, memsz, align;
};
struct ElfFixture {
    struct ElfHeader header;
    struct ProgramHeader loads[2];
    unsigned char code[12];
    char padding[PAGE - sizeof(struct ElfHeader) - 2 * sizeof(struct ProgramHeader) -
                 3 * sizeof(unsigned)];
};
_Static_assert(sizeof(struct ElfHeader) == 64 && sizeof(struct ProgramHeader) == 56 &&
                   sizeof(struct ElfFixture) == PAGE,
               "x86-64 ELF fixture layout");

static const struct ElfFixture fixture = {
    .header =
        {
            .ident = {0x7f, 'E', 'L', 'F', 2, 1, 1},
            .type = 2,
            .machine = 62,
            .version = 1,
            .entry = 0x400000 + __builtin_offsetof(struct ElfFixture, code),
            .phoff = sizeof(struct ElfHeader),
            .ehsize = sizeof(struct ElfHeader),
            .phentsize = sizeof(struct ProgramHeader),
            .phnum = 2,
        },
    .loads =
        {
            {.type = 1,
             .flags = 5,
             .va = 0x400000,
             .filesz = PAGE,
             .memsz = PAGE,
             .align = PAGE},
            /* The parser admits this zero-fill segment. Its 64 MiB would
             * consume the entire user pool after the first RX page has been
             * installed. */
            {.type = 1,
             .flags = 6,
             .offset = PAGE,
             .va = 0x800000,
             .memsz = 64 * 1024 * 1024,
             .align = PAGE},
        },
    /* Unexpected entry exits 90. Only the successful self-exec below emits
       success. */
    .code = {0xbf, 90, 0, 0, 0, 0xb8, 60, 0, 0, 0, 0x0f, 0x05},
};

static const char bad_path[] = "/exec-rollback-large";
static const char state_path[] = "/exec-rollback-state";
static const char state_bytes[] = "AB";
static const char *const bad_argv[] = {bad_path, 0};
static const char *const recovery_argv[] = {"/init", "recovery", 0};
static const char *const env[] = {0};
static volatile usize old_image_state;

static long fail(int stage) {
    char n[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    static const char prefix[] = "exec-rollback-fail-";
    call(WRITE, 1, (long)prefix, sizeof(prefix) - 1, 0, 0, 0);
    call(WRITE, 1, (long)n, sizeof(n), 0, 0, 0);
    return 1;
}
#define CHECK(condition, stage)                                                                \
    do {                                                                                       \
        if (!(condition))                                                                      \
            return fail(stage);                                                                \
    } while (0)

static long open_file(const char *path, long flags) {
    return call(OPENAT, -100, (long)path, flags, 0700, 0, 0);
}
static long exec(const char *path, const char *const *argv) {
    return call(EXECVE, (long)path, (long)argv, (long)env, 0, 0, 0);
}
static long recover(void) {
    char byte = 0;
    CHECK(old_image_state == 0 && call(GETPID, 0, 0, 0, 0, 0, 0) == 1, 10);
    CHECK(call(FCNTL, 3, F_GETFD, 0, 0, 0, 0) == -EBADF, 11);
    CHECK(call(FCNTL, 4, F_GETFD, 0, 0, 0, 0) == 0, 12);
    CHECK(call(READ, 4, (long)&byte, 1, 0, 0, 0) == 1 && byte == 'B', 13);
    static const char success[] = "exec-rollback-ok\n";
    CHECK(call(WRITE, 1, (long)success, sizeof(success) - 1, 0, 0, 0) == sizeof(success) - 1,
          14);
    return 0;
}
long guest_main(long argc, char **argv) {
    if (argc == 2 && argv[1][0] == 'r')
        return recover();

    CHECK(open_file(state_path, O_RDWR | O_CREAT | O_TRUNC | O_CLOEXEC) == 3, 1);
    CHECK(call(WRITE, 3, (long)state_bytes, 2, 0, 0, 0) == 2, 2);
    CHECK(open_file(state_path, 0) == 4, 3);
    CHECK(open_file(bad_path, O_RDWR | O_CREAT | O_TRUNC) == 5, 4);
    CHECK(call(WRITE, 5, (long)&fixture, sizeof(fixture), 0, 0, 0) == sizeof(fixture), 5);
    CHECK(call(CLOSE, 5, 0, 0, 0, 0, 0) == 0, 6);

    /* More attempts than the kernel has space slots. The normal shutdown
     * check also verifies that all resident pages and slots were returned. */
    for (usize attempt = 0; attempt < 32; ++attempt) {
        old_image_state = 0x12345600 + attempt;
        CHECK(exec(bad_path, bad_argv) == -ENOMEM, 20);
        CHECK(old_image_state == 0x12345600 + attempt, 21);
        CHECK(call(FCNTL, 3, F_GETFD, 0, 0, 0, 0) == FD_CLOEXEC, 22);
        CHECK(call(SEEK, 3, 0, 1, 0, 0, 0) == 2, 23);
        char byte = 0;
        CHECK(call(PREAD, 3, (long)&byte, 1, attempt % 2, 0, 0) == 1 &&
                  byte == state_bytes[attempt % 2],
              24);
    }

    char byte = 0;
    CHECK(call(READ, 4, (long)&byte, 1, 0, 0, 0) == 1 && byte == 'A', 7);
    exec("/init", recovery_argv);
    return fail(8);
}
