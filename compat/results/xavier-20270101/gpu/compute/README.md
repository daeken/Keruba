# First NVK Vulkan compute dispatch on Xavier

On January 2, 2027, the [Vulkan compute probe](../../../../xavier/nvk-compute/README.md) passed four hardware runs on the physical Jetson AGX Xavier. Keruba Boot 120 used kernel `a2790ec5` and Mesa 25.0.7 NVK. The initial run passed, then three separate runs passed with `MESA_SHADER_CACHE_DISABLE=true`.

The shader added the same two 257-element unsigned 32-bit vectors as the [CUDA test](../../../../xavier/cuda/README.md). Each dispatch launched three workgroups of 128 invocations. After the Vulkan fence completed, the CPU checked all 257 sums, both unchanged input vectors and two output guard words. The probe from `078ccad` embeds SPIR-V compiled with glslc in a dynamically linked AArch64 executable for the Debian Vulkan runtime. Its tested SHA-256 was `b2439f6079962e2358242e78d57043d1e99b3a9e566dfd188b48037a020b9898`.

The separate R32 clock-sync probe from `d37d56c5` measured GPCCLK at 1,377,000,000 Hz on Jetson Linux and 114,750,000 Hz on Keruba at the time of each query. Both reported the same read-only syncpoint GPU address, `0x1f00000000`, with a 4,096-byte stride. The address and stride stayed stable after duplicating the address-space descriptor, closing the original and reserving two pages. The [Tegra HOST release](../tegra-queues/README.md) passed again with its readable sync file and unchanged guard words.

The Keruba CUDA info and vector invocations reached a successful voltage/frequency point query during `cuInit`, then entered a private futex wait. Both timed out and exited 143 before device enumeration or vector execution. A shorter diagnostic run showed the same sequence.

## Reproduce and verify

Use the linked compute build instructions with glslc and an arm64 cross sysroot. Run the binary on Keruba with the Debian NVK runtime and repeat with the Mesa shader cache disabled.

```sh
export VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib ./compute120
for i in 1 2 3; do
    MESA_SHADER_CACHE_DISABLE=true /opt/nvk/lib/ld-linux-aarch64.so.1 \
        --inhibit-cache --library-path /opt/nvk/lib ./compute120
done
```

[The board record](board-120.txt) contains selected probe results and checksums. The checker accepts the Boot 120 archive and the baseline root containing `native120/clock120.txt` and `nvk-stage/compute120`.

```sh
python3 check.py
python3 check.py --git --raw /path/to/boot-120 /path/to/baseline-root
```
