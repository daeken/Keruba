# Xavier CUDA Runtime tiled matrix test

Build and run on the Jetson with the stock CUDA 10.2 toolkit and its shared CUDA Runtime.

```sh
nvcc -std=c++14 -O2 -arch=sm_72 --cudart shared tiled.cu -o tiled
./tiled
./tiled --pageable
```

The test selects CUDA device 0 and checks compute capability 7.2. A grid of 16 × 16 thread blocks multiplies signed integer matrices of dimensions 37 × 29 and 29 × 43, with all threads participating in both shared-memory barriers. An event orders a column-bias kernel on a second nonblocking stream after the product. The default path uses `cudaMallocHost` and asynchronous transfers. The second event covers the download before the CPU reads the result. The optional `--pageable` run uses ordinary host memory and synchronous copies with explicit ordering around the two streams.

A scalar CPU reference checks every intermediate product and biased result. The download uses a separate host span prefilled with a sentinel. The full allocation comparison also checks both inputs, the bias vector, row padding and seven-word guards. The device line includes the actual runtime and driver versions. Expected output after that line follows.

```text
outputs=1591 weighted_sum=154287 first=127 last=-85 inputs_padding_guards=pass
PASS tiled product=37x43 inner=29 tile=16x16 streams=2 device_reset=pass
```

The final PASS requires successful cleanup and device reset. The stream dependency tests ordering. The program does not measure execution time or overlap.

On January 2, 2027 both modes passed twice on the Xavier running Keruba. The [boot records](../../../results/xavier-20270101/gpu/cuda-runtime/README.md) include the original failures, six diagnostic comparisons and the exact Linux and Keruba outputs.
