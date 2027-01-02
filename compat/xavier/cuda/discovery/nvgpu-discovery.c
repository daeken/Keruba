// SPDX-License-Identifier: MIT
// Read-only queries using NVIDIA's Jetson Linux R32.6.1 UAPI headers.
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include <linux/nvgpu.h>
#include <linux/nvhost_ioctl.h>
#include <linux/nvmap.h>

#define U64(v) ((uint64_t)(v))
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
#define PTR(p) ((uint64_t)(uintptr_t)(p))
#define ABI_ASSERT(request, kind, number, bytes) \
    _Static_assert(_IOC_TYPE(request) == (kind) && _IOC_NR(request) == (number) && \
                   _IOC_SIZE(request) == (bytes), #request " does not match R32.6.1 LP64")

#define REQUESTS(X) \
    X(NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, 'G', 0x05, 0x10, query) \
    X(NVGPU_GPU_IOCTL_GET_TPC_MASKS,       'G', 0x0a, 0x10, query) \
    X(NVGPU_GPU_IOCTL_GET_FBP_L2_MASKS,    'G', 0x26, 0x10, query) \
    X(NVGPU_GPU_IOCTL_NUM_VSMS,           'G', 0x12, 0x08, query) \
    X(NVGPU_GPU_IOCTL_VSMS_MAPPING,       'G', 0x13, 0x08, query) \
    X(NVGPU_GPU_IOCTL_ZCULL_GET_CTX_SIZE,  'G', 0x01, 0x04, query) \
    X(NVGPU_GPU_IOCTL_ZCULL_GET_INFO,      'G', 0x02, 0x28, query) \
    X(NVGPU_GPU_IOCTL_GET_ENGINE_INFO,    'G', 0x1a, 0x10, query) \
    X(NVGPU_GPU_IOCTL_CLK_GET_RANGE,      'G', 0x1c, 0x10, query) \
    X(NVGPU_GPU_IOCTL_CLK_GET_VF_POINTS,  'G', 0x1d, 0x18, query) \
    X(NVGPU_GPU_IOCTL_ALLOC_AS,           'G', 0x08, 0x10, excluded) \
    X(NVHOST_IOCTL_CTRL_GET_VERSION,      'H', 0x07, 0x04, query) \
    X(NVHOST_IOCTL_CTRL_GET_CHARACTERISTICS, 'H', 0x0e, 0x10, query) \
    X(NVHOST_IOCTL_CTRL_POLL_FD_CREATE,   'H', 0x10, 0x08, excluded) \
    X(NVMAP_IOC_GET_AVAILABLE_HEAPS,      'N', 0x19, 0x08, query) \
    X(NVMAP_IOC_QUERY_HEAP_PARAMS,        'N', 0x69, 0x28, query)

#define CHECK(request, kind, number, bytes, scope) ABI_ASSERT(request, kind, number, bytes);
REQUESTS(CHECK)
#undef CHECK

_Static_assert(sizeof(void *) == 8, "requires the Linux LP64 ABI");
_Static_assert(sizeof(struct nvgpu_gpu_get_engine_info_item) == 16, "engine entry");
_Static_assert(sizeof(struct nvgpu_gpu_vsms_mapping_entry) == 2, "VSMS entry");
_Static_assert(offsetof(struct nvmap_query_heap_params, total) == 16, "heap total alignment");

struct probe {
    int fd;
    bool failed;
};

static void abi(void)
{
#define SHOW(request, kind, number, bytes, scope) \
    printf("abi name=%s word=0x%08lx type=0x%02x number=0x%02x size=0x%02x direction=%lu scope=%s\n", \
           #request, (unsigned long)(request), (kind), (number), (bytes), \
           (unsigned long)_IOC_DIR(request), #scope);
    REQUESTS(SHOW)
#undef SHOW
    printf("layout gpu_characteristics=%zu host_characteristics=%zu sm_entry=%zu engine_entry=%zu\n",
           sizeof(struct nvgpu_gpu_characteristics), sizeof(struct nvhost_characteristics),
           sizeof(struct nvgpu_gpu_vsms_mapping_entry), sizeof(struct nvgpu_gpu_get_engine_info_item));
}

static bool query(struct probe *p, const char *name, unsigned long request, void *args,
                  bool optional)
{
    int rc;
    do {
        rc = ioctl(p->fd, request, args);
    } while (rc < 0 && errno == EINTR);
    if (rc >= 0) {
        printf("ioctl name=%s status=ok rc=%d\n", name, rc);
        return true;
    }
    int error = errno;
    bool unavailable = optional && (error == ENOTTY || error == EINVAL ||
                                    error == ENOSYS || error == EOPNOTSUPP);
    printf("ioctl name=%s status=%s errno=%d\n", name, unavailable ? "unavailable" : "error", error);
    if (!unavailable)
        p->failed = true;
    return false;
}

#define QUERY(p, request, args) query(p, #request, request, args, false)
#define OPTIONAL(p, request, args) query(p, #request, request, args, true)

static bool extent(struct probe *p, const char *name, size_t size, size_t item, size_t capacity)
{
    if (size <= capacity && size % item == 0)
        return true;
    fprintf(stderr, "Invalid %s length %zu (item %zu, capacity %zu)\n", name, size, item, capacity);
    p->failed = true;
    return false;
}

static void gpu_identity(struct probe *p)
{
    struct nvgpu_gpu_characteristics info = {0};
    struct nvgpu_gpu_get_characteristics request = {
        .gpu_characteristics_buf_size = sizeof(info),
        .gpu_characteristics_buf_addr = PTR(&info),
    };
    if (!QUERY(p, NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, &request))
        return;
    if (request.gpu_characteristics_buf_size < offsetof(struct nvgpu_gpu_characteristics, max_freq)
                                                + sizeof(info.max_freq)) {
        fprintf(stderr, "GPU characteristics only returned %" PRIu64 " bytes\n",
                U64(request.gpu_characteristics_buf_size));
        p->failed = true;
        return;
    }
    printf("gpu chip=\"%.8s\" arch=0x%x impl=0x%x rev=0x%x bus=0x%x flags=0x%" PRIx64
           " bytes=%" PRIu64 "\n", (const char *)info.chipname, info.arch, info.impl, info.rev,
           info.bus_type, U64(info.flags), U64(request.gpu_characteristics_buf_size));
    printf("gpu_topology num_gpc=%u gpc_mask=0x%x tpc_per_gpc_max=%u fbp_mask=0x%x "
           "num_ltc=%u lts_per_ltc=%u sm=0x%x spa=0x%x warps_per_sm=%u\n",
           info.num_gpc, info.gpc_mask, info.num_tpc_per_gpc, info.fbp_en_mask, info.num_ltc,
           info.lts_per_ltc, info.sm_arch_sm_version, info.sm_arch_spa_version, info.sm_arch_warp_count);
    printf("gpu_memory l2_bytes=%" PRIu64 " onboard_bytes=%" PRIu64 " max_freq_hz=%" PRIu64
           " big_page=%u big_page_mask=0x%x compression_page=%u va_bits=%u\n",
           U64(info.L2_cache_size), U64(info.on_board_video_memory_size), U64(info.max_freq),
           info.big_page_size, info.available_big_page_sizes, info.compression_page_size,
           (unsigned)info.gpu_va_bit_count);
    printf("gpu_classes twod=0x%x threed=0x%x compute=0x%x gpfifo=0x%x inline=0x%x dma_copy=0x%x\n",
           info.twod_class, info.threed_class, info.compute_class, info.gpfifo_class,
           info.inline_to_memory_class, info.dma_copy_class);
    printf("gpu_ioctl_last ctrl=%d tsg=%d debug=%d channel=%d as=%d\n", info.gpu_ioctl_nr_last,
           info.tsg_ioctl_nr_last, info.dbg_gpu_ioctl_nr_last, info.ioctl_channel_nr_last,
           info.as_ioctl_nr_last);
}

static void gpu_masks(struct probe *p)
{
    uint32_t tpc[32] = {0}, l2[32] = {0};
    struct nvgpu_gpu_get_tpc_masks_args tm = {
        .mask_buf_size = sizeof(tpc), .mask_buf_addr = PTR(tpc),
    };
    struct nvgpu_gpu_get_fbp_l2_masks_args lm = {
        .mask_buf_size = sizeof(l2), .mask_buf_addr = PTR(l2),
    };
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_GET_TPC_MASKS, &tm) &&
        extent(p, "TPC masks", tm.mask_buf_size, sizeof(*tpc), sizeof(tpc))) {
        for (size_t i = 0; i < tm.mask_buf_size / sizeof(*tpc); ++i)
            printf("tpc_mask gpc=%zu value=0x%" PRIx32 "\n", i, tpc[i]);
    }
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_GET_FBP_L2_MASKS, &lm) &&
        extent(p, "L2 masks", lm.mask_buf_size, sizeof(*l2), sizeof(l2))) {
        for (size_t i = 0; i < lm.mask_buf_size / sizeof(*l2); ++i)
            printf("fbp_l2_mask fbp=%zu value=0x%" PRIx32 "\n", i, l2[i]);
    }

    struct nvgpu_gpu_num_vsms count = {0};
    struct nvgpu_gpu_vsms_mapping_entry entries[256] = {{0}};
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_NUM_VSMS, &count) &&
        extent(p, "VSMS count", count.num_vsms, 1, ARRAY_SIZE(entries))) {
        printf("vsms count=%u\n", count.num_vsms);
        struct nvgpu_gpu_vsms_mapping map = {.vsms_map_buf_addr = PTR(entries)};
        if (count.num_vsms && OPTIONAL(p, NVGPU_GPU_IOCTL_VSMS_MAPPING, &map)) {
            for (size_t i = 0; i < count.num_vsms; ++i)
                printf("vsm index=%zu gpc=%u tpc=%u\n", i, (unsigned)entries[i].gpc_index,
                       (unsigned)entries[i].tpc_index);
        }
    }
}

static void gpu_geometry(struct probe *p)
{
    struct nvgpu_gpu_zcull_get_ctx_size_args ctx = {0};
    struct nvgpu_gpu_zcull_get_info_args z = {0};
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_ZCULL_GET_CTX_SIZE, &ctx))
        printf("zcull_context bytes=%u\n", ctx.size);
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_ZCULL_GET_INFO, &z))
        printf("zcull width_align=%u height_align=%u pixel_squares=%u aliquots=%u "
               "region_mult=%u region_header=%u subregion_header=%u subregion_width_align=%u "
               "subregion_height_align=%u subregion_count=%u\n", z.width_align_pixels,
               z.height_align_pixels, z.pixel_squares_by_aliquots, z.aliquot_total,
               z.region_byte_multiplier, z.region_header_size, z.subregion_header_size,
               z.subregion_width_align_pixels, z.subregion_height_align_pixels, z.subregion_count);

    struct nvgpu_gpu_get_engine_info_item engines[32] = {{0}};
    struct nvgpu_gpu_get_engine_info_args request = {
        .engine_info_buf_size = sizeof(engines), .engine_info_buf_addr = PTR(engines),
    };
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_GET_ENGINE_INFO, &request) &&
        extent(p, "engine list", request.engine_info_buf_size, sizeof(*engines), sizeof(engines))) {
        for (size_t i = 0; i < request.engine_info_buf_size / sizeof(*engines); ++i)
            printf("engine index=%zu id=%u instance=%u runlist=%d\n", i, engines[i].engine_id,
                   engines[i].engine_instance, engines[i].runlist_id);
    }
}

static void gpu_clocks(struct probe *p)
{
    struct nvgpu_gpu_clk_range ranges[16] = {{0}};
    struct nvgpu_gpu_clk_range_args range = {0};
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_CLK_GET_RANGE, &range) && range.num_entries &&
        extent(p, "clock count", range.num_entries, 1, ARRAY_SIZE(ranges))) {
        size_t capacity = range.num_entries;
        range.clk_range_entries = PTR(ranges);
        if (OPTIONAL(p, NVGPU_GPU_IOCTL_CLK_GET_RANGE, &range) &&
            extent(p, "returned clocks", range.num_entries, 1, capacity)) {
            for (size_t i = 0; i < range.num_entries; ++i)
                printf("clock domain=%u min_hz=%" PRIu64 " max_hz=%" PRIu64 "\n",
                       ranges[i].clk_domain, U64(ranges[i].min_hz), U64(ranges[i].max_hz));
        }
    }

    struct nvgpu_gpu_clk_vf_point points[512] = {{0}};
    struct nvgpu_gpu_clk_vf_points_args vf = {.clk_domain = NVGPU_GPU_CLK_DOMAIN_GPCCLK};
    if (OPTIONAL(p, NVGPU_GPU_IOCTL_CLK_GET_VF_POINTS, &vf) && vf.max_entries &&
        extent(p, "VF capacity", vf.max_entries, 1, ARRAY_SIZE(points))) {
        size_t capacity = vf.max_entries;
        vf.clk_vf_point_entries = PTR(points);
        if (OPTIONAL(p, NVGPU_GPU_IOCTL_CLK_GET_VF_POINTS, &vf) &&
            extent(p, "VF count", vf.num_entries, 1, capacity)) {
            for (size_t i = 0; i < vf.num_entries; ++i)
                printf("vf domain=%u index=%zu hz=%" PRIu64 "\n",
                       vf.clk_domain, i, U64(points[i].freq_hz));
        }
    }
}

static void gpu(struct probe *p)
{
    gpu_identity(p);
    gpu_masks(p);
    gpu_geometry(p);
    gpu_clocks(p);
}

static void nvhost(struct probe *p)
{
    struct nvhost_get_param_args version = {0};
    if (QUERY(p, NVHOST_IOCTL_CTRL_GET_VERSION, &version))
        printf("nvhost_version value=%u\n", version.value);

    struct nvhost_characteristics info = {0};
    struct nvhost_ctrl_get_characteristics request = {
        .nvhost_characteristics_buf_size = sizeof(info),
        .nvhost_characteristics_buf_addr = PTR(&info),
    };
    if (!QUERY(p, NVHOST_IOCTL_CTRL_GET_CHARACTERISTICS, &request))
        return;
    if (request.nvhost_characteristics_buf_size < offsetof(struct nvhost_characteristics, padding)) {
        fprintf(stderr, "Host1x characteristics only returned %" PRIu64 " bytes\n",
                U64(request.nvhost_characteristics_buf_size));
        p->failed = true;
    } else {
        printf("nvhost flags=0x%" PRIx64 " mutexes=%u syncpts=%u syncpts_base=%u "
               "syncpts_limit=%u hw_syncpts=%u bytes=%" PRIu64 "\n", U64(info.flags),
               info.num_mlocks, info.num_syncpts, info.syncpts_base, info.syncpts_limit,
               info.num_hw_pts, U64(request.nvhost_characteristics_buf_size));
    }
}

static void nvmap(struct probe *p)
{
    struct nvmap_available_heaps mask = {0};
    if (!QUERY(p, NVMAP_IOC_GET_AVAILABLE_HEAPS, &mask))
        return;
    printf("nvmap_heaps mask=0x%" PRIx64 "\n", U64(mask.heaps));
    for (unsigned bit = 0; bit < 32; ++bit) {
        uint32_t heap = UINT32_C(1) << bit;
        if (!(mask.heaps & heap))
            continue;
        struct nvmap_query_heap_params request = {.heap_mask = heap};
        if (OPTIONAL(p, NVMAP_IOC_QUERY_HEAP_PARAMS, &request))
            printf("nvmap_heap bit=%u mask=0x%x flags=0x%x contiguous=%u "
                   "total_bytes=%" PRIu64 " free_bytes=%" PRIu64 " largest_free_bytes=%" PRIu64 "\n",
                   bit, request.heap_mask, request.flags, (unsigned)request.contig, U64(request.total),
                   U64(request.free), U64(request.largest_free_block));
    }
}

static bool probe(const char *path, void (*read)(struct probe *))
{
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        int error = errno;
        printf("device path=%s status=error errno=%d\n", path, error);
        return false;
    }
    printf("device path=%s status=open\n", path);
    struct probe p = {.fd = fd};
    read(&p);
    if (close(fd)) {
        perror("close");
        p.failed = true;
    }
    return !p.failed;
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--abi")) {
        abi();
        return 0;
    }
    if (argc != 1) {
        fprintf(stderr, "usage: %s [--abi]\n", argv[0]);
        return argc == 2 && !strcmp(argv[1], "--help") ? 0 : 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    puts("reference=jetson-linux-r32.6.1-uapi");
    bool ok_gpu = probe("/dev/nvhost-ctrl-gpu", gpu);
    bool ok_host = probe("/dev/nvhost-ctrl", nvhost);
    bool ok_map = probe("/dev/nvmap", nvmap);
    bool passed = ok_gpu && ok_host && ok_map;
    printf("discovery=%s\n", passed ? "complete" : "incomplete");
    return passed ? 0 : 1;
}
