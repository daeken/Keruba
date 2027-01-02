// SPDX-License-Identifier: MIT
#include <cublas_v2.h>
#include <cuda_runtime_api.h>
#include <cstddef>
#include <cstdio>
#include <cstring>

namespace {
// Column-major storage. The stored A is K × M and cublas sees its transpose.
enum { M = 17, N = 13, K = 11, Lda = 16, Ldb = 24, Ldc = 32, Guard = 8, Batches = 3 };
enum { A = Guard, B = A + Lda * M + Guard, C = B + Ldb * N + Guard,
       Stride = C + Ldc * N + Guard, Words = Stride * Batches };
constexpr int Alpha = -2;
constexpr int Beta = 3;
static_assert(sizeof(float) == 4, "CUDA single-precision elements");
static_assert(Guard % 4 == 0 && A % 4 == 0 && B % 4 == 0 && C % 4 == 0 && Stride % 4 == 0,
              "each matrix starts on a 16-byte boundary");

bool checked(cudaError_t code, const char *operation)
{
    if (code == cudaSuccess)
        return true;
    std::fprintf(stderr, "FAIL %s returned %s (%s)\n", operation,
                 cudaGetErrorName(code), cudaGetErrorString(code));
    return false;
}

bool checked(cublasStatus_t code, const char *operation)
{
    if (code == CUBLAS_STATUS_SUCCESS)
        return true;
    std::fprintf(stderr, "FAIL %s returned cuBLAS status %d\n", operation, static_cast<int>(code));
    return false;
}

#define OK(expr) checked((expr), #expr)

struct Resources {
    bool selected = false;
    float *host = nullptr;
    float *device = nullptr;
    cudaStream_t stream = nullptr;
    cublasHandle_t handle = nullptr;
};

struct Result {
    long long weighted_sum = 0;
    int first = 0;
    int last = 0;
};

int left(int batch, int row, int inner)
{
    return (batch * 3 + row * 7 + inner * 3 + 2) % 13 - 6;
}

int right(int batch, int inner, int col)
{
    return (batch * 5 + inner * 5 + col * 11 + 1) % 17 - 8;
}

int initial(int batch, int row, int col)
{
    return (batch * 7 + row * 3 + col * 5 + 4) % 11 - 5;
}

void initialize(float *input, int batches)
{
    for (int i = 0; i < batches * Stride; ++i)
        input[i] = static_cast<float>(0x400000 + i);
    for (int batch = 0; batch < batches; ++batch) {
        float *base = input + batch * Stride;
        for (int row = 0; row < M; ++row)
            for (int inner = 0; inner < K; ++inner)
                base[A + inner + row * Lda] = static_cast<float>(left(batch, row, inner));
        for (int col = 0; col < N; ++col) {
            for (int inner = 0; inner < K; ++inner)
                base[B + inner + col * Ldb] = static_cast<float>(right(batch, inner, col));
            for (int row = 0; row < M; ++row)
                base[C + row + col * Ldc] = static_cast<float>(initial(batch, row, col));
        }
    }
}

bool validate(const float *upload, const float *download, int batches, Result &result)
{
    float input[Words];
    initialize(input, batches);
    if (std::memcmp(upload, input, static_cast<std::size_t>(batches * Stride) * sizeof(float)) != 0) {
        std::fputs("FAIL host upload buffer changed\n", stderr);
        return false;
    }
    int count = 0;
    for (int batch = 0; batch < batches; ++batch) {
        const float *before = input + batch * Stride;
        const float *after = download + batch * Stride;
        for (int i = 0; i < Stride; ++i) {
            const int col = i >= C ? (i - C) / Ldc : N;
            const int row = i >= C ? (i - C) % Ldc : M;
            if (col >= N || row >= M) {
                if (std::memcmp(before + i, after + i, sizeof(float)) != 0) {
                    std::fprintf(stderr, "FAIL batch=%d input, padding or guard word=%d changed\n", batch, i);
                    return false;
                }
                continue;
            }
            int sum = 0;
            for (int inner = 0; inner < K; ++inner)
                sum += left(batch, row, inner) * right(batch, inner, col);
            const int expected = Alpha * sum + Beta * initial(batch, row, col);
            if (after[i] != static_cast<float>(expected)) {
                std::fprintf(stderr, "FAIL batch=%d row=%d col=%d got=%g expected=%d\n",
                             batch, row, col, static_cast<double>(after[i]), expected);
                return false;
            }
            if (count == 0)
                result.first = expected;
            result.last = expected;
            result.weighted_sum += static_cast<long long>(++count) * expected;
        }
    }
    return count == batches * M * N;
}

bool execute(Resources &r, int batches, Result &result)
{
    int count, runtime, driver, blas;
    cudaDeviceProp prop{};
    if (!OK(cudaGetDeviceCount(&count)))
        return false;
    if (count < 1) {
        std::fputs("FAIL no CUDA device\n", stderr);
        return false;
    }
    if (!OK(cudaSetDevice(0)))
        return false;
    r.selected = true;
    if (!OK(cudaGetDeviceProperties(&prop, 0)) || !OK(cudaRuntimeGetVersion(&runtime)) ||
        !OK(cudaDriverGetVersion(&driver)))
        return false;
    if (prop.major != 7 || prop.minor != 2 || !prop.integrated) {
        std::fputs("FAIL expected Xavier integrated compute capability 7.2 on device 0\n", stderr);
        return false;
    }
    if (!OK(cudaStreamCreateWithFlags(&r.stream, cudaStreamNonBlocking)) || !OK(cublasCreate(&r.handle)) ||
        !OK(cublasSetStream(r.handle, r.stream)) || !OK(cublasSetPointerMode(r.handle, CUBLAS_POINTER_MODE_HOST)) ||
        !OK(cublasGetVersion(r.handle, &blas)))
        return false;
    std::printf("device=0 name=%s sm=%d.%d runtime=%d driver=%d cublas=%d batches=%d\n",
                prop.name, prop.major, prop.minor, runtime, driver, blas, batches);

    const int words = batches * Stride;
    const std::size_t bytes = static_cast<std::size_t>(words) * sizeof(float);
    if (!OK(cudaMallocHost(reinterpret_cast<void **>(&r.host), 2 * bytes)) ||
        !OK(cudaMalloc(reinterpret_cast<void **>(&r.device), bytes)))
        return false;
    float *download = r.host + words;
    initialize(r.host, batches);
    std::memset(download, 0xcd, bytes);
    if (!OK(cudaMemcpyAsync(r.device, r.host, bytes, cudaMemcpyHostToDevice, r.stream)))
        return false;

    const float alpha = Alpha, beta = Beta;
    const float *a = r.device + A;
    const float *b = r.device + B;
    float *c = r.device + C;
    if (batches == 1) {
        if (!OK(cublasSgemm(r.handle, CUBLAS_OP_T, CUBLAS_OP_N, M, N, K,
                            &alpha, a, Lda, b, Ldb, &beta, c, Ldc)))
            return false;
    } else if (!OK(cublasSgemmStridedBatched(r.handle, CUBLAS_OP_T, CUBLAS_OP_N, M, N, K,
                                            &alpha, a, Lda, Stride, b, Ldb, Stride,
                                            &beta, c, Ldc, Stride, batches))) {
        return false;
    }
    if (!OK(cudaMemcpyAsync(download, r.device, bytes, cudaMemcpyDeviceToHost, r.stream)) ||
        !OK(cudaStreamSynchronize(r.stream)))
        return false;
    return validate(r.host, download, batches, result);
}

bool cleanup(Resources &r)
{
    bool ok = true;
    if (r.selected && !OK(cudaDeviceSynchronize())) ok = false;
    if (r.handle && !OK(cublasDestroy(r.handle))) ok = false;
    if (r.stream && !OK(cudaStreamDestroy(r.stream))) ok = false;
    if (r.device && !OK(cudaFree(r.device))) ok = false;
    if (r.host && !OK(cudaFreeHost(r.host))) ok = false;
    if (r.selected && !OK(cudaDeviceReset())) ok = false;
    return ok;
}
} // namespace

int main(int argc, char **argv)
{
    const bool batch = argc == 2 && std::strcmp(argv[1], "--batch") == 0;
    if (argc != 1 && !batch) {
        std::fputs("usage: sgemm [--batch]\n", stderr);
        return 2;
    }
    const int batches = batch ? Batches : 1;
    Resources resources;
    Result result;
    const bool ok = execute(resources, batches, result);
    if (!cleanup(resources) || !ok)
        return 1;
    std::printf("outputs=%d weighted_sum=%lld first=%d last=%d inputs_padding_guards=pass\n",
                batches * M * N, result.weighted_sum, result.first, result.last);
    std::printf("PASS sgemm mode=%s product=%dx%d inner=%d batches=%d device_reset=pass\n",
                batch ? "strided-batched" : "single", M, N, K, batches);
    return 0;
}
