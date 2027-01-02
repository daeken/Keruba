// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/dma-buf.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>
#include <drm.h>
#include <nouveau_drm.h>

static const char *const card = "/dev/dri/card0";
static const char *const render = "/dev/dri/renderD128";

static void require(bool ok, const char *step)
{
    if (!ok) {
        fprintf(stderr, "FAIL %s\n", step);
        exit(1);
    }
}

static void syscall_error(const char *step)
{
    perror(step);
    exit(1);
}

static void request(int fd, unsigned long op, void *arg, const char *name)
{
    int rc;
    do {
        rc = ioctl(fd, op, arg);
    } while (rc == -1 && errno == EINTR);
    if (rc == -1)
        syscall_error(name);
}

#define CALL(fd, op, data) request((fd), (op), (data), #op)

static int device(const char *path, const char *expected, uint64_t need)
{
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0)
        syscall_error(path);
    char name[64] = {0};
    struct drm_version v = {.name = name, .name_len = sizeof(name) - 1};
    CALL(fd, DRM_IOCTL_VERSION, &v);
    require(v.name_len < sizeof(name) && strcmp(name, expected) == 0,
            "unexpected DRM driver name");
    struct drm_get_cap cap = {.capability = DRM_CAP_PRIME};
    CALL(fd, DRM_IOCTL_GET_CAP, &cap);
    printf("node=%s driver=%s version=%d.%d.%d prime_caps=%#" PRIx64 "\n",
           path, name, v.version_major, v.version_minor, v.version_patchlevel,
           (uint64_t)cap.value);
    require((cap.value & need) == need, "missing advertised PRIME capability");
    if (strcmp(path, render) == 0) {
        struct drm_nouveau_vm_init init = {
            .kernel_managed_addr = UINT64_C(1) << 39,
            .kernel_managed_size = UINT64_C(1) << 39,
        };
        CALL(fd, DRM_IOCTL_NOUVEAU_VM_INIT, &init);
    }
    return fd;
}

struct object {
    uint32_t handle;
    uint64_t offset;
    size_t size;
};

static struct object info(int fd, uint32_t handle, uint64_t size)
{
    struct drm_nouveau_gem_info i = {.handle = handle};
    CALL(fd, DRM_IOCTL_NOUVEAU_GEM_INFO, &i);
    printf("info handle=%u bytes=%" PRIu64 " domain=%#x tile=%#x/%#x cookie=%#" PRIx64 "\n",
           i.handle, (uint64_t)i.size, i.domain, i.tile_mode, i.tile_flags,
           (uint64_t)i.map_handle);
    require(i.handle == handle && i.size == size, "GEM_INFO identity or size");
    require((i.domain & NOUVEAU_GEM_DOMAIN_GART) != 0 && i.tile_mode == 0 &&
            ((i.tile_flags >> 8) & 255u) == 0, "GEM_INFO GART linear placement");
    require(i.map_handle && i.map_handle <= INT64_MAX && !(i.map_handle & 4095),
            "GEM_INFO mmap cookie");
    return (struct object){handle, i.map_handle, (size_t)i.size};
}

static struct object create_object(int fd, bool kms)
{
    if (!kms) {
        struct drm_nouveau_gem_new n = {
            .info = {.size = 3 * 4096, .domain = NOUVEAU_GEM_DOMAIN_GART |
                        NOUVEAU_GEM_DOMAIN_MAPPABLE},
            .align = 4096,
        };
        CALL(fd, DRM_IOCTL_NOUVEAU_GEM_NEW, &n);
        require(n.info.handle != 0, "GEM_NEW handle");
        return info(fd, n.info.handle, 3 * 4096);
    }
    struct drm_mode_create_dumb d = {.width = 1920, .height = 1080, .bpp = 32};
    CALL(fd, DRM_IOCTL_MODE_CREATE_DUMB, &d);
    printf("offscreen_xrgb8888=1920x1080 pitch=%u bytes=%" PRIu64 "\n",
           d.pitch, (uint64_t)d.size);
    require(d.handle && d.pitch >= 1920 * 4 && d.size >= (uint64_t)d.pitch * 1080 &&
            d.size <= 32 * 1024 * 1024, "dumb pitch or allocation size");
    struct drm_mode_map_dumb map = {.handle = d.handle};
    CALL(fd, DRM_IOCTL_MODE_MAP_DUMB, &map);
    require(map.offset <= INT64_MAX && !(map.offset & 4095), "dumb mmap offset");
    return (struct object){d.handle, map.offset, (size_t)d.size};
}

static uint8_t *map_object(int fd, struct object object)
{
    void *p = mmap(NULL, object.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                   (off_t)object.offset);
    if (p == MAP_FAILED)
        syscall_error("mmap shared buffer");
    return p;
}

static uint8_t pattern(size_t index, unsigned phase)
{
    return (uint8_t)((index * 131u) ^ (index >> 8) ^ (index >> 16) ^
                     ((index / 4096u) * 73u) ^ (phase * 97u));
}

static void access_bytes(uint8_t *p, size_t size, unsigned phase, bool write)
{
    size_t mismatches = 0;
    for (size_t i = 0; i < size; ++i) {
        uint8_t expected = pattern(i, phase);
        if (write)
            p[i] = expected;
        else if (p[i] != expected) {
            if (!mismatches)
                fprintf(stderr, "mismatch offset=%zu actual=%u expected=%u\n",
                        i, p[i], expected);
            ++mismatches;
        }
    }
    if (!write) {
        printf("phase=%u verified_bytes=%zu mismatches=%zu\n", phase, size, mismatches);
        require(mismatches == 0, "mapped buffer contents");
    }
}

static void access_render(int fd, struct object o, uint8_t *p, unsigned phase, bool write)
{
    struct drm_nouveau_gem_cpu_prep prep = {
        .handle = o.handle, .flags = write ? NOUVEAU_GEM_CPU_PREP_WRITE : 0,
    };
    struct drm_nouveau_gem_cpu_fini fini = {.handle = o.handle};
    CALL(fd, DRM_IOCTL_NOUVEAU_GEM_CPU_PREP, &prep);
    access_bytes(p, o.size, phase, write);
    CALL(fd, DRM_IOCTL_NOUVEAU_GEM_CPU_FINI, &fini);
}

static uint32_t import_handle(int fd, int dma)
{
    struct drm_prime_handle p = {.fd = dma};
    CALL(fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &p);
    require(p.handle != 0, "imported GEM handle");
    return p.handle;
}

static int export_handle(int fd, uint32_t handle)
{
    struct drm_prime_handle p = {.handle = handle, .flags = DRM_CLOEXEC | DRM_RDWR, .fd = -1};
    CALL(fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &p);
    return p.fd;
}

static void close_handle(int fd, uint32_t handle, bool dumb)
{
    if (dumb) {
        struct drm_mode_destroy_dumb d = {.handle = handle};
        CALL(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &d);
    } else {
        struct drm_gem_close c = {.handle = handle};
        CALL(fd, DRM_IOCTL_GEM_CLOSE, &c);
    }
}

static void close_fd(int fd)
{
    if (close(fd) != 0)
        syscall_error("close");
}

static void unmap(uint8_t *p, size_t size)
{
    if (munmap(p, size) != 0)
        syscall_error("munmap GEM");
}

static void transfer(bool kms)
{
    const char *label = kms ? "kms-to-render" : "render-to-render";
    printf("begin=%s\n", label);
    int source = device(kms ? card : render, kms ? "keruba" : "nouveau", DRM_PRIME_CAP_EXPORT);
    int dest = device(render, "nouveau", DRM_PRIME_CAP_IMPORT);
    struct object a = create_object(source, kms);
    uint8_t *left = map_object(source, a);
    if (kms)
        access_bytes(left, a.size, 1, true);
    else
        access_render(source, a, left, 1, true);

    int dma = export_handle(source, a.handle);
    int fdflags = fcntl(dma, F_GETFD);
    int flags = fcntl(dma, F_GETFL);
    require(fdflags >= 0 && (fdflags & FD_CLOEXEC) && flags >= 0 &&
            (flags & O_ACCMODE) == O_RDWR, "dma-buf CLOEXEC and RDWR flags");
    require(lseek(dma, 0, SEEK_END) == (off_t)a.size &&
            lseek(dma, 0, SEEK_SET) == 0, "dma-buf size and rewind");
    require(lseek(dma, 0, SEEK_CUR) == -1 && errno == EINVAL, "dma-buf rejects SEEK_CUR");

    uint32_t imported = import_handle(dest, dma);
    require(import_handle(dest, dma) == imported, "repeat import must reuse the GEM handle");
    struct object b = info(dest, imported, a.size);
    uint8_t *right = map_object(dest, b);
    access_render(dest, b, right, 1, false);
    access_render(dest, b, right, 2, true);
    if (kms)
        access_bytes(left, a.size, 2, false);
    else
        access_render(source, a, left, 2, false);

    // Both aliases and GEM handles are gone. Only the exported fd holds the allocation.
    close_handle(source, a.handle, kms);
    close_fd(source);
    unmap(left, a.size);
    close_handle(dest, b.handle, false);
    unmap(right, b.size);
    close_fd(dest);

    dest = device(render, "nouveau", DRM_PRIME_CAP_IMPORT);
    b = info(dest, import_handle(dest, dma), a.size);
    right = map_object(dest, b);
    close_fd(dma);
    access_render(dest, b, right, 2, false);
    access_render(dest, b, right, 3, true);
    close_handle(dest, b.handle, false);
    close_fd(dest);
    // The final reader owns only this still-live shared VMA.
    access_bytes(right, b.size, 3, false);
    unmap(right, b.size);
    printf("PASS %s fd-only-reimport and VMA-only-read\n", label);
}

static void require_cloexec(int fd)
{
    int flags = fcntl(fd, F_GETFD);
    require(flags >= 0 && (flags & FD_CLOEXEC), "descriptor has FD_CLOEXEC");
}

static void cpu_sync(int fd, uint64_t flags)
{
    struct dma_buf_sync sync = {.flags = flags};
    int rc;
    do {
        rc = ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync);
    } while (rc == -1 && (errno == EINTR || errno == EAGAIN));
    if (rc == -1)
        syscall_error("DMA_BUF_IOCTL_SYNC");
}

static void access_dma(int fd, uint8_t *map, size_t size, unsigned phase, bool write)
{
    uint64_t direction = write ? DMA_BUF_SYNC_WRITE : DMA_BUF_SYNC_READ;
    cpu_sync(fd, DMA_BUF_SYNC_START | direction);
    access_bytes(map, size, phase, write);
    cpu_sync(fd, DMA_BUF_SYNC_END | direction);
}

static int completed_fence(int dma)
{
    struct dma_buf_export_sync_file fence = {.flags = DMA_BUF_SYNC_RW, .fd = -1};
    CALL(dma, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &fence);
    require_cloexec(fence.fd);
    struct pollfd p = {.fd = fence.fd, .events = POLLIN};
    int rc;
    do {
        rc = poll(&p, 1, 2000);
    } while (rc == -1 && errno == EINTR);
    require(rc == 1 && (p.revents & POLLIN) &&
            !(p.revents & (POLLERR | POLLNVAL | POLLHUP)), "completed sync_file readable");
    return fence.fd;
}

union rights_control { struct cmsghdr align; char bytes[CMSG_SPACE(sizeof(int))]; };

static void send_rights(int sock, int fd)
{
    char tag = 'B';
    struct iovec iov = {.iov_base = &tag, .iov_len = 1};
    union rights_control control = {0};
    struct msghdr msg = {.msg_iov = &iov, .msg_iovlen = 1,
                         .msg_control = control.bytes, .msg_controllen = sizeof(control.bytes)};
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), &fd, sizeof(fd));
    ssize_t n;
    do {
        n = sendmsg(sock, &msg, MSG_NOSIGNAL);
    } while (n < 0 && errno == EINTR);
    if (n < 0)
        syscall_error("sendmsg SCM_RIGHTS");
    require(n == 1, "sent one byte with fd");
}

static int receive_rights(int sock)
{
    char tag = 0;
    struct iovec iov = {.iov_base = &tag, .iov_len = 1};
    union rights_control control = {0};
    struct msghdr msg = {.msg_iov = &iov, .msg_iovlen = 1,
                         .msg_control = control.bytes, .msg_controllen = sizeof(control.bytes)};
    ssize_t n;
    do {
        n = recvmsg(sock, &msg, MSG_CMSG_CLOEXEC);
    } while (n < 0 && errno == EINTR);
    if (n < 0)
        syscall_error("recvmsg SCM_RIGHTS");
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    require(n == 1 && tag == 'B' && !(msg.msg_flags & (MSG_CTRUNC | MSG_TRUNC)) && c &&
            c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS &&
            c->cmsg_len == CMSG_LEN(sizeof(int)) && !CMSG_NXTHDR(&msg, c),
            "received one complete SCM_RIGHTS descriptor");
    int fd;
    memcpy(&fd, CMSG_DATA(c), sizeof(fd));
    require_cloexec(fd);
    return fd;
}

static void receive_dma(int sock, bool from_kms)
{
    int dma = receive_rights(sock);
    char end;
    ssize_t n;
    do {
        n = read(sock, &end, 1);
    } while (n < 0 && errno == EINTR);
    require(n == 0, "sender closed its buffer descriptors and socket");
    close_fd(sock);
    off_t length = lseek(dma, 0, SEEK_END);
    require(from_kms ? (length >= 1920 * 1080 * 4 && length <= 32 * 1024 * 1024)
                     : length == 3 * 4096, "received dma-buf length");
    size_t size = (size_t)length;
    struct object view = {.size = size};
    uint8_t *direct = map_object(dma, view);
    access_dma(dma, direct, size, 10, false);

    int dest = device(from_kms ? render : card, from_kms ? "nouveau" : "keruba",
                      DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT);
    uint32_t h = import_handle(dest, dma);
    require(import_handle(dest, dma) == h, "repeat received fd import");
    int again = export_handle(dest, h);
    require_cloexec(again);
    uint8_t *alias = map_object(again, view);
    int fence = completed_fence(dma);
    struct dma_buf_import_sync_file sync = {.flags = DMA_BUF_SYNC_RW, .fd = fence};
    CALL(again, DMA_BUF_IOCTL_IMPORT_SYNC_FILE, &sync);
    close_fd(fence);
    close_fd(completed_fence(again));
    puts("completed_sync_file_roundtrip=pass");

    access_dma(again, alias, size, 11, true);
    access_dma(dma, direct, size, 11, false);
    access_dma(dma, direct, size, 12, true);
    access_dma(again, alias, size, 12, false);
    if (from_kms) {
        struct object gem = info(dest, h, size);
        uint8_t *map = map_object(dest, gem);
        access_render(dest, gem, map, 12, false);
        access_render(dest, gem, map, 13, true);
        unmap(map, size);
        access_dma(dma, direct, size, 13, false);
    } else {
        struct drm_mode_map_dumb map = {.handle = h};
        int rc;
        do {
            rc = ioctl(dest, DRM_IOCTL_MODE_MAP_DUMB, &map);
        } while (rc == -1 && errno == EINTR);
        if (rc == 0) {
            require(map.offset <= INT64_MAX && !(map.offset & 4095), "KMS mmap cookie");
            struct object gem = {.offset = map.offset, .size = size};
            uint8_t *kms = map_object(dest, gem);
            access_dma(dma, kms, size, 12, false);
            access_dma(dma, kms, size, 13, true);
            unmap(kms, size);
            access_dma(dma, direct, size, 13, false);
            puts("imported_kms_map_dumb=pass");
        } else if (errno == EINVAL || errno == EOPNOTSUPP || errno == ENOSYS || errno == ENOTTY) {
            printf("imported_kms_map_dumb=unsupported errno=%d\n", errno);
        } else {
            syscall_error("MODE_MAP_DUMB on imported handle");
        }
    }
    unmap(alias, size);
    unmap(direct, size);
    close_handle(dest, h, false);
    close_fd(again);
    close_fd(dma);
    close_fd(dest);
}

static void dma_transfer(bool from_kms)
{
    const char *label = from_kms ? "kms-to-render" : "render-to-kms";
    printf("begin=dma-buf %s\n", label);
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) < 0)
        syscall_error("socketpair");
    // Fork before opening either device so the receiver cannot inherit a buffer reference.
    pid_t child = fork();
    if (child < 0)
        syscall_error("fork");
    if (child == 0) {
        close_fd(pair[0]);
        receive_dma(pair[1], from_kms);
        _exit(0);
    }
    close_fd(pair[1]);
    int src = device(from_kms ? card : render, from_kms ? "keruba" : "nouveau",
                     DRM_PRIME_CAP_EXPORT);
    struct object bo = create_object(src, from_kms);
    int dma = export_handle(src, bo.handle);
    require_cloexec(dma);
    int duplicate = fcntl(dma, F_DUPFD_CLOEXEC, 0);
    if (duplicate < 0)
        syscall_error("F_DUPFD_CLOEXEC");
    require_cloexec(duplicate);
    close_fd(dma);
    close_handle(src, bo.handle, from_kms);
    close_fd(src);
    require(lseek(duplicate, 0, SEEK_END) == (off_t)bo.size, "duplicate retains allocation");
    struct object view = {.size = bo.size};
    uint8_t *map = map_object(duplicate, view);
    access_dma(duplicate, map, bo.size, 10, true);
    unmap(map, bo.size);
    send_rights(pair[0], duplicate);
    close_fd(duplicate);
    close_fd(pair[0]);
    int status;
    pid_t result;
    do {
        result = waitpid(child, &status, 0);
    } while (result < 0 && errno == EINTR);
    require(result == child && WIFEXITED(status) && WEXITSTATUS(status) == 0,
            "dma-buf receiver completed");
    printf("PASS dma-buf %s SCM_RIGHTS and shared data\n", label);
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc == 2 && strcmp(argv[1], "--help") == 0) {
        puts("prime-check [--kms-to-render|--render-to-render|--dma-buf]");
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--dma-buf") == 0) {
        dma_transfer(true);
        dma_transfer(false);
        return 0;
    }
    bool both = argc == 1;
    bool kms = both || (argc == 2 && strcmp(argv[1], "--kms-to-render") == 0);
    bool gem = both || (argc == 2 && strcmp(argv[1], "--render-to-render") == 0);
    if (!kms && !gem) {
        fputs("usage: prime-check [--kms-to-render|--render-to-render|--dma-buf]\n", stderr);
        return 2;
    }
    if (kms) transfer(true);
    if (gem) transfer(false);
    return 0;
}
