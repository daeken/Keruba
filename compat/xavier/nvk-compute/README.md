# Xavier NVK compute control

This headless Vulkan probe runs the same unsigned 32-bit vector addition as the [CUDA client](../cuda/cuda-check.c). Three workgroups of 128 invocations process 257 elements. The CPU verifies every result, the unchanged inputs, and both output guards. The probe requires an NVIDIA integrated GV11B device with the Mesa NVK driver ID and a compute-capable queue. A pass establishes Vulkan compute on Xavier. [Vulkan driver properties](https://docs.vulkan.org/refpages/latest/refpages/source/VkPhysicalDeviceDriverProperties.html)

Build on Linux with a C compiler, Make, Vulkan loader headers and library, and host glslc. From this directory, generate the shader header and compile the client.

    make GLSLC=glslc
    ./build/nvk-compute

For an arm64 cross-build, provide the target Vulkan loader in the cross sysroot. GLSLC selects the host shader compiler, such as /opt/homebrew/bin/glslc. The Makefile generates vector.h in the build directory and embeds the shader in the client.

    make OUT=build-arm64 CC=aarch64-linux-gnu-gcc GLSLC=glslc

On the existing Debian NVK bundle in Alpine, copy the arm64 executable to /opt/nvk/bin/nvk-compute. Mesa 25.0.7 on Xavier uses the experimental Tegra opt-in described in the [triangle probe instructions](../nvk/README.md#using-the-debian-driver-from-alpine).

    VK_DRIVER_FILES=/opt/nvk/nouveau_icd.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1 \
        /opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
        /opt/nvk/bin/nvk-compute

The probe flushes a host-visible storage buffer, dispatches the shader, records a shader-write-to-host-read dependency, and waits up to ten seconds on the submission fence before invalidating and reading the buffer. Successful readback prints the following line. [Vulkan host visibility rules](https://docs.vulkan.org/refpages/latest/refpages/source/vkInvalidateMappedMemoryRanges.html)

    NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2

## Tiled integer matrix and bias

Run `./build/nvk-compute --tiled` for the Vulkan control corresponding to the CUDA Runtime tiled test. Both probes use the same signed integer inputs, 37 × 29 and 29 × 43 matrix shapes, padded row pitches, intermediate product, column bias and seven-word guards. [CUDA counterpart](../cuda/runtime/README.md)

The Makefile compiles two Vulkan 1.1 compute shaders from `tiled.comp`. The host retains its Vulkan 1.2 and NVK driver identification checks. The first dispatch runs a 3 × 3 grid of 16 × 16 workgroups. Each workgroup uses two 16 × 16 shared arrays with barriers around every tile, including partial tiles. A compute-write to compute-read barrier precedes the second dispatch, which adds the bias. A compute-write to host-read barrier, the submission fence and mapped-memory invalidation precede validation. The scalar CPU reference checks all 1,591 intermediate products, all 1,591 biased results, each input, row padding and guards. Both dispatches run on one compute queue.

For the Debian Mesa 26 bundle on Xavier, run the original vector control first and then repeat with the tiled argument.

    export VK_DRIVER_FILES=/opt/zink/vulkan.json NVK_I_WANT_A_BROKEN_VULKAN_DRIVER=1
    /opt/zink/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/zink/lib /opt/nvk/bin/nvk-compute
    /opt/zink/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/zink/lib /opt/nvk/bin/nvk-compute --tiled

Expected tiled readback and final result

    outputs=1591 weighted_sum=154287 first=127 last=-85 inputs_padding_guards=pass
    NVK_COMPUTE_HARDWARE PASS tiled product=37x43 inner=29 tile=16x16 dispatches=2

On boot 140 the [hardware run](../../results/xavier-20270101/gpu/cuda-runtime/vulkan-140.txt) passed on the Xavier with the original Mesa 25.0.7 NVK bundle. The vector output matched the earlier executable byte for byte. The tiled mode exercises two dispatches on one Vulkan queue. It complements the [CUDA Runtime test](../cuda/runtime/README.md), whose two streams also exercise channel switching.
