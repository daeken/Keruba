// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include "memory.h"
#include <limits.h>
#include <string.h>
#include <sys/mman.h>
#include <linux/nvmap.h>

// R32 nvidia/include/linux/nvmap.h defines the userspace ALLOC heap and cache values.
enum { SYSTEM_IOVMM = 1U << 30, CPU_CACHEABLE = 3, BUFFER_BYTES = 64 * 1024 };

static uint8_t *map_shared(int fd)
{
    void *map = mmap(NULL, BUFFER_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (map == MAP_FAILED)
        fail_syscall("mmap dma-buf");
    return map;
}

static void pattern(volatile uint8_t *map, unsigned phase, bool write)
{
    for (size_t i = 0; i < BUFFER_BYTES; ++i) {
        uint8_t expected = (uint8_t)((i * 131u) ^ (i >> 8) ^ (phase * 97u));
        if (write) {
            map[i] = expected;
        } else {
            uint8_t actual = map[i];
            if (actual != expected) {
                fprintf(stderr, "FAIL phase=%u offset=%zu got=%u expected=%u\n",
                        phase, i, (unsigned)actual, (unsigned)expected);
                exit(EXIT_FAILURE);
            }
        }
    }
}

static void map_gpu(int dma)
{
    int fd = new_as();
    const uint32_t pages = BUFFER_BYTES / GPU_PAGE;
    uint64_t va = reserve_4k(fd, pages);
    struct nvgpu_as_map_buffer_ex_args map = {
        .flags = NVGPU_AS_MAP_BUFFER_FLAGS_FIXED_OFFSET | NVGPU_AS_MAP_BUFFER_FLAGS_DIRECT_KIND_CTRL,
        .compr_kind = NV_KIND_INVALID, .incompr_kind = 0, // pitch-linear
        .dmabuf_fd = (uint32_t)dma, .page_size = GPU_PAGE, .mapping_size = BUFFER_BYTES,
        .offset = va,
    };
    CALL(fd, NVGPU_AS_IOCTL_MAP_BUFFER_EX, &map);
    require(map.offset == va, "fixed GPU mapping at reserved address");
    struct nvgpu_as_unmap_buffer_args unmap = {.offset = va};
    CALL(fd, NVGPU_AS_IOCTL_UNMAP_BUFFER, &unmap);
    release_4k(fd, va, pages);
    close_fd(fd);
    printf("gpu_map_unmap=pass va=%#" PRIx64 " pages=%u\n", va, pages);
}

int main(int argc, char **argv)
{
    bool with_as = argc == 2 && strcmp(argv[1], "--as-map") == 0;
    if (argc != 1 && !with_as) {
        fprintf(stderr, "usage: %s [--as-map]\n", argv[0]);
        return 2;
    }
    int nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (nvmap < 0)
        fail_syscall("open /dev/nvmap");
    struct nvmap_create_handle create = {.size = BUFFER_BYTES};
    CALL(nvmap, NVMAP_IOC_CREATE, &create);
    require(create.handle <= INT_MAX && (int)create.handle != nvmap, "NvMap handle fd");
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = SYSTEM_IOVMM,
        .flags = CPU_CACHEABLE, .align = GPU_PAGE,
    };
    CALL(nvmap, NVMAP_IOC_ALLOC, &alloc);
    struct nvmap_create_handle share = {.fd = -1, .handle = create.handle};
    CALL(nvmap, NVMAP_IOC_GET_FD, &share);
    require(share.fd >= 0 && share.fd != (int)create.handle && share.fd != nvmap,
            "GET_FD returned a separate descriptor");
    struct nvmap_handle_parameters p = {.handle = (uint32_t)share.fd};
    CALL(nvmap, NVMAP_IOC_PARAMETERS, &p);
    printf("nvmap bytes=%" PRIu64 " heap=%#" PRIx64 " align=%" PRIu64
           " coherency=%" PRIu64 " contiguous=%u\n", (uint64_t)p.size,
           (uint64_t)p.heap, (uint64_t)p.align, (uint64_t)p.coherency, (unsigned)p.contig);
    require(p.size == BUFFER_BYTES && p.heap == SYSTEM_IOVMM &&
            p.align >= GPU_PAGE && p.align % GPU_PAGE == 0, "system allocation parameters");

    uint8_t *original = map_shared((int)create.handle);
    uint8_t *alias = map_shared(share.fd);
    pattern(original, 1, true);
    pattern(alias, 1, false);
    pattern(alias, 2, true);
    pattern(original, 2, false);
    if (munmap(original, BUFFER_BYTES) < 0)
        fail_syscall("munmap original");
    // R32 FREE takes a scalar, removes the NvMap client reference and closes its fd.
    CALL(nvmap, NVMAP_IOC_FREE, (unsigned long)create.handle);
    pattern(alias, 2, false);
    if (with_as)
        map_gpu(share.fd);
    if (munmap(alias, BUFFER_BYTES) < 0)
        fail_syscall("munmap alias");
    close_fd(share.fd);
    close_fd(nvmap);
    printf("PASS nvmap cpu_alias_bytes=%u phases=2 gpu_map=%s\n",
           BUFFER_BYTES, with_as ? "tested" : "unrequested");
    return 0;
}
