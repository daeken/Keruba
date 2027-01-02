// SPDX-License-Identifier: MIT
// CUDA 10.2 Driver API declarations for Linux LP64.
// https://docs.nvidia.com/cuda/archive/10.2/cuda-driver-api/index.html
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <inttypes.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#ifdef TIDE_WAYLAND
#include "window.h"
#include "controls.h"
#ifdef TIDE_DMABUF
#include <sys/ioctl.h>
#include <linux/nvmap.h>
#endif
#define OUTPUT_USAGE "[--output PATH | --wayland [--desktop | --interactive]]"
#else
#define OUTPUT_USAGE "[--output PATH]"
#endif

#if __BYTE_ORDER__ != __ORDER_LITTLE_ENDIAN__
#error The tide stream requires little-endian packed RGBA
#endif

typedef unsigned int CUresult;
typedef int CUdevice;
typedef unsigned long long CUdeviceptr;
typedef struct CUctx_st *CUcontext;
typedef struct CUmod_st *CUmodule;
typedef struct CUfunc_st *CUfunction;
typedef struct CUstream_st *CUstream;

_Static_assert(sizeof(void *) == 8 && sizeof(size_t) == 8 && sizeof(CUdeviceptr) == 8,
               "CUDA Driver API requires LP64");

enum {
    WIDTH = 960, HEIGHT = 540, PIXELS = WIDTH * HEIGHT,
    BLOCK_X = 16, BLOCK_Y = 8, PERIOD = 120,
    PREFIX_WORDS = 4, GUARD_WORDS = 2,
    GPU_WORDS = PREFIX_WORDS + PIXELS + GUARD_WORDS,
    MAP_BYTES = (GPU_WORDS * 4 + 4095) & ~4095,
    CTX_MAP_HOST = 8, HOSTREGISTER_DEVICEMAP = 2,
    ATTR_INTEGRATED = 18, ATTR_COMPUTE_MAJOR = 75, ATTR_COMPUTE_MINOR = 76,
};

#define DRIVER_API(X) \
    X(cuGetErrorName, (CUresult, const char **)) \
    X(cuGetErrorString, (CUresult, const char **)) \
    X(cuInit, (unsigned int)) \
    X(cuDriverGetVersion, (int *)) \
    X(cuDeviceGetCount, (int *)) \
    X(cuDeviceGet, (CUdevice *, int)) \
    X(cuDeviceGetName, (char *, int, CUdevice)) \
    X(cuDeviceGetAttribute, (int *, unsigned int, CUdevice)) \
    X(cuCtxCreate_v2, (CUcontext *, unsigned int, CUdevice)) \
    X(cuCtxDestroy_v2, (CUcontext)) \
    X(cuCtxSynchronize, (void)) \
    X(cuModuleLoadData, (CUmodule *, const void *)) \
    X(cuModuleGetFunction, (CUfunction *, CUmodule, const char *)) \
    X(cuModuleUnload, (CUmodule)) \
    X(cuMemAlloc_v2, (CUdeviceptr *, size_t)) \
    X(cuMemFree_v2, (CUdeviceptr)) \
    X(cuMemcpyHtoD_v2, (CUdeviceptr, const void *, size_t)) \
    X(cuMemcpyDtoH_v2, (void *, CUdeviceptr, size_t)) \
    X(cuLaunchKernel, (CUfunction, unsigned int, unsigned int, unsigned int, \
                      unsigned int, unsigned int, unsigned int, unsigned int, \
                      CUstream, void **, void **))

#define MAPPED_API(X) \
    X(cuMemHostRegister_v2, (void *, size_t, unsigned int)) \
    X(cuMemHostGetDevicePointer_v2, (CUdeviceptr *, void *, unsigned int)) \
    X(cuMemHostUnregister, (void *))

static struct {
#define DECLARE(name, args) CUresult (*name) args;
    DRIVER_API(DECLARE)
    MAPPED_API(DECLARE)
#undef DECLARE
} cuda;

static bool load_api(void *library, bool mapped)
{
    // POSIX dlsym supplies function addresses. Copy the LP64 representation.
#define LOAD(name, args) do {                                                    \
    _Static_assert(sizeof(cuda.name) == sizeof(void *), "dlsym pointer size");   \
    dlerror();                                                                   \
    void *symbol = dlsym(library, #name);                                         \
    const char *error = dlerror();                                               \
    if (error || !symbol) {                                                      \
        fprintf(stderr, "missing CUDA symbol %s (%s)\n", #name,                  \
                error ? error : "null address");                                 \
        return false;                                                            \
    }                                                                            \
    memcpy(&cuda.name, &symbol, sizeof(symbol));                                 \
} while (0);
    DRIVER_API(LOAD)
    if (mapped) {
        MAPPED_API(LOAD)
    }
#undef LOAD
    return true;
}

static bool cuda_ok(const char *operation, CUresult result)
{
    if (result == 0)
        return true;
    const char *name = NULL, *description = NULL;
    cuda.cuGetErrorName(result, &name);
    cuda.cuGetErrorString(result, &description);
    fprintf(stderr, "%s failed (%u %s) %s\n", operation, result,
            name ? name : "unknown CUDA error", description ? description : "");
    return false;
}

#define CUDA(call) do { if (!cuda_ok(#call, cuda.call)) goto done; } while (0)

static bool discover(CUdevice *selected)
{
    int version, count;
    CUDA(cuInit(0));
    CUDA(cuDriverGetVersion(&version));
    CUDA(cuDeviceGetCount(&count));
    for (int index = 0; index < count; ++index) {
        CUdevice device;
        int major, minor, integrated;
        CUDA(cuDeviceGet(&device, index));
        CUDA(cuDeviceGetAttribute(&major, ATTR_COMPUTE_MAJOR, device));
        CUDA(cuDeviceGetAttribute(&minor, ATTR_COMPUTE_MINOR, device));
        CUDA(cuDeviceGetAttribute(&integrated, ATTR_INTEGRATED, device));
        if (major == 7 && minor == 2 && integrated == 1) {
            char name[128] = {0};
            CUDA(cuDeviceGetName(name, (int)sizeof(name) - 1, device));
            fprintf(stderr, "CUDA driver_api=%d device=%d name=\"%s\" target=sm_72 integrated=1\n",
                    version, index, name);
            *selected = device;
            return true;
        }
    }
    fputs("no CUDA device reported integrated Xavier compute capability 7.2\n", stderr);
done:
    return false;
}

struct options {
    const char *library, *ptx, *output;
    uint64_t frames, start;
    bool verify_loop, wayland, mapped, dmabuf, desktop, interactive;
};

static void usage(void)
{
    fputs("usage: tide --library PATH --ptx PATH --frames N [--start N] " OUTPUT_USAGE
#ifdef TIDE_DMABUF
          " [--mapped | --dmabuf]"
#else
          " [--mapped]"
#endif
          " [--verify-loop]\n", stderr);
}

static bool parse_uint(const char *value, uint64_t *number)
{
    if (!*value || value[strspn(value, "0123456789")] != '\0')
        return false;
    errno = 0;
    uintmax_t result = strtoumax(value, NULL, 10);
    if (errno || result > UINT64_MAX)
        return false;
    *number = (uint64_t)result;
    return true;
}

static bool parse_options(int argc, char **argv, struct options *opts)
{
    bool have_start = false;
    for (int i = 1; i < argc; ++i) {
        const char *flag = argv[i];
#ifdef TIDE_WAYLAND
        if (!strcmp(flag, "--wayland") && !opts->wayland) {
            opts->wayland = true;
            continue;
        }
        if (!strcmp(flag, "--interactive") && !opts->interactive) {
            opts->interactive = true;
            continue;
        }
        if (!strcmp(flag, "--desktop") && !opts->desktop) {
            opts->desktop = true;
            continue;
        }
#endif
#ifdef TIDE_DMABUF
        if (!strcmp(flag, "--dmabuf") && !opts->mapped) {
            opts->dmabuf = opts->mapped = true;
            continue;
        }
#endif
        if (!strcmp(flag, "--mapped") && !opts->mapped) {
            opts->mapped = true;
            continue;
        }
        if (!strcmp(flag, "--verify-loop") && !opts->verify_loop) {
            opts->verify_loop = true;
            continue;
        }
        if (i + 1 >= argc || !argv[i + 1][0] || !strncmp(argv[i + 1], "--", 2)) {
            fprintf(stderr, "missing or invalid value for %s\n", flag);
            return false;
        }
        const char *value = argv[++i];
        if (!strcmp(flag, "--library") && !opts->library)
            opts->library = value;
        else if (!strcmp(flag, "--ptx") && !opts->ptx)
            opts->ptx = value;
        else if (!strcmp(flag, "--output") && !opts->output)
            opts->output = value;
        else if (!strcmp(flag, "--frames") && !opts->frames && parse_uint(value, &opts->frames) && opts->frames)
            continue;
        else if (!strcmp(flag, "--start") && !have_start && parse_uint(value, &opts->start))
            have_start = true;
        else {
            fprintf(stderr, "unknown, duplicate or invalid option %s\n", flag);
            return false;
        }
    }
    if (!opts->library || !opts->ptx || !opts->frames) {
        fputs("--library, --ptx and a positive --frames are required\n", stderr);
        return false;
    }
    if (opts->interactive && (!opts->wayland || !opts->mapped || opts->desktop || opts->verify_loop)) {
        fputs("--interactive needs --wayland with direct buffers and excludes --desktop and --verify-loop\n", stderr);
        return false;
    }
    if (opts->desktop && !opts->wayland) {
        fputs("--desktop requires --wayland\n", stderr);
        return false;
    }
    if (opts->dmabuf && !opts->wayland) {
        fputs("--dmabuf requires --wayland\n", stderr);
        return false;
    }
    if (opts->wayland && (opts->output || opts->frames > UINT32_MAX)) {
        fputs("--wayland takes at most 4294967295 frames and excludes --output\n", stderr);
        return false;
    }
    if (opts->verify_loop && opts->frames <= PERIOD) {
        fprintf(stderr, "--verify-loop requires at least %d frames\n", PERIOD + 1);
        return false;
    }
    if (opts->output && (!strcmp(opts->output, opts->ptx) || !strcmp(opts->output, opts->library))) {
        fputs("output path must differ from the PTX and CUDA library paths\n", stderr);
        return false;
    }
    return true;
}

static char *read_ptx(const char *path)
{
    FILE *file = fopen(path, "rb");
    if (!file) {
        fprintf(stderr, "cannot open PTX %s (%s)\n", path, strerror(errno));
        return NULL;
    }
    char *ptx = NULL;
    long size;
    if (fseek(file, 0, SEEK_END) || (size = ftell(file)) <= 0 || fseek(file, 0, SEEK_SET)) {
        fprintf(stderr, "cannot determine nonempty PTX size for %s\n", path);
    } else if (!(ptx = malloc((size_t)size + 1))) {
        perror("allocate PTX buffer");
    } else if (fread(ptx, 1, (size_t)size, file) != (size_t)size || memchr(ptx, '\0', (size_t)size)) {
        fprintf(stderr, "incomplete or non-text PTX input %s\n", path);
        free(ptx);
        ptx = NULL;
    } else {
        ptx[size] = '\0';
    }
    if (fclose(file) != 0) {
        perror("close PTX input");
        free(ptx);
        ptx = NULL;
    }
    return ptx;
}

static const uint64_t fnv_offset = UINT64_C(14695981039346656037);
static const uint64_t fnv_prime = UINT64_C(1099511628211);
static const uint32_t head[PREFIX_WORDS] = {0x99ec310a, 0x5f241b7c, 0xa6f402d1, 0x979d5cbe};
static const uint32_t tail[GUARD_WORDS] = {0x23b10de7, 0x359cc92e};
static const size_t frame_bytes = (size_t)PIXELS * sizeof(uint32_t);

struct history {
    uint32_t *pixels;
    uint64_t hash[PERIOD];
    bool seen[PERIOD];
};

static bool check_phase(struct history *history, const uint32_t *pixels, unsigned int phase, uint64_t hash)
{
    uint32_t *first = history->pixels + (size_t)phase * PIXELS;
    if (history->seen[phase]) {
        if (history->hash[phase] == hash && memcmp(first, pixels, frame_bytes) == 0)
            return true;
        fprintf(stderr, "phase %u differs from its first frame\n", phase);
        return false;
    }
    for (unsigned int i = 0; i < PERIOD; ++i) {
        if (history->seen[i] && history->hash[i] == hash &&
            memcmp(history->pixels + (size_t)i * PIXELS, pixels, frame_bytes) == 0) {
            fprintf(stderr, "phases %u and %u produced identical frames\n", i, phase);
            return false;
        }
    }
    memcpy(first, pixels, frame_bytes);
    history->hash[phase] = hash;
    history->seen[phase] = true;
    return true;
}

static bool inspect_frame(const uint32_t *pixels, uint64_t frame, uint64_t *hash, uint64_t *stream_hash)
{
    bool varied = false;
    uint64_t value = fnv_offset;
    for (size_t i = 0; i < PIXELS; ++i) {
        const uint32_t pixel = pixels[i];
        if ((pixel >> 24) != 0xff) {
            fprintf(stderr, "frame %" PRIu64 " pixel %zu has alpha %#x, expected 0xff\n",
                    frame, i, (unsigned int)(pixel >> 24));
            return false;
        }
        varied |= pixel != pixels[0];
        for (unsigned int shift = 0; shift < 32; shift += 8) {
            uint64_t byte = (pixel >> shift) & 0xffu;
            value = (value ^ byte) * fnv_prime;
            *stream_hash = (*stream_hash ^ byte) * fnv_prime;
        }
    }
    if (!varied) {
        fprintf(stderr, "frame %" PRIu64 " is a single color\n", frame);
        return false;
    }
    *hash = value;
    return true;
}

// Direct CUDA launches into shared pages. Registration holds a given
// mapping until teardown. Reacquisition still requires wl_buffer.release.
struct registration {
    void *base;
    size_t bytes, offset;
    CUdeviceptr device;
};

#ifdef TIDE_DMABUF
// Request an ordinary cacheable dma-buf for just the pixel plane. The
// leading page belongs to the CUDA registration and is never exported.
// The compositor receives its own reference via SCM_RIGHTS.
static int export_frame(void *context, unsigned slot, void *pixels, size_t bytes)
{
    (void)context;
    if (slot >= 2 || (uintptr_t)pixels % 4096 || !pixels || bytes != MAP_BYTES) {
        errno = EINVAL;
        return -1;
    }
    int control = open("/dev/nvmap", O_RDWR | O_CLOEXEC);
    if (control < 0)
        return -1;
    struct nvmap_create_handle_from_va request = {
        .va = (uintptr_t)pixels, .size = (uint32_t)bytes, .flags = 3, .size64 = 0,
    };
    int rc = ioctl(control, NVMAP_IOC_FROM_VA, &request);
    int saved = errno;
    close(control);
    if (rc < 0) {
        errno = saved;
        return -1;
    }
    fprintf(stderr, "nvmap_export slot=%u plane_bytes=%zu offset=0\n", slot, bytes);
    return (int)request.handle;
}
#endif

static bool register_frame(struct registration *buffers, unsigned slot, void *base, size_t bytes,
                           size_t offset, CUdeviceptr *target)
{
    if (slot >= 2 || !base || (uintptr_t)base % 4096 ||
        !((offset == sizeof(head) && bytes == MAP_BYTES) ||
          (offset == 4096 && bytes == MAP_BYTES + 4096)))
        return false;
    struct registration *r = &buffers[slot];
    if (!r->base) {
        if (!cuda_ok("cuMemHostRegister", cuda.cuMemHostRegister_v2(base, bytes, HOSTREGISTER_DEVICEMAP)))
            return false;
        r->base = base;
        r->bytes = bytes;
        r->offset = offset;
        if (!cuda_ok("cuMemHostGetDevicePointer", cuda.cuMemHostGetDevicePointer_v2(&r->device, base, 0)))
            return false;
        fprintf(stderr, "mapped_slot=%u bytes=%zu guard_offset=%zu\n", slot, bytes, offset);
    }
    if (r->base != base || r->bytes != bytes || r->offset != offset ||
        !r->device || r->device > UINT64_MAX - bytes)
        return false;
    *target = r->device + offset;
    return *target % 16 == 0;
}

static bool unregister_frame(void *context, unsigned slot, void *base, size_t bytes)
{
    struct registration *buffers = context;
    if (slot >= 2)
        return false;
    struct registration *r = &buffers[slot];
    if (!r->base)
        return true;
    if (r->base != base || r->bytes != bytes ||
        !cuda_ok("cuMemHostUnregister", cuda.cuMemHostUnregister(base)))
        return false;
    *r = (struct registration){0};
    return true;
}

static void *mapped_file(void)
{
#ifdef __linux__
    int fd = memfd_create("tide", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (fd < 0)
        return MAP_FAILED;
    void *base = MAP_FAILED;
    if (!ftruncate(fd, MAP_BYTES) && fcntl(fd, F_ADD_SEALS,
            F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) == 0)
        base = mmap(NULL, MAP_BYTES, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    int saved = errno;
    close(fd);
    errno = saved;
    return base;
#else
    errno = ENOSYS;
    return MAP_FAILED;
#endif
}

#ifdef TIDE_WAYLAND
/* Keep a single reference while paused. After orbiting or zooming, reset
 * should reproduce the whole RGBA image, including the water reflection. */
struct paused_view {
    uint32_t *reference;
    uint32_t phase, matches;
    bool valid, moved;
};

static bool compare_view(struct paused_view *p, const struct tide_controls *c,
                         const uint32_t *pixels, unsigned phase)
{
    if (!c->paused || (p->valid && p->phase != phase))
        p->valid = p->moved = false;
    if (!c->paused || c->dragging)
        return true;
    if (c->yaw || c->pitch || c->zoom != 100) {
        if (p->valid && memcmp(p->reference, pixels, frame_bytes))
            p->moved = true;
    } else if (!p->valid) {
        if (!p->reference && !(p->reference = malloc(frame_bytes))) {
            perror("allocate paused view");
            return false;
        }
        memcpy(p->reference, pixels, frame_bytes);
        p->phase = phase;
        p->valid = true;
    } else if (p->moved) {
        if (memcmp(p->reference, pixels, frame_bytes)) {
            fputs("reset did not restore the paused CUDA frame\n", stderr);
            return false;
        }
        ++p->matches;
        p->moved = false;
        fprintf(stderr, "view_reset phase=%u bytes=%zu match=yes\n", phase, frame_bytes);
    }
    return true;
}
#endif

struct result {
    bool window_closed;
    uint64_t frames;
    uint64_t hash;
    double elapsed;
};

static bool render(CUdevice device, const char *ptx, const struct options *opts, struct result *result)
{
    CUcontext context = NULL;
    CUmodule module = NULL;
    CUfunction kernel = NULL;
    CUdeviceptr memory = 0;
    FILE *output = NULL;
#ifdef TIDE_WAYLAND
    bool window = false;
    struct tide_controls controls = {.zoom = 100};
    struct paused_view paused = {0};
    uint32_t drawn = 0;
    int state = 0;
#endif
    struct registration registrations[2] = {0};
    void *file_mapping = MAP_FAILED;
    uint32_t *allocated = opts->mapped ? NULL : malloc((size_t)GPU_WORDS * sizeof(*allocated));
    CUdeviceptr target = 0;
    struct history history = {0};
    struct timespec begin, end;
    bool ok = false;
    if ((!opts->mapped && !allocated) || (opts->verify_loop && !(history.pixels = malloc(PERIOD * frame_bytes)))) {
        perror("allocate frame buffers");
        goto done;
    }
    CUDA(cuCtxCreate_v2(&context, opts->mapped ? CTX_MAP_HOST : 0, device));
    CUDA(cuModuleLoadData(&module, ptx));
    CUDA(cuModuleGetFunction(&kernel, module, opts->interactive ? "tide_interactive" : "tide"));
    if (!opts->mapped) {
        CUDA(cuMemAlloc_v2(&memory, (size_t)GPU_WORDS * sizeof(*allocated)));
        target = memory + sizeof(head);
        if (target % 16) {
            fputs("CUDA frame address is not 16-byte aligned\n", stderr);
            goto done;
        }
    } else if (!opts->wayland) {
        file_mapping = mapped_file();
        if (file_mapping == MAP_FAILED) {
            perror("map shared frame");
            goto done;
        }
        if (!register_frame(registrations, 0, file_mapping, MAP_BYTES, sizeof(head), &target))
            goto done;
    }
#ifdef TIDE_WAYLAND
    if (opts->wayland) {
        _Static_assert((int)WIDTH == (int)RGBA_WIDTH && (int)HEIGHT == (int)RGBA_HEIGHT,
                       "Tide and Wayland frame sizes differ");
        _Static_assert(WINDOW_DIRECT_GUARD == sizeof(head), "direct buffer prefix");
        const char *title = "Keruba • CUDA on Wayland", *id = "org.keruba.Tide";
        int status;
        if (opts->interactive && !window_enable_input(tide_input, &controls, true))
            goto done;
        if (opts->desktop && !window_enable_desktop())
            goto done;
#ifdef TIDE_DMABUF
        if (opts->dmabuf)
            status = window_open_dmabuf(title, id, unregister_frame, registrations, export_frame);
        else
#endif
        if (opts->mapped)
            status = window_open_direct(title, id, unregister_frame, registrations);
        else
            status = window_open(title, id);
        if (status)
            goto done;
        window = true;
    } else
#endif
    {
        output = opts->output ? fopen(opts->output, "wb") : stdout;
        if (!output) {
            perror("open RGBA output");
            goto done;
        }
    }
    if (clock_gettime(CLOCK_MONOTONIC, &begin) != 0) {
        perror("read start time");
        goto done;
    }

    unsigned int phase = (unsigned int)(opts->start % PERIOD);
    uint64_t stream_hash = fnv_offset;
    void *args[] = {&target, &phase,
#ifdef TIDE_WAYLAND
                    &controls.yaw, &controls.pitch, &controls.zoom, &state,
#endif
    };
    for (uint64_t i = 0; i < opts->frames; ++i) {
        const uint64_t frame = i + 1;
        uint64_t frame_hash;
        uint32_t *host = allocated;
        if (opts->mapped) {
            host = file_mapping;
        }
#ifdef TIDE_WAYLAND
        if (opts->interactive) {
            /* Hold the last image without acquiring a buffer or launching
             * another kernel. Event dispatch can also change the view while
             * acquiring or presenting a frame. */
            while (i && !tide_running(&controls) && !controls.quit && drawn == controls.revision) {
                if (window_wait_input(1000) < 0) {
                    result->window_closed = window_close_requested();
                    if (!result->window_closed) perror("wait for Tide input");
                    goto done;
                }
            }
            if (controls.quit) break;
        }
        struct window_draw_buffer draw = {0};
        if (window && opts->mapped) {
            if (!window_acquire_direct(&draw)) {
                result->window_closed = window_close_requested();
                goto done;
            }
            if (draw.width != WIDTH || draw.height != HEIGHT ||
                draw.stride != WIDTH * 4 ||
                draw.pixel_offset != (opts->dmabuf ? 4096 : sizeof(head)) ||
                !register_frame(registrations, draw.slot, draw.base, draw.bytes, draw.pixel_offset, &target))
                goto done;
            host = (uint32_t *)((uint8_t *)draw.base + draw.pixel_offset - sizeof(head));
        }
        if (opts->interactive) {
            state = controls.dragging ? 2 : controls.paused ? 1 : 0;
            if (i && tide_running(&controls)) phase = (phase + 1) % PERIOD;
        }
#endif
        uint32_t *pixels = host + PREFIX_WORDS;
        // Clear alpha so every output pixel must be written by this launch.
        memset(pixels, 0, frame_bytes);
        memcpy(host, head, sizeof(head));
        memcpy(pixels + PIXELS, tail, sizeof(tail));
        if (!opts->mapped)
            CUDA(cuMemcpyHtoD_v2(memory, host, (size_t)GPU_WORDS * sizeof(*host)));
        CUDA(cuLaunchKernel(kernel, (WIDTH + BLOCK_X - 1) / BLOCK_X, (HEIGHT + BLOCK_Y - 1) / BLOCK_Y, 1,
                            BLOCK_X, BLOCK_Y, 1, 0, NULL, args, NULL));
        CUDA(cuCtxSynchronize());
        if (!opts->mapped)
            CUDA(cuMemcpyDtoH_v2(host, memory, (size_t)GPU_WORDS * sizeof(*host)));
        if (memcmp(host, head, sizeof(head)) || memcmp(pixels + PIXELS, tail, sizeof(tail))) {
            fprintf(stderr, "frame %" PRIu64 " phase %u overwrote a CUDA guard\n", frame, phase);
            goto done;
        }
        if (!inspect_frame(pixels, frame, &frame_hash, &stream_hash) ||
            (history.pixels && !check_phase(&history, pixels, phase, frame_hash)))
            goto done;
#ifdef TIDE_WAYLAND
        if (opts->interactive && (!i || drawn != controls.revision)) {
            drawn = controls.revision;
            if (!compare_view(&paused, &controls, pixels, phase))
                goto done;
            fprintf(stderr, "view frame=%" PRIu64 " phase=%u yaw=%d pitch=%d zoom=%d state=%s "
                            "fnv1a64=%016" PRIx64 "\n", frame, phase, controls.yaw,
                    controls.pitch, controls.zoom, state == 2 ? "drag" : state ? "paused" : "playing",
                    frame_hash);
        }
        if (window) {
            bool sent = opts->mapped
                ? window_present_direct(&draw, (uint32_t)i)
                : window_present((const uint8_t *)pixels, WIDTH, HEIGHT, WIDTH * 4, (uint32_t)i);
            if (!sent) {
                result->window_closed = window_close_requested();
                goto done;
            }
        }
#endif
        if (output && fwrite(pixels, 1, frame_bytes, output) != frame_bytes) {
            perror("write RGBA frame");
            goto done;
        }
        if (frame == 1 || frame % 30 == 0 || frame == opts->frames)
            fprintf(stderr, "frame=%" PRIu64 " phase=%u fnv1a64=%016" PRIx64 " guards=pass alpha=pass\n",
                    frame, phase, frame_hash);
        result->frames = frame;
        if (!opts->interactive) phase = (phase + 1) % PERIOD;
    }
    if (output && fflush(output) != 0) {
        perror("flush RGBA output");
        goto done;
    }
    if (clock_gettime(CLOCK_MONOTONIC, &end) != 0) {
        perror("read end time");
        goto done;
    }
    result->hash = stream_hash;
    result->elapsed = (double)end.tv_sec - (double)begin.tv_sec +
                      ((double)end.tv_nsec - (double)begin.tv_nsec) / 1e9;
    ok = true;
done:
#ifdef TIDE_WAYLAND
    free(paused.reference);
    if (window && opts->interactive)
        fprintf(stderr, "controls drags=%u scrolls=%u toggles=%u resets=%u nudges=%u "
                        "restored=%u exit=%s\n",
                controls.drags, controls.scrolls, controls.toggles, controls.resets, controls.nudges,
                paused.matches, controls.quit ? "escape" : result->window_closed ? "close" :
                                ok ? "limit" : "error");
    if (window) {
        int status = window_finish(ok || result->window_closed ? 0 : 1, 0);
        ok = status == 0;
    }
#endif
    if (file_mapping != MAP_FAILED &&
        (!unregister_frame(registrations, 0, file_mapping, MAP_BYTES) ||
         munmap(file_mapping, MAP_BYTES) != 0))
        ok = false;
    if (output && fclose(output) != 0) {
        perror("close RGBA output");
        ok = false;
    }
    if (memory && !cuda_ok("cuMemFree_v2", cuda.cuMemFree_v2(memory)))
        ok = false;
    if (module && !cuda_ok("cuModuleUnload", cuda.cuModuleUnload(module)))
        ok = false;
    if (context && !cuda_ok("cuCtxDestroy_v2", cuda.cuCtxDestroy_v2(context)))
        ok = false;
    free(history.pixels);
    free(allocated);
    return ok;
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        usage();
        return 0;
    }
    struct options opts = {0};
    if (!parse_options(argc, argv, &opts)) {
        usage();
        return 2;
    }
    if (signal(SIGPIPE, SIG_IGN) == SIG_ERR) {
        perror("configure output pipe handling");
        return 1;
    }
    char *ptx = read_ptx(opts.ptx);
    if (!ptx)
        return 1;
    void *library = dlopen(opts.library, RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        fprintf(stderr, "cannot load CUDA driver %s (%s)\n", opts.library, dlerror());
        free(ptx);
        return 1;
    }
    CUdevice device;
    struct result result = {0};
    bool ok = load_api(library, opts.mapped) && discover(&device) && render(device, ptx, &opts, &result);
    if (dlclose(library) != 0) {
        fprintf(stderr, "cannot close CUDA driver (%s)\n", dlerror());
        ok = false;
    }
    free(ptx);
    if (!ok)
        return 1;
    if (result.window_closed) {
        fputs("Tide desktop window closed before the requested frame count\n", stderr);
        return 0;
    }
    if (opts.verify_loop)
        fprintf(stderr, "loop=pass unique_phases=%d repeated_frames=%" PRIu64 " comparison=bytes\n",
                PERIOD, opts.frames - PERIOD);
    fprintf(stderr, "PASS tide frames=%" PRIu64 " rgba=%dx%d elapsed_s=%.3f stream_fnv1a64=%016" PRIx64
                    " guards=pass alpha=pass\n", result.frames, WIDTH, HEIGHT, result.elapsed, result.hash);
    return 0;
}
