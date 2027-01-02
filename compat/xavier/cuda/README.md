# Xavier CUDA Driver API probe

[cuda-check.c](cuda-check.c) loads NVIDIA's installed CUDA driver and
looks for an integrated compute capability 7.2 device. `--info` runs
`cuInit` and reports the driver API version, device count, name, compute
capability and total device memory. The full probe creates a context,
loads original PTX for `sm_72`, and runs a 257-element integer vector add.
It waits for CUDA, copies the result back and checks every value and two
guard words. `CUDA_HARDWARE PASS` requires that full sequence. CPU
arithmetic is used for checking the readback.
[NVIDIA device management](https://docs.nvidia.com/cuda/archive/10.2/cuda-driver-api/group__CUDA__DEVICE.html) ·
[PTX module loading](https://docs.nvidia.com/cuda/archive/10.2/cuda-driver-api/group__CUDA__MODULE.html) ·
[Xavier compute capability](https://developer.nvidia.com/cuda/gpus/legacy)

## Build and locate the installed driver

The client needs a Linux AArch64 C compiler and glibc. It uses the
public CUDA 10.2 Driver API ABI through `dlopen`. NVIDIA's installed
runtime driver and PTX compiler are needed at execution time.

```sh
aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -Wpedantic \
  compat/xavier/cuda/cuda-check.c -ldl -o cuda-check
```

For a native Ubuntu 18.04 baseline, build against its glibc sysroot or
use the compiler on the installed system. NVIDIA ships CUDA 10.2 with
JetPack 4.6 and L4T R32.6.1. Check the loader cache for the real
`libcuda.so.1`, usually in `/usr/lib/aarch64-linux-gnu/tegra`. The
versioned library can also be supplied explicitly with `--library`.
Keep NVIDIA's matching `libnvidia-ptxjitcompiler.so*` and its installed
release companions in the loader path, including the Tegra RM helper and
fatbinary loader where supplied. Toolkit `stubs` directories are for
linking and should be excluded from this search. The exact dependency
set should be checked on the installed NVIDIA image.
[JetPack 4.6 release notes](https://docs.nvidia.com/jetson/archives/jetpack-archived/jetpack-46/release-notes/index.html) ·
[Jetson package manifest](https://docs.nvidia.com/jetson/l4t/Tegra%20Linux%20Driver%20Package%20Development%20Guide/manifest_jetson_nano.html)

```sh
ldconfig -p | grep -E 'libcuda\.so|libnvidia-(ptxjitcompiler|rmapi-tegra|fatbinaryloader)'
./cuda-check --info
./cuda-check
```

For the Keruba glibc runtime, set `driver_dir` to the authorized
installation's Tegra directory. Substitute the exact versioned filename
if needed. Append `--info` for discovery only.

```sh
driver_dir=/usr/lib/aarch64-linux-gnu/tegra
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache \
  --library-path "$driver_dir:/opt/nvk/lib" \
  /opt/cuda-check --library "$driver_dir/libcuda.so.1"
```

## Kernel compatibility

A stock R32.6.1 run is the baseline. The public NVIDIA nvgpu kernel
sources expose these likely integration points. The exact subset used by
the installed CUDA driver remains to be measured.

| Stage | Likely Linux interfaces |
| --- | --- |
| Initialize and enumerate | GPU control endpoint `/dev/nvhost-ctrl-gpu`, including `GET_CHARACTERISTICS` and device discovery metadata |
| Create a context and allocate buffers | GPU address-space and channel FDs, TSG setup where requested, object context allocation, VA reserve, map and unmap, and NvMap or dma-buf backing including CPU mappings and cache behavior |
| Launch and synchronize | Volta compute objects, GPFIFO and potentially mapped user submission state, plus the synchronization and completion mechanism selected by this driver release |

The public UAPI includes `ALLOC_AS`, `OPEN_CHANNEL`, `OPEN_TSG`,
`BIND_CHANNEL`, `MAP_BUFFER_EX`, `ALLOC_OBJ_CTX` and
`SUBMIT_GPFIFO`. Use an authorized stock run of the probe to establish
which endpoints, requests and mappings are needed in each phase before
implementing the subset. Keruba's Nouveau Vulkan path supplies useful
GPU infrastructure. The NVIDIA userspace stack expects the Tegra
kernel interfaces described here.
[NVIDIA R32.6.1 and public sources](https://developer.nvidia.com/embedded/linux-tegra-r3261) ·
[NVIDIA nvgpu UAPI, source mirror](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h)

The public Tegra nvgpu source is the relevant open kernel reference for
this release. NVIDIA's separate open desktop and data-center kernel
modules target Turing and newer, while Xavier is Volta. NVIDIA also
supports Xavier with JetPack 5 and CUDA 11.4 as a separate vendor
baseline. A Vulkan compute run establishes a different API path.
[NVIDIA open kernel module requirements](https://github.com/NVIDIA/open-gpu-kernel-modules#compatible-gpus) ·
[JetPack 5.1 release notes](https://docs.nvidia.com/jetson/archives/jetpack-archived/jetpack-51/release-notes/index.html)

## First physical comparison

On January 2, 2027 the dev kit booted Ubuntu 21.04 with NVIDIA's
4.9.253-tegra-virt kernel. The board's own compiler built the probe.
CUDA 10.2 identified one integrated Xavier GPU and passed all 257 sums
and both guard words with the JIT cache disabled. The same test passed
again with the board's libraries and glibc loader isolated in one
directory. [Reference results](../../results/xavier-20270101/gpu/cuda/README.md)

On Keruba boot 112 the same executable and libraries loaded. The driver
could not query the SoC identity or open the GPU and cuInit returned
CUDA_ERROR_UNKNOWN. The [discovery probe](discovery/README.md) separates
the Linux device query interfaces from actual CUDA execution.

## Driver initialization and queue setup

On [boot 127](../../results/xavier-20270101/gpu/cuda/keruba-127.txt)
the unmodified CUDA 10.2 driver initialized and identified the built-in
GPU. On [boots 128 through 131](../../results/xavier-20270101/gpu/tegra-cache/README.md)
we tested a HOST atomic add, two different releases from the same
cached command buffer and the per-channel watchdog controls. Each
probe passed on both systems. The GPU builds now use the server
descriptor limits because CUDA can keep over a hundred nvmap
allocations open simultaneously.

Boot 131 reached a third GPFIFO allocation. Keruba then had two
channels per address space. The [multi-channel probe](user-submit/README.md)
tests the five-channel layout independently of CUDA, including queue
replacement while four other queues remain live.
