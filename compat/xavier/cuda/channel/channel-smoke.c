// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <linux/nvgpu.h>
#include <linux/nvmap.h>

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8, "Linux LP64");
_Static_assert(sizeof(struct nvgpu_channel_setup_bind_args) == 80, "R32 SETUP_BIND");
_Static_assert(sizeof(struct nvgpu_notification) == 16, "R32 notification record");
_Static_assert(sizeof(struct nvgpu_gpfifo) == 8, "Volta GPFIFO descriptor");
_Static_assert(__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "little-endian Volta words");

enum {
    PAGE_BYTES = 4096,
    QUEUE_ENTRIES = 64,
    NOTIFIER_OFFSET = 128,
    NVMAP_IOVMM = 1u << 30,
    NVMAP_CACHEABLE = 3,
};

static bool call(int fd, unsigned long request, void *arg, const char *name)
{
    int rc = ioctl(fd, request, arg);
    if (rc == 0)
        return true;
    if (rc < 0)
        perror(name);
    else
        fprintf(stderr, "FAIL %s returned %d\n", name, rc);
    return false;
}

#define CALL(fd, request, arg) call(fd, request, arg, #request)

static bool check_fd(unsigned int fd, const int *open_fds, size_t count, const char *name)
{
    if (fd > INT_MAX) {
        fprintf(stderr, "FAIL %s returned an invalid descriptor\n", name);
        return false;
    }
    for (size_t i = 0; i < count; ++i) {
        if ((int)fd == open_fds[i]) {
            fprintf(stderr, "FAIL %s returned an existing descriptor\n", name);
            return false;
        }
    }
    if (fcntl((int)fd, F_GETFD) < 0) {
        perror(name);
        return false;
    }
    return true;
}

static bool check_notifier(int channel)
{
    int nvmap = -1, dma = -1;
    void *page = MAP_FAILED;
    bool ok = false;

    nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (nvmap < 0) {
        perror("open /dev/nvmap");
        goto out;
    }
    struct nvmap_create_handle create = {.size = PAGE_BYTES, .handle = UINT32_MAX};
    const int existing[] = {nvmap, channel};
    if (!CALL(nvmap, NVMAP_IOC_CREATE, &create) ||
        !check_fd(create.handle, existing, 2, "NvMap CREATE"))
        goto out;
    dma = (int)create.handle;
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = NVMAP_IOVMM,
        .flags = NVMAP_CACHEABLE, .align = PAGE_BYTES,
    };
    if (!CALL(nvmap, NVMAP_IOC_ALLOC, &alloc))
        goto out;
    page = mmap(NULL, PAGE_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, dma, 0);
    if (page == MAP_FAILED) {
        perror("mmap notifier dma-buf");
        goto out;
    }
    memset(page, 0xa5, PAGE_BYTES);
    struct nvgpu_set_error_notifier notifier = {
        .offset = NOTIFIER_OFFSET, .size = sizeof(struct nvgpu_notification),
        .mem = create.handle,
    };
    if (!CALL(channel, NVGPU_IOCTL_CHANNEL_SET_ERROR_NOTIFIER, &notifier))
        goto out;

    const volatile uint8_t *bytes = page;
    const size_t end = NOTIFIER_OFFSET + sizeof(struct nvgpu_notification);
    for (size_t i = 0; i < PAGE_BYTES; ++i) {
        uint8_t expected = i >= NOTIFIER_OFFSET && i < end ? 0 : 0xa5;
        if (bytes[i] != expected) {
            fprintf(stderr, "FAIL notifier initialization at offset %zu\n", i);
            goto out;
        }
    }
    printf("notifier=pass offset=%d bytes=%zu guards=unchanged\n",
           NOTIFIER_OFFSET, sizeof(struct nvgpu_notification));
    ok = true;

out:
    if (page != MAP_FAILED && munmap(page, PAGE_BYTES) < 0) {
        perror("munmap notifier dma-buf");
        ok = false;
    }
    // SET_ERROR_NOTIFIER retains its own dma-buf reference until channel close.
    if (dma >= 0 && close(dma) < 0) {
        perror("close notifier dma-buf");
        ok = false;
    }
    if (nvmap >= 0 && close(nvmap) < 0) {
        perror("close /dev/nvmap");
        ok = false;
    }
    return ok;
}

enum {
    SUBMIT_PAGES = 2,
    SUBMIT_BYTES = SUBMIT_PAGES * PAGE_BYTES,
    REPORT_WORD = 32,
    SUBMIT_TIMEOUT_MS = 5000,
    VOLTA_COMPUTE_A = 0xc3c0,
};

struct submit_buffer {
    int nvmap, dma, fence;
    void *cpu;
    uint64_t va;
    bool mapped;
};

static bool close_checked(int fd, const char *name)
{
    if (fd < 0 || close(fd) == 0)
        return true;
    perror(name);
    return false;
}

// Call after closing the channel so an error or timeout cannot free in-flight pages.
static bool release_submit(int as, const struct submit_buffer *s)
{
    bool ok = true;
    if (s->mapped) {
        struct nvgpu_as_unmap_buffer_args unmap = {.offset = s->va};
        ok = CALL(as, NVGPU_AS_IOCTL_UNMAP_BUFFER, &unmap);
    }
    if (s->va) {
        struct nvgpu_as_free_space_args space = {
            .offset = s->va, .pages = SUBMIT_PAGES, .page_size = PAGE_BYTES,
        };
        if (!CALL(as, NVGPU_AS_IOCTL_FREE_SPACE, &space))
            ok = false;
    }
    if (s->cpu != MAP_FAILED && munmap(s->cpu, SUBMIT_BYTES) < 0) {
        perror("munmap submit dma-buf");
        ok = false;
    }
    if (!close_checked(s->fence, "close sync_file"))
        ok = false;
    if (!close_checked(s->dma, "close submit dma-buf"))
        ok = false;
    if (!close_checked(s->nvmap, "close /dev/nvmap"))
        ok = false;
    return ok;
}

static bool submit_memory(int as, bool coherent, struct submit_buffer *s)
{
    s->nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (s->nvmap < 0) {
        perror("open /dev/nvmap");
        return false;
    }
    struct nvmap_create_handle create = {.size = SUBMIT_BYTES, .handle = UINT32_MAX};
    const int existing[] = {s->nvmap, as};
    if (!CALL(s->nvmap, NVMAP_IOC_CREATE, &create) ||
        !check_fd(create.handle, existing, 2, "NvMap submit CREATE"))
        return false;
    s->dma = (int)create.handle;
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = NVMAP_IOVMM,
        .flags = NVMAP_CACHEABLE, .align = PAGE_BYTES,
    };
    if (!CALL(s->nvmap, NVMAP_IOC_ALLOC, &alloc))
        return false;
    s->cpu = mmap(NULL, SUBMIT_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, s->dma, 0);
    if (s->cpu == MAP_FAILED) {
        perror("mmap submit dma-buf");
        return false;
    }

    struct nvgpu_as_alloc_space_args space = {.pages = SUBMIT_PAGES, .page_size = PAGE_BYTES};
    if (!CALL(as, NVGPU_AS_IOCTL_ALLOC_SPACE, &space))
        return false;
    s->va = space.o_a.offset;
    if (!s->va || s->va % PAGE_BYTES || s->va > (UINT64_C(1) << 40) - SUBMIT_BYTES) {
        fprintf(stderr, "FAIL submit VA is outside the Volta page-aligned aperture\n");
        return false;
    }
    struct nvgpu_as_map_buffer_ex_args map = {
        .flags = NVGPU_AS_MAP_BUFFER_FLAGS_DIRECT_KIND_CTRL |
                 NVGPU_AS_MAP_BUFFER_FLAGS_FIXED_OFFSET |
                 (coherent ? NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT : 0),
        .compr_kind = NV_KIND_INVALID, .incompr_kind = 0,
        .dmabuf_fd = create.handle, .page_size = PAGE_BYTES,
        .mapping_size = SUBMIT_BYTES, .offset = s->va,
    };
    if (!CALL(as, NVGPU_AS_IOCTL_MAP_BUFFER_EX, &map))
        return false;
    s->mapped = true;
    if (map.offset != s->va) {
        fprintf(stderr, "FAIL MAP_BUFFER_EX did not honor the reserved VA\n");
        return false;
    }
    return true;
}

static bool cache_submit(const struct submit_buffer *s, size_t start, uint32_t len, int op)
{
    struct nvmap_cache_op cache = {
        .addr = (uintptr_t)s->cpu + start, .handle = (uint32_t)s->dma, .len = len, .op = op,
    };
    return CALL(s->nvmap, NVMAP_IOC_CACHE, &cache);
}

static int64_t monotonic_ms(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0) {
        perror("clock_gettime");
        return -1;
    }
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static bool wait_report(const struct submit_buffer *s, uint32_t token)
{
    int64_t start = monotonic_ms();
    if (start < 0)
        return false;
    const int64_t deadline = start + SUBMIT_TIMEOUT_MS;
    const volatile uint32_t *report = (const uint32_t *)s->cpu + PAGE_BYTES / sizeof(*report);
    for (;;) {
        int64_t now = monotonic_ms();
        if (now < 0)
            return false;
        if (now >= deadline) {
            fprintf(stderr, "FAIL submit completion timed out\n");
            return false;
        }
        if (s->fence >= 0) {
            struct pollfd pfd = {.fd = s->fence, .events = POLLIN};
            int rc = poll(&pfd, 1, (int)(deadline - now));
            if (rc < 0 && errno == EINTR)
                continue;
            if (rc < 0) {
                perror("poll sync_file");
                return false;
            }
            if (rc != 1 || pfd.revents != POLLIN) {
                fprintf(stderr, "FAIL sync_file poll rc=%d revents=%#x\n",
                        rc, (unsigned int)pfd.revents);
                return false;
            }
        }
        if (!cache_submit(s, PAGE_BYTES, PAGE_BYTES, NVMAP_CACHE_OP_INV))
            return false;
        if (report[REPORT_WORD] == token)
            break;
        if (s->fence >= 0) {
            fprintf(stderr, "FAIL sync_file signaled before the release was visible\n");
            return false;
        }
        const struct timespec nap = {.tv_nsec = 1000000};
        (void)nanosleep(&nap, NULL);
    }
    for (size_t i = 0; i < PAGE_BYTES / sizeof(*report); ++i) {
        uint32_t expected = i == REPORT_WORD ? token : UINT32_C(0xa5a5a5a5);
        if (report[i] != expected) {
            fprintf(stderr, "FAIL submit report guard word %zu\n", i);
            return false;
        }
    }
    return true;
}

// NVIDIA open-gpu-doc classes/host/clc36f.h defines the Volta methods and fields.
static uint32_t increment(uint32_t method, uint32_t words)
{
    return (UINT32_C(1) << 29) | (words << 16) | (method / 4);
}

static bool check_submit(int ctrl, int as, int channel, struct submit_buffer *s)
{
    struct nvgpu_gpu_characteristics gpu = {0};
    struct nvgpu_gpu_get_characteristics query = {
        .gpu_characteristics_buf_addr = (uintptr_t)&gpu,
        .gpu_characteristics_buf_size = sizeof(gpu),
    };
    if (!CALL(ctrl, NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, &query))
        return false;
    if (gpu.compute_class != VOLTA_COMPUTE_A) {
        fprintf(stderr, "FAIL expected Volta compute class, found %#x\n", gpu.compute_class);
        return false;
    }
    struct nvgpu_alloc_obj_ctx_args object = {.class_num = gpu.compute_class};
    if (!CALL(channel, NVGPU_IOCTL_CHANNEL_ALLOC_OBJ_CTX, &object) ||
        !submit_memory(as, (gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_IO_COHERENCE) != 0, s))
        return false;

    const uint32_t token = UINT32_C(0x93d4087b);
    const uint64_t report_va = s->va + PAGE_BYTES + REPORT_WORD * 4;
    const uint32_t packet[] = {
        // SEM_ADDR_LO, SEM_ADDR_HI and SEM_PAYLOAD_LO.
        increment(0x5c, 3), (uint32_t)report_va, (uint32_t)(report_va >> 32), token,
        // SEM_EXECUTE RELEASE with WFI, one payload word and no timestamp.
        increment(0x6c, 1), 1 | (1u << 20),
    };
    memset(s->cpu, 0xa5, SUBMIT_BYTES);
    memcpy(s->cpu, packet, sizeof(packet));
    if (!cache_submit(s, 0, SUBMIT_BYTES, NVMAP_CACHE_OP_WB_INV))
        return false;

    const struct nvgpu_gpfifo entry = {
        .entry0 = (uint32_t)s->va,
        .entry1 = (uint32_t)(s->va >> 32) | ((sizeof(packet) / sizeof(packet[0])) << 10),
    };
    const bool sync_file = (gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_SYNC_FENCE_FDS) != 0;
    struct nvgpu_submit_gpfifo_args submit = {
        .gpfifo = (uintptr_t)&entry,
        .num_entries = 1,
        .flags = NVGPU_SUBMIT_GPFIFO_FLAGS_HW_FORMAT |
                 (sync_file ? NVGPU_SUBMIT_GPFIFO_FLAGS_FENCE_GET |
                              NVGPU_SUBMIT_GPFIFO_FLAGS_SYNC_FENCE : 0),
        .fence = {.id = UINT32_MAX},
    };
    if (!CALL(channel, NVGPU_IOCTL_CHANNEL_SUBMIT_GPFIFO, &submit))
        return false;
    if (sync_file) {
        const int existing[] = {ctrl, as, channel, s->nvmap, s->dma};
        if (!check_fd(submit.fence.id, existing, sizeof(existing) / sizeof(existing[0]),
                      "SUBMIT_GPFIFO sync_file"))
            return false;
        s->fence = (int)submit.fence.id;
    }
    if (!wait_report(s, token))
        return false;
    printf("submit=pass class=%#x release=%#" PRIx32 " completion=%s guards=unchanged\n",
           gpu.compute_class, token, sync_file ? "sync_file-poll" : "semaphore");
    return true;
}

int main(int argc, char **argv)
{
    bool with_notifier = argc == 2 && strcmp(argv[1], "--notifier") == 0;
    bool with_submit = argc == 2 && strcmp(argv[1], "--submit") == 0;
    if (argc != 1 && !with_notifier && !with_submit) {
        fprintf(stderr, "usage: %s [--notifier | --submit]\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);

    enum { CTRL, AS, TSG, CHANNEL, FD_COUNT };
    int fds[FD_COUNT] = {-1, -1, -1, -1};
    bool bound = false, ok = false;
    struct submit_buffer submission = {.nvmap = -1, .dma = -1, .fence = -1,
                                       .cpu = MAP_FAILED};

    fds[CTRL] = open("/dev/nvhost-ctrl-gpu", O_RDWR | O_CLOEXEC);
    if (fds[CTRL] < 0) {
        perror("open /dev/nvhost-ctrl-gpu");
        goto out;
    }
    struct nvgpu_alloc_as_args as = {.as_fd = -1};
    if (!CALL(fds[CTRL], NVGPU_GPU_IOCTL_ALLOC_AS, &as) ||
        !check_fd((unsigned int)as.as_fd, fds, AS, "ALLOC_AS"))
        goto out;
    fds[AS] = as.as_fd;

    struct nvgpu_gpu_open_tsg_args tsg = {.tsg_fd = UINT32_MAX};
    if (!CALL(fds[CTRL], NVGPU_GPU_IOCTL_OPEN_TSG, &tsg) ||
        !check_fd(tsg.tsg_fd, fds, TSG, "OPEN_TSG"))
        goto out;
    fds[TSG] = (int)tsg.tsg_fd;

    struct nvgpu_gpu_open_channel_args channel = {.in.runlist_id = -1};
    if (!CALL(fds[CTRL], NVGPU_GPU_IOCTL_OPEN_CHANNEL, &channel) ||
        !check_fd((unsigned int)channel.out.channel_fd, fds, CHANNEL, "OPEN_CHANNEL"))
        goto out;
    fds[CHANNEL] = channel.out.channel_fd;
    puts("open=pass as=kernel-managed runlist=primary-graphics");

    struct nvgpu_tsg_bind_channel_ex_args tsg_bind = {.channel_fd = fds[CHANNEL]};
    if (!CALL(fds[TSG], NVGPU_TSG_IOCTL_BIND_CHANNEL_EX, &tsg_bind))
        goto out;
    bound = true;
    struct nvgpu_as_bind_channel_args as_bind = {.channel_fd = (uint32_t)fds[CHANNEL]};
    if (!CALL(fds[AS], NVGPU_AS_IOCTL_BIND_CHANNEL, &as_bind))
        goto out;
    puts("bind=pass veid=0 tsg=bound as=bound");

    struct nvgpu_channel_setup_bind_args setup = {
        .num_gpfifo_entries = QUEUE_ENTRIES,
        .userd_dmabuf_fd = -1,
        .gpfifo_dmabuf_fd = -1,
    };
    if (!CALL(fds[CHANNEL], NVGPU_IOCTL_CHANNEL_SETUP_BIND, &setup))
        goto out;
    printf("queue=pass mode=kernel entries=%d\n", QUEUE_ENTRIES);

    if (with_notifier && !check_notifier(fds[CHANNEL]))
        goto out;
    if (with_submit && !check_submit(fds[CTRL], fds[AS], fds[CHANNEL], &submission))
        goto out;
    ok = true;

out:
    if (bound) {
        if (CALL(fds[TSG], NVGPU_TSG_IOCTL_UNBIND_CHANNEL, &fds[CHANNEL]))
            puts("unbind=pass");
        else
            ok = false;
    }
    for (int i = FD_COUNT - 1; i >= 0; --i) {
        if (i == AS && with_submit && !release_submit(fds[AS], &submission))
            ok = false;
        if (fds[i] >= 0 && close(fds[i]) < 0) {
            perror("close GPU descriptor");
            ok = false;
        }
    }
    if (!ok)
        return EXIT_FAILURE;
    if (with_submit)
        puts("PASS channel setup=kernel-mediated submit=tested");
    else
        printf("PASS channel setup=kernel-mediated notifier=%s\n",
               with_notifier ? "tested" : "unrequested");
    return EXIT_SUCCESS;
}
