// SPDX-License-Identifier: MIT
#ifndef XAVIER_MEMORY_SMOKE_H
#define XAVIER_MEMORY_SMOKE_H

#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include <linux/nvgpu.h>

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8, "R32.6.1 Linux LP64");
enum { GPU_PAGE = 4096 };

static inline void fail_syscall(const char *name)
{
    perror(name);
    exit(EXIT_FAILURE);
}

static inline void require(bool ok, const char *message)
{
    if (!ok) {
        fprintf(stderr, "FAIL %s\n", message);
        exit(EXIT_FAILURE);
    }
}

#define CALL(fd, op, arg) do { if (ioctl(fd, op, arg) < 0) fail_syscall(#op); } while (0)

static inline void close_fd(int fd)
{
    if (close(fd) < 0)
        fail_syscall("close");
}

static inline int new_as(void)
{
    int ctrl = open("/dev/nvhost-ctrl-gpu", O_RDWR | O_CLOEXEC);
    if (ctrl < 0)
        fail_syscall("open /dev/nvhost-ctrl-gpu");
    struct nvgpu_alloc_as_args alloc = {.as_fd = -1};
    CALL(ctrl, NVGPU_GPU_IOCTL_ALLOC_AS, &alloc);
    require(alloc.as_fd >= 0 && alloc.as_fd != ctrl, "ALLOC_AS descriptor");
    close_fd(ctrl);
    return alloc.as_fd;
}

static inline uint64_t reserve_4k(int as_fd, uint32_t pages)
{
    struct nvgpu_as_alloc_space_args a = {.pages = pages, .page_size = GPU_PAGE};
    CALL(as_fd, NVGPU_AS_IOCTL_ALLOC_SPACE, &a);
    require(a.o_a.offset != 0 && a.o_a.offset % GPU_PAGE == 0, "aligned GPU VA");
    return a.o_a.offset;
}

static inline void release_4k(int as_fd, uint64_t va, uint32_t pages)
{
    struct nvgpu_as_free_space_args f = {.offset = va, .pages = pages, .page_size = GPU_PAGE};
    CALL(as_fd, NVGPU_AS_IOCTL_FREE_SPACE, &f);
}
#endif
