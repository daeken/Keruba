// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include "memory.h"
#include <errno.h>
#include <string.h>

int main(int argc, char **argv)
{
    if (argc != 1) {
        fprintf(stderr, "usage: %s\n", argv[0]);
        return 2;
    }
    int fd = new_as();
    struct nvgpu_as_get_va_regions_args q = {0};
    CALL(fd, NVGPU_AS_IOCTL_GET_VA_REGIONS, &q);
    size_t bytes = q.buf_size;
    require(bytes > 0 && bytes % sizeof(struct nvgpu_as_va_region) == 0,
            "whole VA region records");
    struct nvgpu_as_va_region *regions = calloc(1, bytes);
    if (!regions)
        fail_syscall("calloc VA regions");
    q.buf_addr = (uintptr_t)regions;
    CALL(fd, NVGPU_AS_IOCTL_GET_VA_REGIONS, &q);
    require(q.buf_size == bytes, "stable VA region table size");

    size_t count = bytes / sizeof(*regions);
    for (size_t i = 0; i < count; ++i) {
        const struct nvgpu_as_va_region *r = &regions[i];
        uint64_t start = r->offset;
        require(r->page_size && start % r->page_size == 0 &&
                r->pages <= (UINT64_MAX - start) / r->page_size, "valid VA region extent");
        uint64_t end = start + r->pages * r->page_size;
        printf("va_region=%zu start=%#" PRIx64 " end_exclusive=%#" PRIx64
               " page_size=%u pages=%" PRIu64 "\n",
               i, start, end, r->page_size, (uint64_t)r->pages);
    }

    struct nvgpu_as_get_sync_ro_map_args sync = {0};
    if (ioctl(fd, NVGPU_AS_IOCTL_GET_SYNC_RO_MAP, &sync) < 0) {
        int err = errno;
        printf("sync_ro_map=query_error optional=1 errno=%d message=%s\n", err, strerror(err));
    } else {
        printf("sync_ro_map=reported gpu_va=%#" PRIx64 " sync_size=%u\n",
               (uint64_t)sync.base_gpuva, sync.sync_size);
    }

    const uint32_t pages = 2;
    uint64_t va = reserve_4k(fd, pages);
    bool found = false;
    for (size_t i = 0; i < count; ++i) {
        const struct nvgpu_as_va_region *r = &regions[i];
        if (r->page_size == GPU_PAGE && va >= r->offset && r->pages >= pages &&
            (va - r->offset) / GPU_PAGE <= r->pages - pages)
            found = true;
    }
    free(regions);
    require(found, "entire reservation is inside a reported 4 KiB region");

    int duplicate = dup(fd);
    if (duplicate < 0)
        fail_syscall("dup AS");
    close_fd(fd);
    release_4k(duplicate, va, pages);
    close_fd(duplicate);
    printf("PASS address-space reserved_and_released=%#" PRIx64 " pages=%u\n", va, pages);
    return 0;
}
