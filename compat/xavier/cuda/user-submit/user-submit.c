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
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <linux/nvgpu.h>
#include <linux/nvmap.h>

#if !defined(__aarch64__) || __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error This probe targets little-endian AArch64 Linux
#endif

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8, "Linux LP64");
_Static_assert(sizeof(struct nvgpu_channel_setup_bind_args) == 80, "R32 SETUP_BIND");
_Static_assert(sizeof(struct nvgpu_gpu_l2_fb_args) == 5 && NVGPU_GPU_IOCTL_FLUSH_L2 == 0xc005470cUL,
               "R32 packed L2 control ioctl");
_Static_assert(sizeof(struct nvgpu_event_id_ctrl_args) == 16, "R32 TSG_EVENT_ID_CTRL");
_Static_assert(sizeof(struct nvgpu_channel_wdt_args) == 8, "R32 CHANNEL_WDT");
_Static_assert(sizeof(struct nvgpu_gpfifo) == 8, "Volta GPFIFO");
_Static_assert(sizeof(int) == 4 && sizeof(struct nvgpu_gpu_set_deterministic_opts_args) == 16,
               "R32 deterministic policy ioctl");

enum {
    PAGE_BYTES = 4096,
    JOB_PAGES = 2,
    JOB_BYTES = JOB_PAGES * PAGE_BYTES,
    QUEUE_ENTRIES = 64,
    LANES = 5,
    GP_GET = 0x88 / 4,
    GP_PUT = 0x8c / 4,
    NOTIFY_CHANNEL_PENDING = 0x90 / 4,
    REPORT_WORD = 32,
    ATOMIC_WORD = 64,
    SEM_WORDS = 6,
    BASE_MAP_FLAGS = NVGPU_AS_MAP_BUFFER_FLAGS_DIRECT_KIND_CTRL |
                     NVGPU_AS_MAP_BUFFER_FLAGS_FIXED_OFFSET,
    ATOMIC_MAP_FLAGS = BASE_MAP_FLAGS | NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT |
                       NVGPU_AS_MAP_BUFFER_FLAGS_PLATFORM_ATOMIC,
    CACHED_MAP_FLAGS = BASE_MAP_FLAGS | NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT |
                       NVGPU_AS_MAP_BUFFER_FLAGS_CACHEABLE,
    TIMEOUT_MS = 5000,
    IOVMM = 1u << 30,
    CPU_CACHEABLE = 3,
    VOLTA_COMPUTE_A = 0xc3c0,
};
_Static_assert(CACHED_MAP_FLAGS == 0x115, "R32 coherent GPU-cacheable fixed mapping");
_Static_assert(ATOMIC_MAP_FLAGS == 0x311, "R32 coherent platform-atomic fixed mapping");
_Static_assert(2 * SEM_WORDS <= REPORT_WORD && REPORT_WORD < ATOMIC_WORD &&
               ATOMIC_WORD < PAGE_BYTES / 4, "single-page push and reports are disjoint");
// C36F SEM_EXECUTE: REDUCTION, IADD, UNSIGNED, 32-bit payload.
static const uint32_t host_iadd = 6u | (5u << 27) | (UINT32_C(1) << 31);
static const uint32_t atomic_seed = UINT32_C(0x12345670);
static const uint32_t atomic_addend = UINT32_C(0x29);
static const uint32_t release_value = UINT32_C(0x93d4087b);
static const uint32_t second_release = UINT32_C(0x64b19ea3);
static const uint32_t guard = UINT32_C(0xa5a5a5a5);

struct buffer {
    int fd;
    uint32_t bytes;
    void *cpu;
};

struct probe {
    int ctrl, as, tsg, channel, nvmap;
    bool bound, mapped, platform_atomic, cached;
    uint64_t job_va;
    void *doorbell;
    struct buffer userd, ring, job;
};

static const struct probe empty_probe = {
    .ctrl = -1, .as = -1, .tsg = -1, .channel = -1, .nvmap = -1, .doorbell = MAP_FAILED,
    .userd = {.fd = -1, .cpu = MAP_FAILED}, .ring = {.fd = -1, .cpu = MAP_FAILED},
    .job = {.fd = -1, .cpu = MAP_FAILED},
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

static bool new_fd(const struct probe *p, uint32_t raw, int *target)
{
    const int used[] = {p->ctrl, p->as, p->tsg, p->channel, p->nvmap,
                        p->userd.fd, p->ring.fd, p->job.fd};
    if (raw > INT_MAX)
        return false;
    int fd = (int)raw;
    for (size_t i = 0; i < sizeof(used) / sizeof(used[0]); ++i)
        if (fd == used[i])
            return false;
    if (fcntl(fd, F_GETFD) < 0)
        return false;
    *target = fd;
    return true;
}

static bool open_control(struct probe *p)
{
    p->ctrl = open("/dev/nvhost-ctrl-gpu", O_RDWR | O_CLOEXEC);
    if (p->ctrl < 0) {
        perror("open /dev/nvhost-ctrl-gpu");
        return false;
    }
    return true;
}

static bool open_space(struct probe *p, bool power_cycle, uint64_t *flags)
{
    if (!open_control(p))
        return false;
    struct nvgpu_gpu_characteristics gpu = {0};
    struct nvgpu_gpu_get_characteristics query = {
        .gpu_characteristics_buf_addr = (uintptr_t)&gpu,
        .gpu_characteristics_buf_size = sizeof(gpu),
    };
    if (!CALL(p->ctrl, NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, &query))
        return false;
    if (gpu.arch != NVGPU_GPU_ARCH_GV110 || gpu.impl != NVGPU_GPU_IMPL_GV11B ||
        gpu.compute_class != VOLTA_COMPUTE_A || !(gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_USERMODE_SUBMIT)) {
        fprintf(stderr, "FAIL driver does not advertise GV11B Volta userspace submission\n");
        return false;
    }
    const uint64_t policy = NVGPU_GPU_FLAGS_SUPPORT_DETERMINISTIC_OPTS |
                            NVGPU_GPU_FLAGS_SUPPORT_DETERMINISTIC_SUBMIT_NO_JOBTRACKING;
    if (power_cycle && (gpu.flags & policy) != policy) {
        fputs("FAIL --power-cycle requires deterministic channel and policy support\n", stderr);
        return false;
    }
    if ((p->platform_atomic || p->cached) && !(gpu.flags & NVGPU_GPU_FLAGS_SUPPORT_IO_COHERENCE)) {
        fprintf(stderr, "FAIL %s requires IO coherence\n",
                p->cached ? "--cached" : "--platform-atomic");
        return false;
    }
    *flags = gpu.flags;

    struct nvgpu_alloc_as_args as = {.as_fd = -1};
    return CALL(p->ctrl, NVGPU_GPU_IOCTL_ALLOC_AS, &as) && new_fd(p, (uint32_t)as.as_fd, &p->as);
}

static bool open_tsg(const struct probe *p, int *fd)
{
    struct nvgpu_gpu_open_tsg_args tsg = {.tsg_fd = UINT32_MAX};
    return CALL(p->ctrl, NVGPU_GPU_IOCTL_OPEN_TSG, &tsg) && new_fd(p, tsg.tsg_fd, fd);
}

static bool bind_channel(struct probe *p)
{
    struct nvgpu_gpu_open_channel_args channel = {.in.runlist_id = -1};
    if (!CALL(p->ctrl, NVGPU_GPU_IOCTL_OPEN_CHANNEL, &channel) ||
        !new_fd(p, (uint32_t)channel.out.channel_fd, &p->channel))
        return false;
    struct nvgpu_tsg_bind_channel_ex_args group = {.channel_fd = p->channel};
    if (!CALL(p->tsg, NVGPU_TSG_IOCTL_BIND_CHANNEL_EX, &group))
        return false;
    p->bound = true;
    struct nvgpu_as_bind_channel_args bind = {.channel_fd = (uint32_t)p->channel};
    return CALL(p->as, NVGPU_AS_IOCTL_BIND_CHANNEL, &bind);
}

static bool alloc_buffer(struct probe *p, struct buffer *b, uint32_t bytes)
{
    struct nvmap_create_handle create = {.size = bytes, .handle = UINT32_MAX};
    if (!CALL(p->nvmap, NVMAP_IOC_CREATE, &create) || !new_fd(p, create.handle, &b->fd))
        return false;
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = IOVMM, .flags = CPU_CACHEABLE, .align = PAGE_BYTES,
    };
    if (!CALL(p->nvmap, NVMAP_IOC_ALLOC, &alloc))
        return false;
    b->bytes = bytes;
    b->cpu = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, b->fd, 0);
    if (b->cpu == MAP_FAILED) {
        perror("mmap dma-buf");
        return false;
    }
    return true;
}

static bool cache_region(const struct probe *p, const struct buffer *b,
                         uint32_t offset, uint32_t bytes, int op)
{
    struct nvmap_cache_op cache = {
        .addr = (uintptr_t)b->cpu + offset, .handle = (uint32_t)b->fd, .len = bytes, .op = op,
    };
    return CALL(p->nvmap, NVMAP_IOC_CACHE, &cache);
}

static bool map_job(struct probe *p, uint64_t flags)
{
    struct nvgpu_as_alloc_space_args space = {
        .pages = p->job.bytes / PAGE_BYTES, .page_size = PAGE_BYTES,
    };
    if (!CALL(p->as, NVGPU_AS_IOCTL_ALLOC_SPACE, &space))
        return false;
    p->job_va = space.o_a.offset;
    if (!p->job_va || p->job_va % PAGE_BYTES || p->job_va > (UINT64_C(1) << 40) - p->job.bytes) {
        fprintf(stderr, "FAIL invalid job GPU VA\n");
        return false;
    }
    uint32_t map_flags = BASE_MAP_FLAGS;
    if (flags & NVGPU_GPU_FLAGS_SUPPORT_IO_COHERENCE)
        map_flags |= NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT;
    if (p->cached)
        map_flags = CACHED_MAP_FLAGS;
    if (p->platform_atomic)
        map_flags = ATOMIC_MAP_FLAGS;
    struct nvgpu_as_map_buffer_ex_args map = {
        .flags = map_flags,
        .compr_kind = NV_KIND_INVALID, .incompr_kind = 0,
        .dmabuf_fd = (uint32_t)p->job.fd, .page_size = PAGE_BYTES,
        .mapping_size = p->job.bytes, .offset = p->job_va,
    };
    if (!CALL(p->as, NVGPU_AS_IOCTL_MAP_BUFFER_EX, &map))
        return false;
    p->mapped = true;
    if (map.offset != p->job_va) {
        fputs("FAIL fixed mapping was moved\n", stderr);
        return false;
    }
    if (p->platform_atomic || p->cached)
        printf("map=pass heap=iovmm bytes=%" PRIu32 " page_size=%d flags=%#x\n",
               p->job.bytes, PAGE_BYTES, map_flags);
    return true;
}

// C36F HOST method header in NVIDIA's public Volta GPFIFO definitions.
static uint32_t increment(uint32_t method, uint32_t words)
{
    return (UINT32_C(1) << 29) | (words << 16) | (method / 4);
}

static bool open_nvmap(struct probe *p)
{
    p->nvmap = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (p->nvmap < 0) {
        perror("open /dev/nvmap");
        return false;
    }
    return true;
}

static bool activate_queue(struct probe *p, uint64_t flags, uint32_t *token)
{
    if (!alloc_buffer(p, &p->userd, PAGE_BYTES) ||
        !alloc_buffer(p, &p->ring, PAGE_BYTES) ||
        !alloc_buffer(p, &p->job, (p->platform_atomic || p->cached) ? PAGE_BYTES : JOB_BYTES) ||
        !map_job(p, flags))
        return false;

    memset(p->userd.cpu, 0, PAGE_BYTES);
    memset(p->ring.cpu, 0, PAGE_BYTES);
    if (!cache_region(p, &p->userd, 0, PAGE_BYTES, NVMAP_CACHE_OP_WB_INV) ||
        !cache_region(p, &p->ring, 0, PAGE_BYTES, NVMAP_CACHE_OP_WB_INV))
        return false;

    bool deterministic = (flags & NVGPU_GPU_FLAGS_SUPPORT_DETERMINISTIC_SUBMIT_NO_JOBTRACKING) != 0;
    if ((flags & NVGPU_GPU_FLAGS_CAN_RAILGATE) && !deterministic) {
        fputs("FAIL railgated device needs deterministic setup for a userspace notification\n", stderr);
        return false;
    }
    struct nvgpu_channel_setup_bind_args setup = {
        .num_gpfifo_entries = QUEUE_ENTRIES,
        .flags = NVGPU_CHANNEL_SETUP_BIND_FLAGS_USERMODE_SUPPORT |
                 (deterministic ? NVGPU_CHANNEL_SETUP_BIND_FLAGS_DETERMINISTIC : 0),
        .userd_dmabuf_fd = p->userd.fd, .gpfifo_dmabuf_fd = p->ring.fd,
        .work_submit_token = UINT32_MAX,
    };
    if (!CALL(p->channel, NVGPU_IOCTL_CHANNEL_SETUP_BIND, &setup))
        return false;
    if (setup.work_submit_token == UINT32_MAX) {
        fputs("FAIL SETUP_BIND did not return a submission token\n", stderr);
        return false;
    }
    struct nvgpu_alloc_obj_ctx_args object = {.class_num = VOLTA_COMPUTE_A};
    if (!CALL(p->channel, NVGPU_IOCTL_CHANNEL_ALLOC_OBJ_CTX, &object))
        return false;
    if (p->doorbell == MAP_FAILED) {
        p->doorbell = mmap(NULL, PAGE_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, p->ctrl, 0);
        if (p->doorbell == MAP_FAILED) {
            perror("mmap nvgpu control notification page");
            return false;
        }
    }
    *token = setup.work_submit_token;
    printf("setup=pass entries=%d deterministic=%s\n", QUEUE_ENTRIES, deterministic ? "yes" : "no");
    return true;
}

static bool exercise_watchdog(const struct probe *p)
{
    struct nvgpu_channel_wdt_args args = {.wdt_status = NVGPU_IOCTL_CHANNEL_DISABLE_WDT};
    if (!CALL(p->channel, NVGPU_IOCTL_CHANNEL_WDT, &args))
        return false;
    args.wdt_status = NVGPU_IOCTL_CHANNEL_ENABLE_WDT | NVGPU_IOCTL_CHANNEL_WDT_FLAG_SET_TIMEOUT |
                      NVGPU_IOCTL_CHANNEL_WDT_FLAG_DISABLE_DUMP;
    args.timeout_ms = 500;
    if (!CALL(p->channel, NVGPU_IOCTL_CHANNEL_WDT, &args))
        return false;

    // R32 masks the two status bits and requires exactly one of them.
    const uint32_t invalid[] = {0, NVGPU_IOCTL_CHANNEL_ENABLE_WDT | NVGPU_IOCTL_CHANNEL_DISABLE_WDT};
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        args = (struct nvgpu_channel_wdt_args){.wdt_status = invalid[i]};
        errno = 0;
        int rc = ioctl(p->channel, NVGPU_IOCTL_CHANNEL_WDT, &args);
        if (rc != -1 || errno != EINVAL) {
            fprintf(stderr, "FAIL CHANNEL_WDT status=%#" PRIx32 " returned %d errno=%d expected EINVAL\n",
                    invalid[i], rc, errno);
            return false;
        }
    }
    puts("watchdog=pass disable=accepted enable_ms=500 dump=disabled invalid_status=EINVAL");
    return true;
}

static bool set_railgating(const struct probe *p, uint32_t flags, const char *step)
{
    const int channel = p->channel;
    struct nvgpu_gpu_set_deterministic_opts_args args = {
        .num_channels = 1, .flags = flags, .channels = (uintptr_t)&channel,
    };
    if (!call(p->ctrl, NVGPU_GPU_IOCTL_SET_DETERMINISTIC_OPTS, &args, step))
        return false;
    if (args.num_channels != 1) {
        fprintf(stderr, "FAIL %s returned channel count %u\n", step, args.num_channels);
        return false;
    }
    return true;
}

static bool exercise_power_policy(const struct probe *p)
{
    if (!set_railgating(p, NVGPU_GPU_SET_DETERMINISTIC_OPTS_FLAGS_ALLOW_RAILGATING,
                       "SET_DETERMINISTIC_OPTS allow") ||
        !set_railgating(p, NVGPU_GPU_SET_DETERMINISTIC_OPTS_FLAGS_DISALLOW_RAILGATING,
                       "SET_DETERMINISTIC_OPTS disallow"))
        return false;
    puts("power_policy=pass allow_channels=1 disallow_channels=1");
    return true;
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

// R32 control ioctl writes dirty GPU L2 data back, invalidates clean lines,
// and flushes FB. NvMap CACHE handles the CPU side of the same handoff.
static bool flush_gpu_cache(const struct probe *p)
{
    struct nvgpu_gpu_l2_fb_args flush = {.l2_flush = 1, .l2_invalidate = 1, .fb_flush = 1};
    return CALL(p->ctrl, NVGPU_GPU_IOCTL_FLUSH_L2, &flush);
}

static bool wait_for_release(const struct probe *p, const uint32_t *packet, size_t words,
                             uint32_t expected_get, uint32_t payload)
{
    const volatile uint32_t *userd = p->userd.cpu;
    const uint32_t offset = p->job.bytes - PAGE_BYTES;
    const volatile uint32_t *report = (const uint32_t *)p->job.cpu + offset / sizeof(*report);
    int64_t start = monotonic_ms();
    if (start < 0)
        return false;
    const int64_t deadline = start + TIMEOUT_MS;
    for (;;) {
        if (!cache_region(p, &p->userd, 0, PAGE_BYTES, NVMAP_CACHE_OP_INV))
            return false;
        if (userd[GP_GET] == expected_get) {
            // GP_GET alone can advance before the semaphore write becomes visible.
            if ((p->cached && !flush_gpu_cache(p)) ||
                !cache_region(p, &p->job, offset, PAGE_BYTES, NVMAP_CACHE_OP_INV))
                return false;
            if (report[REPORT_WORD] == payload)
                break;
        }
        int64_t now = monotonic_ms();
        if (now < 0)
            return false;
        if (now >= deadline) {
            fprintf(stderr, "FAIL userspace queue timed out, gp_get=%" PRIu32 " report=%#" PRIx32 "\n",
                    userd[GP_GET], report[REPORT_WORD]);
            return false;
        }
        const struct timespec nap = {.tv_nsec = 1000000};
        (void)nanosleep(&nap, NULL);
    }
    for (size_t i = 0; i < PAGE_BYTES / sizeof(*report); ++i) {
        uint32_t expected = i == REPORT_WORD ? payload : guard;
        if (p->platform_atomic && i == ATOMIC_WORD) {
            uint32_t actual = report[i];
            if (actual != atomic_seed + atomic_addend) {
                fprintf(stderr, "FAIL HOST IADD expected=%#" PRIx32 " actual=%#" PRIx32 "\n",
                        atomic_seed + atomic_addend, actual);
                return false;
            }
            continue;
        }
        if ((p->platform_atomic || p->cached) && i < words)
            expected = packet[i];
        if (report[i] != expected) {
            fprintf(stderr, "FAIL report guard word %zu\n", i);
            return false;
        }
    }
    if (p->platform_atomic)
        printf("host_iadd=pass seed=%#" PRIx32 " addend=%#" PRIx32 " result=%#" PRIx32 "\n",
               atomic_seed, atomic_addend, report[ATOMIC_WORD]);
    printf("release=%#" PRIx32 " gp_get=%" PRIu32 " guards=unchanged\n",
           report[REPORT_WORD], userd[GP_GET]);
    return true;
}

// NVIDIA clc36f.h SEM_ADDR_LO/HI, SEM_PAYLOAD_LO and SEM_EXECUTE.
static void semaphore(uint32_t words[static SEM_WORDS], uint64_t address,
                      uint32_t payload, uint32_t execute)
{
    words[0] = increment(0x5c, 3);
    words[1] = (uint32_t)address;
    words[2] = (uint32_t)(address >> 32);
    words[3] = payload;
    words[4] = increment(0x6c, 1);
    words[5] = execute;
}

static bool submit_one(struct probe *p, uint32_t token, uint32_t slot, uint32_t payload)
{
    volatile uint32_t *userd = p->userd.cpu;
    if (!cache_region(p, &p->userd, 0, PAGE_BYTES, NVMAP_CACHE_OP_INV))
        return false;
    if (userd[GP_GET] != slot || userd[GP_PUT] != slot) {
        fputs(slot == 0 ? "FAIL newly allocated queue is not empty\n" :
                          "FAIL first submission has not retired\n", stderr);
        return false;
    }
    const uint32_t offset = p->job.bytes - PAGE_BYTES;
    const uint64_t report_va = p->job_va + offset;
    uint32_t packet[2 * SEM_WORDS];
    size_t words = 0;
    if (slot == 0) {
        if (p->cached && !flush_gpu_cache(p))
            return false;
        memset(p->job.cpu, 0xa5, p->job.bytes);
    }
    if (p->platform_atomic) {
        uint32_t *report = (uint32_t *)p->job.cpu + offset / sizeof(*report);
        report[ATOMIC_WORD] = atomic_seed;
        semaphore(packet, report_va + ATOMIC_WORD * 4, atomic_addend, host_iadd);
        words += SEM_WORDS;
    }
    semaphore(packet + words, report_va + REPORT_WORD * 4, payload, 1u | (1u << 20));
    words += SEM_WORDS;
    const struct nvgpu_gpfifo entry = {
        .entry0 = (uint32_t)p->job_va,
        .entry1 = (uint32_t)(p->job_va >> 32) | ((uint32_t)words << 10),
    };
    if (slot == 0) {
        memcpy(p->job.cpu, packet, words * sizeof(*packet));
    } else {
        // Reuse the same GPU VA and push cache line. Only SEM_PAYLOAD_LO changes.
        ((uint32_t *)p->job.cpu)[3] = payload;
    }
    ((struct nvgpu_gpfifo *)p->ring.cpu)[slot] = entry;
    if (!cache_region(p, &p->job, 0, p->job.bytes, NVMAP_CACHE_OP_WB_INV) ||
        !cache_region(p, &p->ring, 0, PAGE_BYTES, NVMAP_CACHE_OP_WB))
        return false;
    userd[GP_PUT] = slot + 1;
    if (!cache_region(p, &p->userd, 0, PAGE_BYTES, NVMAP_CACHE_OP_WB))
        return false;

    // Publish USERD and the push before the one documented C361 store.
    __asm__ __volatile__("dsb sy" ::: "memory");
    ((volatile uint32_t *)p->doorbell)[NOTIFY_CHANNEL_PENDING] = token;
    return wait_for_release(p, packet, words, slot + 1, payload);
}

static bool finish(bool ok, int rc, const char *name)
{
    if (rc == 0)
        return ok;
    perror(name);
    return false;
}

// Channel resources can be released while other channels still use the AS.
static bool cleanup_lane(struct probe *p, bool ok)
{
    if (p->bound && !CALL(p->tsg, NVGPU_TSG_IOCTL_UNBIND_CHANNEL, &p->channel))
        ok = false;
    if (p->channel >= 0)
        ok = finish(ok, close(p->channel), "close channel");
    if (p->mapped) {
        struct nvgpu_as_unmap_buffer_args unmap = {.offset = p->job_va};
        if (!CALL(p->as, NVGPU_AS_IOCTL_UNMAP_BUFFER, &unmap))
            ok = false;
    }
    if (p->job_va) {
        struct nvgpu_as_free_space_args space = {
            .offset = p->job_va, .pages = p->job.bytes / PAGE_BYTES, .page_size = PAGE_BYTES,
        };
        if (!CALL(p->as, NVGPU_AS_IOCTL_FREE_SPACE, &space))
            ok = false;
    }
    const struct buffer buffers[] = {p->job, p->ring, p->userd};
    for (size_t i = 0; i < sizeof(buffers) / sizeof(buffers[0]); ++i) {
        if (buffers[i].cpu != MAP_FAILED)
            ok = finish(ok, munmap(buffers[i].cpu, buffers[i].bytes), "munmap dma-buf");
        if (buffers[i].fd >= 0)
            ok = finish(ok, close(buffers[i].fd), "close dma-buf");
    }
    return ok;
}

static bool cleanup(struct probe *p, bool ok)
{
    if (p->doorbell != MAP_FAILED)
        ok = finish(ok, munmap(p->doorbell, PAGE_BYTES), "munmap control page");
    ok = cleanup_lane(p, ok);
    const int fds[] = {p->nvmap, p->tsg, p->as, p->ctrl};
    for (size_t i = 0; i < sizeof(fds) / sizeof(fds[0]); ++i)
        if (fds[i] >= 0)
            ok = finish(ok, close(fds[i]), "close GPU descriptor");
    return ok;
}

struct lane {
    struct probe channel;
    uint32_t token, cursor, report;
};

// The shared probe owns ctrl, AS, NvMap, TSG 0 and the sole notification mapping.
// A lane borrows those resources and owns its channel, buffers and GPU VA.
static bool setup_lane(struct lane *lane, struct probe *shared, int tsg, uint64_t flags)
{
    *lane = (struct lane){.channel = empty_probe, .report = guard};
    struct probe *p = &lane->channel;
    p->ctrl = shared->ctrl;
    p->as = shared->as;
    p->nvmap = shared->nvmap;
    p->tsg = tsg;
    p->doorbell = shared->doorbell;
    if (!bind_channel(p) || !activate_queue(p, flags, &lane->token))
        return false;
    shared->doorbell = p->doorbell;
    memset(p->job.cpu, 0xa5, p->job.bytes);
    return cache_region(p, &p->job, 0, p->job.bytes, NVMAP_CACHE_OP_WB_INV);
}

static bool check_lanes(const struct lane lanes[static LANES])
{
    for (size_t i = 0; i < LANES; ++i) {
        const struct probe *p = &lanes[i].channel;
        const volatile uint32_t *userd = p->userd.cpu;
        const volatile uint32_t *report = (const uint32_t *)p->job.cpu + PAGE_BYTES / 4;
        if (!cache_region(p, &p->userd, 0, PAGE_BYTES, NVMAP_CACHE_OP_INV) ||
            !cache_region(p, &p->job, PAGE_BYTES, PAGE_BYTES, NVMAP_CACHE_OP_INV))
            return false;
        if (userd[GP_GET] != lanes[i].cursor || userd[GP_PUT] != lanes[i].cursor) {
            fprintf(stderr, "FAIL lane=%zu expected cursor=%" PRIu32 " get=%" PRIu32 " put=%" PRIu32 "\n",
                    i, lanes[i].cursor, userd[GP_GET], userd[GP_PUT]);
            return false;
        }
        for (size_t j = 0; j < PAGE_BYTES / sizeof(*report); ++j) {
            uint32_t expected = j == REPORT_WORD ? lanes[i].report : guard;
            if (report[j] != expected) {
                fprintf(stderr, "FAIL lane=%zu word=%zu expected=%#" PRIx32 " got=%#" PRIx32 "\n",
                        i, j, expected, report[j]);
                return false;
            }
        }
    }
    return true;
}

static bool distinct_jobs(const struct lane lanes[static LANES])
{
    for (size_t i = 0; i < LANES; ++i) {
        uint64_t a = lanes[i].channel.job_va;
        for (size_t j = 0; j < i; ++j) {
            uint64_t b = lanes[j].channel.job_va;
            // map_job checked both exclusive ends against the 40-bit limit.
            if (a < b + JOB_BYTES && b < a + JOB_BYTES) {
                fprintf(stderr, "FAIL overlapping job mappings for lanes %zu and %zu\n", i, j);
                return false;
            }
        }
    }
    return true;
}

static bool run_lane(struct lane lanes[static LANES], size_t i, uint32_t sequence)
{
    struct lane *lane = &lanes[i];
    uint32_t payload = UINT32_C(0x4d550000) | (sequence << 8) | (uint32_t)i;
    printf("lane=%zu tsg=%u slot=%" PRIu32 " payload=%#" PRIx32 "\n",
           i, i == LANES - 1 ? 1u : 0u, lane->cursor, payload);
    if (!submit_one(&lane->channel, lane->token, lane->cursor, payload))
        return false;
    ++lane->cursor;
    lane->report = payload;
    return check_lanes(lanes);
}

static bool multi(void)
{
    struct probe shared = empty_probe;
    struct lane lanes[LANES];
    for (size_t i = 0; i < LANES; ++i)
        lanes[i] = (struct lane){.channel = empty_probe};
    int second_tsg = -1;
    uint64_t flags;
    bool ok = open_space(&shared, false, &flags) && open_tsg(&shared, &shared.tsg) &&
              open_tsg(&shared, &second_tsg) && open_nvmap(&shared);
    for (size_t i = 0; ok && i < LANES; ++i)
        ok = setup_lane(&lanes[i], &shared, i == LANES - 1 ? second_tsg : shared.tsg, flags);
    if (ok)
        ok = distinct_jobs(lanes) && check_lanes(lanes);

    const size_t order[] = {0, 4, 1, 3, 2, 4, 0, 3, 1, 2};
    for (size_t i = 0; ok && i < sizeof(order) / sizeof(order[0]); ++i)
        ok = run_lane(lanes, order[i], (uint32_t)i + 1);

    // Retire one idle member of the four-channel TSG and start a fresh channel
    // there. The other four keep their exact reports and cursors across this.
    if (ok) {
        struct lane *replacement = &lanes[2];
        ok = cleanup_lane(&replacement->channel, ok);
        replacement->channel = empty_probe;
        if (ok)
            ok = setup_lane(replacement, &shared, shared.tsg, flags) &&
                 distinct_jobs(lanes) && check_lanes(lanes) &&
                 run_lane(lanes, 2, 11) && run_lane(lanes, 4, 12);
    }

    for (size_t i = LANES; i > 0; --i)
        ok = cleanup_lane(&lanes[i - 1].channel, ok);
    if (second_tsg >= 0)
        ok = finish(ok, close(second_tsg), "close second TSG");
    ok = cleanup(&shared, ok);
    if (ok)
        puts("PASS channel setup=usermode submit=multi-host-release lanes=5 tsgs=2 entries=12 reopened=1");
    return ok;
}

static bool close_fd(int *fd)
{
    if (*fd < 0)
        return true;
    int saved = *fd;
    *fd = -1;
    return finish(true, close(saved), "close event probe fd");
}

static bool event_enable(int tsg, uint32_t id, int *fd)
{
    struct nvgpu_event_id_ctrl_args e = {
        .cmd = NVGPU_IOCTL_CHANNEL_EVENT_ID_CMD_ENABLE, .event_id = id, .event_fd = -1,
    };
    if (!CALL(tsg, NVGPU_IOCTL_TSG_EVENT_ID_CTRL, &e))
        return false;
    *fd = e.event_fd;
    int desc = fcntl(*fd, F_GETFD);
    int status = fcntl(*fd, F_GETFL);
    if (desc < 0 || status < 0) {
        perror("fcntl event fd");
        return false;
    }
    if ((desc & FD_CLOEXEC) || (status & (O_ACCMODE | O_NONBLOCK)) != O_RDWR) {
        fputs("FAIL event fd requires RDWR, blocking, and CLOEXEC clear\n", stderr);
        return false;
    }
    return true;
}

static bool event_duplicate(int tsg, uint32_t id)
{
    struct nvgpu_event_id_ctrl_args e = {
        .cmd = NVGPU_IOCTL_CHANNEL_EVENT_ID_CMD_ENABLE, .event_id = id, .event_fd = -1,
    };
    errno = 0;
    int rc = ioctl(tsg, NVGPU_IOCTL_TSG_EVENT_ID_CTRL, &e);
    if (rc == -1 && errno == EINVAL)
        return true;
    fprintf(stderr, "FAIL duplicate event enable rc=%d errno=%d expected EINVAL\n", rc, errno);
    if (rc == 0 && e.event_fd >= 0)
        (void)close(e.event_fd);
    return false;
}

// No channel is ever bound. R32's custom poll method returns an empty mask
// until an event is posted, including for a caller interested in writability.
static bool event_idle(int ep, int fd)
{
    struct pollfd p = {.fd = fd, .events = POLLIN | POLLPRI | POLLOUT};
    struct epoll_event interest = {.events = EPOLLIN | EPOLLPRI | EPOLLOUT, .data.u64 = 1};
    struct epoll_event ready;
    if (epoll_ctl(ep, EPOLL_CTL_ADD, fd, &interest) < 0) {
        perror("epoll_ctl event ADD");
        return false;
    }
    int n = poll(&p, 1, 0);
    if (n < 0) {
        perror("poll event");
        return false;
    }
    int ne = epoll_wait(ep, &ready, 1, 0);
    if (ne < 0) {
        perror("epoll_wait event");
        return false;
    }
    if (n != 0 || p.revents != 0 || ne != 0) {
        fputs("FAIL idle TSG event reported readiness\n", stderr);
        return false;
    }
    if (epoll_ctl(ep, EPOLL_CTL_DEL, fd, NULL) < 0) {
        perror("epoll_ctl event DEL");
        return false;
    }
    return true;
}

static bool tsg_events(void)
{
    const uint32_t id = NVGPU_IOCTL_CHANNEL_EVENT_ID_GR_SEMAPHORE_WRITE_AWAKEN;
    struct probe p = empty_probe;
    int other = -1, event = -1, alias = -1, peer = -1, extra = -1;
    int ep = epoll_create1(EPOLL_CLOEXEC);
    if (ep < 0) {
        perror("epoll_create1");
        return false;
    }
    bool ok = open_control(&p) && open_tsg(&p, &p.tsg) && open_tsg(&p, &other) &&
              event_enable(p.tsg, id, &event) && event_idle(ep, event) &&
              event_enable(other, id, &peer) && event_idle(ep, peer) &&
              event_duplicate(p.tsg, id);
    if (ok) {
        alias = dup(event);
        if (alias < 0) {
            perror("dup event");
            ok = false;
        }
    }
    if (ok)
        ok = close_fd(&event) && event_duplicate(p.tsg, id) && event_idle(ep, alias) &&
             close_fd(&alias) && event_enable(p.tsg, id, &event);
    // Each defined ID can coexist with the retained semaphore subscription.
    for (uint32_t i = 0; ok && i < NVGPU_IOCTL_CHANNEL_EVENT_ID_MAX; ++i) {
        if (i != id)
            ok = event_enable(p.tsg, i, &extra) && event_idle(ep, extra) && close_fd(&extra);
    }
    // Last close of the idle TSG unhooks its listeners. The event file can
    // still be polled and closed, and the independent TSG stays subscribed.
    if (ok)
        ok = close_fd(&p.tsg) && event_idle(ep, event) && close_fd(&event) &&
             event_duplicate(other, id) && event_idle(ep, peer) &&
             open_tsg(&p, &p.tsg) && event_enable(p.tsg, id, &event) && event_idle(ep, event);
    int *fds[] = {&ep, &extra, &alias, &peer, &event, &other, &p.tsg, &p.ctrl};
    for (size_t i = 0; i < sizeof(fds) / sizeof(fds[0]); ++i)
        if (!close_fd(fds[i]))
            ok = false;
    if (ok)
        puts("PASS tsg_events ids=6 fd=rdwr-blocking-cloexec-clear duplicate=EINVAL "
             "event_dup=pass reenable=pass tsg_lifetime=pass poll=empty epoll=empty");
    return ok;
}

int main(int argc, char **argv)
{
    bool power_cycle = argc == 2 && strcmp(argv[1], "--power-cycle") == 0;
    bool platform_atomic = argc == 2 && strcmp(argv[1], "--platform-atomic") == 0;
    bool cached = argc == 2 && strcmp(argv[1], "--cached") == 0;
    bool watchdog = argc == 2 && strcmp(argv[1], "--watchdog") == 0;
    bool multi_mode = argc == 2 && strcmp(argv[1], "--multi") == 0;
    bool event_mode = argc == 2 && strcmp(argv[1], "--tsg-events") == 0;
    if (argc != 1 && !power_cycle && !platform_atomic && !cached && !watchdog && !multi_mode && !event_mode) {
        if (argc == 2 && strcmp(argv[1], "--help") == 0) {
            puts("usage: user-submit [--power-cycle | --platform-atomic | --cached | --watchdog | --multi | --tsg-events]");
            return EXIT_SUCCESS;
        }
        fputs("usage: user-submit [--power-cycle | --platform-atomic | --cached | --watchdog | --multi | --tsg-events]\n", stderr);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (event_mode)
        return tsg_events() ? EXIT_SUCCESS : EXIT_FAILURE;
    if (multi_mode)
        return multi() ? EXIT_SUCCESS : EXIT_FAILURE;
    struct probe p = empty_probe;
    p.platform_atomic = platform_atomic;
    p.cached = cached;
    uint64_t flags;
    uint32_t token;
    bool ok = open_space(&p, power_cycle, &flags) && open_tsg(&p, &p.tsg) && bind_channel(&p) &&
              (!watchdog || exercise_watchdog(&p)) && open_nvmap(&p) && activate_queue(&p, flags, &token) &&
              (!power_cycle || exercise_power_policy(&p)) && submit_one(&p, token, 0, release_value) &&
              (!cached || submit_one(&p, token, 1, second_release));
    ok = cleanup(&p, ok);
    if (ok && cached)
        puts("PASS channel setup=usermode submit=cached-host-release entries=2");
    else if (ok && platform_atomic)
        puts("PASS channel setup=usermode submit=host-iadd+release entries=1");
    else if (ok)
        puts("PASS channel setup=usermode submit=host-release entries=1");
    return ok ? EXIT_SUCCESS : EXIT_FAILURE;
}
