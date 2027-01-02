// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <linux/nvmap.h>

enum {
    PAGE_BYTES = 4096, IMPORT_BYTES = 3 * PAGE_BYTES, FILE_BYTES = 5 * PAGE_BYTES,
    CPU_CACHEABLE = 3, SYSTEM_IOVMM = 1u << 30,
};

_Static_assert(sizeof(void *) == 8, "Linux LP64");
_Static_assert(NVMAP_IOC_FROM_VA == 0xc0184e16u, "R32 FROM_VA ioctl");
_Static_assert(offsetof(struct nvmap_create_handle_from_va, handle) == 16, "R32 FROM_VA result");
_Static_assert(sizeof(struct nvmap_handle_parameters) == 56, "R32 NvMap parameters");

static void syscall_ok(int result, const char *operation)
{
    if (result < 0) {
        perror(operation);
        exit(EXIT_FAILURE);
    }
}

static void require(bool condition, const char *operation)
{
    if (!condition) {
        fprintf(stderr, "FAIL %s\n", operation);
        exit(EXIT_FAILURE);
    }
}

static uint8_t *map(int fd, size_t length, int protection, off_t offset)
{
    void *base = mmap(NULL, length, protection, MAP_SHARED, fd, offset);
    syscall_ok(base == MAP_FAILED ? -1 : 0, "mmap alias");
    require((uintptr_t)base % PAGE_BYTES == 0, "page-aligned alias");
    return base;
}

static void pattern(volatile uint8_t *bytes, unsigned phase, bool write)
{
    for (size_t i = 0; i < IMPORT_BYTES; ++i) {
        uint8_t expected = (uint8_t)((i * 131u) ^ (i >> 8) ^ (phase * 97u));
        if (write) {
            bytes[i] = expected;
        } else if (bytes[i] != expected) {
            fprintf(stderr, "FAIL phase=%u byte=%zu expected=%u\n", phase, i, (unsigned)expected);
            exit(EXIT_FAILURE);
        }
    }
}

static void guards(const volatile uint8_t *file)
{
    for (size_t i = 0; i < PAGE_BYTES; ++i)
        require(file[i] == 0xa5 && file[FILE_BYTES - PAGE_BYTES + i] == 0x5a,
                "untouched pages outside imported range");
}

int main(int argc, char **argv)
{
    bool seal_write = argc == 2 && strcmp(argv[1], "--seal-write") == 0;
    if (argc != 1 && !seal_write) {
        fprintf(stderr, "usage: %s [--seal-write]\n", argv[0]);
        return 2;
    }
    require(sysconf(_SC_PAGESIZE) == PAGE_BYTES, "Xavier page size");
    int backing = memfd_create("nvmap-from-va", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    syscall_ok(backing, "memfd_create");
    syscall_ok(ftruncate(backing, FILE_BYTES), "size memfd");
    int seals = F_SEAL_SHRINK | (seal_write ? 0 : F_SEAL_GROW | F_SEAL_SEAL);
    syscall_ok(fcntl(backing, F_ADD_SEALS, seals), "seal memfd");
    require(fcntl(backing, F_GET_SEALS) == seals, "initial seals");

    uint8_t *source = map(backing, FILE_BYTES, PROT_READ | PROT_WRITE, 0);
    memset(source, 0xa5, PAGE_BYTES);
    memset(source + FILE_BYTES - PAGE_BYTES, 0x5a, PAGE_BYTES);
    pattern(source + PAGE_BYTES, 1, true);

    int nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    syscall_ok(nvmap, "open /dev/nvmap");
    struct nvmap_create_handle_from_va request = {
        .va = (uintptr_t)(source + PAGE_BYTES), .size = IMPORT_BYTES,
        .flags = CPU_CACHEABLE, .size64 = 0,
    };
    syscall_ok(ioctl(nvmap, NVMAP_IOC_FROM_VA, &request), "NVMAP_IOC_FROM_VA");
    require(request.handle <= INT_MAX && (int)request.handle != backing &&
            (int)request.handle != nvmap, "separate FROM_VA dma-buf descriptor");
    int handle = (int)request.handle;
    syscall_ok(fcntl(handle, F_GETFD), "FROM_VA descriptor live");

    struct nvmap_handle_parameters p = {.handle = request.handle};
    syscall_ok(ioctl(nvmap, NVMAP_IOC_PARAMETERS, &p), "NVMAP_IOC_PARAMETERS");
    require(p.size == IMPORT_BYTES && p.heap == SYSTEM_IOVMM && p.align == PAGE_BYTES &&
            p.coherency == CPU_CACHEABLE && !p.contig, "cacheable system-memory parameters");
    printf("from_va size=%" PRIu64 " align=%" PRIu64 " heap=%#" PRIx64 " flags=%" PRIu64 "\n",
           (uint64_t)p.size, (uint64_t)p.align, (uint64_t)p.heap, (uint64_t)p.coherency);

    uint8_t *shared = map(handle, IMPORT_BYTES, PROT_READ | PROT_WRITE, 0);
    require(shared != source + PAGE_BYTES, "distinct dma-buf and source addresses");
    pattern(shared, 1, false);
    pattern(shared, 2, true);
    pattern(source + PAGE_BYTES, 2, false);
    pattern(source + PAGE_BYTES, 3, true);
    pattern(shared, 3, false);
    guards(source);
    syscall_ok(munmap(source, FILE_BYTES), "unmap source VA");
    pattern(shared, 3, false);

    uint8_t *reopened = map(backing, FILE_BYTES, PROT_READ | PROT_WRITE, 0);
    pattern(reopened + PAGE_BYTES, 3, false);
    guards(reopened);
    syscall_ok(ioctl(nvmap, NVMAP_IOC_FREE, (unsigned long)handle), "release FROM_VA handle fd");
    require(fcntl(handle, F_GETFD) == -1 && errno == EBADF, "FREE closed the handle descriptor");
    syscall_ok(close(nvmap), "close NvMap");

    pattern(shared, 4, true);
    pattern(reopened + PAGE_BYTES, 4, false);
    pattern(reopened + PAGE_BYTES, 5, true);
    pattern(shared, 5, false);
    guards(reopened);
    syscall_ok(munmap(reopened, FILE_BYTES), "unmap memfd alias");
    pattern(shared, 5, false);
    if (seal_write) {
        int result = fcntl(backing, F_ADD_SEALS, F_SEAL_WRITE);
        require(result == -1 && errno == EBUSY, "write seal busy with only the dma-buf VMA live");
    }
    syscall_ok(munmap(shared, IMPORT_BYTES), "unmap final dma-buf alias");
    if (seal_write) {
        syscall_ok(fcntl(backing, F_ADD_SEALS, F_SEAL_WRITE), "write seal after last alias");
        require(fcntl(backing, F_GET_SEALS) == (seals | F_SEAL_WRITE), "write seal established");
        uint8_t *readback = map(backing, FILE_BYTES, PROT_READ, 0);
        pattern(readback + PAGE_BYTES, 5, false);
        guards(readback);
        syscall_ok(munmap(readback, FILE_BYTES), "unmap sealed readback");
    }
    syscall_ok(close(backing), "close memfd");
    printf("PASS nvmap from_va pages=3 source=sealed-memfd dma_buf=shared post_handle_close=pass guards=pass seal_write=%s\n",
           seal_write ? "tested" : "unrequested");
    return 0;
}
