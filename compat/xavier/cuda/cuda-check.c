// SPDX-License-Identifier: MIT
// CUDA 10.2 Linux LP64 Driver API subset. No CUDA SDK or link-time driver needed.
// https://docs.nvidia.com/cuda/archive/10.2/cuda-driver-api/index.html
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <inttypes.h>
#include <stdio.h>
#include <string.h>
#include <dlfcn.h>

typedef unsigned int CUresult;
typedef int CUdevice;
typedef unsigned long long CUdeviceptr;
typedef struct CUctx_st *CUcontext;
typedef struct CUmod_st *CUmodule;
typedef struct CUfunc_st *CUfunction;
typedef struct CUstream_st *CUstream;

_Static_assert(sizeof(void *) == 8 && sizeof(size_t) == 8 && sizeof(CUdeviceptr) == 8,
               "the CUDA Driver API declarations require Linux LP64");

enum {
    CUDA_SUCCESS = 0,
    CU_DEVICE_ATTRIBUTE_INTEGRATED = 18,
    CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR = 75,
    CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR = 76,
    COUNT = 257,
    BLOCK = 128,
};

#define INFO_API(X) \
    X(cuGetErrorName, (CUresult, const char **)) \
    X(cuGetErrorString, (CUresult, const char **)) \
    X(cuInit, (unsigned int)) \
    X(cuDriverGetVersion, (int *)) \
    X(cuDeviceGetCount, (int *)) \
    X(cuDeviceGet, (CUdevice *, int)) \
    X(cuDeviceGetName, (char *, int, CUdevice)) \
    X(cuDeviceGetAttribute, (int *, unsigned int, CUdevice)) \
    X(cuDeviceTotalMem_v2, (size_t *, CUdevice))

#define EXEC_API(X) \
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

static struct {
#define DECLARE(name, parameters) CUresult (*name) parameters;
    INFO_API(DECLARE)
    EXEC_API(DECLARE)
#undef DECLARE
} cuda;

static bool load_api(void *library, bool execution)
{
    // POSIX dlsym may return a function address. On AArch64 Linux both
    // representations have the same size; copy without aliasing the pointer.
#define LOAD(name, parameters) do {                                                \
    _Static_assert(sizeof(cuda.name) == sizeof(void *), "dlsym pointer size");      \
    dlerror();                                                                     \
    void *symbol = dlsym(library, #name);                                           \
    const char *error = dlerror();                                                 \
    if (error || !symbol) {                                                        \
        fprintf(stderr, "%s missing in CUDA library%s%s\n", #name,                 \
                error ? ": " : "", error ? error : "");                            \
        return false;                                                              \
    }                                                                             \
    memcpy(&cuda.name, &symbol, sizeof(symbol));                                   \
} while (0);
    if (execution) {
        EXEC_API(LOAD)
    } else {
        INFO_API(LOAD)
    }
#undef LOAD
    return true;
}

static bool success(const char *operation, CUresult result)
{
    if (result == CUDA_SUCCESS)
        return true;
    const char *name = NULL, *description = NULL;
    cuda.cuGetErrorName(result, &name);
    cuda.cuGetErrorString(result, &description);
    fprintf(stderr, "%s failed (%u%s%s)%s%s\n", operation, result,
            name ? " " : "", name ? name : "", description ? ": " : "",
            description ? description : "");
    return false;
}

#define CUDA(call) do { if (!success(#call, cuda.call)) goto done; } while (0)

static bool discover(CUdevice *selected)
{
    int version, count;
    CUDA(cuInit(0));
    CUDA(cuDriverGetVersion(&version));
    CUDA(cuDeviceGetCount(&count));
    printf("driver_api=%d.%d raw=%d devices=%d\n", version / 1000, version % 1000 / 10,
           version, count);
    bool found = false;
    for (int index = 0; index < count; ++index) {
        CUdevice device;
        char name[256] = {0};
        int major, minor, integrated;
        size_t bytes;
        CUDA(cuDeviceGet(&device, index));
        CUDA(cuDeviceGetName(name, (int)sizeof(name) - 1, device));
        CUDA(cuDeviceGetAttribute(&major, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MAJOR, device));
        CUDA(cuDeviceGetAttribute(&minor, CU_DEVICE_ATTRIBUTE_COMPUTE_CAPABILITY_MINOR, device));
        CUDA(cuDeviceGetAttribute(&integrated, CU_DEVICE_ATTRIBUTE_INTEGRATED, device));
        CUDA(cuDeviceTotalMem_v2(&bytes, device));
        printf("device=%d name=\"%s\" compute=%d.%d integrated=%d memory_bytes=%zu\n",
               index, name, major, minor, integrated, bytes);
        if (!found && major == 7 && minor == 2 && integrated == 1) {
            *selected = device;
            found = true;
            printf("selected=%d target=sm_72\n", index);
        }
    }
    if (!found)
        fputs("No CUDA device reported integrated Xavier compute capability 7.2\n", stderr);
    return found;
done:
    return false;
}

// Original integer vector sum. CUDA 10.2 supports this PTX ISA and target.
// https://docs.nvidia.com/cuda/archive/10.2/pdf/ptx_isa_6.5.pdf
static const char ptx[] =
    ".version 6.1\n"
    ".target sm_72\n"
    ".address_size 64\n"
    ".visible .entry xavier_add(\n"
    "    .param .u64 left, .param .u64 right,\n"
    "    .param .u64 result, .param .u32 count\n"
    ") {\n"
    "    .reg .pred %outside;\n"
    "    .reg .b32 %r<7>;\n"
    "    .reg .b64 %rd<4>;\n"
    "    mov.u32 %r0, %ctaid.x;\n"
    "    mov.u32 %r1, %ntid.x;\n"
    "    mov.u32 %r2, %tid.x;\n"
    "    mad.lo.u32 %r3, %r0, %r1, %r2;\n"
    "    ld.param.u32 %r4, [count];\n"
    "    setp.ge.u32 %outside, %r3, %r4;\n"
    "    @%outside bra finished;\n"
    "    mul.wide.u32 %rd0, %r3, 4;\n"
    "    ld.param.u64 %rd1, [left];\n"
    "    ld.param.u64 %rd2, [right];\n"
    "    ld.param.u64 %rd3, [result];\n"
    "    add.u64 %rd1, %rd1, %rd0;\n"
    "    add.u64 %rd2, %rd2, %rd0;\n"
    "    add.u64 %rd3, %rd3, %rd0;\n"
    "    ld.global.u32 %r5, [%rd1];\n"
    "    ld.global.u32 %r6, [%rd2];\n"
    "    add.u32 %r5, %r5, %r6;\n"
    "    st.global.u32 [%rd3], %r5;\n"
    "finished:\n"
    "    ret;\n"
    "}\n";

static bool vector_add(CUdevice device)
{
    const uint32_t guard = UINT32_C(0xa6f402d1);
    uint32_t left[COUNT], right[COUNT], result[COUNT + 2];
    for (uint32_t i = 0; i < COUNT; ++i) {
        left[i] = UINT32_C(0x9e3779b9) * (i + 1);
        right[i] = UINT32_C(0xa536bc81) ^ (i * UINT32_C(19937));
    }
    for (size_t i = 0; i < COUNT + 2; ++i)
        result[i] = guard;

    CUcontext context = NULL;
    CUmodule module = NULL;
    CUfunction kernel = NULL;
    CUdeviceptr a = 0, b = 0, out = 0;
    bool ok = false;
    CUDA(cuCtxCreate_v2(&context, 0, device));
    CUDA(cuModuleLoadData(&module, ptx));
    CUDA(cuModuleGetFunction(&kernel, module, "xavier_add"));
    CUDA(cuMemAlloc_v2(&a, sizeof(left)));
    CUDA(cuMemAlloc_v2(&b, sizeof(right)));
    CUDA(cuMemAlloc_v2(&out, sizeof(result)));
    CUDA(cuMemcpyHtoD_v2(a, left, sizeof(left)));
    CUDA(cuMemcpyHtoD_v2(b, right, sizeof(right)));
    CUDA(cuMemcpyHtoD_v2(out, result, sizeof(result)));

    CUdeviceptr target = out + sizeof(uint32_t);
    uint32_t count = COUNT;
    void *args[] = {&a, &b, &target, &count};
    CUDA(cuLaunchKernel(kernel, (COUNT + BLOCK - 1) / BLOCK, 1, 1,
                        BLOCK, 1, 1, 0, NULL, args, NULL));
    CUDA(cuCtxSynchronize());
    CUDA(cuMemcpyDtoH_v2(result, out, sizeof(result)));

    if (result[0] != guard || result[COUNT + 1] != guard) {
        fputs("CUDA output buffer guard was overwritten\n", stderr);
        goto done;
    }
    for (size_t i = 0; i < COUNT; ++i) {
        uint32_t expected = left[i] + right[i];
        if (result[i + 1] != expected) {
            fprintf(stderr, "Mismatch at %zu, expected %08" PRIx32 ", read %08" PRIx32 "\n",
                    i, expected, result[i + 1]);
            goto done;
        }
    }
    ok = true;

done:
    if (out && !success("cuMemFree_v2 (result)", cuda.cuMemFree_v2(out)))
        ok = false;
    if (b && !success("cuMemFree_v2 (right)", cuda.cuMemFree_v2(b)))
        ok = false;
    if (a && !success("cuMemFree_v2 (left)", cuda.cuMemFree_v2(a)))
        ok = false;
    if (module && !success("cuModuleUnload", cuda.cuModuleUnload(module)))
        ok = false;
    if (context && !success("cuCtxDestroy_v2", cuda.cuCtxDestroy_v2(context)))
        ok = false;
    return ok;
}

static void usage(FILE *stream)
{
    fputs("usage: cuda-check [--info] [--library /path/to/libcuda.so.1]\n", stream);
}

int main(int argc, char **argv)
{
    const char *library = "libcuda.so.1";
    bool info_only = false;
    for (int i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--help")) {
            usage(stdout);
            return 0;
        }
        if (!strcmp(argv[i], "--info")) {
            info_only = true;
        } else if (!strcmp(argv[i], "--library") && i + 1 < argc && argv[i + 1][0] == '/') {
            library = argv[++i];
        } else {
            usage(stderr);
            return 2;
        }
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    void *handle = dlopen(library, RTLD_NOW | RTLD_LOCAL);
    if (!handle) {
        fprintf(stderr, "Unable to load CUDA driver %s: %s\n", library, dlerror());
        return 1;
    }
    printf("cuda_library=%s\n", library);
    CUdevice device;
    bool ok = load_api(handle, false) && discover(&device)
              && (info_only || (load_api(handle, true) && vector_add(device)));
    if (dlclose(handle)) {
        fprintf(stderr, "Unable to close CUDA driver: %s\n", dlerror());
        ok = false;
    }
    if (ok)
        puts(info_only ? "CUDA_DEVICE_INFO PASS"
                       : "CUDA_HARDWARE PASS vector_add=257 guard_words=2");
    return ok ? 0 : 1;
}
