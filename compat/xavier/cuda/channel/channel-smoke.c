// SPDX-License-Identifier: GPL-2.0-only
#define _POSIX_C_SOURCE 200809L

#include <fcntl.h>
#include <limits.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <linux/nvgpu.h>
#include <linux/nvmap.h>

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8, "Linux LP64");
_Static_assert(sizeof(struct nvgpu_channel_setup_bind_args) == 80, "R32 SETUP_BIND");
_Static_assert(sizeof(struct nvgpu_notification) == 16, "R32 notification record");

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

int main(int argc, char **argv)
{
    bool with_notifier = argc == 2 && strcmp(argv[1], "--notifier") == 0;
    if (argc != 1 && !with_notifier) {
        fprintf(stderr, "usage: %s [--notifier]\n", argv[0]);
        return 2;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);

    enum { CTRL, AS, TSG, CHANNEL, FD_COUNT };
    int fds[FD_COUNT] = {-1, -1, -1, -1};
    bool bound = false, ok = false;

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
    ok = true;

out:
    if (bound) {
        if (CALL(fds[TSG], NVGPU_TSG_IOCTL_UNBIND_CHANNEL, &fds[CHANNEL]))
            puts("unbind=pass");
        else
            ok = false;
    }
    for (int i = FD_COUNT - 1; i >= 0; --i) {
        if (fds[i] >= 0 && close(fds[i]) < 0) {
            perror("close GPU descriptor");
            ok = false;
        }
    }
    if (!ok)
        return EXIT_FAILURE;
    printf("PASS channel setup=kernel-mediated notifier=%s\n",
           with_notifier ? "tested" : "unrequested");
    return EXIT_SUCCESS;
}
