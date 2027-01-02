# Xavier cuBLAS SGEMM test

Build and run on the Jetson with the stock CUDA 10.2 toolkit, shared cuBLAS and shared CUDA Runtime.

```sh
cuda=/usr/local/cuda-10.2
g++-8 -std=c++14 -O2 -Wall -Wextra -Werror -Wpedantic \
  -I"$cuda/include" sgemm.cpp -L"$cuda/lib64" -lcublas -lcudart -o sgemm
LD_LIBRARY_PATH="$cuda/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ./sgemm
LD_LIBRARY_PATH="$cuda/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" ./sgemm --batch
```

The test selects the integrated Xavier GPU and reports the Runtime, driver and cuBLAS versions. It computes `C = -2 × AᵀB + 3 × C` on one nonblocking stream. The result is 17 × 13 with an inner dimension of 11. The stored matrices are column major and use leading dimensions 16, 24 and 32. The optional `--batch` mode calls `cublasSgemmStridedBatched` for three different products with the same dimensions.

The CPU compares every result with an exact signed integer reference. It compares both inputs, every stored-column padding entry and all guard words bit for bit. The download, checked results and successful cleanup and device reset are required before PASS.

```text
outputs=221 weighted_sum=31607 first=-143 last=49 inputs_padding_guards=pass
PASS sgemm mode=single product=17x13 inner=11 batches=1 device_reset=pass

outputs=663 weighted_sum=72676 first=-143 last=154 inputs_padding_guards=pass
PASS sgemm mode=strided-batched product=17x13 inner=11 batches=3 device_reset=pass
```
