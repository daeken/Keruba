// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>
/* R32 nvgpu.h supplies the userspace __packed definition for nvhost_ioctl.h. */
#include <linux/nvgpu.h>
#include <linux/nvhost_ioctl.h>

static void require(int ok, const char *description)
{
    if (!ok) {
        fprintf(stderr, "FAIL %s\n", description);
        exit(1);
    }
}

static void failed(const char *name)
{
    int error = errno;
    fprintf(stderr, "FAIL %s errno=%d (%s)\n", name, error, strerror(error));
    exit(1);
}

static void call(int fd, unsigned long request, void *arg, const char *name)
{
    int rc = ioctl(fd, request, arg);
    if (rc < 0)
        failed(name);
    require(rc == 0, name);
}

static int reached(uint32_t observed, uint32_t threshold)
{
    /* The live counter may advance between calls, including across zero. */
    return (uint32_t)(observed - threshold) <= INT32_MAX;
}

int main(int argc, char **argv)
{
    if (argc != 1) {
        fprintf(stderr, "usage: %s\n", argv[0]);
        return 2;
    }
    const uint32_t id = 1;
    int host = open("/dev/nvhost-ctrl", O_RDONLY | O_CLOEXEC);
    if (host < 0)
        failed("open /dev/nvhost-ctrl");

    struct nvhost_ctrl_syncpt_read_args read_args = { .id = id };
    call(host, NVHOST_IOCTL_CTRL_SYNCPT_READ, &read_args, "SYNCPT_READ");
    uint32_t threshold = read_args.value;
    printf("READ id=%" PRIu32 " value=%" PRIu32 "\n", id, threshold);

    struct nvhost_ctrl_syncpt_waitex_args ex = { .id = id, .thresh = threshold, .timeout = 0 };
    call(host, NVHOST_IOCTL_CTRL_SYNCPT_WAITEX, &ex, "SYNCPT_WAITEX");
    printf("WAITEX threshold=%" PRIu32 " value=%" PRIu32 "\n", threshold, (uint32_t)ex.value);
    require(reached(ex.value, threshold), "WAITEX value precedes observed threshold");

    struct nvhost_ctrl_syncpt_waitmex_args mex = { .id = id, .thresh = threshold, .timeout = 0 };
    call(host, NVHOST_IOCTL_CTRL_SYNCPT_WAITMEX, &mex, "SYNCPT_WAITMEX");
    printf("WAITMEX threshold=%" PRIu32 " value=%" PRIu32 " sec=%" PRIu32
           " nsec=%" PRIu32 " clock_id=%" PRIu32 "\n", threshold, (uint32_t)mex.value,
           (uint32_t)mex.tv_sec, (uint32_t)mex.tv_nsec, (uint32_t)mex.clock_id);
    require(reached(mex.value, threshold), "WAITMEX value precedes observed threshold");
    require(mex.tv_nsec < 1000000000U, "WAITMEX nanoseconds out of range");

    struct nvhost_ctrl_poll_fd_create_args create = { .fd = -1 };
    call(host, NVHOST_IOCTL_CTRL_POLL_FD_CREATE, &create, "POLL_FD_CREATE");
    require(create.fd >= 0 && create.fd != host, "POLL_FD_CREATE descriptor");
    printf("POLL_FD_CREATE fd=%d\n", (int)create.fd);

    struct nvhost_ctrl_poll_fd_trigger_event_args trigger = {
        .fd = create.fd, .id = id, .thresh = threshold,
    };
    call(host, NVHOST_IOCTL_CTRL_POLL_FD_TRIGGER_EVENT, &trigger, "POLL_FD_TRIGGER_EVENT");
    struct pollfd event = { .fd = create.fd, .events = POLLIN | POLLPRI };
    int rc = poll(&event, 1, 1000);
    if (rc < 0)
        failed("poll");
    printf("POLL id=%" PRIu32 " threshold=%" PRIu32 " count=%d revents=%#x\n",
           id, threshold, rc, (unsigned)(unsigned short)event.revents);
    require(rc == 1 && event.revents == (POLLIN | POLLPRI), "expected POLLIN and POLLPRI");

    if (close(create.fd) < 0)
        failed("close poll fd");
    if (close(host) < 0)
        failed("close /dev/nvhost-ctrl");
    puts("PASS host-sync");
    return 0;
}
