// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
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
        syscall_error("mmap GEM");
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

    struct drm_prime_handle p = {.handle = a.handle, .flags = DRM_CLOEXEC | DRM_RDWR, .fd = -1};
    CALL(source, DRM_IOCTL_PRIME_HANDLE_TO_FD, &p);
    int fdflags = fcntl(p.fd, F_GETFD);
    int flags = fcntl(p.fd, F_GETFL);
    require(fdflags >= 0 && (fdflags & FD_CLOEXEC) && flags >= 0 &&
            (flags & O_ACCMODE) == O_RDWR, "dma-buf CLOEXEC and RDWR flags");
    require(lseek(p.fd, 0, SEEK_END) == (off_t)a.size &&
            lseek(p.fd, 0, SEEK_SET) == 0, "dma-buf size and rewind");
    require(lseek(p.fd, 0, SEEK_CUR) == -1 && errno == EINVAL, "dma-buf rejects SEEK_CUR");

    uint32_t imported = import_handle(dest, p.fd);
    require(import_handle(dest, p.fd) == imported, "repeat import must reuse the GEM handle");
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
    b = info(dest, import_handle(dest, p.fd), a.size);
    right = map_object(dest, b);
    close_fd(p.fd);
    access_render(dest, b, right, 2, false);
    access_render(dest, b, right, 3, true);
    close_handle(dest, b.handle, false);
    close_fd(dest);
    // The final reader owns only this still-live shared VMA.
    access_bytes(right, b.size, 3, false);
    unmap(right, b.size);
    printf("PASS %s fd-only-reimport and VMA-only-read\n", label);
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc == 2 && strcmp(argv[1], "--help") == 0) {
        puts("prime-check [--kms-to-render|--render-to-render]");
        return 0;
    }
    bool both = argc == 1;
    bool kms = both || (argc == 2 && strcmp(argv[1], "--kms-to-render") == 0);
    bool gem = both || (argc == 2 && strcmp(argv[1], "--render-to-render") == 0);
    if (!kms && !gem) {
        fputs("usage: prime-check [--kms-to-render|--render-to-render]\n", stderr);
        return 2;
    }
    if (kms) transfer(true);
    if (gem) transfer(false);
    return 0;
}
