/* SPDX-License-Identifier: MIT */
/* Time warm file-backed private mappings, including a partial EOF page. */
#define _POSIX_C_SOURCE 200809L
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static char *scratch_path;
static char *directory_end;
static int created_file;

static void cleanup(void)
{
    if (created_file)
        unlink(scratch_path);
    if (directory_end) {
        *directory_end = '\0';
        rmdir(scratch_path);
    }
    free(scratch_path);
}

static void check(int ok, const char *step)
{
    if (!ok) {
        fprintf(stderr, "mmap-file: FAIL step=%s errno=%d\n", step, errno);
        exit(1);
    }
}

static uint64_t now(void)
{
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + (uint64_t)t.tv_nsec;
}

static unsigned char pattern(size_t offset)
{
    return (unsigned char)(1 + ((offset ^ (offset >> 12) ^ (offset >> 20)) & 127));
}

static void populate(int fd, size_t bytes)
{
    unsigned char buffer[4096];
    for (size_t offset = 0; offset < bytes;) {
        size_t count = bytes - offset;
        if (count > sizeof buffer)
            count = sizeof buffer;
        for (size_t i = 0; i < count; ++i)
            buffer[i] = pattern(offset + i);
        for (size_t written = 0; written < count;) {
            ssize_t n = write(fd, buffer + written, count - written);
            if (n == -1 && errno == EINTR)
                continue;
            if (n == 0)
                errno = EIO;
            check(n > 0, "write");
            written += (size_t)n;
        }
        offset += count;
    }
}

static void expect_byte(const volatile unsigned char *mapped, size_t offset,
                        unsigned char expected, const char *mode)
{
    unsigned char found = mapped[offset];
    if (found != expected) {
        fprintf(stderr, "mmap-file: FAIL step=validate mode=%s offset=%zu expected=%u actual=%u\n",
                mode, offset, (unsigned)expected, (unsigned)found);
        exit(1);
    }
}

static void measure_mapping(int fd, size_t bytes, size_t mapped_bytes, size_t page, int prot)
{
    const char *mode = (prot & PROT_EXEC) ? "rx" : "r";
    printf("mmap-file: MAP_BEGIN mode=%s\n", mode);
    uint64_t start = now();
    void *mapped = mmap(NULL, mapped_bytes, prot, MAP_PRIVATE, fd, 0);
    check(mapped != MAP_FAILED, (prot & PROT_EXEC) ? "mmap-rx" : "mmap-r");
    uint64_t mapped_at = now();
    printf("mmap-file: MAP mode=%s ns=%" PRIu64 "\n", mode, mapped_at - start);

    start = now();
    for (size_t offset = 0; offset < bytes; offset += page)
        expect_byte(mapped, offset, pattern(offset), mode);
    expect_byte(mapped, bytes - 1, pattern(bytes - 1), mode);
    for (size_t offset = bytes; offset < mapped_bytes; ++offset)
        expect_byte(mapped, offset, 0, mode);
    uint64_t touched_at = now();
    printf("mmap-file: TOUCH mode=%s pages=%zu tail_zero_bytes=%zu ns=%" PRIu64 "\n",
           mode, mapped_bytes / page, mapped_bytes - bytes, touched_at - start);

    start = now();
    check(munmap(mapped, mapped_bytes) == 0, "munmap");
    uint64_t unmapped_at = now();
    printf("mmap-file: UNMAP mode=%s ns=%" PRIu64 "\n", mode, unmapped_at - start);
}

int main(int argc, char **argv)
{
    int read_only = argc == 4 && strcmp(argv[3], "--read-only") == 0;
    if (argc != 3 && !read_only) {
        fprintf(stderr, "usage: %s DIRECTORY {4|16|64} [--read-only]\n", argv[0]);
        return 2;
    }
    if (strcmp(argv[2], "4") && strcmp(argv[2], "16") && strcmp(argv[2], "64")) {
        fprintf(stderr, "mmap-file: size must be 4, 16 or 64 MiB\n");
        return 2;
    }
    size_t mapped_bytes = (size_t)atoi(argv[2]) * 1024 * 1024;
    const size_t tail = 137;
    size_t bytes = mapped_bytes - tail;
    long page_size = sysconf(_SC_PAGESIZE);
    errno = EINVAL;
    check(page_size > (long)tail && mapped_bytes % (size_t)page_size == 0, "page-size");
    size_t page = (size_t)page_size;
    setvbuf(stdout, NULL, _IOLBF, 0);

    size_t path_capacity = strlen(argv[1]) + sizeof "/mmap-file.XXXXXX/data";
    scratch_path = malloc(path_capacity);
    check(scratch_path != NULL, "allocate-path");
    check(atexit(cleanup) == 0, "register-cleanup");
    snprintf(scratch_path, path_capacity, "%s/mmap-file.XXXXXX", argv[1]);
    check(mkdtemp(scratch_path) != NULL, "mkdtemp");
    directory_end = scratch_path + strlen(scratch_path);
    strcpy(directory_end, "/data");
    int writer = open(scratch_path, O_WRONLY | O_CREAT | O_EXCL, 0600);
    check(writer >= 0, "create");
    created_file = 1;
    printf("mmap-file: BEGIN file_bytes=%zu map_bytes=%zu page_bytes=%zu modes=%s\n",
           bytes, mapped_bytes, page, read_only ? "r" : "r,rx");

    uint64_t start = now();
    populate(writer, bytes);
    uint64_t end = now();
    check(close(writer) == 0, "close-writer");
    printf("mmap-file: POPULATE ns=%" PRIu64 "\n", end - start);

    start = now();
    int fd = open(scratch_path, O_RDONLY);
    check(fd >= 0, "open");
    end = now();
    printf("mmap-file: OPEN ns=%" PRIu64 "\n", end - start);

    struct stat st;
    start = now();
    check(fstat(fd, &st) == 0, "fstat");
    end = now();
    errno = EIO;
    check(S_ISREG(st.st_mode) && st.st_size == (off_t)bytes, "file-size");
    printf("mmap-file: FSTAT ns=%" PRIu64 "\n", end - start);

    measure_mapping(fd, bytes, mapped_bytes, page, PROT_READ);
    if (!read_only)
        measure_mapping(fd, bytes, mapped_bytes, page, PROT_READ | PROT_EXEC);
    check(close(fd) == 0, "close-reader");
    check(unlink(scratch_path) == 0, "unlink");
    created_file = 0;
    *directory_end = '\0';
    check(rmdir(scratch_path) == 0, "rmdir");
    directory_end = NULL;
    puts("mmap-file: PASS");
    return 0;
}
