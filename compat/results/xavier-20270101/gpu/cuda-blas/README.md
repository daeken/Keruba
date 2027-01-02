# cuBLAS on a physical Jetson AGX Xavier

On boot 142, NVIDIA’s cuBLAS library computed four single-precision
matrix products on Keruba. The [single call](single-142.txt) returned
221 values. A [strided batch of three](strided-batched-142.txt)
returned another 663. All 884 results matched an independent CPU loop
in the [CUDA C++ program](../../../../xavier/cuda/blas/sgemm.cpp).
Both modes ran twice in separate processes. Each process returned zero
after device reset. Its complete text output matched the same executable
on Jetson Linux.

## What the calculation checks

Each output has 17 rows and 13 columns, with an inner dimension of 11.
The program asks for `C = -2 Aᵀ B + 3 C` with nonzero initial data,
padded columns and a nonblocking CUDA stream. The inputs are small
integer-valued floats. Every product and sum fits exactly in FP32, so
no error tolerance is needed. The checker on the board reads back the
whole allocation and also checks both inputs, padding and guard words.

This exercises `cublasSgemm` and `cublasSgemmStridedBatched` on the
integrated Volta GPU. It gives no performance estimate or coverage of
other cuBLAS operations, tensor cores or concurrent kernel execution.

## Reproduce and check

See the [build and run instructions](../../../../xavier/cuda/blas/README.md).
The [probe revision](https://github.com/daeken/Keruba/commit/e8922793)
and [kernel revision](https://github.com/daeken/Keruba/commit/b28a94ce)
are pinned in [check.py](check.py). Boot 142 retains the GPU address
space and saved engine method state for the lifetime of each graphics
scheduling group. The [two-stream CUDA tests](../cuda-runtime/README.md)
and the Vulkan compute comparisons also passed on this kernel.

From the repository root, the public check recomputes the result
summaries and verifies both source trees. The optional private check
also compares the four application logs to the two Linux controls,
the executable and library hashes, and the recorded exit statuses.

```sh
check=compat/results/xavier-20270101/gpu/cuda-blas/check.py
python3 -B "$check" --git .
python3 -B "$check" --git . --raw "$BOOT142_ZIP"
```

The text receipts contain the summaries printed after the board
comparison. Running the public checker alone does not run the GPU
or independently recover the matrix entries from the summaries.

The board used Jetson Linux R32.6.1 libraries with CUDA 10.2 and
cuBLAS version 10203. The following SHA-256 digests identify the
executed files. NVIDIA libraries, firmware and raw logs remain private.

```
8e2cd2f9c7d540db9abfe662b62d3cf3f1cd17bd427037f69c202c41e2cc8ab9  blas/sgemm
39643ae2925d6cc5066a3cbd05640dd8cdf24f0746113b4c0dab6db6a998883b  blas/lib/libcublas.so.10
9bbf09384e85af1c62ba2cf222acad48359073c23be9f38a63dd59ec2810d40c  blas/lib/libcublasLt.so.10
```
