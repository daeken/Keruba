// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L

#include "../memory/memory.h"
#include <limits.h>
#include <string.h>
#include <linux/nvmap.h>

enum { IOVMM = 1u << 30, CPU_CACHEABLE = 3, BACKING_BYTES = 2 * GPU_PAGE, SPARSE_PAGES = 4 };

static int as_open(int ctrl, bool managed)
{
    struct nvgpu_alloc_as_args alloc = {
        .as_fd = -1,
        .flags = managed ? NVGPU_GPU_IOCTL_ALLOC_AS_FLAGS_USERSPACE_MANAGED : 0,
    };
    CALL(ctrl, NVGPU_GPU_IOCTL_ALLOC_AS, &alloc);
    require(alloc.as_fd >= 0 && alloc.as_fd != ctrl, "ALLOC_AS descriptor");
    return alloc.as_fd;
}

static struct nvgpu_as_va_region small_region(int as)
{
    struct nvgpu_as_get_va_regions_args q = {0};
    CALL(as, NVGPU_AS_IOCTL_GET_VA_REGIONS, &q);
    struct nvgpu_as_va_region regions[4] = {0};
    require(q.buf_size && q.buf_size <= sizeof(regions) && q.buf_size % sizeof(regions[0]) == 0,
            "whole VA region records within the probe limit");
    const uint32_t capacity = q.buf_size;
    q.buf_addr = (uintptr_t)regions;
    CALL(as, NVGPU_AS_IOCTL_GET_VA_REGIONS, &q);
    require(q.buf_size == capacity, "stable VA regions size");
    for (size_t i = 0; i < q.buf_size / sizeof(regions[0]); ++i) {
        const struct nvgpu_as_va_region *r = &regions[i];
        if (r->page_size == GPU_PAGE && r->pages >= 2 * SPARSE_PAGES && r->offset &&
            r->offset % GPU_PAGE == 0 && r->pages <= (UINT64_MAX - r->offset) / GPU_PAGE)
            return *r;
    }
    require(false, "available 4 KiB VA region");
    abort();
}

static uint64_t alloc_space(int as, struct nvgpu_as_va_region region, uint32_t pages,
                            bool sparse, uint64_t fixed)
{
    struct nvgpu_as_alloc_space_args a = {
        .pages = pages,
        .page_size = GPU_PAGE,
        .flags = (sparse ? NVGPU_AS_ALLOC_SPACE_FLAGS_SPARSE : 0) |
                 (fixed ? NVGPU_AS_ALLOC_SPACE_FLAGS_FIXED_OFFSET : 0),
        .o_a.offset = fixed,
    };
    CALL(as, NVGPU_AS_IOCTL_ALLOC_SPACE, &a);
    uint64_t va = a.o_a.offset;
    require(!fixed || va == fixed, "exact fixed reservation");
    require(va % GPU_PAGE == 0 && va >= region.offset && region.pages >= pages &&
            (va - region.offset) / GPU_PAGE <= region.pages - pages,
            "entire reservation in reported VA region");
    return va;
}

static int alloc_dma(int nvmap, int previous)
{
    struct nvmap_create_handle create = {.size = BACKING_BYTES, .handle = UINT32_MAX};
    CALL(nvmap, NVMAP_IOC_CREATE, &create);
    require(create.handle <= INT_MAX && (int)create.handle != nvmap &&
            (int)create.handle != previous && fcntl((int)create.handle, F_GETFD) >= 0,
            "new NvMap descriptor");
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = IOVMM, .flags = CPU_CACHEABLE, .align = GPU_PAGE,
    };
    CALL(nvmap, NVMAP_IOC_ALLOC, &alloc);
    return (int)create.handle;
}

enum {
    FIXED_KIND = NVGPU_AS_MAP_BUFFER_FLAGS_FIXED_OFFSET | NVGPU_AS_MAP_BUFFER_FLAGS_DIRECT_KIND_CTRL,
    SM_FLAGS = FIXED_KIND | NVGPU_AS_MAP_BUFFER_FLAGS_CACHEABLE | NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT,
};
_Static_assert(SM_FLAGS == 0x115 && NV_KIND_INVALID == -1 && GPU_PAGE == 4096,
               "R32 SM message mapping ABI");

static void map_kind(int as, int dma, uint64_t va, uint64_t offset, uint32_t flags, int16_t kind)
{
    struct nvgpu_as_map_buffer_ex_args map = {
        .flags = flags, .compr_kind = NV_KIND_INVALID, .incompr_kind = kind,
        .dmabuf_fd = (uint32_t)dma, .page_size = GPU_PAGE,
        .buffer_offset = offset, .mapping_size = GPU_PAGE, .offset = va,
    };
    CALL(as, NVGPU_AS_IOCTL_MAP_BUFFER_EX, &map);
    require(map.offset == va, "mapping kept its fixed VA");
}

static void map_page(int as, int dma, uint64_t va, uint64_t offset)
{
    map_kind(as, dma, va, offset, FIXED_KIND, 0);
}

static void unmap_page(int as, uint64_t va)
{
    struct nvgpu_as_unmap_buffer_args unmap = {.offset = va};
    CALL(as, NVGPU_AS_IOCTL_UNMAP_BUFFER, &unmap);
}

static void sm_message_mode(int ctrl, int nvmap)
{
    static const int16_t kinds[] = {0xca, 0xcb};
    int dma = alloc_dma(nvmap, -1);
    int as = as_open(ctrl, false);
    uint64_t va = alloc_space(as, small_region(as), 1, false, 0);
    for (size_t i = 0; i < sizeof(kinds) / sizeof(kinds[0]); ++i) {
        printf("sm-message kind=0x%x flags=0x%x page=%u\n",
               (unsigned)kinds[i], (unsigned)SM_FLAGS, (unsigned)GPU_PAGE);
        map_kind(as, dma, va, 0, SM_FLAGS, kinds[i]);
        unmap_page(as, va);
        puts("sm-message map_unmap=pass checking_pitch_reuse");
        map_kind(as, dma, va, 0, SM_FLAGS, 0);
        unmap_page(as, va);
        puts("sm-message pitch_reuse=pass");
    }
    release_4k(as, va, 1);
    close_fd(as);
    close_fd(dma);
}

static void basic_mode(int ctrl, int first, int other, bool managed)
{
    int as = as_open(ctrl, managed);
    struct nvgpu_as_va_region region = small_region(as);
    const uint64_t va = region.offset + 4 * GPU_PAGE;
    if (!managed)
        alloc_space(as, region, 1, false, va);

    map_page(as, first, va, GPU_PAGE);
    unmap_page(as, va);
    map_page(as, other, va, 0);
    unmap_page(as, va);
    if (managed)
        alloc_space(as, region, 1, false, va);
    release_4k(as, va, 1);
    close_fd(as);
    printf("PASS as=%s fixed_map=remapped reservation=%s\n",
           managed ? "userspace-managed" : "kernel-managed",
           managed ? "allocated-after-maps" : "allocated-before-map");
}

static void sparse_mode(int ctrl, int first, int other, bool managed)
{
    int as = as_open(ctrl, managed);
    struct nvgpu_as_va_region region = small_region(as);
    const uint64_t fixed = managed ? region.offset + 4 * GPU_PAGE : 0;
    uint64_t area = alloc_space(as, region, SPARSE_PAGES, true, fixed);
    const uint64_t left = area + GPU_PAGE, right = area + 3 * GPU_PAGE;

    map_page(as, first, left, GPU_PAGE);
    unmap_page(as, left);
    map_page(as, other, left, 0);
    map_page(as, first, right, 0);

    // Native FREE_SPACE drops both mappings belonging to the sparse reservation.
    release_4k(as, area, SPARSE_PAGES);

    alloc_space(as, region, SPARSE_PAGES, false, area);
    map_page(as, first, left, 0);
    map_page(as, other, right, GPU_PAGE);
    unmap_page(as, left);
    unmap_page(as, right);
    release_4k(as, area, SPARSE_PAGES);
    close_fd(as);
    printf("PASS as=%s sparse=%s pages=%d remap=pass free_with_mappings=pass reuse=pass\n",
           managed ? "userspace-managed" : "kernel-managed",
           managed ? "fixed" : "automatic", SPARSE_PAGES);
}

int main(int argc, char **argv)
{
    bool managed_only = argc == 2 && strcmp(argv[1], "--managed") == 0;
    bool sparse_only = argc == 2 && strcmp(argv[1], "--sparse") == 0;
    bool sm_message = argc == 2 && strcmp(argv[1], "--sm-message") == 0;
    if (argc != 1 && !managed_only && !sparse_only && !sm_message) {
        fprintf(stderr, "usage: %s [--managed | --sparse | --sm-message]\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    int ctrl = open("/dev/nvhost-ctrl-gpu", O_RDWR | O_CLOEXEC);
    if (ctrl < 0)
        fail_syscall("open /dev/nvhost-ctrl-gpu");
    int nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (nvmap < 0)
        fail_syscall("open /dev/nvmap");

    struct nvgpu_gpu_characteristics gpu = {0};
    struct nvgpu_gpu_get_characteristics query = {
        .gpu_characteristics_buf_addr = (uintptr_t)&gpu,
        .gpu_characteristics_buf_size = sizeof(gpu),
    };
    CALL(ctrl, NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, &query);
    if (sm_message) {
        require(gpu.arch == NVGPU_GPU_ARCH_GV110 && gpu.impl == NVGPU_GPU_IMPL_GV11B,
                "GV11B GPU for Volta SM message kinds");
        sm_message_mode(ctrl, nvmap);
        close_fd(nvmap);
        close_fd(ctrl);
        puts("PASS sm-message");
        return 0;
    }
    printf("advertised user_managed=%d sparse=%d\n",
           !!(gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_USERSPACE_MANAGED_AS),
           !!(gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_SPARSE_ALLOCS));

    int first = alloc_dma(nvmap, -1), other = alloc_dma(nvmap, first);
    if (!sparse_only) {
        basic_mode(ctrl, first, other, false);
        basic_mode(ctrl, first, other, true);
    }
    if (!managed_only)
        sparse_mode(ctrl, first, other, false);
    if (argc == 1)
        sparse_mode(ctrl, first, other, true);

    close_fd(other);
    close_fd(first);
    close_fd(nvmap);
    close_fd(ctrl);
    puts("PASS address-space modes");
    return 0;
}
