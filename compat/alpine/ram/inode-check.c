// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

// A cross compiler can produce a native ELF with another architecture's
// libc headers. Refuse that combination before interpreting guest results.
#if defined(__x86_64__)
_Static_assert(O_DIRECTORY == 0200000 && sizeof(struct stat) == 144 &&
               offsetof(struct stat, st_mode) == 24, "use x86-64 musl headers");
#elif defined(__aarch64__)
_Static_assert(O_DIRECTORY == 040000 && sizeof(struct stat) == 128 &&
               offsetof(struct stat, st_mode) == 16, "use AArch64 musl headers");
#endif

enum { DEFAULT_FILES = 10000, MAX_FILES = 9999999, NAME_SIZE = 9, BLOCK_SIZE = 4096 };

static const char *stage;
static _Thread_local unsigned item;
static int parent_fd = -1;
static int work_fd = -1;
static char directory_name[48];
static int directory_created;
static unsigned created;
static uint64_t *inodes;
static uint64_t *sorted;
static unsigned char *seen;

static void file_name(char name[NAME_SIZE], unsigned index)
{
    name[0] = 'f';
    name[NAME_SIZE - 1] = '\0';
    for (int i = NAME_SIZE - 2; i > 0; --i) {
        name[i] = (char)('0' + index % 10);
        index /= 10;
    }
}

static void cleanup(void)
{
    if (work_fd >= 0) {
        for (unsigned i = 0; i < created; ++i) {
            char name[NAME_SIZE];
            file_name(name, i);
            unlinkat(work_fd, name, 0);
        }
        unlinkat(work_fd, "large", 0);
        unlinkat(work_fd, "sparse", 0);
        close(work_fd);
    }
    if (directory_created)
        unlinkat(parent_fd, directory_name, AT_REMOVEDIR);
    if (parent_fd >= 0)
        close(parent_fd);
}

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
    dprintf(STDERR_FILENO, "INODE-CHECK FAIL stage=%s index=%u line=%u errno=%d %s\n",
            stage, item, line, error, operation);
    cleanup();
    _exit(1);
}

#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define CALL(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static unsigned file_count(const char *text)
{
    unsigned value = 0;
    for (const char *p = text; *p; ++p) {
        if (*p < '0' || *p > '9')
            return 0;
        value = 10 * value + (unsigned)(*p - '0');
        if (value > MAX_FILES)
            return 0;
    }
    return value;
}

static unsigned file_index(const char *name, unsigned count)
{
    CHECK(name[0] == 'f');
    unsigned index = 0;
    for (int i = 1; i < NAME_SIZE - 1; ++i) {
        CHECK(name[i] >= '0' && name[i] <= '9');
        index = 10 * index + (unsigned)(name[i] - '0');
    }
    CHECK(name[NAME_SIZE - 1] == '\0' && index < count);
    return index;
}

static uint64_t payload(unsigned index, unsigned generation)
{
    return UINT64_C(0xbac36e5700000000) | ((uint64_t)generation << 24) | index;
}

static void write_exact(int fd, const void *data, size_t bytes)
{
    const unsigned char *cursor = data;
    while (bytes) {
        ssize_t n = write(fd, cursor, bytes);
        if (n == -1 && errno == EINTR)
            continue;
        CALL(n);
        CHECK(n > 0);
        cursor += n;
        bytes -= (size_t)n;
    }
}

static void read_exact(int fd, void *data, size_t bytes, off_t offset)
{
    unsigned char *cursor = data;
    while (bytes) {
        ssize_t n = pread(fd, cursor, bytes, offset);
        if (n == -1 && errno == EINTR)
            continue;
        CALL(n);
        CHECK(n > 0);
        cursor += n;
        bytes -= (size_t)n;
        offset += n;
    }
}

static void create_file(unsigned generation)
{
    char name[NAME_SIZE];
    file_name(name, item);
    int fd = openat(work_fd, name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    CALL(fd);
    if (item == created)
        ++created;

    uint64_t data = payload(item, generation);
    write_exact(fd, &data, sizeof(data));
    struct stat status;
    CALL(fstat(fd, &status));
    CHECK(S_ISREG(status.st_mode) && status.st_nlink == 1);
    CHECK(status.st_size == (off_t)sizeof(data) && status.st_ino != 0);
    inodes[item] = (uint64_t)status.st_ino;
    CALL(close(fd));
}

static void check_file(int fd, uint64_t inode, unsigned generation, unsigned links)
{
    struct stat status;
    CALL(fstat(fd, &status));
    CHECK(S_ISREG(status.st_mode) && status.st_nlink == links);
    CHECK(status.st_size == (off_t)sizeof(uint64_t) && (uint64_t)status.st_ino == inode);
    uint64_t data = 0;
    read_exact(fd, &data, sizeof(data), 0);
    CHECK(data == payload(item, generation));
}

static DIR *open_directory(void)
{
    int fd = openat(work_fd, ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    CALL(fd);
    DIR *directory = fdopendir(fd);
    if (!directory)
        fail(__LINE__, "fdopendir", errno);
    return directory;
}

static struct dirent *next_entry(DIR *directory)
{
    errno = 0;
    struct dirent *entry = readdir(directory);
    if (!entry && errno)
        fail(__LINE__, "readdir", errno);
    return entry;
}

static int dot_entry(const char *name)
{
    return strcmp(name, ".") == 0 || strcmp(name, "..") == 0;
}

static int inode_order(const void *a, const void *b)
{
    uint64_t left = *(const uint64_t *)a;
    uint64_t right = *(const uint64_t *)b;
    return (left > right) - (left < right);
}

static void verify_files(unsigned count, unsigned replaced)
{
    memset(seen, 0, count);
    DIR *directory = open_directory();
    unsigned found = 0;
    struct dirent *entry;
    while ((entry = next_entry(directory))) {
        if (dot_entry(entry->d_name))
            continue;
        item = file_index(entry->d_name, count);
        CHECK(!seen[item] && (uint64_t)entry->d_ino == inodes[item]);
        seen[item] = 1;
        sorted[found++] = (uint64_t)entry->d_ino;
        int fd = openat(work_fd, entry->d_name, O_RDONLY | O_CLOEXEC);
        CALL(fd);
        check_file(fd, inodes[item], replaced && item % 2 == 0, 1);
        CALL(close(fd));
    }
    CALL(closedir(directory));
    CHECK(found == count);
    qsort(sorted, count, sizeof(sorted[0]), inode_order);
    for (item = 1; item < count; ++item)
        CHECK(sorted[item - 1] < sorted[item]);
    if (count > UINT16_MAX)
        CHECK(sorted[count - 1] > UINT16_MAX);
    CALL(dprintf(STDOUT_FILENO, "INODE-CHECK VERIFIED phase=%s files=%u over65535=%u\n",
                 stage, found, (unsigned)(found > UINT16_MAX)));
}

static void expect_absent(const char *name)
{
    int fd = openat(work_fd, name, O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
        close(fd);
        fail(__LINE__, "openat found removed name", 0);
    }
    if (errno != ENOENT)
        fail(__LINE__, "openat removed name", errno);
}

static void check_reuse(unsigned count)
{
    stage = "unlink";
    item = 0;
    char name[NAME_SIZE];
    file_name(name, item);
    int held = openat(work_fd, name, O_RDONLY | O_CLOEXEC);
    CALL(held);
    uint64_t held_inode = inodes[0];

    for (item = 0; item < count; item += 2) {
        file_name(name, item);
        CALL(unlinkat(work_fd, name, 0));
        expect_absent(name);
    }
    item = 0;
    check_file(held, held_inode, 0, 0);

    stage = "recreate";
    for (item = 0; item < count; item += 2)
        create_file(1);
    item = 0;
    CHECK(inodes[0] != held_inode);
    check_file(held, held_inode, 0, 0);
    CALL(close(held));
    CALL(dprintf(STDOUT_FILENO, "INODE-CHECK REUSED files=%u unlinked-open=ok\n",
                 (count + 1) / 2));
}

static void check_large(void)
{
    stage = "large";
    const off_t size = 17 * 1024 * 1024;
    unsigned char data[BLOCK_SIZE];
    int fd = openat(work_fd, "large", O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    CALL(fd);
    for (off_t offset = 0; offset < size; offset += BLOCK_SIZE) {
        item = (unsigned)(offset / BLOCK_SIZE);
        memset(data, (unsigned char)(item ^ (item >> 8)), sizeof(data));
        write_exact(fd, data, sizeof(data));
    }
    struct stat status;
    CALL(fstat(fd, &status));
    CHECK(status.st_size == size);
    for (off_t offset = 0; offset < size; offset += BLOCK_SIZE) {
        item = (unsigned)(offset / BLOCK_SIZE);
        read_exact(fd, data, sizeof(data), offset);
        for (size_t i = 0; i < sizeof(data); ++i)
            CHECK(data[i] == (unsigned char)(item ^ (item >> 8)));
    }
    CALL(close(fd));
    CALL(unlinkat(work_fd, "large", 0));
    CALL(dprintf(STDOUT_FILENO, "INODE-CHECK LARGE bytes=%lld\n", (long long)size));
}

static void check_sparse(void)
{
    stage = "sparse";
    item = 0;
    const off_t offset = (off_t)(UINT64_C(8) << 30);
    int fd = openat(work_fd, "sparse", O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    CALL(fd);
    const off_t position = lseek(fd, offset, SEEK_SET);
    unsigned char data = 0x9a;
    ssize_t written = -1;
    if (position != -1) {
        CHECK(position == offset);
        do {
            written = write(fd, &data, 1);
        } while (written == -1 && errno == EINTR);
    }

    if (written == -1 && (errno == EFBIG || errno == EINVAL || errno == EOVERFLOW ||
                          errno == ENOSPC || errno == EOPNOTSUPP)) {
        CALL(dprintf(STDOUT_FILENO, "INODE-CHECK SPARSE SKIP errno=%d\n", errno));
    } else {
        CALL(written);
        CHECK(written == 1);
        struct stat status;
        CALL(fstat(fd, &status));
        CHECK(status.st_size == offset + 1);
        unsigned char tail[2];
        read_exact(fd, tail, sizeof(tail), offset - 1);
        CHECK(tail[0] == 0 && tail[1] == data);
        CALL(dprintf(STDOUT_FILENO, "INODE-CHECK SPARSE offset=%lld\n", (long long)offset));
    }
    CALL(close(fd));
    CALL(unlinkat(work_fd, "sparse", 0));
}

static int run(int argc, char **argv)
{
    unsigned count = argc > 1 ? file_count(argv[1]) : DEFAULT_FILES;
    const char *parent = argc > 2 ? argv[2] : ".";
    int extra = argc == 4 && strcmp(argv[3], "--large") == 0;
    if (!count || argc > 4 || (argc == 4 && !extra)) {
        dprintf(STDERR_FILENO, "usage: inode-check [files (1..%u) [parent-dir [--large]]]\n",
                MAX_FILES);
        return 2;
    }

    stage = "setup";
    inodes = calloc(count, sizeof(*inodes));
    sorted = calloc(count, sizeof(*sorted));
    seen = calloc(count, sizeof(*seen));
    if (!inodes || !sorted || !seen)
        fail(__LINE__, "calloc", errno);
    parent_fd = open(parent, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    CALL(parent_fd);
    int n = snprintf(directory_name, sizeof(directory_name), "inode-check-%ld", (long)getpid());
    CHECK(n > 0 && (size_t)n < sizeof(directory_name));
    CALL(mkdirat(parent_fd, directory_name, 0700));
    directory_created = 1;
    work_fd = openat(parent_fd, directory_name, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    CALL(work_fd);
    CALL(dprintf(STDOUT_FILENO, "INODE-CHECK START files=%u\n", count));

    stage = "create";
    for (item = 0; item < count; ++item)
        create_file(0);
    stage = "initial";
    verify_files(count, 0);
    check_reuse(count);
    stage = "replacement";
    verify_files(count, 1);
    if (extra) {
        check_large();
        check_sparse();
    }

    stage = "cleanup";
    for (item = 0; item < count; ++item) {
        char name[NAME_SIZE];
        file_name(name, item);
        CALL(unlinkat(work_fd, name, 0));
    }
    DIR *directory = open_directory();
    struct dirent *entry;
    while ((entry = next_entry(directory)))
        CHECK(dot_entry(entry->d_name));
    CALL(closedir(directory));
    created = 0;
    CALL(close(work_fd));
    work_fd = -1;
    CALL(unlinkat(parent_fd, directory_name, AT_REMOVEDIR));
    directory_created = 0;
    CALL(close(parent_fd));
    parent_fd = -1;
    free(seen);
    free(sorted);
    free(inodes);
    CALL(dprintf(STDOUT_FILENO, "INODE-CHECK PASS files=%u\n", count));
    return 0;
}

int main(int argc, char **argv)
{
    return run(argc, argv);
}

#if !__STDC_HOSTED__
extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

static int musl_main(int argc, char **argv, char **env)
{
    (void)env;
    return run(argc, argv);
}

_Noreturn void probe_start(unsigned long *stack)
{
    __libc_start_main(musl_main, (int)stack[0], (char **)(stack + 1), NULL, NULL, NULL);
    _exit(1);
}
#endif
