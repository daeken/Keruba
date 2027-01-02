// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <float.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

/*
 * Linux Nouveau DRM UAPI and Mesa's NVIF v0 class discovery layout.
 * https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/nouveau_drm.h
 * https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm.h
 * https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/drm/nvif/ioctl.h
 */
struct version {
    int32_t major, minor, patch;
    uint32_t pad;
    uint64_t name_len, name, date_len, date, desc_len, desc;
};
struct getparam { uint64_t param, value; };
struct vm_init { uint64_t kernel_addr, kernel_size; };
struct channel_alloc {
    uint32_t fb, tt;
    int32_t channel;
    uint32_t push_domains, notifier;
    struct { uint32_t handle, class_id; } subchannel[8];
    uint32_t count;
};
struct channel_free { int32_t channel; };

struct nvif_header {
    uint8_t version, type, pad[4], owner, route;
    uint64_t token, object;
};
struct nvif_classes {
    struct nvif_header header;
    uint8_t version, count, pad[6];
    struct { int32_t id; int16_t minver, maxver; } classes[16];
};
struct nvif_new {
    struct nvif_header header;
    uint8_t version, pad[6], route;
    uint64_t token, object;
    uint32_t handle;
    int32_t class_id;
};

struct gem_info {
    uint32_t handle, domain;
    uint64_t size, offset, map_handle;
    uint32_t tile_mode, tile_flags;
};
struct gem_new { struct gem_info info; uint32_t channel_hint, align; };
struct gem_close { uint32_t handle, pad; };
struct gem_prep { uint32_t handle, flags; };
struct gem_fini { uint32_t handle; };

struct sync_create { uint32_t handle, flags; };
struct sync_destroy { uint32_t handle, pad; };
// Original binary wait size, accepted alongside the newer deadline-hint layout.
struct sync_wait {
    uint64_t handles;
    int64_t timeout_ns;
    uint32_t count, flags, first, pad;
};
struct sync_point { uint32_t flags, handle; uint64_t value; };
struct bind_op { uint32_t op, flags, handle, pad; uint64_t va, offset, len; };
struct vm_bind {
    uint32_t op_count, flags, wait_count, signal_count;
    uint64_t waits, signals, ops;
};
struct push { uint64_t va; uint32_t len, flags; };
struct exec {
    uint32_t channel, push_count, wait_count, signal_count;
    uint64_t waits, signals, pushes;
};

#define VERSION       _IOWR('d', 0x00, struct version)
#define GETPARAM      _IOWR('d', 0x40, struct getparam)
#define VM_INIT       _IOW ('d', 0x50, struct vm_init)
#define CHANNEL_ALLOC _IOWR('d', 0x42, struct channel_alloc)
#define CHANNEL_FREE  _IOW ('d', 0x43, struct channel_free)
#define NVIF_SCLASS   _IOWR('d', 0x47, struct nvif_classes)
#define NVIF_NEW      _IOW ('d', 0x47, struct nvif_new)
#define NVIF_DEL      _IOW ('d', 0x47, struct nvif_header)
#define GEM_NEW       _IOWR('d', 0x80, struct gem_new)
#define GEM_INFO      _IOWR('d', 0x84, struct gem_info)
#define GEM_CLOSE     _IOW ('d', 0x09, struct gem_close)
#define GEM_CPU_PREP  _IOW ('d', 0x82, struct gem_prep)
#define GEM_CPU_FINI  _IOW ('d', 0x83, struct gem_fini)
#define SYNC_CREATE   _IOWR('d', 0xbf, struct sync_create)
#define SYNC_DESTROY  _IOWR('d', 0xc0, struct sync_destroy)
#define SYNC_WAIT     _IOWR('d', 0xc3, struct sync_wait)
#define VM_BIND       _IOWR('d', 0x51, struct vm_bind)
#define EXEC          _IOWR('d', 0x52, struct exec)

_Static_assert(sizeof(void *) == 8 && sizeof(off_t) == 8, "Linux LP64 required");
_Static_assert(__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__, "little-endian required");
_Static_assert(sizeof(float) == 4 && FLT_RADIX == 2 && FLT_MANT_DIG == 24
               && FLT_MAX_EXP == 128, "IEEE-754 float required");
_Static_assert(VERSION == 0xc0406400UL && VM_INIT == 0x40106450UL, "DRM startup ABI");
_Static_assert(CHANNEL_ALLOC == 0xc0586442UL && NVIF_SCLASS == 0xc0a06447UL
               && NVIF_NEW == 0x40386447UL, "Nouveau channel ABI");
_Static_assert(GEM_NEW == 0xc0306480UL && GEM_INFO == 0xc0286484UL
               && SYNC_WAIT == 0xc02064c3UL, "GEM and sync ABI");
_Static_assert(sizeof(struct push) == 16 && sizeof(struct sync_point) == 16
               && sizeof(struct bind_op) == 40 && VM_BIND == 0xc0286451UL
               && EXEC == 0xc0286452UL, "submission ABI");

enum {
    PAGE_BYTES = 4096,
    SIDE = 64,
    PITCH = SIDE * 4,
    SURFACE = SIDE * PITCH,
    GUARD_WORDS = PAGE_BYTES / 4,
    DOMAIN_GART = 1 << 2,
    DOMAIN_MAPPABLE = 1 << 3,
    DOMAIN_COHERENT = 1 << 4,
    PREP_WRITE = 1 << 2,
    CREATE_SIGNALED = 1,
    WAIT_ALL = 1,
    WAIT_FOR_SUBMIT = 2,
    BIND_MAP = 0,
    BIND_UNMAP = 1,
    BIND_SPARSE = 1 << 8,
    VOLTA_A = 0xc397,
};

static const uint64_t kernel_va = UINT64_C(1) << 39;
static const uint64_t command_va = UINT64_C(0x112345000);
static const uint64_t surface_va = UINT64_C(0x4034678000);
static const uint32_t border = UINT32_C(0x5a18293a);
static const uint32_t guard = UINT32_C(0xd31a809b);
static const uint64_t object_id = UINT64_C(0x52454e4445520001);

static _Noreturn void fail(const char *step)
{
    fprintf(stderr, "render-check FAIL %s\n", step);
    exit(EXIT_FAILURE);
}

static _Noreturn void system_fail(const char *step)
{
    int error = errno;
    fprintf(stderr, "render-check FAIL %s errno=%d (%s)\n", step, error, strerror(error));
    exit(EXIT_FAILURE);
}

static int drm_call(int fd, unsigned long request, void *args)
{
    int rc;
    do {
        rc = ioctl(fd, request, args);
    } while (rc < 0 && errno == EINTR);
    return rc;
}

static void call(int fd, unsigned long request, void *args, const char *step)
{
    if (drm_call(fd, request, args) < 0)
        system_fail(step);
}

static uint64_t pointer(const void *address)
{
    return (uintptr_t)address;
}

static void open_vm(int fd)
{
    char name[32] = {0};
    struct version v = {.name_len = sizeof(name) - 1, .name = pointer(name)};
    call(fd, VERSION, &v, "DRM_VERSION");
    if (v.name_len != 7 || strcmp(name, "nouveau") != 0 || v.major != 1
        || v.minor < 3 || (v.minor == 3 && v.patch < 1))
        fail("expected Nouveau DRM ABI >= 1.3.1");

    struct getparam id = {.param = 11};
    call(fd, GETPARAM, &id, "NOUVEAU_GETPARAM(CHIPSET_ID)");
    if (id.value != 0x15b)
        fail("expected GV11B chipset 0x15b");
    printf("render-check nouveau %" PRId32 ".%" PRId32 ".%" PRId32 " chipset=%#" PRIx64 "\n",
           v.major, v.minor, v.patch, id.value);

    struct vm_init vm = {.kernel_addr = kernel_va, .kernel_size = kernel_va};
    call(fd, VM_INIT, &vm, "NOUVEAU_VM_INIT");
}

static uint32_t alloc_channel(int fd)
{
    struct channel_alloc channel = {0};
    call(fd, CHANNEL_ALLOC, &channel, "NOUVEAU_CHANNEL_ALLOC");
    if (channel.channel < 0 || !(channel.push_domains & DOMAIN_GART))
        fail("expected an allocated GART graphics channel");
    return (uint32_t)channel.channel;
}

static void free_channel(int fd, uint32_t channel)
{
    struct channel_free release = {.channel = (int32_t)channel};
    call(fd, CHANNEL_FREE, &release, "NOUVEAU_CHANNEL_FREE");
}

static uint32_t sync_create(int fd, uint32_t flags)
{
    struct sync_create request = {.flags = flags};
    call(fd, SYNC_CREATE, &request, "SYNCOBJ_CREATE");
    if (request.handle == 0)
        fail("SYNCOBJ_CREATE returned handle zero");
    return request.handle;
}

static void sync_destroy(int fd, uint32_t handle)
{
    struct sync_destroy destroy = {.handle = handle};
    call(fd, SYNC_DESTROY, &destroy, "SYNCOBJ_DESTROY");
}

static int64_t deadline(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        system_fail("clock_gettime");
    return ((int64_t)now.tv_sec + 5) * INT64_C(1000000000) + now.tv_nsec;
}

static void wait_sync(int fd, uint32_t handle, int64_t timeout)
{
    struct sync_wait wait = {
        .handles = pointer(&handle), .timeout_ns = timeout, .count = 1,
        .flags = WAIT_ALL | WAIT_FOR_SUBMIT,
    };
    call(fd, SYNC_WAIT, &wait, "SYNCOBJ_WAIT");
}

// Exercise the compositor's many small sync objects without a VM or
// submission channel. An alias shares the same handle namespace.
static void sync_objects(int fd)
{
    enum { COUNT = 1027 };
    uint32_t handles[COUNT];
    int alias = dup(fd);
    if (alias < 0)
        system_fail("dup render node");
    for (size_t i = 0; i < COUNT; ++i) {
        handles[i] = sync_create(fd, i % 2 ? CREATE_SIGNALED : 0);
        if (i + 1 == 64)
            puts("syncobjs live=64");
    }
    printf("syncobjs live=%d\n", COUNT);
    for (size_t i = 0; i < COUNT; i += 2)
        sync_destroy(alias, handles[i]);
    for (size_t i = 0; i < COUNT; i += 2)
        handles[i] = sync_create(alias, 0);
    if (close(alias) < 0)
        system_fail("close render alias");
    // Wait-any must time out for every group of fresh objects. A single
    // accidentally signaled replacement would make the wait succeed.
    for (size_t i = 0; i < COUNT;) {
        uint32_t fresh[256];
        uint32_t used = 0;
        while (i < COUNT && used < 256) {
            fresh[used++] = handles[i];
            i += 2;
        }
        struct sync_wait wait = {
            .handles = pointer(fresh), .count = used, .flags = WAIT_FOR_SUBMIT,
        };
        if (drm_call(fd, SYNC_WAIT, &wait) != -1 || errno != ETIME)
            fail("expected a timeout on fresh sync objects");
    }
    for (size_t i = 0; i < COUNT; ++i) {
        if (i % 2)
            wait_sync(fd, handles[i], 0);
        sync_destroy(fd, handles[i]);
    }
    printf("syncobjs signaled=%d replaced=%d remaining=0\n", COUNT / 2, (COUNT + 1) / 2);
}

static void discovery(int fd)
{
    uint32_t channel = alloc_channel(fd);
    struct nvif_classes query = {
        .header = {.type = 1, .route = 0xff, .token = channel},
        .count = 16,
    };
    call(fd, NVIF_SCLASS, &query, "NVIF_SCLASS");
    if (query.count > 16)
        fail("NVIF_SCLASS returned too many entries");
    bool found = false;
    for (size_t n = 0; n < query.count; ++n)
        found |= query.classes[n].id == VOLTA_A;
    if (!found)
        fail("graphics channel does not advertise Volta A");

    uint32_t signaled = sync_create(fd, CREATE_SIGNALED);
    wait_sync(fd, signaled, 0);
    sync_destroy(fd, signaled);
    free_channel(fd, channel);
    printf("render-check discovery PASS channel=%" PRIu32 " classes=%u\n",
           channel, (unsigned)query.count);
}

static struct gem_info new_bo(int fd, size_t bytes)
{
    struct gem_new request = {
        .info = {.domain = DOMAIN_GART | DOMAIN_MAPPABLE | DOMAIN_COHERENT, .size = bytes},
        .align = PAGE_BYTES,
    };
    call(fd, GEM_NEW, &request, "NOUVEAU_GEM_NEW");
    struct gem_info info = {.handle = request.info.handle};
    call(fd, GEM_INFO, &info, "NOUVEAU_GEM_INFO");
    if (!info.handle || !(info.domain & DOMAIN_GART) || info.size < bytes
        || info.size != request.info.size || !info.map_handle
        || info.map_handle % PAGE_BYTES || info.map_handle != request.info.map_handle)
        fail("GEM_NEW and GEM_INFO disagree on GART backing");
    return info;
}

static void close_bo(int fd, uint32_t handle)
{
    struct gem_close close_args = {.handle = handle};
    call(fd, GEM_CLOSE, &close_args, "DRM_GEM_CLOSE");
}

static void cpu_prep(int fd, uint32_t handle, bool write)
{
    struct gem_prep prep = {.handle = handle, .flags = write ? PREP_WRITE : 0};
    call(fd, GEM_CPU_PREP, &prep, "NOUVEAU_GEM_CPU_PREP");
}

static void cpu_fini(int fd, uint32_t handle)
{
    struct gem_fini fini = {.handle = handle};
    call(fd, GEM_CPU_FINI, &fini, "NOUVEAU_GEM_CPU_FINI");
}

static uint32_t *map_bo(int fd, struct gem_info bo, size_t offset, size_t bytes)
{
    if (bo.map_handle > INT64_MAX || offset > INT64_MAX - bo.map_handle)
        fail("GEM mmap offset overflow");
    void *map = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd,
                     (off_t)(bo.map_handle + offset));
    if (map == MAP_FAILED)
        system_fail("GEM mmap");
    return map;
}

static void unmap(uint32_t *mapping, size_t bytes)
{
    if (munmap(mapping, bytes) < 0)
        system_fail("munmap");
}

static uint32_t pattern(uint32_t tag, size_t index)
{
    return tag ^ ((uint32_t)index * UINT32_C(0x9e3779b9));
}

static void fill(uint32_t *words, size_t count, uint32_t tag)
{
    for (size_t i = 0; i < count; ++i)
        words[i] = pattern(tag, i);
}

static void expect_words(const volatile uint32_t *words, size_t count,
                         uint32_t tag, size_t offset, const char *step)
{
    for (size_t i = 0; i < count; ++i) {
        uint32_t actual = words[i], wanted = pattern(tag, offset + i);
        if (actual != wanted) {
            fprintf(stderr, "%s index=%zu actual=%08" PRIx32 " expected=%08" PRIx32 "\n",
                    step, i, actual, wanted);
            fail("mmap pattern mismatch");
        }
    }
}

static void buffers(int fd)
{
    int alias = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    if (alias < 0)
        system_fail("F_DUPFD_CLOEXEC");
    struct gem_info a = new_bo(fd, 2 * PAGE_BYTES);
    struct gem_info b = new_bo(alias, PAGE_BYTES);
    if (a.handle == b.handle || a.map_handle == b.map_handle)
        fail("two live BOs share a handle or mmap cookie");
    uint32_t *a_full = map_bo(fd, a, 0, 2 * PAGE_BYTES);
    uint32_t *a_page = map_bo(alias, a, PAGE_BYTES, PAGE_BYTES);
    uint32_t *b_full = map_bo(fd, b, 0, PAGE_BYTES);
    uint32_t *b_alias = map_bo(alias, b, 0, PAGE_BYTES);
    const uint32_t tag_a = 0x6c355453, tag_b = 0x8dfb1862, tag_changed = 0xef904c31;

    cpu_prep(fd, a.handle, true);
    fill(a_full, 2 * GUARD_WORDS, tag_a);
    cpu_fini(fd, a.handle);
    cpu_prep(alias, b.handle, true);
    fill(b_alias, GUARD_WORDS, tag_b);
    cpu_fini(alias, b.handle);
    expect_words(a_page, GUARD_WORDS, tag_a, GUARD_WORDS, "dup A second page");
    expect_words(b_full, GUARD_WORDS, tag_b, 0, "original fd B");

    cpu_prep(alias, a.handle, true);
    fill(a_page, GUARD_WORDS, tag_changed);
    cpu_fini(alias, a.handle);
    expect_words(a_full, GUARD_WORDS, tag_a, 0, "A first page after alias write");
    expect_words(a_full + GUARD_WORDS, GUARD_WORDS, tag_changed, 0, "A second page after alias write");

    close_bo(alias, a.handle);
    struct gem_info stale = {.handle = a.handle};
    if (drm_call(fd, GEM_INFO, &stale) != -1 || errno != ENOENT)
        fail("GEM_CLOSE through dup did not retire the shared handle");
    if (close(alias) < 0)
        system_fail("close duplicate fd");
    expect_words(a_page, GUARD_WORDS, tag_changed, 0, "mapping after GEM_CLOSE and dup close");
    expect_words(b_full, GUARD_WORDS, tag_b, 0, "B isolated from A");
    unmap(a_page, PAGE_BYTES);
    unmap(a_full, 2 * PAGE_BYTES);
    unmap(b_alias, PAGE_BYTES);
    unmap(b_full, PAGE_BYTES);
    close_bo(fd, b.handle);
    puts("render-check buffers PASS shared aliases, offset pages and close lifetime");
}

static void bind_ops(int fd, const struct bind_op *ops, uint32_t count)
{
    struct vm_bind request = {.op_count = count, .ops = pointer(ops)};
    call(fd, VM_BIND, &request, "NOUVEAU_VM_BIND");
}

static void bindings(int fd)
{
    struct gem_info bo = new_bo(fd, PAGE_BYTES);
    const struct bind_op first[] = {
        {.op = BIND_MAP, .flags = BIND_SPARSE, .va = command_va, .len = 3 * PAGE_BYTES},
        {.op = BIND_MAP, .handle = bo.handle, .va = command_va + PAGE_BYTES, .len = PAGE_BYTES},
    };
    bind_ops(fd, first, 2);
    const struct bind_op replace[] = {
        {.op = BIND_UNMAP, .va = command_va + PAGE_BYTES, .len = PAGE_BYTES},
        {.op = BIND_MAP, .handle = bo.handle, .va = command_va, .len = PAGE_BYTES},
    };
    bind_ops(fd, replace, 2);
    const struct bind_op release = {
        .op = BIND_UNMAP, .flags = BIND_SPARSE, .va = command_va, .len = 3 * PAGE_BYTES,
    };
    bind_ops(fd, &release, 1);
    close_bo(fd, bo.handle);
    puts("render-check bindings PASS sparse reserve, replace, release");
}

struct rect { uint32_t x0, y0, x1, y1; };
static const struct rect first_rect = {7, 13, 53, 50};
static const struct rect second_rect = {25, 5, 62, 37};
static const uint32_t first_color = UINT32_C(0x00e46389);
static const uint32_t second_color = UINT32_C(0x001b9c76);

static uint32_t unorm(uint32_t component)
{
    const float value = (float)(component & 255) / 255.0f;
    uint32_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return bits;
}

static void packet(uint32_t **cursor, uint32_t method, const uint32_t *values, size_t count)
{
    *(*cursor)++ = UINT32_C(1) << 29 | (uint32_t)count << 16 | method >> 2;
    memcpy(*cursor, values, count * sizeof(*values));
    *cursor += count;
}

/*
 * C397, same pitch-linear clear state as gv11b/clear3d.rs. Supply both VA
 * halves. The kernel appends and owns the completion fence.
 * https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc397.h
 */
static uint32_t clear_packet(uint32_t *pushbuffer, uint64_t va, struct rect r, uint32_t rgb, bool resume)
{
    uint32_t *p = pushbuffer;
#define EMIT(method, ...) do {                                                     \
    const uint32_t values[] = {__VA_ARGS__};                                        \
    packet(&p, (method), values, sizeof(values) / sizeof(values[0]));               \
} while (0)
    // Resume with the saved render target, scissor and clear color.
    if (!resume) {
        EMIT(0x0000, VOLTA_A);
        EMIT(0x1558, 1);                  // Unconditional rendering.
        EMIT(0x1538, 0);                  // No depth or stencil.
        EMIT(0x15d0, 0);                  // One sample.
        EMIT(0x19e0, 0);                  // Uncompressed.
        EMIT(0x121c, 1);                  // Color target zero.
        EMIT(0x13ac, 0);
        EMIT(0x0df8, 0, 0);
        EMIT(0x194c, 0);
        EMIT(0x197c, 0);
        EMIT(0x0ff4, SIDE << 16, SIDE << 16);
        EMIT(0x0800, (uint32_t)(va >> 32), (uint32_t)va,
             PITCH, SIDE, 0xe6, 1U << 12, 1, 0, 0); // Pitch-linear XR24, one layer.
        EMIT(0x10f8, 1U << 4);           // Clear rectangle controls clipping.
        EMIT(0x0d6c, r.x0 | r.x1 << 16, r.y0 | r.y1 << 16);
        EMIT(0x0d80, unorm(rgb >> 16), unorm(rgb >> 8), unorm(rgb), UINT32_C(0x3f800000));
    }
    EMIT(0x19d0, 0x3c);              // RGBA, no depth or stencil.
    EMIT(0x0110, 0);                 // Graphics WFI, then make writes visible.
    EMIT(0x0050, 0);                 // Volta host reference / system flush.
    EMIT(0x1144, 0);
#undef EMIT
    return (uint32_t)((size_t)(p - pushbuffer) * sizeof(*pushbuffer));
}

static bool inside(struct rect r, unsigned x, unsigned y)
{
    return x >= r.x0 && x < r.x1 && y >= r.y0 && y < r.y1;
}

static void check_surface(const volatile uint32_t *allocation, unsigned round)
{
    const volatile uint32_t *pixels = allocation + GUARD_WORDS;
    for (size_t i = 0; i < GUARD_WORDS; ++i) {
        if (allocation[i] != guard || pixels[SIDE * SIDE + i] != guard)
            fail("GPU target guard changed");
    }
    unsigned changed = 0;
    for (unsigned y = 0; y < SIDE; ++y) {
        for (unsigned x = 0; x < SIDE; ++x) {
            uint32_t expected = border;
            if (round >= 2 && inside(second_rect, x, y)
                && (round != 3 || !inside(first_rect, x, y)))
                expected = second_color;
            else if (inside(first_rect, x, y))
                expected = first_color;
            bool drawn = expected != border;
            uint32_t actual = pixels[y * SIDE + x];
            changed += drawn;
            if ((drawn ? actual & UINT32_C(0xffffff) : actual) != expected) {
                fprintf(stderr, "clear %u mismatch (%u,%u) actual=%08" PRIx32 " expected=%08" PRIx32 "\n",
                        round, x, y, actual, expected);
                fail("rendered pixels");
            }
        }
    }
    printf("render-check draw %u PASS changed=%u untouched=%u guards=ok\n",
           round, changed, SIDE * SIDE - changed);
}

static void render(int fd, bool alternate)
{
    uint32_t other = alternate ? alloc_channel(fd) : 0;
    uint32_t channel = alloc_channel(fd);
    struct nvif_new object = {
        .header = {.type = 2, .route = 0xff, .token = channel},
        .token = object_id, .object = object_id, .handle = 0xbeef003d, .class_id = VOLTA_A,
    };
    call(fd, NVIF_NEW, &object, "NVIF_NEW(Volta A)");
    if (alternate) {
        struct nvif_new peer = object;
        peer.token = peer.object = object_id + 1;
        peer.handle += 1;
        peer.header.token = other;
        call(fd, NVIF_NEW, &peer, "NVIF_NEW(Volta A peer)");
    }

    const size_t target_bytes = SURFACE + 2 * PAGE_BYTES;
    struct gem_info commands = new_bo(fd, PAGE_BYTES);
    struct gem_info target = new_bo(fd, target_bytes);
    uint32_t *pushbuffer = map_bo(fd, commands, 0, PAGE_BYTES);
    uint32_t *allocation = map_bo(fd, target, 0, target_bytes);

    cpu_prep(fd, target.handle, true);
    for (size_t i = 0; i < GUARD_WORDS; ++i) {
        allocation[i] = guard;
        allocation[GUARD_WORDS + SIDE * SIDE + i] = guard;
    }
    for (size_t i = 0; i < SIDE * SIDE; ++i)
        allocation[GUARD_WORDS + i] = border;
    cpu_fini(fd, target.handle);

    const struct bind_op mappings[] = {
        {.op = BIND_MAP, .handle = commands.handle, .va = command_va, .len = PAGE_BYTES},
        {.op = BIND_MAP, .handle = target.handle, .va = surface_va, .len = target_bytes},
    };
    bind_ops(fd, mappings, 2);
    printf("render-check command VA=%#" PRIx64 " color VA=%#" PRIx64 "\n",
           command_va, surface_va + PAGE_BYTES);

    for (unsigned round = 1; round <= (alternate ? 3U : 2U); ++round) {
        cpu_prep(fd, commands.handle, true);
        const uint32_t bytes = clear_packet(pushbuffer, surface_va + PAGE_BYTES,
                                             round == 1 ? first_rect : second_rect,
                                             round == 1 ? first_color : second_color, round == 3);
        cpu_fini(fd, commands.handle);
        uint32_t handle = sync_create(fd, 0);
        struct sync_wait poll = {
            .handles = pointer(&handle), .count = 1, .flags = WAIT_ALL | WAIT_FOR_SUBMIT,
        };
        if (drm_call(fd, SYNC_WAIT, &poll) != -1 || errno != ETIME)
            fail("fresh EXEC syncobj was not pending");

        const struct push push = {.va = command_va, .len = bytes};
        const struct sync_point signal = {.handle = handle};
        struct exec request = {
            .channel = alternate && round == 2 ? other : channel, .push_count = 1, .signal_count = 1,
            .signals = pointer(&signal), .pushes = pointer(&push),
        };
        call(fd, EXEC, &request, "NOUVEAU_EXEC");
        wait_sync(fd, handle, deadline());
        sync_destroy(fd, handle);

        cpu_prep(fd, target.handle, false);
        check_surface(allocation, round);
        cpu_fini(fd, target.handle);
    }

    const struct bind_op unmaps[] = {
        {.op = BIND_UNMAP, .va = command_va, .len = PAGE_BYTES},
        {.op = BIND_UNMAP, .va = surface_va, .len = target_bytes},
    };
    bind_ops(fd, unmaps, 2);
    unmap(pushbuffer, PAGE_BYTES);
    unmap(allocation, target_bytes);
    close_bo(fd, commands.handle);
    close_bo(fd, target.handle);

    struct nvif_header remove = {.type = 3, .owner = 0xff, .object = object_id};
    call(fd, NVIF_DEL, &remove, "NVIF_DEL");
    if (alternate) {
        remove.object = object_id + 1;
        call(fd, NVIF_DEL, &remove, "NVIF_DEL(peer)");
        free_channel(fd, other);
    }
    free_channel(fd, channel);
}

static void usage(FILE *stream)
{
    fputs("usage: render-check [--discovery | --buffers | --bindings | --switch | --syncobjs] [render-node]\n", stream);
}

int main(int argc, char **argv)
{
    enum { ALL, DISCOVERY, BUFFERS, BINDINGS, SWITCH, SYNCOBJS } mode = ALL;
    const char *node = "/dev/dri/renderD128";
    bool selected_node = false;
    for (int i = 1; i < argc; ++i) {
        const char *arg = argv[i];
        if (!strcmp(arg, "--help")) {
            usage(stdout);
            return 0;
        }
        if (arg[0] != '-' && !selected_node) {
            node = arg;
            selected_node = true;
        } else if (mode == ALL && !strcmp(arg, "--discovery"))
            mode = DISCOVERY;
        else if (mode == ALL && !strcmp(arg, "--buffers"))
            mode = BUFFERS;
        else if (mode == ALL && !strcmp(arg, "--bindings"))
            mode = BINDINGS;
        else if (mode == ALL && !strcmp(arg, "--switch"))
            mode = SWITCH;
        else if (mode == ALL && !strcmp(arg, "--syncobjs"))
            mode = SYNCOBJS;
        else {
            usage(stderr);
            return 2;
        }
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (sysconf(_SC_PAGESIZE) != PAGE_BYTES)
        fail("expected 4 KiB Linux pages");
    int fd = open(node, O_RDWR | O_CLOEXEC);
    if (fd < 0)
        system_fail(node);
    if (mode == SYNCOBJS)
        sync_objects(fd);
    else
        open_vm(fd);
    if (mode == DISCOVERY || mode == ALL)
        discovery(fd);
    if (mode == BUFFERS || mode == ALL)
        buffers(fd);
    if (mode == BINDINGS)
        bindings(fd);
    if (mode == ALL || mode == SWITCH)
        render(fd, mode == SWITCH);
    if (close(fd) < 0)
        system_fail("close render node");
    puts("render-check PASS");
    return 0;
}
