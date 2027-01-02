# The first CUDA Runtime attempt on Xavier

On January 2, 2027 we ran an [nvcc-built program](../../../../xavier/cuda/runtime/README.md) on one Jetson AGX Xavier, first on Jetson Linux 4.9.253-tegra-virt and then on Keruba. The same binary used NVIDIA's CUDA Runtime 10.2 and the Jetson R32.6.1 driver libraries on both systems. The compiler cache was disabled.

| Host kernel | Pinned host memory and asynchronous copies | Pageable host memory and synchronous copies |
| --- | --- | --- |
| Jetson Linux | [Pass](linux-pinned.txt) | [Pass](linux-pageable.txt) |
| Keruba boot 139, `89e9ebf3` | [Event record failed](keruba-139-pinned.txt) | [Event record failed](keruba-139-pageable.txt) |

The first kernel tiles a 37 × 29 by 29 × 43 integer product into 16 × 16 thread blocks. It uses 2 KiB of shared memory per block and synchronizes the threads. A second stream waits for an event, then launches a kernel to add a bias to every column. The CPU checks all 1,591 products and all 1,591 biased results, the inputs, padding and guards. The final pass line also requires successful cleanup and device reset.

## Boot 139

Both runs reported `cudaErrorUnknown` at the first `cudaEventRecord` after launching the product. That call can surface errors from earlier work. The GPU flagged GR scheduler exception `0x100` both times. The records preserve the later cleanup errors and the original order of stdout and stderr.

On the same boot, the Driver API vector addition passed before the failures. Vulkan compute, the CUDA Driver API animation and native Weston all ran successfully afterwards.

## Replaying the record

From the repository root, run `python3 -B compat/results/xavier-20270101/gpu/cuda-runtime/check.py --git .`. This checks the public receipts, the CUDA test at `14ee3497` and the kernel source tree. With local hardware archives, add `--raw` followed by the boot ZIP files to check the archived logs, executable and library fingerprints, test order and eMMC checks. Private archives include hardware-specific startup data and firmware. No NVIDIA binaries are published here.
