// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <linux/nvgpu.h>
#include <linux/nvhost_ioctl.h>
#include <linux/nvmap.h>

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8, "Linux LP64");
_Static_assert(__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "little-endian GPU words");
_Static_assert(sizeof(struct nvgpu_get_user_syncpoint_args) == 16, "R32 user syncpoint");
_Static_assert(sizeof(struct nvgpu_gpfifo) == 8, "Volta GPFIFO");

enum { PAGE = 4096, VOLTA_COMPUTE_A = 0xc3c0, IOVMM = 1u << 30, CPU_CACHEABLE = 3 };
enum slot { CTRL, HOST, AS, TSG, CHANNEL, DUP_CHANNEL, NVMAP, COMMAND, FD_COUNT };

struct probe {
    int fd[FD_COUNT];
    uint64_t command_va;
};

static bool check(bool ok, const char *reason)
{
    if (!ok)
        fprintf(stderr, "FAIL %s\n", reason);
    return ok;
}

static bool call(int fd, unsigned long request, void *arg, const char *name)
{
    int rc = ioctl(fd, request, arg);
    if (rc < 0) {
        perror(name);
        return false;
    }
    return check(rc == 0, name);
}

#define CALL(fd, op, arg) call(fd, op, arg, #op)

static bool remember(struct probe *p, enum slot slot, uint32_t fd)
{
    if (!check(fd <= INT_MAX && fcntl((int)fd, F_GETFD) >= 0, "invalid new descriptor"))
        return false;
    for (int i = 0; i < FD_COUNT; ++i)
        if (!check(p->fd[i] != (int)fd, "descriptor already in use"))
            return false;
    p->fd[slot] = (int)fd;
    return true;
}

static bool open_device(struct probe *p, enum slot slot, const char *path, int flags)
{
    p->fd[slot] = open(path, flags | O_CLOEXEC);
    if (p->fd[slot] >= 0)
        return true;
    perror(path);
    return false;
}

static bool close_slot(struct probe *p, enum slot slot)
{
    int fd = p->fd[slot];
    p->fd[slot] = -1;
    if (fd < 0 || close(fd) == 0)
        return true;
    perror("close");
    return false;
}

static bool valid_page(uint64_t va)
{
    return va && va % PAGE == 0 && va < (UINT64_C(1) << 40);
}

static bool setup(struct probe *p, struct nvgpu_gpu_characteristics *gpu)
{
    if (!open_device(p, CTRL, "/dev/nvhost-ctrl-gpu", O_RDWR) ||
        !open_device(p, HOST, "/dev/nvhost-ctrl", O_RDONLY))
        return false;
    struct nvgpu_gpu_get_characteristics query = {
        .gpu_characteristics_buf_addr = (uintptr_t)gpu,
        .gpu_characteristics_buf_size = sizeof(*gpu),
    };
    if (!CALL(p->fd[CTRL], NVGPU_GPU_IOCTL_GET_CHARACTERISTICS, &query))
        return false;
    printf("gpu arch=%#x impl=%#x flags=%#" PRIx64 "\n", gpu->arch, gpu->impl, (uint64_t)gpu->flags);
    const uint64_t needed = NVGPU_GPU_FLAGS_HAS_SYNCPOINTS | NVGPU_GPU_FLAGS_SUPPORT_USER_SYNCPOINT |
                            NVGPU_GPU_FLAGS_SUPPORT_SYNCPOINT_ADDRESS;
    if (!check(gpu->arch == NVGPU_GPU_ARCH_GV110 && gpu->impl == NVGPU_GPU_IMPL_GV11B &&
               (gpu->flags & needed) == needed, "GV11B with addressable user syncpoints required"))
        return false;

    struct nvgpu_alloc_as_args as = {.as_fd = -1};
    struct nvgpu_gpu_open_tsg_args tsg = {.tsg_fd = UINT32_MAX};
    struct nvgpu_gpu_open_channel_args chan = {.in.runlist_id = -1};
    if (!CALL(p->fd[CTRL], NVGPU_GPU_IOCTL_ALLOC_AS, &as) || !remember(p, AS, as.as_fd) ||
        !CALL(p->fd[CTRL], NVGPU_GPU_IOCTL_OPEN_TSG, &tsg) || !remember(p, TSG, tsg.tsg_fd) ||
        !CALL(p->fd[CTRL], NVGPU_GPU_IOCTL_OPEN_CHANNEL, &chan) ||
        !remember(p, CHANNEL, chan.out.channel_fd))
        return false;

    struct nvgpu_tsg_bind_channel_ex_args group = {.channel_fd = p->fd[CHANNEL]};
    struct nvgpu_as_bind_channel_args vm = {.channel_fd = (uint32_t)p->fd[CHANNEL]};
    struct nvgpu_channel_setup_bind_args queue = {
        .num_gpfifo_entries = 64, .userd_dmabuf_fd = -1, .gpfifo_dmabuf_fd = -1,
    };
    return CALL(p->fd[TSG], NVGPU_TSG_IOCTL_BIND_CHANNEL_EX, &group) &&
           CALL(p->fd[AS], NVGPU_AS_IOCTL_BIND_CHANNEL, &vm) &&
           CALL(p->fd[CHANNEL], NVGPU_IOCTL_CHANNEL_SETUP_BIND, &queue);
}

struct sample {
    struct nvgpu_get_user_syncpoint_args user;
    uint32_t current;
};

static bool sample(int host, int channel, const char *phase, struct sample *s)
{
    if (!CALL(channel, NVGPU_IOCTL_CHANNEL_GET_USER_SYNCPOINT, &s->user))
        return false;
    if (!check(s->user.syncpoint_id && s->user.syncpoint_id != NVHOST_INVALID_SYNCPOINT &&
               valid_page(s->user.gpu_va), "invalid channel syncpoint ID or GPU VA"))
        return false;
    struct nvhost_ctrl_syncpt_read_args max = {.id = s->user.syncpoint_id};
    struct nvhost_ctrl_syncpt_read_args read = {.id = s->user.syncpoint_id};
    if (!CALL(host, NVHOST_IOCTL_CTRL_SYNCPT_READ_MAX, &max) ||
        !CALL(host, NVHOST_IOCTL_CTRL_SYNCPT_READ, &read))
        return false;
    s->current = read.value;
    printf("%s id=%u gpu_va=%#" PRIx64 " user_max=%u read_max=%u current=%u\n",
           phase, s->user.syncpoint_id, (uint64_t)s->user.gpu_va,
           s->user.syncpoint_max, max.value, s->current);
    return check(s->user.syncpoint_max == max.value, "GET_USER_SYNCPOINT and READ_MAX disagree");
}

static bool same_owner(const struct sample *before, const struct sample *after)
{
    return check(before->user.syncpoint_id == after->user.syncpoint_id &&
                 before->user.gpu_va == after->user.gpu_va, "channel syncpoint identity changed") &&
           check(before->user.syncpoint_max == after->user.syncpoint_max, "user software maximum changed");
}

static bool increment_once(struct probe *p, const struct sample *before,
                           const struct nvgpu_gpu_characteristics *gpu)
{
    if (!check(gpu->compute_class == VOLTA_COMPUTE_A, "expected Volta compute class") ||
        !open_device(p, NVMAP, "/dev/nvmap", O_RDWR))
        return false;
    struct nvgpu_alloc_obj_ctx_args object = {.class_num = gpu->compute_class};
    struct nvmap_create_handle create = {.size = PAGE, .handle = UINT32_MAX};
    if (!CALL(p->fd[DUP_CHANNEL], NVGPU_IOCTL_CHANNEL_ALLOC_OBJ_CTX, &object) ||
        !CALL(p->fd[NVMAP], NVMAP_IOC_CREATE, &create) || !remember(p, COMMAND, create.handle))
        return false;
    struct nvmap_alloc_handle alloc = {
        .handle = create.handle, .heap_mask = IOVMM, .flags = CPU_CACHEABLE, .align = PAGE,
    };
    if (!CALL(p->fd[NVMAP], NVMAP_IOC_ALLOC, &alloc))
        return false;
    struct nvgpu_as_map_buffer_ex_args map = {
        .flags = NVGPU_AS_MAP_BUFFER_FLAGS_DIRECT_KIND_CTRL |
                 ((gpu->flags & NVGPU_GPU_FLAGS_SUPPORT_IO_COHERENCE) ? NVGPU_AS_MAP_BUFFER_FLAGS_IO_COHERENT : 0),
        .dmabuf_fd = create.handle, .compr_kind = NV_KIND_INVALID, .incompr_kind = 0,
    };
    if (!CALL(p->fd[AS], NVGPU_AS_IOCTL_MAP_BUFFER_EX, &map) ||
        !check(valid_page(map.offset) && map.offset != before->user.gpu_va, "invalid command GPU VA"))
        return false;
    p->command_va = map.offset;
    void *cpu = mmap(NULL, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, p->fd[COMMAND], 0);
    if (cpu == MAP_FAILED) {
        perror("mmap command dma-buf");
        return false;
    }
    // gv11b_fifo_add_syncpt_incr_cmd, using only this channel's GET_USER_SYNCPOINT alias.
    const uint64_t va = before->user.gpu_va;
    const uint32_t words[] = {
        0x20010017, (uint32_t)va,         // SEM_ADDR_LO
        0x20010018, (uint32_t)(va >> 32), // SEM_ADDR_HI
        0x20010019, 0,                    // SEM_PAYLOAD_LO
        0x2001001a, 0,                    // SEM_PAYLOAD_HI
        0x2001001b, 1u | (1u << 20),      // SEM_EXECUTE, 32-bit RELEASE with WFI
    };
    memcpy(cpu, words, sizeof(words));
    struct nvmap_cache_op cache = {
        .addr = (uintptr_t)cpu, .handle = create.handle, .len = PAGE, .op = NVMAP_CACHE_OP_WB_INV,
    };
    bool flushed = CALL(p->fd[NVMAP], NVMAP_IOC_CACHE, &cache);
    if (munmap(cpu, PAGE) < 0) {
        perror("munmap command page");
        return false;
    }
    if (!flushed)
        return false;
    struct nvgpu_gpfifo entry = {
        .entry0 = (uint32_t)p->command_va,
        .entry1 = (uint32_t)(p->command_va >> 32) | ((sizeof(words) / sizeof(words[0])) << 10),
    };
    struct nvgpu_submit_gpfifo_args submit = {
        .gpfifo = (uintptr_t)&entry, .num_entries = 1, .flags = NVGPU_SUBMIT_GPFIFO_FLAGS_HW_FORMAT,
    };
    struct nvhost_ctrl_syncpt_waitex_args wait = {
        .id = before->user.syncpoint_id, .thresh = before->current + UINT32_C(1), .timeout = 5000,
    };
    if (!CALL(p->fd[DUP_CHANNEL], NVGPU_IOCTL_CHANNEL_SUBMIT_GPFIFO, &submit) ||
        !CALL(p->fd[HOST], NVHOST_IOCTL_CTRL_SYNCPT_WAITEX, &wait))
        return false;
    printf("WAITEX id=%u threshold=%u value=%u\n", wait.id, wait.thresh, wait.value);
    return check(wait.value == wait.thresh, "expected exactly one user counter increment");
}

static bool run(struct probe *p, bool submit)
{
    struct nvgpu_gpu_characteristics gpu = {0};
    struct sample first = {0}, duplicate = {0}, final = {0};
    if (!setup(p, &gpu) || !sample(p->fd[HOST], p->fd[CHANNEL], "original", &first) ||
        !check(first.current == first.user.syncpoint_max, "fresh counter and maximum disagree"))
        return false;
    p->fd[DUP_CHANNEL] = dup(p->fd[CHANNEL]);
    if (p->fd[DUP_CHANNEL] < 0) {
        perror("dup channel");
        return false;
    }
    if (!sample(p->fd[HOST], p->fd[DUP_CHANNEL], "duplicate", &duplicate) ||
        !same_owner(&first, &duplicate) || !check(first.current == duplicate.current, "counter changed on dup") ||
        !close_slot(p, CHANNEL))
        return false;
    if (submit && !increment_once(p, &first, &gpu))
        return false;
    if (!sample(p->fd[HOST], p->fd[DUP_CHANNEL], "surviving-fd", &final) || !same_owner(&first, &final))
        return false;
    return check(final.current == first.current + (submit ? UINT32_C(1) : 0), "unexpected final counter value");
}

int main(int argc, char **argv)
{
    bool submit = argc == 2 && strcmp(argv[1], "--submit") == 0;
    if (argc != 1 && !submit) {
        fprintf(stderr, "usage: %s [--submit]\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct probe probe = {0};
    for (int i = 0; i < FD_COUNT; ++i)
        probe.fd[i] = -1;
    bool ok = run(&probe, submit);
    // Final channel close retires the queue before its command mapping is released.
    if (!close_slot(&probe, CHANNEL))
        ok = false;
    if (!close_slot(&probe, DUP_CHANNEL))
        ok = false;
    if (probe.command_va) {
        struct nvgpu_as_unmap_buffer_args unmap = {.offset = probe.command_va};
        if (!CALL(probe.fd[AS], NVGPU_AS_IOCTL_UNMAP_BUFFER, &unmap))
            ok = false;
    }
    for (int i = FD_COUNT - 1; i >= 0; --i)
        if (!close_slot(&probe, (enum slot)i))
            ok = false;
    if (ok)
        printf("PASS user-sync submit=%s\n", submit ? "one-release" : "unrequested");
    return ok ? 0 : 1;
}
