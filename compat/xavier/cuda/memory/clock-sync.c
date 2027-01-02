// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include "memory.h"

int main(int argc, char **argv)
{
    if (argc != 1) {
        fprintf(stderr, "usage: %s\n", argv[0]);
        return 2;
    }
    int ctrl = open("/dev/nvhost-ctrl-gpu", O_RDWR | O_CLOEXEC);
    if (ctrl < 0)
        fail_syscall("open /dev/nvhost-ctrl-gpu");
    struct nvgpu_gpu_clk_info entry = {
        .clk_type = NVGPU_GPU_CLK_TYPE_ACTUAL,
        .clk_domain = NVGPU_GPU_CLK_DOMAIN_GPCCLK,
    };
    struct nvgpu_gpu_clk_get_info_args q = {
        .flags = NVGPU_GPU_CLK_FLAG_SPECIFIC_DOMAINS,
        .num_entries = 1,
        .clk_info_entries = (uintptr_t)&entry,
    };
    CALL(ctrl, NVGPU_GPU_IOCTL_CLK_GET_INFO, &q);
    require(q.num_entries == 1 && entry.clk_type == NVGPU_GPU_CLK_TYPE_ACTUAL &&
            entry.clk_domain == NVGPU_GPU_CLK_DOMAIN_GPCCLK, "GPC clock response");
    printf("clock=gpc type=actual hz=%" PRIu64 "\n", (uint64_t)entry.freq_hz);
    close_fd(ctrl);

    int fd = new_as();
    struct nvgpu_as_get_sync_ro_map_args original = {0}, second = {0};
    CALL(fd, NVGPU_AS_IOCTL_GET_SYNC_RO_MAP, &original);
    require(original.sync_size == GPU_PAGE && original.base_gpuva &&
            original.base_gpuva % GPU_PAGE == 0, "aligned syncpoint base and stride");
    int other = dup(fd);
    if (other < 0)
        fail_syscall("dup AS");
    close_fd(fd);
    uint64_t va = reserve_4k(other, 2);
    CALL(other, NVGPU_AS_IOCTL_GET_SYNC_RO_MAP, &second);
    require(original.base_gpuva == second.base_gpuva && original.sync_size == second.sync_size,
            "syncpoint base survives dup, close and reservation");
    require(va + 2 * GPU_PAGE <= original.base_gpuva, "reservation below Xavier syncpoint region");
    release_4k(other, va, 2);
    close_fd(other);
    printf("PASS sync_ro_map=%#" PRIx64 " stride=%u duplicate=stable\n",
           (uint64_t)original.base_gpuva, original.sync_size);
    return 0;
}
