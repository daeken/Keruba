// SPDX-License-Identifier: MIT
#include <cuda_runtime.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace {
enum { Tile = 16, M = 37, K = 29, N = 43, Lda = 32, Ldb = 48, Ldc = 47, Guard = 7 };
enum { A = Guard, B = A + M * Lda + Guard, Bias = B + K * Ldb + Guard,
       Product = Bias + N + Guard, Result = Product + M * Ldc + Guard,
       Words = Result + M * Ldc + Guard };
constexpr size_t Bytes = Words * sizeof(int);
static_assert(sizeof(int) == 4, "32-bit CUDA integers");

__global__ void multiply(const int *a, const int *b, int *product)
{
    __shared__ int left[Tile][Tile], right[Tile][Tile];
    int x = threadIdx.x, y = threadIdx.y;
    int row = blockIdx.y * Tile + y, col = blockIdx.x * Tile + x;
    int sum = 0;
    for (int base = 0; base < K; base += Tile) {
        left[y][x] = row < M && base + x < K ? a[row * Lda + base + x] : 0;
        right[y][x] = base + y < K && col < N ? b[(base + y) * Ldb + col] : 0;
        __syncthreads();
        for (int i = 0; i < Tile; ++i)
            sum += left[y][i] * right[i][x];
        __syncthreads();
    }
    if (row < M && col < N)
        product[row * Ldc + col] = sum;
}

__global__ void add_bias(const int *product, const int *bias, int *result)
{
    int col = blockIdx.x * blockDim.x + threadIdx.x;
    int row = blockIdx.y * blockDim.y + threadIdx.y;
    if (row < M && col < N)
        result[row * Ldc + col] = product[row * Ldc + col] + bias[col];
}

bool checked(cudaError_t code, const char *operation)
{
    if (code == cudaSuccess)
        return true;
    std::fprintf(stderr, "FAIL %s returned %s (%s)\n", operation,
                 cudaGetErrorName(code), cudaGetErrorString(code));
    return false;
}
#define CUDA_OK(expr) checked((expr), #expr)

struct Resources {
    bool selected = false;
    int *host = nullptr, *device = nullptr;
    cudaStream_t compute = nullptr, finish = nullptr;
    cudaEvent_t multiplied = nullptr, completed = nullptr;
};

void initialize(int *v)
{
    for (int i = 0; i < Words; ++i)
        v[i] = 0x4a800000 + i;
    for (int r = 0; r < M; ++r)
        for (int t = 0; t < K; ++t)
            v[A + r * Lda + t] = (r * 7 + t * 3 + 2) % 13 - 6;
    for (int t = 0; t < K; ++t)
        for (int c = 0; c < N; ++c)
            v[B + t * Ldb + c] = (t * 5 + c * 11 + 1) % 17 - 8;
    for (int c = 0; c < N; ++c)
        v[Bias + c] = (c * 3 + 4) % 19 - 9;
}

bool validate(const int *got)
{
    int expected[Words];
    initialize(expected);
    long long weighted = 0;
    for (int r = 0; r < M; ++r) {
        for (int c = 0; c < N; ++c) {
            int sum = 0;
            for (int t = 0; t < K; ++t)
                sum += expected[A + r * Lda + t] * expected[B + t * Ldb + c];
            int pos = r * Ldc + c;
            expected[Product + pos] = sum;
            expected[Result + pos] = sum + expected[Bias + c];
        }
    }
    for (int i = 0; i < Words; ++i) {
        if (got[i] != expected[i]) {
            std::fprintf(stderr, "FAIL word=%d got=%d expected=%d\n", i, got[i], expected[i]);
            return false;
        }
    }
    for (int r = 0; r < M; ++r)
        for (int c = 0; c < N; ++c)
            weighted += static_cast<long long>(r * N + c + 1) * got[Result + r * Ldc + c];
    std::printf("outputs=%d weighted_sum=%lld first=%d last=%d inputs_padding_guards=pass\n",
                M * N, weighted, got[Result], got[Result + (M - 1) * Ldc + N - 1]);
    return true;
}

bool execute(Resources &r, bool pageable)
{
    int count, runtime, driver;
    cudaDeviceProp prop{};
    if (!CUDA_OK(cudaGetDeviceCount(&count)))
        return false;
    if (count < 1) {
        std::fputs("FAIL no CUDA device\n", stderr);
        return false;
    }
    if (!CUDA_OK(cudaSetDevice(0)))
        return false;
    r.selected = true;
    if (!CUDA_OK(cudaGetDeviceProperties(&prop, 0)) || !CUDA_OK(cudaRuntimeGetVersion(&runtime)) ||
        !CUDA_OK(cudaDriverGetVersion(&driver)))
        return false;
    std::printf("device=0 name=%s sm=%d.%d runtime=%d driver=%d copies=%s\n", prop.name,
                prop.major, prop.minor, runtime, driver, pageable ? "pageable-sync" : "pinned-async");
    if (prop.major != 7 || prop.minor != 2) {
        std::fputs("FAIL expected compute capability 7.2 on device 0\n", stderr);
        return false;
    }
    if (pageable) {
        r.host = static_cast<int *>(std::malloc(2 * Bytes));
        if (!r.host) {
            std::fputs("FAIL pageable host allocation\n", stderr);
            return false;
        }
    } else if (!CUDA_OK(cudaMallocHost(reinterpret_cast<void **>(&r.host), 2 * Bytes))) {
        return false;
    }
    if (!CUDA_OK(cudaMalloc(reinterpret_cast<void **>(&r.device), Bytes)) ||
        !CUDA_OK(cudaStreamCreateWithFlags(&r.compute, cudaStreamNonBlocking)) ||
        !CUDA_OK(cudaStreamCreateWithFlags(&r.finish, cudaStreamNonBlocking)) ||
        !CUDA_OK(cudaEventCreateWithFlags(&r.multiplied, cudaEventDisableTiming)) ||
        !CUDA_OK(cudaEventCreateWithFlags(&r.completed, cudaEventDisableTiming)))
        return false;

    int *download = r.host + Words;
    std::memset(download, 0xcd, Bytes);
    initialize(r.host);
    if (pageable) {
        // A pageable H2D copy can return as soon as host staging is finished.
        if (!CUDA_OK(cudaMemcpy(r.device, r.host, Bytes, cudaMemcpyHostToDevice)) ||
            !CUDA_OK(cudaDeviceSynchronize()))
            return false;
    } else if (!CUDA_OK(cudaMemcpyAsync(r.device, r.host, Bytes, cudaMemcpyHostToDevice, r.compute))) {
        return false;
    }
    dim3 threads(Tile, Tile), grid((N + Tile - 1) / Tile, (M + Tile - 1) / Tile);
    multiply<<<grid, threads, 0, r.compute>>>(r.device + A, r.device + B, r.device + Product);
    if (!CUDA_OK(cudaGetLastError()) || !CUDA_OK(cudaEventRecord(r.multiplied, r.compute)) ||
        !CUDA_OK(cudaStreamWaitEvent(r.finish, r.multiplied, 0)))
        return false;
    add_bias<<<grid, threads, 0, r.finish>>>(r.device + Product, r.device + Bias, r.device + Result);
    if (!CUDA_OK(cudaGetLastError()))
        return false;
    if (!pageable && !CUDA_OK(cudaMemcpyAsync(download, r.device, Bytes, cudaMemcpyDeviceToHost, r.finish)))
        return false;
    if (!CUDA_OK(cudaEventRecord(r.completed, r.finish)) || !CUDA_OK(cudaEventSynchronize(r.completed)))
        return false;
    if (pageable && !CUDA_OK(cudaMemcpy(download, r.device, Bytes, cudaMemcpyDeviceToHost)))
        return false;
    return validate(download);
}

bool cleanup(Resources &r, bool pageable)
{
    bool ok = true;
    if (r.selected && !CUDA_OK(cudaDeviceSynchronize())) ok = false;
    if (r.completed && !CUDA_OK(cudaEventDestroy(r.completed))) ok = false;
    if (r.multiplied && !CUDA_OK(cudaEventDestroy(r.multiplied))) ok = false;
    if (r.finish && !CUDA_OK(cudaStreamDestroy(r.finish))) ok = false;
    if (r.compute && !CUDA_OK(cudaStreamDestroy(r.compute))) ok = false;
    if (r.device && !CUDA_OK(cudaFree(r.device))) ok = false;
    if (pageable) std::free(r.host);
    else if (r.host && !CUDA_OK(cudaFreeHost(r.host))) ok = false;
    if (r.selected && !CUDA_OK(cudaDeviceReset())) ok = false;
    return ok;
}
} // namespace

int main(int argc, char **argv)
{
    bool pageable = argc == 2 && std::strcmp(argv[1], "--pageable") == 0;
    if (argc != 1 && !pageable) {
        std::fputs("Usage tiled [--pageable]\n", stderr);
        return 2;
    }
    Resources resources;
    bool passed = execute(resources, pageable);
    if (!cleanup(resources, pageable) || !passed)
        return 1;
    std::puts("PASS tiled product=37x43 inner=29 tile=16x16 streams=2 device_reset=pass");
    return 0;
}
