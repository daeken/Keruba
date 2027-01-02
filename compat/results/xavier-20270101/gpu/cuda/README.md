# First CUDA comparison on the Jetson AGX Xavier

The [same CUDA program](../../../../xavier/cuda/README.md) ran on the same board under two kernels. We used the installed NVIDIA R32.6.1 libraries with the CUDA JIT disk cache disabled. Only the program and text records are in this repository.

* [Ubuntu 21.04, 4.9.253-tegra-virt](linux-vector.txt) passed the vector addition with all 257 outputs and two guard words checked. The code path creates a CUDA context, loads PTX for sm_72, launches one kernel and checks memory after synchronization.
* [Keruba 980cf77, boot 112](keruba-112.txt) loaded the isolated driver stack and stopped at cuInit. Device information was unavailable. No CUDA context was created on Keruba during this test. Trailing spaces in the two driver warnings are omitted.

[Linux hardware queries](linux-discovery.txt) and [SoC identification](linux-platform.txt) are reference measurements for bringing up the corresponding Tegra device interfaces. The topology describes this board. Reported module capabilities and free heap counts belong to the running Linux driver.

The source of cuda-check.c had SHA-256 377d4d58611d8d62cc75f7f1b0f833dd2fcdf0d4d407577ff9f343f310b0bb42. The compiled arm64 program had SHA-256 669387d8aa481ae9d89b1cdb567f38a2206b3b0359e8943919ab5eeafaa29b42. The unedited Linux discovery output had SHA-256 f824114755555460dfec4dc15787a69cb505825c40fa8b462210ba2a4bad672a.
