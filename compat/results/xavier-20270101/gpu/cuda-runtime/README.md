# CUDA Runtime streams on the Xavier

**The same two-stream CUDA C++ program now passes on Jetson Linux and Keruba.** We kept the first failures alongside the successful runs from January 2, 2027. All runs used the physical Jetson AGX Xavier, NVIDIA's CUDA 10.2 libraries and a disabled compiler disk cache. The executable was built on the board with `nvcc` 10.2.300, GCC 8 and `--cudart shared -arch=sm_72`. [Source and build instructions](../../../../xavier/cuda/runtime/README.md)

| Host kernel | Pinned host memory and asynchronous copies | Pageable host memory and synchronous copies |
| --- | --- | --- |
| Jetson Linux 4.9.253-tegra-virt | [Pass](linux-pinned.txt) | [Pass](linux-pageable.txt) |
| Keruba boot 139, `89e9ebf3` | [Event record failed](keruba-139-pinned.txt) | [Event record failed](keruba-139-pageable.txt) |
| Keruba boot 140, `4a173f59` | [Channel 2 fault](board-140.txt) | [Channel 2 fault](board-140.txt) |
| Keruba boot 141, `cc4a8f30` | [Pass, twice](keruba-141-pinned.txt) | [Pass, twice](keruba-141-pageable.txt) |

The first kernel multiplies 37 × 29 and 29 × 43 integer matrices with 16 × 16 thread blocks. Each block uses 2 KiB of shared memory and thread barriers. Another stream waits on an event and launches a second kernel to add a column bias. The CPU checks all 1,591 products and all 1,591 biased results, both inputs, the bias, padding and seven-word guards. The final pass line also requires successful cleanup and device reset.

## Finding the missing state

The first two attempts reported `cudaErrorUnknown` at `cudaEventRecord` after launching the product. The GPU flagged scheduler exception `0x100`. Boot 140 added a readout of the scheduler's error register. It read `0x1000` on channel 2 for both copy modes. With `CUDA_LAUNCH_BLOCKING=1`, the error surfaced at the launch check before recording an event.

A [diagnostic build](dispatch140.patch) used synchronous copies and kept the geometry fixed at 256 threads and 32 registers per thread. The first successful [default-stream run](keruba-140-default.txt) completed with shared memory and barriers. [Vulkan on NVK](vulkan-140.txt) also returned the correct values.

| CUDA diagnostic | Default stream, explicit synchronization | Two nonblocking streams with events |
| --- | --- | --- |
| Tiled product | 1 passed | 0 failed |
| Scalar product without shared memory or thread barriers | 3 passed | 2 failed |
| Tiled product with a shared-memory preference | 5 passed | 4 failed |

The numbers identify the arguments to the diagnostic on boot 140. To reproduce the build, copy `tiled.cu` at `14ee3497` into an empty directory as `dispatch140.cu`. Apply the patch there with `git apply` and compile that file with the flags above. Only arguments 0 through 5 were tested.

NVIDIA's [R32 Tegra driver](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L3104-L3198) attaches sibling channels to one graphics context in a scheduling group. Keruba had kept independent copies. [The fix](https://github.com/daeken/Keruba/commit/cc4a8f30) moves the last saved graphics image between the group's channels after the GPU has stopped using it. The channels retain their own queues and completion reports.

## The first complete run

[Boot 141](board-141.txt) matched both original Linux outputs byte for byte, repeated both, and matched the pinned result with blocking launches enabled. All six diagnostic modes matched Linux. The Vulkan vector and tiled tests passed, as did the [preemption control](../tegra-context/README.md) with 20 guarded releases. The tests establish correct results for these dependencies. They do not demonstrate overlapping kernel execution, mid-kernel preemption or general CUDA compatibility.

## Replaying the record

From the repository root, run `python3 -B compat/results/xavier-20270101/gpu/cuda-runtime/check.py --git .`. This checks the public records, the original CUDA source, the diagnostic patch reconstruction and the kernel source trees. With the local hardware archives, add `--raw` followed by the three ZIP files from boots 139, 140 and 141 to check the serial records, control outputs, application and library fingerprints and eMMC checks. The archives include board-specific startup data and firmware and stay private.
